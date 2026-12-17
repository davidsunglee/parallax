use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Phone {
    pub number: String,
}

#[derive(ValueObject)]
pub struct Address {
    pub city: String,
    pub phones: Vec<Phone>,
}

#[derive(Entity)]
#[parallax(table = "customers")]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
}

fn main() {
    let _ = Customer::filter(|c| c.shipping.exists_where(|a| a.city.eq("Oslo")));
}
