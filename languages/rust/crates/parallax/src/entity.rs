use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use parallax_core::{
    Comparison, ConversionError, EntityDeclaration, EntityIdentity, EntityReference, Error,
    FieldPath, IncludeSegment, Inheritance, InheritanceStrategy, NullPlacement, Quantifier,
    RelationshipCardinality, RelationshipDeclaration, ScalarInput, SortDirection, StorageLayout,
    StringMatch, SubtypeSelection,
};

use crate::family::IsA;
use crate::field_type::{CarriedScalar, Comparable, FieldType, Nullable, Textual};
use crate::framework_owned::FrameworkOwned;
use crate::key_generation::KeyGeneration;
use crate::read::{FieldReader, FieldWriter, Predicate, TypedQuery};
use crate::snapshot::{Node, NodeList, Representation, Unloaded};
use crate::typed_model::StructType;

mod value_objects;

pub use value_objects::{Collection, ElementScope, NestedTokens, Unnested};

/// A struct that `#[derive(Entity)]` declares as an entity.
///
/// Only the derive implements it. A snapshot of an entity's structs is
/// shared between tasks, so an entity is `Send + Sync`.
pub trait Entity: Sized + Send + Sync + 'static {
    /// The struct's field tokens, building predicates of the scope `S`:
    /// its attributes as fields and its relationships as methods.
    type Fields<S>: Tokens;

    /// The field tokens a subtype's tokens embed for their parent field:
    /// the struct's, standing at the position of that subtype `P`, which
    /// bounds the subtype their narrowing tests name.
    #[doc(hidden)]
    type FieldsAt<S, P>: Tokens;

    /// The struct's relationship tokens alone, building predicates of the
    /// scope `S`, which a to-many relationship's token dereferences to.
    type Paths<S>: Tokens;

    /// The tokens of the queried scope, which every path starts from. They
    /// live in a static, which builds the tokens of a value object field
    /// once, on first use.
    const FIELDS: &'static Self::Fields<Self>;

    const IDENTITY: EntityIdentity;

    /// The struct's editable fields, which an edit assigns.
    type Draft: Clone + Default + Send + Sync + 'static;

    /// The fields the framework owns, whose values a snapshot stores
    /// beside the struct.
    #[doc(hidden)]
    type FrameworkOwned: FrameworkOwned;

    /// How the entity's key is allocated: by the application, or by the key
    /// sequence its key field declares.
    #[doc(hidden)]
    type KeyGeneration: KeyGeneration;

    /// The type of the entity's one key field, which a subtype takes from
    /// its family's root; `()` where the entity has no single key field.
    #[doc(hidden)]
    type Key;

    #[doc(hidden)]
    fn declaration() -> EntityDeclaration;

    /// The struct whose fields the reader holds, in declaration order.
    #[doc(hidden)]
    fn decode(reader: &mut FieldReader<'_>) -> Result<Self, Error>;

    /// Writes each field, in declaration order.
    #[doc(hidden)]
    fn encode(&self, writer: &mut FieldWriter<'_>);

    /// Writes each field the draft assigns, in declaration order.
    #[doc(hidden)]
    fn encode_draft(draft: &Self::Draft, writer: &mut FieldWriter<'_>);

    /// The struct its parent field holds, where the entity is a subtype.
    #[doc(hidden)]
    #[must_use]
    fn parent_type() -> Option<StructType> {
        None
    }

    /// The struct of the entity whose type is `ancestor`, where it is this
    /// entity or one of its ancestors: the struct itself, or the parent it
    /// embeds, at any depth.
    #[doc(hidden)]
    fn as_ancestor(&self, ancestor: TypeId) -> Option<&dyn Any> {
        (ancestor == TypeId::of::<Self>()).then_some(self)
    }

    /// Every row of the entity.
    #[must_use]
    fn all() -> TypedQuery<Self, <Self::FrameworkOwned as FrameworkOwned>::Selection> {
        TypedQuery::new(Predicate::always())
    }

    /// The rows the predicate `select` builds from the field tokens selects.
    #[must_use]
    fn filter(
        select: impl FnOnce(&Self::Fields<Self>) -> Predicate<Self>,
    ) -> TypedQuery<Self, <Self::FrameworkOwned as FrameworkOwned>::Selection> {
        TypedQuery::new(select(Self::FIELDS))
    }
}

/// The relationships and single value objects a token follows from the
/// scope whose predicates it builds, by canonical name, each relationship
/// with the subtype a narrowing of its target names; or the element a
/// scalar-list quantifier binds.
#[doc(hidden)]
#[derive(Clone)]
pub struct TokenPath {
    steps: Option<Arc<[Navigation]>>,
    element: bool,
}

#[derive(Clone)]
struct Navigation {
    name: &'static str,
    narrow_to: Option<EntityIdentity>,
}

impl TokenPath {
    /// The scope itself.
    pub const SCOPE: Self = Self::new(None);

    /// The scalar element a list quantifier binds, which follows no field.
    const ELEMENT: Self = Self {
        steps: None,
        element: true,
    };

    const fn new(steps: Option<Arc<[Navigation]>>) -> Self {
        Self {
            steps,
            element: false,
        }
    }

    /// This path, then the relationship or value object field `name`.
    #[must_use]
    pub fn then(&self, name: &'static str) -> Self {
        self.extended(Navigation {
            name,
            narrow_to: None,
        })
    }

    /// This path with its last relationship's target narrowed to `to`.
    fn narrowed(&self, to: EntityIdentity) -> Self {
        let (last, before) = self.steps().split_last().unwrap_or_else(|| unreachable!());
        Self::new(Some(before.into())).extended(Navigation {
            name: last.name,
            narrow_to: Some(to),
        })
    }

    fn extended(&self, navigation: Navigation) -> Self {
        Self::new(Some(
            self.steps().iter().cloned().chain([navigation]).collect(),
        ))
    }

    fn steps(&self) -> &[Navigation] {
        self.steps.as_deref().unwrap_or_default()
    }

    /// The path to the field `name` past these steps, as a Sort Key names
    /// it, or the bound element itself.
    fn to(&self, name: &'static str) -> FieldPath {
        if self.element {
            FieldPath::element()
        } else {
            FieldPath::through(names(self.steps()).chain([name]))
        }
    }

    /// The Include Path following these relationships, each narrowed as
    /// its token was.
    fn included(&self) -> parallax_core::IncludePath {
        parallax_core::IncludePath {
            applies_to: None,
            segments: self
                .steps()
                .iter()
                .map(|navigation| IncludeSegment {
                    relationship: FieldPath::field(navigation.name),
                    narrow_to: navigation.narrow_to.as_ref().map(selection),
                })
                .collect(),
        }
    }

    /// The one relationship the path follows, and the subtype its
    /// narrowing names.
    fn viewed(&self) -> Result<(&'static str, Option<&EntityIdentity>), Unloaded> {
        match self.steps() {
            [navigation] => Ok((navigation.name, navigation.narrow_to.as_ref())),
            navigations => Err(Unloaded::named(
                &names(navigations).collect::<Vec<_>>().join("."),
            )),
        }
    }

    /// The predicate `build` states over the path to `tail` past these
    /// steps, read where the last narrowed relationship's target stands,
    /// inside the narrowing of each narrowed relationship; or over the
    /// bound element itself.
    fn lowered(
        &self,
        tail: &[&'static str],
        build: impl FnOnce(FieldPath) -> parallax_core::Predicate,
    ) -> parallax_core::Predicate {
        if self.element {
            return build(FieldPath::element());
        }
        let navigations = self.steps();
        match navigations
            .iter()
            .rposition(|navigation| navigation.narrow_to.is_some())
        {
            None => build(FieldPath::through(
                names(navigations).chain(tail.iter().copied()),
            )),
            Some(narrowed) => {
                let relative = names(&navigations[narrowed + 1..]).chain(tail.iter().copied());
                narrowing(
                    &navigations[..=narrowed],
                    build(FieldPath::through(relative)),
                )
            }
        }
    }

    /// The predicate `build` states over the path's last relationship,
    /// read where the last narrowed relationship before it reaches, and
    /// the subtype the last relationship's own narrowing names.
    fn related(
        &self,
        build: impl FnOnce(FieldPath, Option<EntityIdentity>) -> parallax_core::Predicate,
    ) -> parallax_core::Predicate {
        let (last, before) = self.steps().split_last().unwrap_or_else(|| unreachable!());
        Self::new(Some(before.into())).lowered(&[last.name], |relationship| {
            build(relationship, last.narrow_to.clone())
        })
    }

    /// The test that the path's target, or the scope itself, is a `to`
    /// where `operand` holds, which the narrowed position reads. A target
    /// the path already narrows to another subtype is tested inside that
    /// narrowing, which core refuses where `to` lies outside it.
    fn tested(
        &self,
        to: EntityIdentity,
        operand: parallax_core::Predicate,
    ) -> parallax_core::Predicate {
        match self.steps().last() {
            None => narrow(None, &to, operand),
            Some(Navigation {
                narrow_to: Some(narrowed),
                ..
            }) if *narrowed != to => narrowing(self.steps(), narrow(None, &to, operand)),
            Some(_) => narrowing(self.narrowed(to).steps(), operand),
        }
    }
}

/// `operand`, read at the target of `navigations`' last relationship, which is
/// narrowed, inside the narrowing of it and of each narrowed
/// relationship before it.
fn narrowing(
    navigations: &[Navigation],
    operand: parallax_core::Predicate,
) -> parallax_core::Predicate {
    let Some((
        Navigation {
            narrow_to: Some(to),
            ..
        },
        before,
    )) = navigations.split_last()
    else {
        return operand;
    };
    let start = before
        .iter()
        .rposition(|navigation| navigation.narrow_to.is_some())
        .map_or(0, |narrowed| narrowed + 1);
    let path = FieldPath::through(names(&navigations[start..]));
    narrowing(&navigations[..start], narrow(Some(path), to, operand))
}

fn names(navigations: &[Navigation]) -> impl Iterator<Item = &'static str> + '_ {
    navigations.iter().map(|navigation| navigation.name)
}

/// The Subtype Selection naming the entity `to` alone.
fn selection(to: &EntityIdentity) -> SubtypeSelection {
    SubtypeSelection {
        alternatives: vec![to.to_string()],
    }
}

/// The path of a family member's tokens standing at the position of the
/// entity `P`, the field itself or the subtype whose tokens embed them.
#[doc(hidden)]
pub struct PositionPath<P> {
    path: TokenPath,
    position: PhantomData<fn() -> P>,
}

impl<P> PositionPath<P> {
    /// The scope itself.
    pub const SCOPE: Self = Self {
        path: TokenPath::SCOPE,
        position: PhantomData,
    };

    /// The tokens' path `path`.
    #[must_use]
    pub fn under(path: &TokenPath) -> Self {
        Self {
            path: path.clone(),
            position: PhantomData,
        }
    }
}

/// The narrowing of the position `path` reaches, or of the scope's own
/// where it names none, to `to`, where `operand` holds.
fn narrow(
    path: Option<FieldPath>,
    to: &EntityIdentity,
    operand: parallax_core::Predicate,
) -> parallax_core::Predicate {
    parallax_core::Predicate::Narrow {
        path,
        selection: selection(to),
        operand: Box::new(operand),
    }
}

/// The test that the entity the tokens under `path` stand for is a `T`,
/// shared by every `is_a` the derive generates.
#[doc(hidden)]
#[must_use]
pub fn is_a<T: IsA<P>, P: Entity, S>(path: &PositionPath<P>) -> Predicate<S> {
    Predicate::related(None::<Predicate<S>>, |_| {
        path.path
            .tested(T::IDENTITY, parallax_core::Predicate::Constant(true))
    })
}

/// The test that the entity the tokens under `path` stand for is a `T` of
/// which the predicate `test` builds from its own scope holds, shared by
/// every `is_a_where` the derive generates.
#[doc(hidden)]
#[must_use]
pub fn is_a_where<T: IsA<P>, P: Entity, S>(
    path: &PositionPath<P>,
    test: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
) -> Predicate<S> {
    Predicate::related(Some(test(&RelationshipScope::new())), |condition| {
        path.path.tested(
            T::IDENTITY,
            condition.map_or(parallax_core::Predicate::Constant(true), |condition| {
                *condition
            }),
        )
    })
}

/// The tokens of one entity, generated by its derive: those of the scope
/// itself as a constant, and those under a relationship path.
#[doc(hidden)]
pub trait Tokens {
    const SCOPE: Self;

    fn under(path: &TokenPath) -> Self;
}

/// The token of one field of type `T` that the scope `S` reaches, which
/// is the entity's own field or, where `R` is [`NestedField`], one a value
/// object or a list element holds. Each operation builds a predicate of `S`
/// alone: its scope `O` is `S` wherever it compiles.
///
/// The field's type chooses what the token offers: a scalar's operators, a
/// value object's fields and, where it is optional, presence tests, and a
/// list's quantifiers.
pub struct Field<S, T: FieldType, R = TopLevelField> {
    path: TokenPath,
    name: &'static str,
    nested: T::Nested<S>,
    marker: PhantomData<Marker<S, T, R>>,
}

type Marker<S, T, R> = fn() -> (S, T, R);

/// The reach of a [`Field`] token of the entity's own field, which a Sort
/// Key may name.
pub struct TopLevelField;

/// The reach of a [`Field`] token of a field a value object or a list
/// element holds, which no Sort Key names.
pub struct NestedField;

impl<S, T: FieldType, R> Field<S, T, R> {
    /// The token of the scope's own field `name`.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self::at(TokenPath::SCOPE, name)
    }

    /// The token of the field `name` past the steps of `path`.
    #[doc(hidden)]
    #[must_use]
    pub fn under(path: &TokenPath, name: &'static str) -> Self {
        Self::at(path.clone(), name)
    }

    const fn at(path: TokenPath, name: &'static str) -> Self {
        Self {
            path,
            name,
            nested: <T::Nested<S> as NestedTokens>::EMPTY,
            marker: PhantomData,
        }
    }

    /// The field's canonical name.
    #[doc(hidden)]
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The path to the field, as a Sort Key and a refusal name it.
    fn subject(&self) -> FieldPath {
        self.path.to(self.name)
    }

    /// The operation `build` states over the field, read past each
    /// narrowing the path to it takes.
    fn lowered(
        &self,
        build: impl FnOnce(FieldPath) -> parallax_core::Predicate,
    ) -> parallax_core::Predicate {
        self.path.lowered(&[self.name], build)
    }

    /// The rows whose field equals `value`, which is never null.
    #[must_use]
    pub fn eq<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::Eq, value)
    }

    /// The rows whose field holds a value other than `value`; a null
    /// field is neither.
    #[must_use]
    pub fn ne<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::NotEq, value)
    }

    /// The rows whose field is less than `value`.
    #[must_use]
    pub fn lt<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::LessThan, value)
    }

    /// The rows whose field is at most `value`.
    #[must_use]
    pub fn le<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::LessThanEquals, value)
    }

    /// The rows whose field is greater than `value`.
    #[must_use]
    pub fn gt<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::GreaterThan, value)
    }

    /// The rows whose field is at least `value`.
    #[must_use]
    pub fn ge<O>(&self, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.compared(Comparison::GreaterThanEquals, value)
    }

    /// The rows whose field lies from `low` to `high`, both included. A
    /// `low` above `high` is refused when the read is awaited.
    #[must_use]
    pub fn between<O>(
        &self,
        low: impl Into<T::Operand>,
        high: impl Into<T::Operand>,
    ) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        let bounds = low
            .into()
            .managed()
            .and_then(|low| high.into().managed().map(|high| (low, high)));
        Predicate::operation(
            self.subject(),
            bounds.map(|(low, high)| {
                self.lowered(|subject| parallax_core::Predicate::Between {
                    subject,
                    lower: ScalarInput::Value(low),
                    upper: ScalarInput::Value(high),
                })
            }),
        )
    }

    /// The rows whose field equals one of `values`: none where it is empty.
    #[must_use]
    pub fn is_in<V: Into<T::Operand>, O>(&self, values: impl IntoIterator<Item = V>) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.membership(values, false)
    }

    /// The rows whose field holds none of `values`: every one that is not null
    /// where it is empty. A null field is neither in nor out of any list.
    #[must_use]
    pub fn not_in<V: Into<T::Operand>, O>(
        &self,
        values: impl IntoIterator<Item = V>,
    ) -> Predicate<O>
    where
        T: Comparable,
        S: Within<O>,
    {
        self.membership(values, true)
    }

    /// The rows whose optional field is null.
    #[must_use]
    pub fn is_null<O>(&self) -> Predicate<O>
    where
        T: Nullable,
        S: Within<O>,
    {
        self.null_check(true)
    }

    /// The rows whose optional field holds a value.
    #[must_use]
    pub fn is_not_null<O>(&self) -> Predicate<O>
    where
        T: Nullable,
        S: Within<O>,
    {
        self.null_check(false)
    }

    /// The rows whose string field matches the SQL pattern `pattern`, in
    /// which `%` and `_` are wildcards.
    #[must_use]
    pub fn like<O>(&self, pattern: impl Into<String>) -> Predicate<O>
    where
        T: Textual,
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::Like, pattern, false)
    }

    /// The rows whose string field does not match the SQL pattern
    /// `pattern`; a null field is neither.
    #[must_use]
    pub fn not_like<O>(&self, pattern: impl Into<String>) -> Predicate<O>
    where
        T: Textual,
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::NotLike, pattern, false)
    }

    /// The rows whose string field starts with the text `prefix`.
    #[must_use]
    pub fn starts_with<O>(&self, prefix: impl Into<String>) -> Predicate<O>
    where
        T: Textual,
        S: Within<O>,
    {
        matching(
            &self.path,
            self.name,
            StringMatch::StartsWith,
            prefix,
            false,
        )
    }

    /// The rows whose string field ends with the text `suffix`.
    #[must_use]
    pub fn ends_with<O>(&self, suffix: impl Into<String>) -> Predicate<O>
    where
        T: Textual,
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::EndsWith, suffix, false)
    }

    /// The rows whose string field contains the text `infix`.
    #[must_use]
    pub fn contains<O>(&self, infix: impl Into<String>) -> Predicate<O>
    where
        T: Textual,
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::Contains, infix, false)
    }

    /// The string operators of this field, matching without regard to
    /// case.
    #[must_use]
    pub fn ignoring_case(&self) -> IgnoringCase<S>
    where
        T: Textual,
    {
        IgnoringCase {
            path: self.path.clone(),
            name: self.name,
            scope: PhantomData,
        }
    }

    fn compared<O>(&self, operator: Comparison, value: impl Into<T::Operand>) -> Predicate<O>
    where
        T: Comparable,
    {
        Predicate::operation(
            self.subject(),
            value.into().managed().map(|value| {
                self.lowered(|subject| parallax_core::Predicate::Compare {
                    operator,
                    subject,
                    operand: ScalarInput::Value(value),
                })
            }),
        )
    }

    fn membership<V: Into<T::Operand>, O>(
        &self,
        values: impl IntoIterator<Item = V>,
        negated: bool,
    ) -> Predicate<O>
    where
        T: Comparable,
    {
        let operands: Result<Vec<ScalarInput>, ConversionError> = values
            .into_iter()
            .map(|value| value.into().managed().map(ScalarInput::Value))
            .collect();
        Predicate::operation(
            self.subject(),
            operands.map(|operands| {
                self.lowered(|subject| parallax_core::Predicate::Membership {
                    subject,
                    operands,
                    negated,
                })
            }),
        )
    }

    fn null_check<O>(&self, is_null: bool) -> Predicate<O> {
        Predicate::operation(
            self.subject(),
            Ok(self.lowered(|subject| parallax_core::Predicate::NullCheck { subject, is_null })),
        )
    }
}

