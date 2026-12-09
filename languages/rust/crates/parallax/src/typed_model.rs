use std::any::TypeId;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

use parallax_core::{DomainModel, EntityDeclaration, EntityId, EntityIdentity, ModelIssues};

use crate::Entity;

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
    types: Arc<HashMap<TypeId, EntityId>>,
}

/// Composes a [`TypedModel`] from its entities. `build()` exists once an
/// entity has been added.
#[derive(Debug)]
pub struct TypedModelBuilder<State = Composed> {
    declarations: Vec<EntityDeclaration>,
    types: Vec<(TypeId, EntityIdentity)>,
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

    pub(crate) fn into_parts(self) -> (DomainModel, HashMap<TypeId, EntityId>) {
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
        types.push((TypeId::of::<T>(), T::IDENTITY));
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
        let types = self
            .types
            .iter()
            .filter_map(|(type_id, identity)| {
                model.entity(identity).map(|entity| (*type_id, entity.id()))
            })
            .collect();
        Ok(TypedModel {
            model,
            types: Arc::new(types),
        })
    }
}
