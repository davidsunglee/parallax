use parallax::prelude::*;

pub struct Payment {
    pub id: i64,
}

#[derive(Entity)]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
}

fn main() {}
