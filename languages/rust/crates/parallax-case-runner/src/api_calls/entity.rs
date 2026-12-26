//! The Typed writer of one entity: how a step's values become its structs and
//! drafts, and which accessors its relationships are followed through.

use std::borrow::Cow;
use std::rc::Rc;

use parallax::__private::{FrameworkOwned, KeyFieldType, Sequenced};
use parallax::Readable as _;
use parallax::{
    ConcreteEntity, Edit, Entity, EntityMetadata, InsertPayload, Inserted, Node, NodeList,
    Replacement, Timestamp, TxnContext, TypedQuery, Unloaded,
};
use parallax_core::{AuthoredPayload, FieldValue};
use parallax_yaml_json::{JsonValue, to_value};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::Form;
use super::authored::Asked;
use super::objects::{
    Keyed, Members, Object, Pending, Related, Source, Writer, Writers, published,
};
use super::profile::{Profile, Verb, Window};
use super::row::Row;
use crate::corpus::Unassembled;
use crate::perform::Failure;
use crate::perform::write_sequence::{Mutation, Write};
use crate::set_up::PreparedModel;
use crate::wire;

type Selection<T> = <<T as Entity>::FrameworkOwned as FrameworkOwned>::Selection;

/// What a relationship accessor answers, which a run holds as it does any
/// other node.
pub trait Reached {
    #[doc(hidden)]
    fn related(self, writers: &Rc<Writers>) -> Related;
}

fn held<T: Entity<FrameworkOwned: Profile>>(
    node: Node<T>,
    writers: &Rc<Writers>,
) -> Rc<dyn Object> {
    let pin = T::FrameworkOwned::pin(&node);
    published(node, pin, writers)
}

impl<T: Entity<FrameworkOwned: Profile>> Reached for Option<Node<T>> {
    fn related(self, writers: &Rc<Writers>) -> Related {
        Related::One(self.map(|node| held(node, writers)))
    }
}

impl<T: Entity<FrameworkOwned: Profile>> Reached for NodeList<T> {
    fn related(self, writers: &Rc<Writers>) -> Related {
        Related::Many(self.iter().map(|node| held(node, writers)).collect())
    }
}

type Select<T> = dyn Fn(Vec<<T as Entity>::Key>) -> TypedQuery<T, Selection<T>>;
type Construct<T> = dyn Fn(&Row) -> Result<T, Unassembled>;
type Assign<T> = dyn Fn(&mut <T as Entity>::Draft, &Row) -> Result<(), Unassembled>;
type Read<T> = dyn Fn(&T) -> Result<JsonValue, Unassembled>;
type Allocate = for<'t> fn(&'t TxnContext) -> Pending<'t, JsonValue>;
type Follow<T> = dyn Fn(&Node<T>, &Rc<Writers>) -> Option<Related>;

/// The calls a Typed run makes on the objects of `T`, shared by every case
/// over its model.
pub struct EntityCalls<T: ConcreteEntity> {
    keyed: Box<Select<T>>,
    construct: Box<Construct<T>>,
    assign: Box<Assign<T>>,
    members: Option<Box<Read<T>>>,
    allocate: Option<Allocate>,
    follows: Vec<(&'static str, Box<Follow<T>>)>,
}

impl<T: ConcreteEntity> EntityCalls<T> {
    /// The calls whose objects are read by `keyed`, a query of the objects
    /// with the keys it is given, built by `construct` from every member a
    /// step states, and edited by `assign`, which assigns each member a step
    /// states and no other.
    pub fn new(
        keyed: impl Fn(Vec<T::Key>) -> TypedQuery<T, Selection<T>> + 'static,
        construct: impl Fn(&Row) -> Result<T, Unassembled> + 'static,
        assign: impl Fn(&mut T::Draft, &Row) -> Result<(), Unassembled> + 'static,
    ) -> Self {
        Self {
            keyed: Box::new(keyed),
            construct: Box::new(construct),
            assign: Box::new(assign),
            members: None,
            allocate: None,
            follows: Vec::new(),
        }
    }

    /// These calls, reading the members of the struct `read` answers for one,
    /// which serializes every field it declares under its canonical name, one
    /// with no value as null.
    #[must_use]
    pub fn members(self, read: impl Fn(&T) -> Cow<'_, T> + 'static) -> Self
    where
        T: Clone + Serialize,
    {
        let read =
            move |object: &T| to_value(read(object).as_ref()).map_err(|error| error.to_string());
        Self {
            members: Some(Box::new(read)),
            ..self
        }
    }

    /// These calls, allocating the key of an object ahead of its insertion.
    #[must_use]
    pub fn allocating(self) -> Self
    where
        T: Entity<KeyGeneration: Sequenced<Key: Serialize>>,
    {
        Self {
            allocate: Some(|tx| {
                Box::pin(async {
                    let key = tx.next_key::<T>().await?;
                    Ok(to_value(&key).map_err(|error| error.to_string())?)
                })
            }),
            ..self
        }
    }

