//! Temporal reads: the intervals a milestone holds, the bound that may leave
//! one open, the Pin a read stood at, and the rules that complete a query's
//! Temporal Selections against its entity's As-Of Axes.

use std::fmt;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityId, EntityMetadata, FieldPosition, TemporalDimension, Temporality};
use crate::object_key::ModelObjectKey;
use crate::object_query::{TemporalSelection, TemporalSelections};
use crate::value::{NeutralType, Timestamp};
use crate::wire::ScalarInput;

/// An interval's endpoint: an instant, or the open end of a milestone that
/// is still current, which no value space holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TemporalBound {
    At(Timestamp),
    Infinity,
}

impl TemporalBound {
    /// The instant the bound names; none for the open end.
    #[must_use]
    pub const fn instant(self) -> Option<Timestamp> {
        match self {
            Self::At(instant) => Some(instant),
            Self::Infinity => None,
        }
    }

    /// Whether the bound is the open end.
    #[must_use]
    pub const fn is_infinity(self) -> bool {
        matches!(self, Self::Infinity)
    }
}

/// The instant's canonical spelling, or `infinity` for the open end.
impl fmt::Display for TemporalBound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At(instant) => instant.fmt(formatter),
            Self::Infinity => formatter.write_str("infinity"),
        }
    }
}

/// The instant as its canonical Wire string, or core's `infinity` literal.
#[cfg(feature = "serde")]
impl serde::Serialize for TemporalBound {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::At(instant) => instant.serialize(serializer),
            Self::Infinity => serializer.serialize_str("infinity"),
        }
    }
}

/// One dimension's half-open interval of a milestone, from its start up to
/// and excluding its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemporalInterval {
    start: Timestamp,
    end: TemporalBound,
}

impl TemporalInterval {
    pub(crate) const fn new(start: Timestamp, end: TemporalBound) -> Self {
        Self { start, end }
    }

    #[must_use]
    pub const fn start(&self) -> Timestamp {
        self.start
    }

    #[must_use]
    pub const fn end(&self) -> TemporalBound {
        self.end
    }

    /// `[start, end)`; none where it holds no instant.
    pub(crate) fn nonempty(start: Timestamp, end: TemporalBound) -> Option<Self> {
        (TemporalBound::At(start) < end).then_some(Self { start, end })
    }

    /// The instants both intervals hold; none where they share none.
    pub(crate) fn intersection(self, other: Self) -> Option<Self> {
        Self::nonempty(self.start.max(other.start), self.end.min(other.end))
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.intersection(other).is_some()
    }

    pub(crate) fn contains(self, instant: Timestamp) -> bool {
        self.start <= instant && TemporalBound::At(instant) < self.end
    }

    /// Whether `next` starts where this interval ends.
    pub(crate) fn meets(self, next: Self) -> bool {
        self.end == TemporalBound::At(next.start)
    }
}

/// Whether `parts` together hold every instant of `window`.
pub(crate) fn covers(
    parts: impl IntoIterator<Item = TemporalInterval>,
    window: TemporalInterval,
) -> bool {
    uncovered(parts, window).is_empty()
}

/// The stretches of `window` that none of `parts` holds, in order: disjoint
/// and never adjacent.
pub(crate) fn uncovered(
    parts: impl IntoIterator<Item = TemporalInterval>,
    window: TemporalInterval,
) -> Vec<TemporalInterval> {
    let mut parts: Vec<TemporalInterval> = parts.into_iter().collect();
    parts.sort_by_key(|part| part.start);
    let (mut missing, reached) = parts.into_iter().fold(
        (Vec::new(), TemporalBound::At(window.start)),
        |(mut missing, reached): (Vec<TemporalInterval>, TemporalBound), part| {
            missing.extend(reached.instant().and_then(|from| {
                TemporalInterval::nonempty(from, TemporalBound::At(part.start).min(window.end))
            }));
            (missing, reached.max(part.end))
        },
    );
    missing.extend(
        reached
            .instant()
            .and_then(|from| TemporalInterval::nonempty(from, window.end)),
    );
    missing
}

/// Which coverage read an acquisition span's writes share: of the concrete
/// `entity`, under the shared row lock where `locked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoverageReadKey {
    pub(crate) entity: EntityId,
    pub(crate) locked: bool,
}

