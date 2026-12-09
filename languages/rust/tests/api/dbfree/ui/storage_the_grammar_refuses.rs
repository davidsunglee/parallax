use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "a", storage(columns))]
pub struct ColumnsStorage {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b", storage(document()))]
pub struct DocumentWithoutColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c", storage(document(column = "")))]
pub struct EmptyColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d", storage(document(name = "body")))]
pub struct UnknownDocumentKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e", storage(document(column = "body", column = "doc")))]
pub struct RepeatedColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f", storage(document(column = "body")), storage(document(column = "doc")))]
pub struct RepeatedStorage {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "g", storage(document(column = "body"), document(column = "doc")))]
pub struct TwoDocuments {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "h", storage())]
pub struct EmptyStorage {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
