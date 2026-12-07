use std::marker::PhantomData;

use parallax_core::{DomainModel, EntityDeclaration, ModelIssues};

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
}

/// Composes a [`TypedModel`] from its entities. `build()` exists once an
/// entity has been added.
#[derive(Debug)]
pub struct TypedModelBuilder<State = Composed> {
    declarations: Vec<EntityDeclaration>,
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
            state: PhantomData,
        }
    }

    /// The accepted model, which descriptor export and the drift check read.
    #[must_use]
    pub fn domain_model(&self) -> &DomainModel {
        &self.model
    }
}

impl<State> TypedModelBuilder<State> {
    #[must_use]
    pub fn entity<T: Entity>(self) -> TypedModelBuilder<Composed> {
        TypedModelBuilder {
            declarations: self
                .declarations
                .into_iter()
                .chain([T::declaration()])
                .collect(),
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
        parallax_core::form_model(self.declarations).map(|model| TypedModel { model })
    }
}
