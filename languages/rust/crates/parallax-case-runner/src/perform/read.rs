//! A read performed: one find, page or stream of a query in either form, and
//! what it published in the shape the case states, which a scenario's read
//! steps share.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use parallax::{
    AttributeMetadata, DomainModel, EntityMetadata, InvalidRoot, Node, ObjectKey, Query,
    ReadOnlyTxnContext, Readable, ScopedDatabase, StoredDataIssue, TemporalCoordinate,
    TemporalDimension, TemporalPin, Timestamp, TxnContext, WireObject,
};
use parallax_core::{AccessMode, WIRE_TYPE_KEY};
use parallax_yaml_json::{Integer, JsonValue, Mapping, to_value};

use crate::api_calls::objects::{Object, Writers};
use crate::api_calls::{ApiCalls, Form, ReadCall};
use crate::corpus::Unassembled;
use crate::json::{count, object};
use crate::observations::{Emission, Observations};
use crate::perform::{Failure, concrete_of, queried};
use crate::set_up::SetUpCase;
use crate::wire;

/// The key naming Transaction Time in an Object Query's `temporal`.
const TRANSACTION_TIME: &str = "transaction-time";

impl SetUpCase<'_> {
    /// The Object Query document an alternate authoring encoding normalizes
    /// to: an omitted Transaction Time on a target that has one becomes
    /// explicit Latest, the one default authoring applies (`m-object-query`).
    fn authored(&self, encoding: &JsonValue) -> Result<JsonValue, Unassembled> {
        let JsonValue::Mapping(document) = encoding else {
            return Err("an equivalent encoding is not a mapping".to_owned());
        };
        let Some(JsonValue::String(target)) = document.get("target") else {
            return Err("an equivalent encoding names no target".to_owned());
        };
        let transaction = self
            .entity(target)?
            .as_of_axis(TemporalDimension::TransactionTime)
            .is_some();
        let temporal = match document.get("temporal") {
            None => None,
            Some(JsonValue::Mapping(temporal)) => Some(temporal),
            Some(_) => return Ok(encoding.clone()),
        };
        if !transaction || temporal.is_some_and(|temporal| temporal.get(TRANSACTION_TIME).is_some())
        {
            return Ok(encoding.clone());
        }
        let latest = object([("asOf", JsonValue::String("latest".to_owned()))]);
        let temporal = object(
            temporal
                .into_iter()
                .flat_map(Mapping::iter)
                .map(|(dimension, selection)| (dimension.to_owned(), selection.clone()))
                .chain([(TRANSACTION_TIME.to_owned(), latest)]),
        );
        Ok(object(
            document
                .iter()
                .filter(|(member, _)| *member != "temporal")
                .map(|(member, value)| (member.to_owned(), value.clone()))
                .chain([("temporal".to_owned(), temporal)]),
        ))
    }

    /// What a read published of the roots `roots`, in the shape the case
    /// states it: each milestone pin's graph where the case states graphs,
    /// as `delivery` groups them; the graph of each root's Wire value under
    /// the queried entity's local name where it states a graph; else its
    /// rows. Each form also states the issues of each invalid root where
    /// there is one.
    fn published(
        &self,
        target: &str,
        roots: Vec<Result<Root, InvalidRoot>>,
        delivery: Delivery,
    ) -> Result<Vec<(&'static str, JsonValue)>, Unassembled> {
        let then = self.case.then();
        let issues = stored_data_issues(self.model, &roots);
        let result = if then.get("graphs").is_some() {
            ("graphs", self.graphs(target, roots, delivery)?)
        } else if then.get("graph").is_some() {
            ("graph", self.graph(target, roots)?)
        } else {
            let query = self.case.when().get("objectQuery");
            ("rows", self.rows(target, query, &roots, false)?)
        };
        Ok(std::iter::once(result)
            .chain(
                (!issues.is_empty()).then_some(("storedDataIssues", JsonValue::Sequence(issues))),
            )
            .collect())
    }

    /// The `{pin, graph}` entries of a milestone-set read's roots: each
    /// root grouped under the milestone pin it reports, an invalid root as
    /// null under its own milestone's, as [`milestone_graphs`] groups them
    /// for `delivery`, each graph keyed by the queried entity's local name.
    fn graphs(
        &self,
        target: &str,
        roots: Vec<Result<Root, InvalidRoot>>,
        delivery: Delivery,
    ) -> Result<JsonValue, Unassembled> {
        let pinned = roots
            .into_iter()
            .map(|root| match root {
                Ok(root) => {
                    let pin = root.pin.and_then(MilestonePin::of).ok_or_else(|| {
                        "a milestone-set root stands at no milestone pin".to_owned()
                    })?;
                    Ok((pin, root.wire))
                }
                Err(invalid) => {
                    let pin = invalid
                        .milestone_pin()
                        .and_then(MilestonePin::of)
                        .ok_or_else(|| {
                            format!("a milestone-set invalid root decoded no milestone: {invalid}")
                        })?;
                    Ok((pin, JsonValue::Null))
                }
            })
            .collect::<Result<Vec<_>, Unassembled>>()?;
        let name = self.entity(target)?.identity().name().to_owned();
        Ok(JsonValue::Sequence(
            milestone_graphs(delivery, pinned)
                .into_iter()
                .map(|(pin, roots)| {
                    object([
                        ("pin", pin.literal()),
                        (
                            "graph",
                            object([(name.clone(), JsonValue::Sequence(roots))]),
                        ),
                    ])
                })
                .collect(),
        ))
    }

    /// The graph of the roots `roots`: each root's Wire value, and null in
    /// each invalid root's place, under the local name of the queried
    /// entity.
    pub(crate) fn graph(
        &self,
        target: &str,
        roots: Vec<Result<Root, InvalidRoot>>,
    ) -> Result<JsonValue, Unassembled> {
        let roots = roots
            .into_iter()
            .map(|root| root.map_or(JsonValue::Null, |root| root.wire))
            .collect();
        let name = self.entity(target)?.identity().name().to_owned();
        Ok(object(vec![(name, JsonValue::Sequence(roots))]))
    }

    /// The rows of the roots `roots` of `query`, a read of `target`, each
    /// one's Wire value keyed by its concrete entity's attribute and
    /// value-object columns, and a family participant's by `_type` besides,
    /// the shape a case states rows in. A row carries null in each column
    /// another concrete the query selects stores, and what a root's
    /// included relationships reach is no part of its row. Where
    /// `value_objects` is false, a row states no value object, and an
    /// invalid root states the columns of its Object Key.
    pub(crate) fn rows(
        &self,
        target: &str,
        query: Option<&JsonValue>,
        roots: &[Result<Root, InvalidRoot>],
        value_objects: bool,
    ) -> Result<JsonValue, Unassembled> {
        let entity = self.entity(target)?;
        let columns: BTreeSet<&str> = self
            .selected(entity, query)?
            .into_iter()
            .flat_map(|concrete| {
                let value_objects = concrete
                    .value_objects()
                    .filter(|_| value_objects)
                    .map(|occurrence| occurrence.column());
                concrete
                    .attributes()
                    .map(|attribute| attribute.column())
                    .chain(value_objects)
            })
            .collect();
        let rows = roots
            .iter()
            .map(|root| {
                let root = match root {
                    Ok(root) => root,
                    Err(invalid) if !value_objects => return key_row(entity, invalid),
                    Err(invalid) => {
                        return Err(format!("a read delivered an invalid root: {invalid}"));
                    }
                };
                let concrete = root.concrete(entity)?;
                let JsonValue::Mapping(fields) = &root.wire else {
                    return Err("a Wire value is not a mapping".to_owned());
                };
                let mut row = fields
                    .iter()
                    .filter(|(name, _)| concrete.relationship(name).is_none())
                    .filter(|(name, _)| value_objects || concrete.value_object(name).is_none())
                    .map(|(name, literal)| {
                        if name == WIRE_TYPE_KEY {
                            return Ok((name.to_owned(), literal.clone()));
                        }
                        concrete
                            .attribute(name)
                            .map(|attribute| attribute.column())
                            .or_else(|| {
                                concrete
                                    .value_object(name)
                                    .map(|occurrence| occurrence.column())
                            })
                            .map(|column| (column.to_owned(), literal.clone()))
                            .ok_or_else(|| format!("{} has no field {name}", concrete.identity()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let stated: BTreeSet<String> =
                    row.iter().map(|(column, _)| column.clone()).collect();
                row.extend(
                    columns
                        .iter()
                        .filter(|column| !stated.contains(**column))
                        .map(|column| ((*column).to_owned(), JsonValue::Null)),
                );
                Ok(object(row))
            })
            .collect::<Result<_, _>>()?;
        Ok(JsonValue::Sequence(rows))
    }
}

/// A read case: one find, the page `when.page` states or the stream
/// `when.stream` states, standalone or in the transaction `when.uow` puts
/// it in, and the same read of each equivalent encoding the case states,
/// which must present the same statements and publish the same rows or
/// graph. An encoding is a document, which only the Wire calls read. An
/// included tree position's binds are the keys its fetch
/// gathered, a set whose order is no part of the statement
/// (`m-case-format`), so they compare in any order.
pub(crate) async fn read(
    set_up: &SetUpCase<'_>,
    calls: &ApiCalls,
) -> Result<Observations, Failure> {
    let when = set_up.case.when();
    let delivery = Delivery::of(when)?;
    let call = calls
        .reads([0])?
        .remove(&0)
        .ok_or_else(|| "the read has no call".to_owned())?;
    let reading = (call.as_ref(), calls.writers());
    let stated = when
        .get("objectQuery")
        .ok_or_else(|| "the read names no objectQuery".to_owned())?;
    let encodings = match when.get("equivalentEncodings") {
        None => &[][..],
        Some(_) if calls.form() == Form::Typed => {
            return Err(Failure::Case(
                "a Typed read has no other encoding of its query".to_owned(),
            ));
        }
        Some(JsonValue::Sequence(encodings)) => encodings,
        Some(_) => {
            return Err(Failure::Case(
                "equivalentEncodings is not a list".to_owned(),
            ));
        }
    };
    let (emissions, published) = read_once(set_up, reading, stated, delivery).await?;
    let presented = emissions.len();
    let unordered = |emissions: &[Emission]| -> Vec<Emission> {
        emissions
            .iter()
            .enumerate()
            .map(|(index, emission)| Emission {
                binds: emission
                    .binds
                    .iter()
                    .map(|bind| match bind {
                        JsonValue::Sequence(keys) if index > 0 => {
                            let mut keys = keys.clone();
                            keys.sort_by_cached_key(|key| format!("{key:?}"));
                            JsonValue::Sequence(keys)
                        }
                        bind => bind.clone(),
                    })
                    .collect(),
                call: None,
                ..emission.clone()
            })
            .collect()
    };
    for (index, encoding) in encodings.iter().enumerate() {
        let encoded = set_up.authored(encoding)?;
        let (presented, publishing) = read_once(set_up, reading, &encoded, delivery).await?;
        if (unordered(&presented), &publishing) != (unordered(&emissions), &published) {
            return Err(Failure::Case(format!(
                "equivalentEncodings/{index} reads otherwise than the objectQuery"
            )));
        }
    }
    Ok(Observations::new(
        emissions,
        published
            .into_iter()
            .chain([("databaseCalls", count(presented))]),
    ))
}

/// What a call presents and publishes, read once for the Object Query
/// `stated`: standalone on the scope, or in a transaction of the access mode
/// `when.uow` requests.
async fn read_once(
    set_up: &SetUpCase<'_>,
    (call, writers): (&dyn ReadCall, &Rc<Writers>),
    stated: &JsonValue,
    delivery: Delivery,
) -> Result<(Vec<Emission>, Vec<(&'static str, JsonValue)>), Failure> {
    let mark = set_up.ledger.mark();
    let delivered = match set_up.options.transaction() {
        None => {
            let reader = Reader::Scope(&set_up.scoped);
            call.deliver(stated, reader, delivery, writers).await?
        }
        Some(AccessMode::ReadWrite) => {
            set_up
                .scoped
                .transact(async |tx| {
                    let reader = Reader::Writable(tx);
                    call.deliver(stated, reader, delivery, writers).await
                })
                .await?
        }
        Some(AccessMode::ReadOnly) => {
            set_up
                .scoped
                .read_only(async |tx| {
                    let reader = Reader::ReadOnly(tx);
                    call.deliver(stated, reader, delivery, writers).await
                })
                .await?
        }
    };
    let roots = delivered.roots.into_iter().map(|root| match root {
        Ok(object) => Root::of(object.as_ref()).map(Ok),
        Err(invalid) => Ok(Err(invalid)),
    });
    let roots = roots.collect::<Result<_, _>>()?;
    let published = set_up
        .published(queried(stated)?, roots, delivery)?
        .into_iter()
        .chain(
            delivered
                .has_next
                .map(|has_next| ("page", object([("hasNext", JsonValue::Bool(has_next))]))),
        )
        .collect();
    let emissions = set_up
        .ledger
        .since(mark)
        .iter()
        .map(|call| Emission::of("/objectQuery", call))
        .collect();
    Ok((emissions, published))
}

/// The size and offset of the page `page` states.
pub(crate) fn window(page: &JsonValue) -> Result<(usize, usize), Unassembled> {
    let field = |name| match page {
        JsonValue::Mapping(fields) => match fields.get(name) {
            Some(JsonValue::Integer(integer)) => integer
                .to_string()
                .parse()
                .map_err(|_| format!("the page's {name} is no count")),
            _ => Err(format!("the page states no integer {name}")),
        },
        _ => Err("the page is not a mapping".to_owned()),
    };
    Ok((field("size")?, field("offset")?))
}

/// The page size of the stream `stream` states.
pub(crate) fn batch_size(stream: &JsonValue) -> Result<usize, Unassembled> {
    match stream {
        JsonValue::Mapping(fields) => match fields.get("batchSize") {
            Some(JsonValue::Integer(integer)) => integer
                .to_string()
                .parse()
                .map_err(|_| "the stream's batchSize is no count".to_owned()),
            _ => Err("the stream states no integer batchSize".to_owned()),
        },
        _ => Err("the stream is not a mapping".to_owned()),
    }
}

/// How a read delivers its roots.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Delivery {
    Whole,
    Page {
        size: usize,
        offset: usize,
    },
    /// A stream of pages of this many roots, drained.
    Stream(usize),
}

/// What a read runs on.
#[derive(Clone, Copy)]
pub(crate) enum Reader<'r> {
    Scope(&'r ScopedDatabase),
    Writable(&'r TxnContext),
    ReadOnly(&'r ReadOnlyTxnContext),
}

/// The roots a read delivered, each an `N` or an invalid root in its place,
/// and for a page whether another root follows it.
pub(crate) struct Delivered<N> {
    roots: Vec<Result<N, InvalidRoot>>,
    has_next: Option<bool>,
}

impl<N> Delivered<N> {
    /// The delivery with each root it answered as `held` holds it.
    pub(crate) fn map<M>(self, held: impl Fn(N) -> M) -> Delivered<M> {
        let roots = self.roots.into_iter().map(|root| root.map(&held));
        Delivered {
            roots: roots.collect(),
            has_next: self.has_next,
        }
    }

    /// The roots delivered, refused at the first invalid one as a read's
    /// unchecked delivery refuses it.
    pub(crate) fn answered(self) -> Result<Vec<N>, parallax::Error> {
        self.roots
            .into_iter()
            .map(|root| root.map_err(parallax::Error::from))
            .collect()
    }
}

/// A root as a case states one, whichever form read it: its canonical Wire
/// value, and where it stands, for a read that tells.
pub(crate) struct Root {
    pub(crate) wire: JsonValue,
    pin: Option<TemporalPin>,
}

impl Root {
    pub(crate) fn of(object: &dyn Object) -> Result<Self, Unassembled> {
        Ok(Self {
            wire: tree(&object.to_wire())?,
            pin: object.pin(),
        })
    }

    /// The concrete entity of the root, one of a read of `entity`.
    pub(crate) fn concrete<'m>(
        &self,
        entity: EntityMetadata<'m>,
    ) -> Result<EntityMetadata<'m>, Unassembled> {
        match &self.wire {
            JsonValue::Mapping(fields) => concrete_of(entity, fields),
            _ => Err("a Wire value is not a mapping".to_owned()),
        }
    }

    /// The root of an object no read answered, from the `members` it is built of.
    pub(crate) fn built(members: Mapping) -> Self {
        Self {
            wire: JsonValue::Mapping(members),
            pin: None,
        }
    }

    /// The root of the value `wire` alone, with no account of where it stands.
    pub(crate) fn unpinned(wire: &WireObject) -> Result<Self, Unassembled> {
        Ok(Self {
            wire: tree(wire)?,
            pin: None,
        })
    }
}

/// The JSON tree of a Wire value.
pub(crate) fn tree(wire: &WireObject) -> Result<JsonValue, Unassembled> {
    to_value(wire).map_err(|error| error.to_string())
}

impl Delivery {
    /// The delivery `fields`, a read case's `when` or a scenario step,
    /// states beside its query.
    pub(crate) fn of(fields: &Mapping) -> Result<Self, Unassembled> {
        match (fields.get("page"), fields.get("stream")) {
            (None, None) => Ok(Self::Whole),
            (Some(page), None) => {
                let (size, offset) = window(page)?;
                Ok(Self::Page { size, offset })
            }
            (None, Some(stream)) => Ok(Self::Stream(batch_size(stream)?)),
            (Some(_), Some(_)) => Err("the read states both a page and a stream".to_owned()),
        }
    }

    /// What `reader` delivers of `query` through the checked surface, which
    /// delivers invalid roots in place: every root it selects, the page
    /// this delivery sizes and offsets, or every root a stream of pages of
    /// the size it states delivers.
    pub(crate) async fn read<R: Readable, Q: Query>(
        self,
        reader: &R,
        query: Q,
    ) -> Result<Delivered<Node<Q::Target>>, parallax::Error> {
        Ok(match self {
            Self::Whole => Delivered {
                roots: reader.find(query).checked().await?.iter().collect(),
                has_next: None,
            },
            Self::Page { size, offset } => {
                let page = reader.page(query, size).offset(offset).checked().await?;
                Delivered {
                    roots: page.iter().collect(),
                    has_next: Some(page.has_next()),
                }
            }
            Self::Stream(size) => {
                let mut stream = reader.stream(query).page_size(size).checked();
                let mut roots = Vec::new();
                while let Some(root) = stream.try_next().await? {
                    roots.push(root);
                }
                Delivered {
                    roots,
                    has_next: None,
                }
            }
        })
    }
}

/// The row of `invalid`, a root of a read of `entity`: the columns of its
/// Object Key, each by its Wire literal.
fn key_row(entity: EntityMetadata<'_>, invalid: &InvalidRoot) -> Result<JsonValue, Unassembled> {
    let key = invalid
        .object_key()
        .map(ObjectKey::values)
        .ok_or_else(|| format!("an invalid root decoded no Object Key: {invalid}"))?;
    Ok(object(
        entity
            .attributes()
            .filter(AttributeMetadata::is_primary_key)
            .zip(key)
            .map(|(attribute, value)| (attribute.column().to_owned(), wire::literal(value))),
    ))
}

/// The `storedDataIssues` observation of `roots`: for each invalid root, its
/// ordinal and its distinct issues, each by its code, entity, member and
/// Object Key, in code, member and entity order.
fn stored_data_issues(model: &DomainModel, roots: &[Result<Root, InvalidRoot>]) -> Vec<JsonValue> {
    roots
        .iter()
        .filter_map(|root| root.as_ref().err())
        .map(|invalid| {
            let mut issues: Vec<(&str, Option<String>, String, Option<JsonValue>)> = invalid
                .issues()
                .iter()
                .map(|issue| {
                    let entity = issue.entity().to_string();
                    let member = issue.field().map(|field| format!("{entity}.{field}"));
                    (issue.code(), member, entity, object_key(model, issue))
                })
                .collect();
            issues.sort_by(|left, right| {
                (left.0, &left.1, &left.2).cmp(&(right.0, &right.1, &right.2))
            });
            issues.dedup();
            let issues = issues
                .into_iter()
                .map(|(code, member, entity, key)| {
                    object(
                        [
                            ("code", Some(JsonValue::String(code.to_owned()))),
                            ("entity", Some(JsonValue::String(entity))),
                            ("member", member.map(JsonValue::String)),
                            ("objectKey", key),
                        ]
                        .into_iter()
                        .filter_map(|(name, value)| value.map(|value| (name, value))),
                    )
                })
                .collect();
            object([
                (
                    "ordinal",
                    JsonValue::Integer(Integer::from(
                        i64::try_from(invalid.ordinal()).unwrap_or(i64::MAX),
                    )),
                ),
                ("issues", JsonValue::Sequence(issues)),
            ])
        })
        .collect()
}

/// The Object Key of the object `issue` affects, `{entity, key}` with each
/// primary-key value by its attribute's name: none where its key did not
/// decode.
fn object_key(model: &DomainModel, issue: &StoredDataIssue) -> Option<JsonValue> {
    let values = issue.key()?;
    let entity = model.entity(issue.entity())?;
    let key = entity
        .attributes()
        .filter(AttributeMetadata::is_primary_key)
        .zip(values)
        .map(|(attribute, value)| (attribute.name().to_owned(), wire::literal(value)));
    Some(object([
        ("entity", JsonValue::String(issue.entity().to_string())),
        ("key", object(key)),
    ]))
}

/// Where one root of a milestone-set read stands: its own start on each
/// dimension its entity declares, Valid Time first, which is also the
/// order that ranks milestones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct MilestonePin {
    pub(crate) valid: Option<Timestamp>,
    pub(crate) tx: Timestamp,
}

impl MilestonePin {
    /// The milestone pin `pin` holds: none where it stands at Latest on a
    /// dimension, which no milestone's start is.
    fn of(pin: parallax::TemporalPin) -> Option<Self> {
        let instant = |coordinate| match coordinate {
            TemporalCoordinate::At(instant) => Some(instant),
            TemporalCoordinate::Latest => None,
        };
        let valid = match pin.valid_time() {
            Some(coordinate) => Some(instant(coordinate)?),
            None => None,
        };
        Some(Self {
            valid,
            tx: instant(pin.tx_time())?,
        })
    }

    /// The pin as a case states it: each dimension it holds keyed by its
    /// spelling, its instant as a canonical Timestamp.
    fn literal(self) -> JsonValue {
        let instant = |instant| wire::literal(&parallax::Value::Timestamp(instant));
        object(
            self.valid
                .map(|valid| ("valid-time", instant(valid)))
                .into_iter()
                .chain([("transaction-time", instant(self.tx))]),
        )
    }
}

/// The milestone graphs of `roots`, each a root's milestone pin and Wire
/// value in delivery order: a whole read's roots partitioned at each change
/// of pin, since a scan legitimately answers one milestone's pin in more
/// than one run, and a page's or stream's grouped by pin across the whole
/// delivery and ordered by milestone rank, since the Continuation Order
/// visits one milestone once per object.
pub(crate) fn milestone_graphs(
    delivery: Delivery,
    roots: Vec<(MilestonePin, JsonValue)>,
) -> Vec<(MilestonePin, Vec<JsonValue>)> {
    match delivery {
        Delivery::Whole => roots
            .into_iter()
            .fold(Vec::new(), |mut partitions, (pin, root)| {
                match partitions.last_mut() {
                    Some((held, graph)) if *held == pin => graph.push(root),
                    _ => partitions.push((pin, vec![root])),
                }
                partitions
            }),
        Delivery::Page { .. } | Delivery::Stream(_) => {
            let mut grouped: HashMap<MilestonePin, Vec<JsonValue>> = HashMap::new();
            for (pin, root) in roots {
                grouped.entry(pin).or_default().push(root);
            }
            let mut ranked: Vec<_> = grouped.into_iter().collect();
            ranked.sort_by_key(|(pin, _)| *pin);
            ranked
        }
    }
}

#[cfg(test)]
mod tests;