/// One object's uncovered parts a coverage read names: its current
/// milestones overlapping any of `windows`, ordered, disjoint and never
/// adjacent, or where none, its one current milestone, the single part of
/// an object with no Valid Time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CoverageTerm {
    pub(crate) key: ModelObjectKey,
    pub(crate) windows: Option<Vec<TemporalInterval>>,
}

/// A stored milestone's intervals: Transaction Time always, and Valid Time
/// where its entity declares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemporalIntervals {
    tx: TemporalInterval,
    valid: Option<TemporalInterval>,
}

impl TemporalIntervals {
    pub(crate) const fn new(tx: TemporalInterval, valid: Option<TemporalInterval>) -> Self {
        Self { tx, valid }
    }

    #[must_use]
    pub const fn tx_interval(&self) -> TemporalInterval {
        self.tx
    }

    /// The Valid-Time interval; none on an entity of Transaction Time alone.
    #[must_use]
    pub const fn valid_interval(&self) -> Option<TemporalInterval> {
        self.valid
    }

    /// The interval on `dimension`.
    pub(crate) fn interval(&self, dimension: TemporalDimension) -> Option<TemporalInterval> {
        match dimension {
            TemporalDimension::ValidTime => self.valid,
            TemporalDimension::TransactionTime => Some(self.tx),
        }
    }

    /// Core's Edge: the milestone's start on every declared dimension,
    /// which selects it alone.
    pub(crate) fn edge(&self) -> TemporalEdge {
        TemporalEdge {
            tx: self.tx.start,
            valid: self.valid.map(|valid| valid.start),
        }
    }
}

/// A milestone's start on every declared dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TemporalEdge {
    tx: Timestamp,
    valid: Option<Timestamp>,
}

impl TemporalEdge {
    pub(crate) fn tx_start(self) -> Timestamp {
        self.tx
    }
}

/// One As-Of Axis of an entity, with the fields holding its endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AxisFields {
    pub(crate) dimension: TemporalDimension,
    pub(crate) start: FieldPosition,
    pub(crate) end: FieldPosition,
}

/// Each As-Of Axis `entity` has, its family root's, in canonical order.
pub(crate) fn axis_fields(entity: EntityMetadata<'_>) -> impl Iterator<Item = AxisFields> + '_ {
    entity.as_of_axes().filter_map(move |axis| {
        Some(AxisFields {
            dimension: axis.dimension(),
            start: entity.field_named(axis.start().name())?,
            end: entity.field_named(axis.end().name())?,
        })
    })
}

/// Whether `field` of `entity` is an endpoint of one of its As-Of Axes.
pub(crate) fn is_endpoint(entity: EntityMetadata<'_>, field: FieldPosition) -> bool {
    axis_fields(entity).any(|axis| axis.start == field || axis.end == field)
}

/// The intervals of a milestone of `entity`, each As-Of Axis's as
/// `interval` reads it: none for an entity with no As-Of Axis.
///
/// # Errors
///
/// The first error `interval` answers.
pub(crate) fn intervals<E>(
    entity: EntityMetadata<'_>,
    interval: impl FnMut(AxisFields) -> Result<TemporalInterval, E>,
) -> Result<Option<TemporalIntervals>, E> {
    Ok(per_dimension(entity, interval)?.map(|(tx, valid)| TemporalIntervals::new(tx, valid)))
}

/// The edge of a milestone of `entity`, each As-Of Axis's start as `start`
/// reads it, apart from the ends: none for an entity with no As-Of Axis.
///
/// # Errors
///
/// The first error `start` answers.
pub(crate) fn edge<E>(
    entity: EntityMetadata<'_>,
    mut start: impl FnMut(FieldPosition) -> Result<Timestamp, E>,
) -> Result<Option<TemporalEdge>, E> {
    Ok(per_dimension(entity, |axis| start(axis.start))?
        .map(|(tx, valid)| TemporalEdge { tx, valid }))
}

/// What `read` reads of each As-Of Axis of `entity`, on Transaction Time
/// and on Valid Time where the entity declares it: none for an entity with
/// no As-Of Axis.
fn per_dimension<T: Copy, E>(
    entity: EntityMetadata<'_>,
    mut read: impl FnMut(AxisFields) -> Result<T, E>,
) -> Result<Option<(T, Option<T>)>, E> {
    let read = axis_fields(entity)
        .map(|axis| Ok((axis.dimension, read(axis)?)))
        .collect::<Result<Vec<_>, E>>()?;
    let on = |dimension| {
        read.iter()
            .find(|(read, _)| *read == dimension)
            .map(|(_, value)| *value)
    };
    Ok(on(TemporalDimension::TransactionTime).map(|tx| (tx, on(TemporalDimension::ValidTime))))
}

/// Where a read stood on one dimension: its current milestone, or a finite
/// instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemporalCoordinate {
    Latest,
    At(Timestamp),
}

