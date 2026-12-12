use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(CardPayment, Invoice))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(role = abstract_subtype, variants(CardPayment, WalletPayment))]
pub struct OnlinePayment {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub online: OnlinePayment,
}

#[derive(Entity)]
#[parallax(tag_value = "wallet")]
pub struct WalletPayment {
    #[parallax(parent)]
    pub online: OnlinePayment,
}

#[derive(Entity)]
#[parallax(tag_value = "cash")]
pub struct CashPayment {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
