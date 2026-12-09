//! What a read publishes: one snapshot container for both representations,
//! and the handle into it.

use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{DomainModel, Edition, EntityId, EntityRow, Error, Fetched, Origin, Value};

use crate::database::Root;
use crate::entity::Entity;
use crate::read::{MemberReader, MemberWriter};

/// The Wire representation, whose nodes are rows in member order.
#[derive(Debug, Clone, Copy)]
pub enum Wire {}

mod sealed {
    pub trait Sealed {}
}

impl<T: crate::Entity> sealed::Sealed for T {}
impl sealed::Sealed for super::Wire {}

/// A representation a read publishes: an entity's structs, or [`Wire`] rows.
pub trait Representation: sealed::Sealed + Send + Sync + 'static {
    /// What a node of the representation dereferences to.
    type Row: Send + Sync + 'static;

    #[doc(hidden)]
    fn decode(fetched: &Fetched, index: usize) -> Result<Self::Row, Error>;

    #[doc(hidden)]
    fn wire(row: &Self::Row) -> Cow<'_, EntityRow>;
}

impl<T: Entity> Representation for T {
    type Row = T;

    fn decode(fetched: &Fetched, index: usize) -> Result<T, Error> {
        T::decode(&mut MemberReader::new(fetched.members(index)))
    }

    fn wire(row: &T) -> Cow<'_, EntityRow> {
        let mut writer = MemberWriter::default();
        row.encode(&mut writer);
        Cow::Owned(writer.row())
    }
}

impl Representation for Wire {
    type Row = EntityRow;

    fn decode(fetched: &Fetched, index: usize) -> Result<EntityRow, Error> {
        fetched.entity_row(index)
    }

    fn wire(row: &EntityRow) -> Cow<'_, EntityRow> {
        Cow::Borrowed(row)
    }
}

struct Published<R: Representation> {
    rows: Vec<R::Row>,
    model: DomainModel,
    entity: EntityId,
    origin: Origin,
    edition: Edition,
}

/// Every row one read selected: a frozen value, which carries the edition it
/// was read under even when empty.
pub struct Snapshot<R: Representation>(Arc<Published<R>>);

impl<R: Representation> Snapshot<R> {
    pub(crate) fn publish(root: &Root, fetched: &Fetched, origin: Origin) -> Result<Self, Error> {
        let rows = (0..fetched.rows())
            .map(|index| R::decode(fetched, index))
            .collect::<Result<_, _>>()?;
        Ok(Self(Arc::new(Published {
            rows,
            model: root.model().clone(),
            entity: fetched.entity(),
            origin,
            edition: root.edition(),
        })))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.rows.is_empty()
    }

    /// The edition of the model the read was served under.
    #[must_use]
    pub fn edition(&self) -> Edition {
        self.0.edition
    }

    #[must_use]
    pub fn first(&self) -> Option<Node<R>> {
        self.iter().next()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Node<R>> + '_ {
        (0..self.len()).map(|index| Node {
            snapshot: Arc::clone(&self.0),
            index,
        })
    }
}

impl<R: Representation> Clone for Snapshot<R> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<R: Representation> fmt::Debug for Snapshot<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Snapshot")
            .field(
                "entity",
                self.0.model.entity_by_id(self.0.entity).identity(),
            )
            .field("len", &self.len())
            .field("origin", &self.0.origin)
            .field("edition", &self.0.edition)
            .finish()
    }
}

impl<'s, R: Representation> IntoIterator for &'s Snapshot<R> {
    type Item = Node<R>;
    type IntoIter = Box<dyn ExactSizeIterator<Item = Node<R>> + 's>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

/// A handle to one row of a snapshot, which dereferences to the row: the
/// application's struct, or a Wire row.
pub struct Node<R: Representation> {
    snapshot: Arc<Published<R>>,
    index: usize,
}

impl<R: Representation> Node<R> {
    /// The row's canonical Wire value.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        let entity = self.snapshot.model.entity_by_id(self.snapshot.entity);
        let row = R::wire(&self.snapshot.rows[self.index]);
        WireObject(
            entity
                .attributes()
                .zip(row.values())
                .map(|(attribute, value)| {
                    (
                        attribute.name().to_owned(),
                        value.cloned().unwrap_or(Value::Null),
                    )
                })
                .collect(),
        )
    }
}

impl<R: Representation> Deref for Node<R> {
    type Target = R::Row;

    fn deref(&self) -> &R::Row {
        &self.snapshot.rows[self.index]
    }
}

impl<R: Representation> Clone for Node<R> {
    fn clone(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            index: self.index,
        }
    }
}

/// Prints the entity and the row's Wire values, so a node prints whether or
/// not the application's struct does.
impl<R: Representation> fmt::Debug for Node<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entity = self.snapshot.model.entity_by_id(self.snapshot.entity);
        let wire = self.to_wire();
        wire.iter()
            .fold(
                &mut formatter.debug_struct(&entity.identity().to_string()),
                |node, (name, value)| node.field(name, value),
            )
            .finish_non_exhaustive()
    }
}

/// An entity's canonical Wire value: each member's name and value, in member
/// order.
#[derive(Debug, Clone, PartialEq)]
pub struct WireObject(Vec<(String, Value)>);

impl WireObject {
    /// The value of the member named `member`.
    #[must_use]
    pub fn get(&self, member: &str) -> Option<&Value> {
        self.0
            .iter()
            .find_map(|(name, value)| (name == member).then_some(value))
    }

    /// Each member's name and value, in member order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let mut object = serializer.serialize_map(Some(self.0.len()))?;
        self.0.iter().try_for_each(|(name, value)| match value {
            Value::Null => object.serialize_entry(name, &()),
            Value::Boolean(value) => object.serialize_entry(name, value),
            Value::Int32(value) => object.serialize_entry(name, value),
            Value::Int64(value) => object.serialize_entry(name, value),
            Value::Float32(value) => object.serialize_entry(name, value),
            Value::Float64(value) => object.serialize_entry(name, value),
            Value::String(value) => object.serialize_entry(name, value),
        })?;
        object.end()
    }
}
