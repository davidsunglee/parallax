use std::borrow::Cow;
use std::marker::PhantomData;

use parallax_core::{
    Cardinality, Comparison, ConversionError, EntityDeclaration, EntityIdentity, EntityReference,
    Error, Inheritance, InheritanceStrategy, NullPlacement, Operand, Path, RelationshipDeclaration,
    SortDirection, StorageLayout, StringMatch,
};

use crate::field_type::{CarriedScalar, Comparable, Nullable, Textual};
use crate::framework_owned::FrameworkOwned;
use crate::read::{MemberReader, MemberWriter, Predicate, TypedQuery};

/// A struct that `#[derive(Entity)]` declares as an entity.
///
/// Only the derive implements it. A snapshot of an entity's structs is
/// shared between tasks, so an entity is `Send + Sync`.
pub trait Entity: Sized + Send + Sync + 'static {
    /// The struct's field tokens, one per member.
    type Fields;

    const FIELDS: Self::Fields;

    const IDENTITY: EntityIdentity;

    /// The struct's editable fields, which an edit assigns.
    type Draft: Default + Send + Sync + 'static;

    /// The members the framework owns, whose values a snapshot stores
    /// beside the struct.
    #[doc(hidden)]
    type FrameworkOwned: FrameworkOwned;

    #[doc(hidden)]
    fn declaration() -> EntityDeclaration;

    /// The struct whose fields the reader holds, in declaration order.
    #[doc(hidden)]
    fn decode(reader: &mut MemberReader<'_>) -> Result<Self, Error>;

    /// Writes each field, in declaration order.
    #[doc(hidden)]
    fn encode(&self, writer: &mut MemberWriter<'_>);

    /// Writes each field the draft assigns, in declaration order.
    #[doc(hidden)]
    fn encode_draft(draft: &Self::Draft, writer: &mut MemberWriter<'_>);

    /// Every row of the entity.
    #[must_use]
    fn all() -> TypedQuery<Self> {
        TypedQuery::new(Predicate::always())
    }

    /// The rows the predicate `select` builds from the field tokens selects.
    #[must_use]
    fn filter(select: impl FnOnce(&Self::Fields) -> Predicate<Self>) -> TypedQuery<Self> {
        TypedQuery::new(select(&Self::FIELDS))
    }
}

/// The token of one member of the entity `E`, whose field has the type `T`.
pub struct Field<E, T> {
    name: &'static str,
    member: PhantomData<fn() -> (E, T)>,
}

impl<E, T> Field<E, T> {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            member: PhantomData,
        }
    }

    /// The member's canonical name.
    #[doc(hidden)]
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The rows whose member equals `value`, which is never null.
    #[must_use]
    pub fn eq(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::Eq, value)
    }

    /// The rows whose member holds a value other than `value`; a null
    /// member is neither.
    #[must_use]
    pub fn ne(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::NotEq, value)
    }

    /// The rows whose member is less than `value`.
    #[must_use]
    pub fn lt(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::LessThan, value)
    }

    /// The rows whose member is at most `value`.
    #[must_use]
    pub fn le(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::LessThanEquals, value)
    }

    /// The rows whose member is greater than `value`.
    #[must_use]
    pub fn gt(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::GreaterThan, value)
    }

    /// The rows whose member is at least `value`.
    #[must_use]
    pub fn ge(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.compared(Comparison::GreaterThanEquals, value)
    }

    /// The rows whose member lies from `low` to `high`, both included. A
    /// `low` above `high` is refused when the read is awaited.
    #[must_use]
    pub fn between(&self, low: impl Into<T::Operand>, high: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        let bounds = low
            .into()
            .managed()
            .and_then(|low| high.into().managed().map(|high| (low, high)));
        Predicate::operation(
            self.name,
            bounds.map(|(low, high)| parallax_core::Predicate::Between {
                subject: Path::member(self.name),
                lower: Operand::Managed(low),
                upper: Operand::Managed(high),
            }),
        )
    }

    /// The rows whose member equals one of `values`, which is not empty.
    #[must_use]
    pub fn is_in<V: Into<T::Operand>>(&self, values: impl IntoIterator<Item = V>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.membership(values, false)
    }

    /// The rows whose member holds none of `values`, which is not empty; a
    /// null member is neither.
    #[must_use]
    pub fn not_in<V: Into<T::Operand>>(&self, values: impl IntoIterator<Item = V>) -> Predicate<E>
    where
        T: Comparable,
    {
        self.membership(values, true)
    }

    /// The rows whose optional member is null.
    #[must_use]
    pub fn is_null(&self) -> Predicate<E>
    where
        T: Nullable,
    {
        self.null_check(true)
    }

    /// The rows whose optional member holds a value.
    #[must_use]
    pub fn is_not_null(&self) -> Predicate<E>
    where
        T: Nullable,
    {
        self.null_check(false)
    }

    /// The rows whose string member matches the SQL pattern `pattern`, in
    /// which `%` and `_` are wildcards.
    #[must_use]
    pub fn like(&self, pattern: impl Into<String>) -> Predicate<E>
    where
        T: Textual,
    {
        matching(self.name, StringMatch::Like, pattern, false)
    }

    /// The rows whose string member does not match the SQL pattern
    /// `pattern`; a null member is neither.
    #[must_use]
    pub fn not_like(&self, pattern: impl Into<String>) -> Predicate<E>
    where
        T: Textual,
    {
        matching(self.name, StringMatch::NotLike, pattern, false)
    }

    /// The rows whose string member starts with the text `prefix`.
    #[must_use]
    pub fn starts_with(&self, prefix: impl Into<String>) -> Predicate<E>
    where
        T: Textual,
    {
        matching(self.name, StringMatch::StartsWith, prefix, false)
    }

    /// The rows whose string member ends with the text `suffix`.
    #[must_use]
    pub fn ends_with(&self, suffix: impl Into<String>) -> Predicate<E>
    where
        T: Textual,
    {
        matching(self.name, StringMatch::EndsWith, suffix, false)
    }

    /// The rows whose string member contains the text `infix`.
    #[must_use]
    pub fn contains(&self, infix: impl Into<String>) -> Predicate<E>
    where
        T: Textual,
    {
        matching(self.name, StringMatch::Contains, infix, false)
    }

    /// The string operators of this member, matching without regard to
    /// case.
    #[must_use]
    pub fn ignoring_case(&self) -> IgnoringCase<E>
    where
        T: Textual,
    {
        IgnoringCase {
            name: self.name,
            entity: PhantomData,
        }
    }

    /// The Sort Key ordering by this member, smallest first.
    #[must_use]
    pub fn asc(&self) -> SortKey<E>
    where
        T: Comparable,
    {
        SortKey::new(self.name, SortDirection::Ascending)
    }

    /// The Sort Key ordering by this member, largest first.
    #[must_use]
    pub fn desc(&self) -> SortKey<E>
    where
        T: Comparable,
    {
        SortKey::new(self.name, SortDirection::Descending)
    }

    fn compared(&self, operator: Comparison, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        Predicate::operation(
            self.name,
            value
                .into()
                .managed()
                .map(|value| parallax_core::Predicate::Compare {
                    operator,
                    subject: Path::member(self.name),
                    operand: Operand::Managed(value),
                }),
        )
    }

    fn membership<V: Into<T::Operand>>(
        &self,
        values: impl IntoIterator<Item = V>,
        negated: bool,
    ) -> Predicate<E>
    where
        T: Comparable,
    {
        let operands: Result<Vec<Operand>, ConversionError> = values
            .into_iter()
            .map(|value| value.into().managed().map(Operand::Managed))
            .collect();
        Predicate::operation(
            self.name,
            operands.map(|operands| parallax_core::Predicate::Membership {
                subject: Path::member(self.name),
                operands,
                negated,
            }),
        )
    }

    fn null_check(&self, is_null: bool) -> Predicate<E> {
        Predicate::operation(
            self.name,
            Ok(parallax_core::Predicate::NullCheck {
                subject: Path::member(self.name),
                is_null,
            }),
        )
    }
}

