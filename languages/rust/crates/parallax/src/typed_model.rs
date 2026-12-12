use std::any::TypeId;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

use parallax_core::{
    DomainModel, EntityDeclaration, EntityId, EntityIdentity, Error, FetchedConcreteRows,
    ModelIssues,
};

use crate::Entity;
use crate::snapshot::AnyObjectArena;

/// What decodes an entity's fetched rows into an arena of its struct.
pub(crate) type Decoder = fn(FetchedConcreteRows<'_>) -> Result<AnyObjectArena, Error>;

/// The entity each derived struct declares, and how a read decodes each
/// entity's rows into its struct. Public only so that a root model's
/// hidden item can name it; the module is private.
#[derive(Debug, Clone, Default)]
pub struct Types {
    pub(crate) entities: HashMap<TypeId, EntityId>,
    pub(crate) decoders: HashMap<EntityId, Decoder>,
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
/// # fn main() -> Result<(), parallax::ModelIssues> {
/// let typed = TypedModel::builder().entity::<Product>().build()?;
/// assert_eq!(typed.domain_model().entities().len(), 1);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct TypedModel {
    model: DomainModel,
    types: Arc<Types>,
}

/// Composes a [`TypedModel`] from its entities. `build()` exists once an
/// entity has been added.
#[derive(Debug)]
pub struct TypedModelBuilder<State = Composed> {
    declarations: Vec<EntityDeclaration>,
    types: Vec<(TypeId, EntityIdentity, Decoder)>,
    state: PhantomData<State>,
}

/// A [`TypedModelBuilder`] that holds no entity yet.
#[derive(Debug)]
pub enum Empty {}

/// A [`TypedModelBuilder`] that holds at least one entity.
#[derive(Debug)]
pub enum Composed {}

impl TypedModel {
    #[must_use]
    pub fn builder() -> TypedModelBuilder<Empty> {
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

    pub(crate) fn into_parts(self) -> (DomainModel, Types) {
        let types = Arc::unwrap_or_clone(self.types);
        (self.model, types)
    }
}

impl<State> TypedModelBuilder<State> {
    #[must_use]
    pub fn entity<T: Entity>(self) -> TypedModelBuilder<Composed> {
        let mut declarations = self.declarations;
        declarations.push(T::declaration());
        let mut types = self.types;
        types.push((
            TypeId::of::<T>(),
            T::IDENTITY,
            AnyObjectArena::decoded::<T> as Decoder,
        ));
        TypedModelBuilder {
            declarations,
            types,
            state: PhantomData,
        }
    }
}

impl TypedModelBuilder<Composed> {
    /// Runs Model Formation over the entities.
    ///
    /// # Errors
    ///
    /// [`ModelIssues`] holds every issue formation raises.
    pub fn build(self) -> Result<TypedModel, ModelIssues> {
        let model = parallax_core::form_model(self.declarations)?;
        let registered: Vec<(TypeId, EntityId, Decoder)> = self
            .types
            .iter()
            .filter_map(|&(type_id, ref identity, decoder)| {
                model
                    .entity(identity)
                    .map(|entity| (type_id, entity.id(), decoder))
            })
            .collect();
        let types = Types {
            entities: registered
                .iter()
                .map(|&(type_id, entity, _)| (type_id, entity))
                .collect(),
            decoders: registered
                .iter()
                .map(|&(_, entity, decoder)| (entity, decoder))
                .collect(),
        };
        Ok(TypedModel {
            model,
            types: Arc::new(types),
        })
    }
}
