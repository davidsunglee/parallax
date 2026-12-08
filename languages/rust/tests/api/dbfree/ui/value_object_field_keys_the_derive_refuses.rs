use parallax::prelude::*;

#[derive(ValueObject)]
pub struct WithColumn {
    #[parallax(column = "street_col")]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithPrimaryKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(ValueObject)]
pub struct WithKeySequence {
    #[parallax(key_sequence("ids"))]
    pub id: i64,
}

#[derive(ValueObject)]
pub struct WithReadOnly {
    #[parallax(read_only)]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithMaxLength {
    #[parallax(max_length = 20)]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithParent {
    #[parallax(parent)]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithUnknownKey {
    #[parallax(nullable)]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithRepeatedKey {
    #[parallax(name = "road", name = "lane")]
    pub street: String,
}

#[derive(ValueObject)]
pub struct WithInvalidName {
    #[parallax(name = "Street")]
    pub street: String,
}

fn main() {}
