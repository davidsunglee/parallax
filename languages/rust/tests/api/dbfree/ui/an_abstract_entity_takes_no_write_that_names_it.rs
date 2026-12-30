use parallax::prelude::*;
use parallax::{Node, TransactionContext, Version};

#[derive(Entity)]
#[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i64))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(role = abstract_subtype)]
pub struct OnlinePayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub gateway: String,
}

async fn write(
    tx: &TransactionContext,
    payment: &Node<Payment>,
    online: &Node<OnlinePayment>,
    seen: Version,
) -> Result<(), parallax::Error> {
    tx.insert(Payment { id: 1, amount: 2 }).await?;
    tx.replace(payment.edit(|p| p.amount.set(3))).await?;
    tx.replace(online.edit(|o| o.gateway.set("stripe".to_owned()))).await?;
    let _ = Payment::if_version(1, seen);
    let _ = OnlinePayment::if_version(1, seen);
    Ok(())
}

fn main() {}
