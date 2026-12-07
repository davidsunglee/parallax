use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "customers")]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub display_name: String,
    #[parallax(name = "displayName")]
    pub shown_as: String,
}

fn main() {}