impl<S, T: FieldType> Field<S, T> {
    /// The Sort Key ordering by this field, smallest first.
    #[must_use]
    pub fn asc(&self) -> SortKey<S>
    where
        T: Comparable,
    {
        SortKey::new(self.subject(), SortDirection::Ascending)
    }

    /// The Sort Key ordering by this field, largest first.
    #[must_use]
    pub fn desc(&self) -> SortKey<S>
    where
        T: Comparable,
    {
        SortKey::new(self.subject(), SortDirection::Descending)
    }
}

/// The string operators of one string field that the scope `S` reaches,
/// matching without regard to case.
pub struct IgnoringCase<S> {
    path: TokenPath,
    name: &'static str,
    scope: PhantomData<fn() -> S>,
}

impl<S> IgnoringCase<S> {
    /// The rows whose field matches the SQL pattern `pattern`.
    #[must_use]
    pub fn like<O>(&self, pattern: impl Into<String>) -> Predicate<O>
    where
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::Like, pattern, true)
    }

    /// The rows whose field does not match the SQL pattern `pattern`.
    #[must_use]
    pub fn not_like<O>(&self, pattern: impl Into<String>) -> Predicate<O>
    where
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::NotLike, pattern, true)
    }

    /// The rows whose field starts with the text `prefix`.
    #[must_use]
    pub fn starts_with<O>(&self, prefix: impl Into<String>) -> Predicate<O>
    where
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::StartsWith, prefix, true)
    }

    /// The rows whose field ends with the text `suffix`.
    #[must_use]
    pub fn ends_with<O>(&self, suffix: impl Into<String>) -> Predicate<O>
    where
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::EndsWith, suffix, true)
    }

    /// The rows whose field contains the text `infix`.
    #[must_use]
    pub fn contains<O>(&self, infix: impl Into<String>) -> Predicate<O>
    where
        S: Within<O>,
    {
        matching(&self.path, self.name, StringMatch::Contains, infix, true)
    }
}