/// Where a read stood on each dimension its entity declares: core's Pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemporalPin {
    tx: TemporalCoordinate,
    valid: Option<TemporalCoordinate>,
}

impl TemporalPin {
    #[must_use]
    pub const fn tx_time(&self) -> TemporalCoordinate {
        self.tx
    }

    /// Where the read stood in Valid Time; none for an entity of
    /// Transaction Time alone.
    #[must_use]
    pub const fn valid_time(&self) -> Option<TemporalCoordinate> {
        self.valid
    }

    /// A milestone pin: where a milestone-set read's root stood, its own
    /// start on every dimension it declares.
    pub(crate) fn milestone(edge: TemporalEdge) -> Self {
        Self {
            tx: TemporalCoordinate::At(edge.tx),
            valid: edge.valid.map(TemporalCoordinate::At),
        }
    }

    /// The Pin of a read that `selections` pin on every dimension; none
    /// where they scan one, or select none.
    pub(crate) fn pinned(selections: &TemporalSelections<Timestamp>) -> Option<Self> {
        let coordinate = |selection: &TemporalSelection<Timestamp>| match selection {
            TemporalSelection::Latest => Some(TemporalCoordinate::Latest),
            scan_or_as_of => scan_or_as_of.as_of().copied().map(TemporalCoordinate::At),
        };
        let valid = selections.valid.as_ref().map(coordinate);
        Some(Self {
            tx: selections.tx.as_ref().and_then(coordinate)?,
            valid: valid.map_or(Some(None), |valid| valid.map(Some))?,
        })
    }

    /// The selections a read of `entity` takes where this pin stood: the
    /// pin's coordinate on each dimension the entity declares, and Latest
    /// on one the pin does not hold. A read of an entity with no As-Of Axis
    /// still names Transaction Time, which its completion refuses.
    #[must_use]
    pub fn selections(&self, entity: EntityMetadata<'_>) -> TemporalSelections<Timestamp> {
        let selection = |coordinate: TemporalCoordinate| match coordinate {
            TemporalCoordinate::Latest => TemporalSelection::Latest,
            TemporalCoordinate::At(instant) => TemporalSelection::AsOf(instant),
        };
        let stood = TemporalSelections {
            valid: self.valid.map(selection),
            tx: Some(selection(self.tx)),
        };
        let reached = stood.reached(entity);
        TemporalSelections {
            tx: reached.tx.or(stood.tx),
            ..reached
        }
    }
}

/// Where a read of one tree position's objects stood: at the one Pin its
/// selections hold, or for a milestone-set read, each object at its own
/// milestone pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TemporalStance {
    Pinned(TemporalPin),
    Milestones,
}

impl TemporalStance {
    /// Where a read selecting `selections` stands: none for a read that
    /// selects no dimension.
    pub(crate) fn of(selections: &TemporalSelections<Timestamp>) -> Option<Self> {
        TemporalPin::pinned(selections)
            .map(Self::Pinned)
            .or_else(|| selections.scans().then_some(Self::Milestones))
    }

    /// Where the read stood for an object whose milestone holds
    /// `intervals`: none for a milestone-set read of an object it published
    /// no intervals for.
    pub(crate) fn pin(self, intervals: Option<&TemporalIntervals>) -> Option<TemporalPin> {
        match self {
            Self::Pinned(pin) => Some(pin),
            Self::Milestones => intervals.map(|intervals| TemporalPin::milestone(intervals.edge())),
        }
    }
}

impl<At> TemporalSelections<At> {
    /// The selections a fluent read of `entity` takes: each dimension's as
    /// its author named it, else as the pin it was applied at selects it,
    /// and Latest on Transaction Time where neither names it on a temporal
    /// entity. A canonical document names every dimension itself.
    #[must_use]
    pub fn fluent(self, entity: EntityMetadata<'_>, pinned: Option<Self>) -> Self {
        let pinned = pinned.unwrap_or_default();
        let temporal = entity.temporality() != Temporality::Nontemporal;
        Self {
            valid: self.valid.or(pinned.valid),
            tx: self
                .tx
                .or(pinned.tx)
                .or_else(|| temporal.then_some(TemporalSelection::Latest)),
        }
    }

