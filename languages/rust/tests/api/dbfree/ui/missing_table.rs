use parallax::prelude::*;

#[derive(Entity)]
pub struct Tag {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