fn matching<S>(
    path: &TokenPath,
    name: &'static str,
    operator: StringMatch,
    text: impl Into<String>,
    case_insensitive: bool,
) -> Predicate<S> {
    Predicate::operation(
        path.to(name),
        Ok(
            path.lowered(&[name], |subject| parallax_core::Predicate::Match {
                operator,
                subject,
                pattern: text.into(),
                case_insensitive: case_insensitive.then_some(true),
            }),
        ),
    )
}

/// One ordering term of a query over the entity `E`: a field, its
/// direction, and where it sorts a null, last unless stated.
pub struct SortKey<E> {
    key: parallax_core::SortKey,
    entity: PhantomData<fn() -> E>,
}

impl<E> SortKey<E> {
    fn new(attribute: FieldPath, direction: SortDirection) -> Self {
        Self {
            key: parallax_core::SortKey {
                attribute,
                direction: Some(direction),
                nulls: None,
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
            key: parallax_core::SortKey {
                nulls: Some(nulls),
                ..self.key
            },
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

/// The scope a relationship's or a list quantifier's closure binds, reaching
/// the entity or element `T`. Its lifetime is fresh for each closure, so the
/// closure's predicate differs in type from that of every enclosing scope,
/// even one reaching `T` too.
pub struct BoundScope<'s, T>(PhantomData<(Invariant<'s>, fn() -> T)>);

/// A type invariant in `'s`, so no other lifetime stands in for it.
type Invariant<'s> = fn(&'s ()) -> &'s ();

/// The tokens a relationship's closure receives: the target's fields,
/// building predicates of the closure's own scope.
pub struct RelationshipScope<'s, T: Entity> {
    fields: T::Fields<BoundScope<'s, T>>,
}

