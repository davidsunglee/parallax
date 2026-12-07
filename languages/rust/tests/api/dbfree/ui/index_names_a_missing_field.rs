use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "customers")]
#[parallax(index("customers_email", attributes(emial), unique))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub email: String,
}

fn main() {}
