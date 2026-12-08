use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "a", layout(columns))]
pub struct ColumnsLayout {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b", layout(document()))]
pub struct DocumentWithoutColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c", layout(document(column = "")))]
pub struct EmptyColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d", layout(document(name = "body")))]
pub struct UnknownDocumentKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e", layout(document(column = "body", column = "doc")))]
pub struct RepeatedColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f", layout(document(column = "body")), layout(document(column = "doc")))]
pub struct RepeatedLayout {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "g", layout(document(column = "body"), document(column = "doc")))]
pub struct TwoDocuments {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "h", layout())]
pub struct EmptyLayout {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