impl<T: Entity> RelationshipScope<'_, T> {
    fn new() -> Self {
        Self {
            fields: Tokens::SCOPE,
        }
    }
}

impl<'s, T: Entity> Deref for RelationshipScope<'s, T> {
    type Target = T::Fields<BoundScope<'s, T>>;

    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}

/// That a token of the scope `Self` builds predicates of the scope `S`,
/// which holds only where they are one scope.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this predicate reads a token from another scope",
    label = "this token does not belong to the closure's scope",
    note = "use the closure's own scope parameter"
)]
pub trait Within<S> {}

impl<S> Within<S> for S {}

/// A second scope every token could build for, so a token's scope alone
/// never infers its predicate's: the scope a closure expects decides it,
/// and a token of another scope is reported through [`Within`].
#[doc(hidden)]
pub struct Elsewhere<S>(PhantomData<fn() -> S>);

impl<S> Within<Elsewhere<S>> for S {}

/// The token of a to-one relationship that the scope `S` reaches, which
/// reaches the entity `T`. It dereferences to the target's tokens under its
/// path, so a dotted path reads the target's attributes.
pub struct ToOne<S, T: Entity> {
    path: TokenPath,
    fields: T::Fields<S>,
}

impl<S, T: Entity> ToOne<S, T> {
    /// The rows whose relationship reaches an entity.
    #[must_use]
    pub fn exists<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence::<T, O>(None, false)
    }

    /// The rows whose relationship reaches no entity.
    #[must_use]
    pub fn not_exists<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence::<T, O>(None, true)
    }

    /// The rows whose relationship reaches an entity that the predicate
    /// `condition` builds from its own scope selects.
    #[must_use]
    pub fn exists_where<O>(
        &self,
        condition: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence(Some(condition(&RelationshipScope::new())), false)
    }

    /// The rows whose relationship reaches no entity that the predicate
    /// `condition` builds from its own scope selects.
    #[must_use]
    pub fn not_exists_where<O>(
        &self,
        condition: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence(Some(condition(&RelationshipScope::new())), true)
    }

    /// The token reaching the target only where it is a `U`, whose
    /// predicates test that it is one and whose include fetches a view of
    /// such targets alone.
    #[must_use]
    pub fn narrow<U: IsA<T>>(self) -> ToOne<S, U> {
        Traversal::new(self.path.narrowed(U::IDENTITY))
    }

    fn presence<C, O>(&self, condition: Option<Predicate<C>>, negated: bool) -> Predicate<O> {
        Predicate::related(condition, |condition| {
            self.path
                .related(|path, narrow_to| parallax_core::Predicate::Presence {
                    path,
                    condition: narrowed(narrow_to, condition),
                    negated,
                })
        })
    }
}

