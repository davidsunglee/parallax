use parallax::BuildError;
use parallax::prelude::*;
use serde::Serialize;

#[derive(ValueObject, Clone, Debug, Serialize)]
pub struct Tag {
    pub label: String,
    pub weight: Option<i64>,
}

#[derive(ValueObject, Clone, Debug, Serialize)]
pub struct Mark {
    pub kind: String,
    pub weight: Option<i64>,
}

#[derive(Entity, Clone, Debug, Serialize)]
#[parallax(namespace = "parallax.compatibility", table = "note")]
pub struct Note {
    #[parallax(primary_key)]
    pub id: i64,
    pub title: String,
    pub body: Option<String>,
    pub tag: Option<Tag>,
    pub marks: Vec<Mark>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Note>().build()
}
