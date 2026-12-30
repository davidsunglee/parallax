use std::any::TypeId;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use parallax_core::{
    DomainModel, EntityDeclaration, EntityId, EntityIdentity, FetchedConcreteRows, ModelIssues,
};

use crate::Entity;
use crate::snapshot::{AnyObjectArena, PartialArena};

/// What decodes an entity's fetched rows into an arena of its struct, or
/// where a row does not decode, an arena of each row that does.
pub(crate) type Decoder = fn(FetchedConcreteRows<'_>) -> Result<AnyObjectArena, PartialArena>;

/// The entity each derived struct declares, and how a read decodes each
/// entity's rows into its struct: what a Model Selection of this extension
/// carries beside its model. Public only so that a root model's hidden item
/// can name it; the module is private.
#[derive(Debug, Clone, Default)]
pub struct StructIndex {
    entities: HashMap<TypeId, EntityId>,
    decoders: HashMap<EntityId, Decoder>,
}

impl StructIndex {
    /// The entity the struct of type `struct_type` declares, where the
    /// model serves it through that struct.
    pub(crate) fn entity(&self, struct_type: TypeId) -> Option<EntityId> {
        self.entities.get(&struct_type).copied()
    }

    /// What decodes `entity`'s rows into the struct the model serves it
    /// through. Only a Typed model reads into structs, and its model holds
    /// only entities a registered struct declares.
    pub(crate) fn decoder(&self, entity: EntityId) -> Decoder {
        self.decoders[&entity]
    }
}

/// A model composed of derived structs.
///
/// ```
/// use parallax::prelude::*;
///
/// #[derive(Entity)]
/// #[parallax(namespace = "sales", table = "products")]
/// pub struct Product {
///     #[parallax(primary_key)]
///     pub id: i64,
///     pub sku: String,
/// }
///
/// # fn main() -> Result<(), parallax::BuildError> {
/// let typed = TypedModel::builder().entity::<Product>().build()?;
/// assert_eq!(typed.domain_model().entities().len(), 1);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct TypedModel {
    model: DomainModel,
    types: Arc<StructIndex>,
}

/// Composes a [`TypedModel`] from its entities. `build()` exists once an
/// entity has been added.
#[derive(Debug)]
pub struct TypedModelBuilder<State = HasEntities> {
    declarations: Vec<EntityDeclaration>,
    types: Vec<Registration>,
    state: PhantomData<State>,
}

/// A struct the builder was given, with what `build` checks it against.
#[derive(Debug)]
struct Registration {
    struct_type: StructType,
    identity: EntityIdentity,
    decoder: Decoder,
    parent: Option<StructType>,
}

/// A struct's type, named for diagnostics. Public only so that a derived
/// struct's hidden item can name it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct StructType {
    id: TypeId,
    name: &'static str,
}

impl StructType {
    #[must_use]
    pub fn of<T: 'static>() -> Self {
        Self {
            id: TypeId::of::<T>(),
            name: std::any::type_name::<T>(),
        }
    }
}

/// A [`TypedModelBuilder`] that holds no entity yet.
#[derive(Debug)]
pub enum NoEntities {}

/// A [`TypedModelBuilder`] that holds at least one entity.
#[derive(Debug)]
pub enum HasEntities {}

impl TypedModel {
    #[must_use]
    pub fn builder() -> TypedModelBuilder<NoEntities> {
        TypedModelBuilder {
            declarations: Vec::new(),
            types: Vec::new(),
            state: PhantomData,
        }
    }

    /// The accepted model, which descriptor export and the drift check read.
    #[must_use]
    pub fn domain_model(&self) -> &DomainModel {
        &self.model
    }

    pub(crate) fn into_parts(self) -> (DomainModel, StructIndex) {
        let types = Arc::unwrap_or_clone(self.types);
        (self.model, types)
    }
}

impl<State> TypedModelBuilder<State> {
    #[must_use]
    pub fn entity<T: Entity>(self) -> TypedModelBuilder<HasEntities> {
        let mut declarations = self.declarations;
        declarations.push(T::declaration());
        let mut types = self.types;
        types.push(Registration {
            struct_type: StructType::of::<T>(),
            identity: T::IDENTITY,
            decoder: AnyObjectArena::decoded::<T>,
            parent: T::parent_type(),
        });
        TypedModelBuilder {
            declarations,
            types,
            state: PhantomData,
        }
    }
}

