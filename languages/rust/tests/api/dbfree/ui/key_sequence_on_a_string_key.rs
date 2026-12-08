use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "tags")]
pub struct Tag {
    #[parallax(primary_key, key_sequence("tag_id"))]
    pub code: String,
}

fn main() {}