    /// These calls, following the relationship `name` through `accessor`.
    #[must_use]
    pub fn follow<A: Reached>(
        mut self,
        name: &'static str,
        accessor: impl Fn(&Node<T>) -> Result<A, Unloaded> + 'static,
    ) -> Self {
        let follow = move |node: &Node<T>, writers: &Rc<Writers>| {
            accessor(node).ok().map(|reached| reached.related(writers))
        };
        self.follows.push((name, Box::new(follow)));
        self
    }
}

impl<T> EntityCalls<T>
where
    T: ConcreteEntity<FrameworkOwned: Profile, Key: KeyFieldType + DeserializeOwned>,
{
    fn query(&self, keyed: &Keyed) -> Result<TypedQuery<T>, Unassembled> {
        let keys = keyed.keys.iter().map(key::<T>).collect::<Result<_, _>>()?;
        let query = (self.keyed)(keys);
        Ok(T::FrameworkOwned::current(query, keyed.valid_at))
    }
}

/// `value` as the type of `T`'s key.
fn key<T: Entity<Key: DeserializeOwned>>(value: &parallax::Value) -> Result<T::Key, Unassembled> {
    parallax_yaml_json::from_value(&wire::literal(value))
        .map_err(|error| format!("{value:?} is no key of {}: {error}", T::IDENTITY))
}

impl<T> Writer<T> for EntityCalls<T>
where
    T: ConcreteEntity<FrameworkOwned: Profile, Key: KeyFieldType + DeserializeOwned>,
{
    fn writes(&self, entity: &str) -> bool {
        T::IDENTITY.to_string() == entity
    }

    fn draft(&self, assigned: &Row) -> Result<T::Draft, Unassembled> {
        let mut draft = T::Draft::default();
        (self.assign)(&mut draft, assigned)?;
        Ok(draft)
    }

    fn members(&self, _: EntityMetadata<'_>, row: &T) -> Result<JsonValue, Unassembled> {
        let read = self.members.as_ref();
        read.ok_or_else(|| format!("the typed calls read no member of {}", T::IDENTITY))?(row)
    }

    fn related(
        &self,
        node: &Node<T>,
        relationship: &str,
        writers: &Rc<Writers>,
    ) -> Result<Option<Related>, Unassembled> {
        let mut follows = self
            .follows
            .iter()
            .filter(|(name, _)| *name == relationship);
        match (follows.next(), follows.next()) {
            (Some((_, follow)), None) => Ok(follow(node, writers)),
            (first, _) => Err(format!(
                "the typed calls follow {}.{relationship} {} rather than once",
                T::IDENTITY,
                if first.is_some() { "twice" } else { "nowhere" }
            )),
        }
    }

    fn asked(&self, keyed: &Keyed, model: &PreparedModel) -> Result<Asked, Failure> {
        model.asked(Form::Typed, || self.query(keyed))
    }

    fn built<'m>(
        &self,
        entity: EntityMetadata<'m>,
        row: &Row,
    ) -> Result<Option<Members<'m>>, Unassembled> {
        let AuthoredPayload::Typed(stated) = (self.construct)(row)?.payload(entity) else {
            unreachable!("a struct states its members as managed values")
        };
        let members = stated.into_iter().map(|(field, value)| {
            let name = entity.field_at(field).name();
            match value {
                Ok(FieldValue::Scalar(value)) => Ok((name, value)),
                Ok(_) => Err(format!(
                    "the runner reads no {name} of a struct it is not a scalar of"
                )),
                Err(refused) => Err(format!(
                    "{name} holds a value Parallax cannot store: {refused}"
                )),
            }
        });
        members.collect::<Result<_, _>>().map(Some)
    }

    fn current<'a>(
        &'a self,
        tx: &'a TxnContext,
        keyed: &'a Keyed,
        writers: &'a Rc<Writers>,
    ) -> Pending<'a, Vec<Rc<dyn Object>>> {
        Box::pin(async move {
            let found = tx.find(self.query(keyed)?).await?;
            Ok(found.iter().map(|node| held(node, writers)).collect())
        })
    }

    fn allocate<'a>(&self, tx: &'a TxnContext) -> Result<Pending<'a, JsonValue>, Unassembled> {
        let allocate = self.allocate.ok_or_else(|| {
            let entity = T::IDENTITY;
            format!("the typed calls allocate no key of {entity} ahead of its insertion")
        })?;
        Ok(allocate(tx))
    }

    fn insert<'a>(
        &self,
        tx: &'a TxnContext,
        write: &Write,
    ) -> Result<Pending<'a, Inserted<T>>, Unassembled> {
        let row = (self.construct)(&write.row)?;
        let insert = T::FrameworkOwned::insert(tx, row, window(write))?;
        Ok(Box::pin(async move { Ok(insert.await?) }))
    }

    fn target<'a>(
        &self,
        tx: &'a TxnContext,
        write: &Write,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let verb = match write.mutation {
            Mutation::Insert => return Err("an insertion states no revision".to_owned()),
            Mutation::Amend => Verb::Amend(self.draft(&write.assigned())?),
            Mutation::Replace => Verb::Replace((self.construct)(&write.row)?),
            Mutation::Delete => Verb::Delete,
            Mutation::Terminate => Verb::Terminate,
        };
        let (Some(stated), Some(condition)) = (write.key_value(), write.condition) else {
            return Err("a target write states no key or no revision".to_owned());
        };
        T::FrameworkOwned::target(tx, key::<T>(stated)?, condition, verb, window(write))
    }

    fn amend<'a>(
        &self,
        tx: &'a TxnContext,
        edit: Edit<T>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let amend = T::FrameworkOwned::amend(tx.amend(edit), until)?;
        Ok(Box::pin(async move { Ok(amend.await?) }))
    }

    fn replace<'a>(
        &self,
        tx: &'a TxnContext,
        edit: Edit<T>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let replace = tx.replace(Replacement::from(edit));
        let replace = T::FrameworkOwned::replace(replace, until)?;
        Ok(Box::pin(async move { Ok(replace.await?) }))
    }

    fn delete<'a>(
        &self,
        tx: &'a TxnContext,
        source: &Source<T>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        T::FrameworkOwned::delete(tx, source)
    }

    fn terminate<'a>(
        &self,
        tx: &'a TxnContext,
        source: &Source<T>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        T::FrameworkOwned::terminate(tx, source, until)
    }
}

fn window(write: &Write) -> Window {
    Window {
        valid_from: write.valid_from,
        until: write.until,
    }
}