/// `condition`, or `true` where it states none, of a related entity that
/// is a `narrow_to` where the relationship narrows to one.
fn narrowed(
    narrow_to: Option<EntityIdentity>,
    condition: Option<Box<parallax_core::Predicate>>,
) -> Option<Box<parallax_core::Predicate>> {
    match narrow_to {
        None => condition,
        Some(to) => Some(Box::new(narrow(
            None,
            &to,
            condition.map_or(parallax_core::Predicate::Constant(true), |condition| {
                *condition
            }),
        ))),
    }
}

impl<S, T: Entity> Deref for ToOne<S, T> {
    type Target = T::Fields<S>;

    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}

/// The token of a to-many relationship that the scope `S` reaches, which
/// reaches the entity `T`. It offers none of the target's attributes, which
/// only a quantifier's predicate reads, and dereferences to the target's
/// relationships.
pub struct ToMany<S, T: Entity> {
    path: TokenPath,
    paths: T::Paths<S>,
}

impl<S, T: Entity> ToMany<S, T> {
    /// The rows with a related entity that the predicate `condition` builds
    /// from its own scope selects.
    #[must_use]
    pub fn any<O>(
        &self,
        condition: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::Any, Some(condition(&RelationshipScope::new())))
    }

    /// The rows each of whose related entities the predicate `condition`
    /// builds from its own scope selects, which a row without one
    /// satisfies. An entity the predicate finds unknown is a counterexample.
    #[must_use]
    pub fn all<O>(
        &self,
        condition: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::All, Some(condition(&RelationshipScope::new())))
    }

    /// The rows with no related entity that the predicate `condition`
    /// builds from its own scope selects.
    #[must_use]
    pub fn none<O>(
        &self,
        condition: impl for<'s> FnOnce(&RelationshipScope<'s, T>) -> Predicate<BoundScope<'s, T>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::None, Some(condition(&RelationshipScope::new())))
    }

    /// The rows without a related entity.
    #[must_use]
    pub fn is_empty<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified::<T, O>(Quantifier::None, None)
    }

    /// The rows with a related entity.
    #[must_use]
    pub fn not_empty<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified::<T, O>(Quantifier::Any, None)
    }

    /// The token reaching only the related entities that are a `U`, whose
    /// quantifiers range over them alone and whose include fetches a view
    /// of them alone.
    #[must_use]
    pub fn narrow<U: IsA<T>>(self) -> ToMany<S, U> {
        Traversal::new(self.path.narrowed(U::IDENTITY))
    }

    fn quantified<C, O>(
        &self,
        quantifier: Quantifier,
        condition: Option<Predicate<C>>,
    ) -> Predicate<O> {
        Predicate::related(condition, |condition| {
            self.path.related(|relationship, narrow_to| {
                let condition = match (quantifier, narrow_to) {
                    (Quantifier::All, Some(to)) => {
                        let always = parallax_core::Predicate::Constant(true);
                        let holds = condition.map_or(always.clone(), |condition| *condition);
                        Some(Box::new(parallax_core::Predicate::Or(vec![
                            parallax_core::Predicate::Not(Box::new(narrow(None, &to, always))),
                            narrow(None, &to, holds),
                        ])))
                    }
                    (_, narrow_to) => narrowed(narrow_to, condition),
                };
                parallax_core::Predicate::Quantified {
                    quantifier,
                    path: relationship,
                    condition,
                }
            })
        })
    }
}

