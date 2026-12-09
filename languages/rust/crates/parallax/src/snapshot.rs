//! What a read publishes: one snapshot container for both representations,
//! and the handle into it.

use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{
    DomainModel, Edition, EntityId, EntityMetadata, EntityRow, Error, Fetched, Origin, Payload,
    RootId, Value, Version,
};

use crate::database::Root;
use crate::entity::Entity;
use crate::framework_owned::{FrameworkOwned, Versioned};
use crate::read::{MemberReader, MemberWriter};
use crate::write::{Edit, WireDraft};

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

    /// What an edit of a node assigns: a struct's generated draft, or a
    /// [`WireDraft`].
    type Draft: Default + Send + Sync + 'static;

    /// What a snapshot holds for one row: the row, and for a struct the
    /// framework-owned values beside it.
    #[doc(hidden)]
    type Stored: Send + Sync + 'static;

    #[doc(hidden)]
    fn decode(fetched: &Fetched, index: usize) -> Result<Self::Stored, Error>;

    #[doc(hidden)]
    fn row(stored: &Self::Stored) -> &Self::Row;

    #[doc(hidden)]
    fn wire<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow>;

    /// A row holding at least what a write through `stored` carries: its key
    /// members and its framework-owned ones.
    #[doc(hidden)]
    fn source<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow>;

    #[doc(hidden)]
    fn assignments(draft: Self::Draft, entity: EntityMetadata<'_>) -> Result<Payload, Error>;
}

impl<T: Entity> Representation for T {
    type Row = T;
    type Draft = T::Draft;
    type Stored = (T, T::FrameworkOwned);

    fn decode(fetched: &Fetched, index: usize) -> Result<Self::Stored, Error> {
        let mut reader = MemberReader::new(fetched.members(index));
        let fields = T::decode(&mut reader)?;
        Ok((fields, T::FrameworkOwned::read(&mut reader)?))
    }

    fn row((fields, _): &Self::Stored) -> &T {
        fields
    }

    fn wire<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Owned(written(stored, MemberWriter::all(entity)))
    }

    fn source<'r>(stored: &'r Self::Stored, entity: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Owned(written(stored, MemberWriter::source(entity)))
    }

    fn assignments(draft: T::Draft, entity: EntityMetadata<'_>) -> Result<Payload, Error> {
        let mut writer = MemberWriter::all(entity);
        T::encode_draft(&draft, &mut writer);
        writer.stated(entity).map(Payload::Positioned)
    }
}

/// The row `writer` keeps of a struct's fields and the framework-owned
/// values beside it.
fn written<T: Entity>(
    (fields, framework_owned): &(T, T::FrameworkOwned),
    mut writer: MemberWriter,
) -> EntityRow {
    fields.encode(&mut writer);
    framework_owned.write(&mut writer);
    writer.row()
}

impl Representation for Wire {
    type Row = EntityRow;
    type Draft = WireDraft;
    type Stored = EntityRow;

    fn decode(fetched: &Fetched, index: usize) -> Result<EntityRow, Error> {
        fetched.entity_row(index)
    }

    fn row(stored: &EntityRow) -> &EntityRow {
        stored
    }

    fn wire<'r>(row: &'r EntityRow, _: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Borrowed(row)
    }

    fn source<'r>(row: &'r EntityRow, _: EntityMetadata<'_>) -> Cow<'r, EntityRow> {
        Cow::Borrowed(row)
    }

    fn assignments(draft: WireDraft, _: EntityMetadata<'_>) -> Result<Payload, Error> {
        Ok(Payload::Named(draft.into_members()))
    }
}

struct Published<R: Representation> {
    rows: Vec<R::Stored>,
    model: DomainModel,
    entity: EntityId,
    root: RootId,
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
            root: root.id(),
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
    /// A node of its own, holding the one row `origin` published.
    pub(crate) fn alone(root: &Root, entity: EntityId, row: R::Stored, origin: Origin) -> Self {
        Self {
            snapshot: Arc::new(Published {
                rows: vec![row],
                model: root.model().clone(),
                entity,
                root: root.id(),
                origin,
                edition: root.edition(),
            }),
            index: 0,
        }
    }

    /// The entity the row is of, in the model of the root that published
    /// it.
    pub(crate) fn entity(&self) -> EntityMetadata<'_> {
        self.snapshot.model.entity_by_id(self.snapshot.entity)
    }

    pub(crate) fn root(&self) -> RootId {
        self.snapshot.root
    }

    pub(crate) fn origin(&self) -> Origin {
        self.snapshot.origin
    }

    fn stored(&self) -> &R::Stored {
        &self.snapshot.rows[self.index]
    }

    /// A row holding what a write through the node carries.
    pub(crate) fn source(&self) -> Cow<'_, EntityRow> {
        R::source(self.stored(), self.entity())
    }

    /// An edit of the row: what `assign` assigns to a draft, which amending
    /// writes. The row itself is never changed.
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edit<R> {
        Edit::new(self.clone(), assign)
    }

    /// The row's canonical Wire value.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        let entity = self.entity();
        let row = R::wire(self.stored(), entity);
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
        R::row(self.stored())
    }
}

impl<T: Entity> Node<T> {
    /// The version the read observed, of an entity whose header declares an
    /// explicit version.
    #[must_use]
    pub fn version(&self) -> Version
    where
        T::FrameworkOwned: Versioned,
    {
        self.stored().1.version()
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
            Value::Numeric(value) => object.serialize_entry(name, &value.to_string()),
            Value::Bytes(value) => object.serialize_entry(name, &hex(value)),
            Value::Date(value) => object.serialize_entry(name, &value.to_string()),
            Value::Time(value) => object.serialize_entry(name, &value.to_string()),
            Value::Timestamp(value) => object.serialize_entry(name, &value.to_string()),
            Value::Uuid(value) => object.serialize_entry(name, &value.to_string()),
        })?;
        object.end()
    }
}

/// Bytes as m-wire spells them: two lowercase hexadecimal digits each.
#[cfg(feature = "serde")]
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}
