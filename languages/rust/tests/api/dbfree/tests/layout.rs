use parallax::prelude::*;
use parallax::{ColumnTier, EntityMetadata, SlotContributor, ValueObject};

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
}

#[derive(Entity)]
#[parallax(table = "accounts", temporality = transaction_time)]
pub struct Account {
    pub owner: String,
    #[parallax(primary_key)]
    pub id: i64,
    pub home: Option<Address>,
    pub balance: Option<i64>,
}

#[derive(Entity)]
#[parallax(table = "payments")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
pub struct Payment {
    pub amount: i64,
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub last_four: String,
    #[parallax(column = "card_billing")]
    pub billing: Address,
}

#[derive(Entity)]
#[parallax(tag_value = "cash")]
pub struct CashPayment {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(column = "cash_billing")]
    pub billing: Address,
}

#[derive(Entity)]
#[parallax(table = "notes", storage(document(column = "body")))]
pub struct Note {
    #[parallax(primary_key)]
    pub id: i64,
    pub text: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Account>()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<CashPayment>()
        .entity::<Note>()
        .build()
        .unwrap()
}

/// Each column of the entity's layout in table order: its name, tier,
/// nullability, and what contributes it, an attribute by name.
fn columns(entity: EntityMetadata<'_>) -> Vec<(String, ColumnTier, bool, String)> {
    entity
        .layout()
        .unwrap()
        .columns()
        .iter()
        .map(|slot| {
            let contributor = match slot.contributor() {
                SlotContributor::Attribute(member) => entity.member(*member).name().to_owned(),
                SlotContributor::ValueObject(name) => format!("value object {name}"),
                SlotContributor::Discriminator => "discriminator".to_owned(),
                SlotContributor::Document => "document".to_owned(),
            };
            (
                slot.column().to_owned(),
                slot.tier(),
                slot.nullable(),
                contributor,
            )
        })
        .collect()
}

fn entity<'m>(typed: &'m TypedModel, name: &str) -> EntityMetadata<'m> {
    typed
        .domain_model()
        .entities()
        .find(|entity| entity.identity().name() == name)
        .unwrap()
}

#[test]
fn a_layout_lists_its_columns_in_table_order_by_tier() {
    let typed = model();
    let named = |(column, tier, nullable, contributor): (&str, ColumnTier, bool, &str)| {
        (column.to_owned(), tier, nullable, contributor.to_owned())
    };
    assert_eq!(
        columns(entity(&typed, "Account")),
        [
            ("id", ColumnTier::Identity, false, "id"),
            ("owner", ColumnTier::Domain, false, "owner"),
            ("balance", ColumnTier::Domain, true, "balance"),
            ("in_z", ColumnTier::Temporal, false, "txStart"),
            ("out_z", ColumnTier::Temporal, false, "txEnd"),
            ("home", ColumnTier::Document, true, "value object home"),
        ]
        .map(named)
    );
    assert_eq!(
        columns(entity(&typed, "CardPayment")),
        [
            ("id", ColumnTier::Identity, false, "id"),
            ("kind", ColumnTier::Discriminator, false, "discriminator"),
            ("amount", ColumnTier::Domain, false, "amount"),
            ("last_four", ColumnTier::Domain, true, "lastFour"),
            (
                "card_billing",
                ColumnTier::Document,
                true,
                "value object billing"
            ),
        ]
        .map(named)
    );
    assert_eq!(
        columns(entity(&typed, "CashPayment")),
        [
            ("id", ColumnTier::Identity, false, "id"),
            ("kind", ColumnTier::Discriminator, false, "discriminator"),
            ("amount", ColumnTier::Domain, false, "amount"),
            (
                "cash_billing",
                ColumnTier::Document,
                true,
                "value object billing"
            ),
        ]
        .map(named)
    );
    assert_eq!(
        columns(entity(&typed, "Note")),
        [
            ("id", ColumnTier::Identity, false, "id"),
            ("body", ColumnTier::Document, false, "document"),
        ]
        .map(named)
    );
}