impl<S, T: Entity> Deref for ToMany<S, T> {
    type Target = T::Paths<S>;

    fn deref(&self) -> &Self::Target {
        &self.paths
    }
}

/// What an `include` closure returns: the relationships a query over the
/// entity `E` fetches along, which a relationship token converts into.
pub struct IncludePath<E> {
    path: parallax_core::IncludePath,
    entity: PhantomData<fn() -> E>,
}

impl<E> IncludePath<E> {
    pub(crate) fn into_path(self) -> parallax_core::IncludePath {
        self.path
    }

    fn following(path: &TokenPath) -> Self {
        Self {
            path: path.included(),
            entity: PhantomData,
        }
    }
}

impl<S, T: Entity> From<ToOne<S, T>> for IncludePath<S> {
    fn from(token: ToOne<S, T>) -> Self {
        Self::following(&token.path)
    }
}

impl<S, T: Entity> From<ToMany<S, T>> for IncludePath<S> {
    fn from(token: ToMany<S, T>) -> Self {
        Self::following(&token.path)
    }
}

/// A relationship token, built under the path that leads to it.
#[doc(hidden)]
pub trait Traversal {
    fn new(path: TokenPath) -> Self;
}

impl<S, T: Entity> Traversal for ToOne<S, T> {
    fn new(path: TokenPath) -> Self {
        Self {
            fields: Tokens::under(&path),
            path,
        }
    }
}