impl TypedModelBuilder<HasEntities> {
    /// Runs Model Formation over the entities, then checks that each
    /// registered subtype's parent struct is the struct registered for the
    /// parent entity formation resolved.
    ///
    /// # Errors
    ///
    /// [`BuildError::Model`] holds every issue formation raises, and
    /// [`BuildError::Registration`], once formation accepts the model, each
    /// subtype whose parent struct is another.
    pub fn build(self) -> Result<TypedModel, BuildError> {
        let model = parallax_core::form_model(self.declarations)?;
        let registered: Vec<(&Registration, EntityId)> = self
            .types
            .iter()
            .filter_map(|registration| {
                model
                    .entity(&registration.identity)
                    .map(|entity| (registration, entity.id()))
            })
            .collect();
        let structs: HashMap<EntityId, StructType> = registered
            .iter()
            .map(|&(registration, entity)| (entity, registration.struct_type))
            .collect();
        let issues: Vec<RegistrationIssue> = registered
            .iter()
            .filter_map(|&(registration, entity)| {
                let declared = registration.parent?;
                let parent = model.entity_by_id(entity).inheritance()?.parent()?;
                let held = *structs.get(&parent.id())?;
                (held.id != declared.id).then(|| RegistrationIssue {
                    code: PARENT_MISMATCH,
                    subtype: registration.struct_type.name,
                    parent_entity: parent.identity().clone(),
                    registered_parent: held.name,
                    declared_parent: declared.name,
                })
            })
            .collect();
        if !issues.is_empty() {
            return Err(BuildError::Registration(issues));
        }
        let types = StructIndex {
            entities: registered
                .iter()
                .map(|&(registration, entity)| (registration.struct_type.id, entity))
                .collect(),
            decoders: registered
                .iter()
                .map(|&(registration, entity)| (entity, registration.decoder))
                .collect(),
        };
        Ok(TypedModel {
            model,
            types: Arc::new(types),
        })
    }
}

const PARENT_MISMATCH: &str = "entity-type-parent-mismatch";

/// Why [`TypedModelBuilder::build`] refused its structs.
#[derive(Debug)]
#[non_exhaustive]
pub enum BuildError {
    /// Model Formation refused the declarations.
    Model(ModelIssues),
    /// Formation accepted the model, and these registered structs, in
    /// registration order, disagree with it. Never empty.
    Registration(Vec<RegistrationIssue>),
}

impl From<ModelIssues> for BuildError {
    fn from(issues: ModelIssues) -> Self {
        Self::Model(issues)
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(issues) => issues.fmt(formatter),
            Self::Registration(issues) => {
                let count = issues.len();
                let noun = if count == 1 {
                    "registration issue"
                } else {
                    "registration issues"
                };
                write!(formatter, "typed model refused, {count} {noun}:")?;
                issues
                    .iter()
                    .try_for_each(|issue| write!(formatter, "\n  {issue}"))
            }
        }
    }
}

impl std::error::Error for BuildError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Model(issues) => Some(issues),
            Self::Registration(_) => None,
        }
    }
}

/// A registered subtype whose `#[parallax(parent)]` struct is not the struct
/// registered for the parent entity formation resolved, which two structs of
/// one Entity Identity allow. Struct names are as `std::any::type_name`
/// gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationIssue {
    code: &'static str,
    subtype: &'static str,
    parent_entity: EntityIdentity,
    registered_parent: &'static str,
    declared_parent: &'static str,
}

impl RegistrationIssue {
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    #[must_use]
    pub fn subtype(&self) -> &'static str {
        self.subtype
    }

    #[must_use]
    pub fn parent_entity(&self) -> &EntityIdentity {
        &self.parent_entity
    }

    /// The struct registered for the parent entity.
    #[must_use]
    pub fn registered_parent(&self) -> &'static str {
        self.registered_parent
    }

    /// The struct the subtype's parent field holds.
    #[must_use]
    pub fn declared_parent(&self) -> &'static str {
        self.declared_parent
    }
}

impl fmt::Display for RegistrationIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}  {}  its parent field holds {}, but {} is registered for {}",
            self.subtype,
            self.code,
            self.declared_parent,
            self.registered_parent,
            self.parent_entity
        )
    }
}