/// The string operators of one string member of the entity `E`, matching
/// without regard to case.
pub struct IgnoringCase<E> {
    name: &'static str,
    entity: PhantomData<fn() -> E>,
}

impl<E> IgnoringCase<E> {
    /// The rows whose member matches the SQL pattern `pattern`.
    #[must_use]
    pub fn like(&self, pattern: impl Into<String>) -> Predicate<E> {
        matching(self.name, StringMatch::Like, pattern, true)
    }

    /// The rows whose member does not match the SQL pattern `pattern`.
    #[must_use]
    pub fn not_like(&self, pattern: impl Into<String>) -> Predicate<E> {
        matching(self.name, StringMatch::NotLike, pattern, true)
    }

    /// The rows whose member starts with the text `prefix`.
    #[must_use]
    pub fn starts_with(&self, prefix: impl Into<String>) -> Predicate<E> {
        matching(self.name, StringMatch::StartsWith, prefix, true)
    }

    /// The rows whose member ends with the text `suffix`.
    #[must_use]
    pub fn ends_with(&self, suffix: impl Into<String>) -> Predicate<E> {
        matching(self.name, StringMatch::EndsWith, suffix, true)
    }

    /// The rows whose member contains the text `infix`.
    #[must_use]
    pub fn contains(&self, infix: impl Into<String>) -> Predicate<E> {
        matching(self.name, StringMatch::Contains, infix, true)
    }
}

fn matching<E>(
    member: &'static str,
    operator: StringMatch,
    text: impl Into<String>,
    case_insensitive: bool,
) -> Predicate<E> {
    Predicate::operation(
        member,
        Ok(parallax_core::Predicate::Match {
            operator,
            subject: Path::member(member),
            pattern: text.into(),
            case_insensitive,
        }),
    )
}

/// One ordering term of a query over the entity `E`: a member, its
/// direction, and where it sorts a null, last unless stated.
pub struct SortKey<E> {
    key: parallax_core::SortKey,
    entity: PhantomData<fn() -> E>,
}