impl<S, T: Entity> Traversal for ToMany<S, T> {
    fn new(path: TokenPath) -> Self {
        Self {
            paths: Tokens::under(&path),
            path,
        }
    }
}

/// What a relationship's accessor answers, by its token's cardinality: a
/// to-one's target if it has one, or a to-many's list.
#[doc(hidden)]
pub trait Accessed {
    type Loaded;

    /// What the relationship `relationship` of `node` reaches.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include it at the node's path.
    fn load<R: Representation>(
        node: &Node<R>,
        relationship: &'static str,
    ) -> Result<Self::Loaded, Unloaded>;

    /// What the token's one relationship reaches from `node`, in the view
    /// its narrowing names.
    ///
    /// # Errors
    ///
    /// [`Unloaded`] when the read did not include the view at the node's
    /// path, or the token follows more than one relationship.
    fn view<R: Representation>(&self, node: &Node<R>) -> Result<Self::Loaded, Unloaded>;
}

impl<S, T: Entity> Accessed for ToOne<S, T> {
    type Loaded = Option<Node<T>>;

    fn load<R: Representation>(
        node: &Node<R>,
        relationship: &'static str,
    ) -> Result<Self::Loaded, Unloaded> {
        Node::to_one(node, relationship)
    }

    fn view<R: Representation>(&self, node: &Node<R>) -> Result<Self::Loaded, Unloaded> {
        let (relationship, view) = self.path.viewed()?;
        Node::viewed_one(node, relationship, view)
    }
}

