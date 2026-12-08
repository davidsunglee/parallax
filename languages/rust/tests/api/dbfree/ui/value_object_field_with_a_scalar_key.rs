use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
}

#[derive(Entity)]
#[parallax(table = "customers")]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(read_only)]
    pub billing: Address,
    #[parallax(max_length = 20)]
    pub shipping: Option<Address>,
    #[parallax(numeric(10, 2))]
    pub billing_history: Vec<Address>,
}

#[derive(ValueObject)]
pub struct Contact {
    pub name: String,
    #[parallax(numeric(10, 2))]
    pub home: Address,
}

#[derive(Entity)]
#[parallax(table = "sites")]
pub struct Site {
    #[parallax(primary_key)]
    pub address: Address,
}

fn main() {}