impl<E> SortKey<E> {
    fn new(member: &'static str, direction: SortDirection) -> Self {
        Self {
            key: parallax_core::SortKey {
                attribute: Path::member(member),
                direction,
                nulls: NullPlacement::NullsLast,
            },
            entity: PhantomData,
        }
    }

    /// The key sorting a null before every value.
    #[must_use]
    pub fn nulls_first(self) -> Self {
        self.placing(NullPlacement::NullsFirst)
    }

    /// The key sorting a null after every value, as a key does unless told
    /// otherwise.
    #[must_use]
    pub fn nulls_last(self) -> Self {
        self.placing(NullPlacement::NullsLast)
    }

    fn placing(self, nulls: NullPlacement) -> Self {
        Self {
            key: parallax_core::SortKey { nulls, ..self.key },
            ..self
        }
    }
}

mod sealed {
    pub trait Sealed<E> {}
}

/// What an `order_by` closure returns: one [`SortKey`], or a tuple of them,
/// most significant first.
pub trait IntoSortKeys<E>: sealed::Sealed<E> {
    #[doc(hidden)]
    fn into_sort_keys(self) -> Vec<parallax_core::SortKey>;
}

impl<E> sealed::Sealed<E> for SortKey<E> {}

impl<E> IntoSortKeys<E> for SortKey<E> {
    fn into_sort_keys(self) -> Vec<parallax_core::SortKey> {
        vec![self.key]
    }
}

/// Each tuple of Sort Keys, its elements in precedence order.
macro_rules! sort_key_tuples {
    ($(($($key:ident),+)),* $(,)?) => {
        $(
            impl<E> sealed::Sealed<E> for ($(sort_key_tuples!(@key $key E),)+) {}

            impl<E> IntoSortKeys<E> for ($(sort_key_tuples!(@key $key E),)+) {
                fn into_sort_keys(self) -> Vec<parallax_core::SortKey> {
                    let ($($key,)+) = self;
                    vec![$($key.key),+]
                }
            }
        )*
    };
    (@key $key:ident $entity:ident) => { SortKey<$entity> };
}

sort_key_tuples! {
    (first),
    (first, second),
    (first, second, third),
    (first, second, third, fourth),
    (first, second, third, fourth, fifth),
    (first, second, third, fourth, fifth, sixth),
}

/// The token of one relationship of the entity `E`, which reaches the entity
/// `T`.
pub struct Related<E, T> {
    name: &'static str,
    member: PhantomData<fn() -> (E, T)>,
}

impl<E, T> Related<E, T> {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            member: PhantomData,
        }
    }

    /// The relationship's canonical name.
    #[doc(hidden)]
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The field tokens of the entity the relationship reaches.
    #[doc(hidden)]
    #[must_use]
    pub const fn target_fields(&self) -> T::Fields
    where
        T: Entity,
    {
        T::FIELDS
    }
}

#[doc(hidden)]
#[must_use]
pub fn defining<E, T: Entity>(
    relationship: &Related<E, T>,
    cardinality: Cardinality,
    source: &'static str,
    target_attribute: &'static str,
    dependent: bool,
) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        relationship.name(),
        cardinality,
        source,
        EntityReference::Exact(T::IDENTITY),
        target_attribute,
        dependent,
    )
}

#[doc(hidden)]
#[must_use]
pub fn reverse<E, T: Entity>(
    relationship: &Related<E, T>,
    peer: &'static str,
) -> RelationshipDeclaration {
    RelationshipDeclaration::reverse(
        relationship.name(),
        EntityReference::Exact(T::IDENTITY),
        peer,
    )
}

#[doc(hidden)]
#[must_use]
pub fn document_storage(column: &'static str) -> StorageLayout {
    StorageLayout::Document {
        column: Cow::Borrowed(column),
    }
}

#[doc(hidden)]
#[must_use]
pub fn table_per_hierarchy(tag_column: &'static str) -> Inheritance<EntityReference> {
    Inheritance::Root(InheritanceStrategy::TablePerHierarchy {
        tag_column: Cow::Borrowed(tag_column),
    })
}

#[doc(hidden)]
#[must_use]
pub fn table_per_concrete_subtype() -> Inheritance<EntityReference> {
    Inheritance::Root(InheritanceStrategy::TablePerConcreteSubtype)
}

/// A subtype, naming its parent entity where `Self` is the subtype. The
/// subtype's field tokens reach the parent's through it: their `Deref` impl
/// cannot name a trait private to the subtype's module.
#[doc(hidden)]
pub trait Subtype {
    type Parent: Entity;
}

#[doc(hidden)]
#[must_use]
pub fn abstract_subtype<P: Entity>() -> Inheritance<EntityReference> {
    Inheritance::AbstractSubtype {
        parent: EntityReference::Exact(P::IDENTITY),
    }
}

#[doc(hidden)]
#[must_use]
pub fn concrete_subtype<P: Entity>(
    tag_value: Option<&'static str>,
) -> Inheritance<EntityReference> {
    Inheritance::ConcreteSubtype {
        parent: EntityReference::Exact(P::IDENTITY),
        tag_value: tag_value.map(Cow::Borrowed),
    }
}

#[cfg(test)]
mod tests;