impl<S, T: Entity> Accessed for ToMany<S, T> {
    type Loaded = NodeList<T>;

    fn load<R: Representation>(
        node: &Node<R>,
        relationship: &'static str,
    ) -> Result<Self::Loaded, Unloaded> {
        Node::to_many(node, relationship)
    }

    fn view<R: Representation>(&self, node: &Node<R>) -> Result<Self::Loaded, Unloaded> {
        let (relationship, view) = self.path.viewed()?;
        Node::viewed_many(node, relationship, view)
    }
}

/// The token of the reverse of the field whose name has the key `KEY`,
/// which an entity's derive implements for each of its fields: a defining
/// relationship's reverse reaches the entity once from each target where it
/// reaches many, and many where it reaches one. Formation refuses a reverse
/// of any other field, whose token is never used.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no field that `reverse_of` names",
    label = "the reverse names a field `{Self}` does not declare"
)]
pub trait Peer<const KEY: u64>: Entity {
    type Reverse<S>: Traversal;
}

/// The key of a field's Rust name, by which a reverse relationship names
/// its peer in [`Peer`]. A const parameter cannot be a string.
#[doc(hidden)]
#[must_use]
pub const fn peer_key(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let mut key: u64 = 0xcbf2_9ce4_8422_2325;
    let mut index = 0;
    while index < bytes.len() {
        key ^= bytes[index] as u64;
        key = key.wrapping_mul(0x0100_0000_01b3);
        index += 1;
    }
    key
}

/// A relationship among the fields of its entity's tokens: the path to
/// the entity that has it, and its canonical name, which a declaration
/// reads there.
#[doc(hidden)]
pub struct RelationshipToken {
    path: TokenPath,
    name: &'static str,
}

impl RelationshipToken {
    /// The scope's own relationship `name`.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            path: TokenPath::SCOPE,
            name,
        }
    }

    /// The relationship `name` past the relationships of `path`.
    #[must_use]
    pub fn under(path: &TokenPath, name: &'static str) -> Self {
        Self {
            path: path.clone(),
            name,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The relationship's token, under the path it extends.
    #[must_use]
    pub fn traverse<R: Traversal>(&self) -> R {
        R::new(self.path.then(self.name))
    }
}

#[doc(hidden)]
#[must_use]
pub fn defining<T: Entity>(
    name: &'static str,
    cardinality: RelationshipCardinality,
    source: &'static str,
    target_attribute: &'static str,
    dependent: bool,
) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        name,
        cardinality,
        source,
        EntityReference::Exact(T::IDENTITY),
        target_attribute,
        dependent,
    )
}

#[doc(hidden)]
#[must_use]
pub fn reverse<T: Entity>(name: &'static str, peer: &'static str) -> RelationshipDeclaration {
    RelationshipDeclaration::reverse(name, EntityReference::Exact(T::IDENTITY), peer)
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