    /// The selections a read standing at these reaches `entity` at, through
    /// a relationship or an include: on each dimension the entity declares,
    /// as of the instant these hold there, else Latest, so a dimension one
    /// entity on the way lacks still reaches the next; none for an entity
    /// with no As-Of Axis.
    pub(crate) fn reached(&self, entity: EntityMetadata<'_>) -> Self
    where
        At: Copy,
    {
        let declared = entity.temporality().dimensions();
        let on = |dimension| {
            declared.contains(&dimension).then(|| {
                let instant = self.get(dimension).and_then(TemporalSelection::as_of);
                instant.map_or(TemporalSelection::Latest, |&instant| {
                    TemporalSelection::AsOf(instant)
                })
            })
        };
        Self {
            valid: on(TemporalDimension::ValidTime),
            tx: on(TemporalDimension::TransactionTime),
        }
    }
}

/// The selections `authored` names for a read of `entity`, each instant
/// decoded once as a Timestamp: one for every As-Of Axis the entity
/// declares and no other.
///
/// # Errors
///
/// A [`ErrorKind::Usage`] error `temporal-read-dimension-selection-cardinality`
/// where the selections name a dimension the entity does not declare or
/// omit one it does, the codec's refusal of an instant that is no
/// Timestamp, and a `query-clause-invalid` one of a range whose start is
/// not before its end.
pub(crate) fn complete(
    entity: EntityMetadata<'_>,
    authored: TemporalSelections<ScalarInput>,
) -> Result<TemporalSelections<Timestamp>, Error> {
    let declared = entity.temporality().dimensions();
    if !authored.dimensions().eq(declared.iter().copied()) {
        let named: Vec<String> = authored.dimensions().map(spelled).collect();
        let declared: Vec<String> = declared.iter().copied().map(spelled).collect();
        return Err(Error::new(
            ErrorKind::Usage,
            "temporal-read-dimension-selection-cardinality",
            format!(
                "a read of {} selects in {named:?}, and names exactly one selection for each \
                 dimension it declares, {declared:?}",
                entity.identity()
            ),
        ));
    }
    let decoded = |dimension: TemporalDimension| {
        move |selection: TemporalSelection<ScalarInput>| {
            let decoded = selection.try_map(|operand| instant(entity, dimension, operand))?;
            match decoded.range().filter(|(start, end)| start >= end) {
                Some((start, end)) => Err(Error::new(
                    ErrorKind::Usage,
                    "query-clause-invalid",
                    format!(
                        "the {} range of a read of {} scans [{start}, {end}), so its start is \
                         before its end",
                        spelled(dimension),
                        entity.identity()
                    ),
                )),
                None => Ok(decoded),
            }
        }
    };
    Ok(TemporalSelections {
        valid: authored
            .valid
            .map(decoded(TemporalDimension::ValidTime))
            .transpose()?,
        tx: authored
            .tx
            .map(decoded(TemporalDimension::TransactionTime))
            .transpose()?,
    })
}

/// The Timestamp `operand` gives a selection on `dimension` of `entity`: a
/// document's literal through the Neutral Wire Codec, or a managed value
/// as it is.
fn instant(
    entity: EntityMetadata<'_>,
    dimension: TemporalDimension,
    operand: ScalarInput,
) -> Result<Timestamp, Error> {
    let refusal = |code: &'static str, why: &dyn fmt::Display| {
        Error::new(
            ErrorKind::Usage,
            code,
            format!(
                "the {} selection of a read of {} holds {why}",
                spelled(dimension),
                entity.identity()
            ),
        )
    };
    let value = match operand {
        ScalarInput::Value(value) => value,
        ScalarInput::Literal(literal) => {
            let spelled = format!("{literal:?}");
            ScalarInput::Literal(literal)
                .admitted_as(NeutralType::Timestamp)
                .map_err(|refused| refusal(refused.code(), &format_args!("{spelled}: {refused}")))?
        }
    };
    value
        .timestamp()
        .ok_or_else(|| refusal("operand-invalid", &"a value that is no Timestamp"))
}

/// A dimension as a query document names it.
fn spelled(dimension: TemporalDimension) -> String {
    match dimension {
        TemporalDimension::ValidTime => "valid-time",
        TemporalDimension::TransactionTime => "transaction-time",
    }
    .to_owned()
}

#[cfg(test)]
mod tests;
