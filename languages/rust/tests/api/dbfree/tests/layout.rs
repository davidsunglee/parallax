use parallax::prelude::*;
use parallax::{ColumnType, EntityMetadata, MemberPosition, ValueObject};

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
#[parallax(variants(CardPayment, CashPayment))]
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

/// Each column of the table the entity's declaration supplies, in table
/// order: its name, data type, nullability (`?`) and tier.
fn columns(entity: EntityMetadata<'_>) -> Vec<String> {
    entity
        .owned_table()
        .unwrap()
        .columns()
        .iter()
        .map(|column| {
            let data_type = match column.data_type() {
                ColumnType::Scalar { neutral_type, .. } => format!("{neutral_type:?}"),
                ColumnType::Document => "document".to_owned(),
            };
            let nullable = if column.nullable() { "?" } else { "" };
            format!(
                "{} {data_type}{nullable} {:?}",
                column.name(),
                column.tier()
            )
        })
        .collect()
}

/// Each member of the entity and the name of the column its mapping stores
/// it in, if it has one of its own.
fn mapping(entity: EntityMetadata<'_>) -> Vec<(String, Option<String>)> {
    let mapping = entity.mapping().unwrap();
    entity
        .attributes()
        .enumerate()
        .map(|(position, attribute)| {
            let column = mapping
                .column_of(MemberPosition::new(position))
                .map(|column| mapping.table().column(column).name().to_owned());
            (attribute.name().to_owned(), column)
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
fn a_table_lists_its_columns_in_table_order_by_tier() {
    let typed = model();
    assert_eq!(
        columns(entity(&typed, "Account")),
        [
            "id Int64 Identity",
            "owner String Domain",
            "balance Int64? Domain",
            "in_z Timestamp Temporal",
            "out_z Timestamp Temporal",
            "home document? Document",
        ]
    );
    assert_eq!(
        columns(entity(&typed, "Payment")),
        [
            "id Int64 Identity",
            "kind String Discriminator",
            "amount Int64 Domain",
            "last_four String? Domain",
            "card_billing document? Document",
            "cash_billing document? Document",
        ],
        "a shared table holds every concrete's columns, nullable where a sibling's rows leave one empty"
    );
    assert_eq!(
        columns(entity(&typed, "Note")),
        ["id Int64 Identity", "body document Document"]
    );
    assert!(
        entity(&typed, "CardPayment").owned_table().is_none(),
        "a concrete subtype of a shared table supplies no table of its own"
    );
}

#[test]
fn a_mapping_places_each_member_in_its_owners_table() {
    let typed = model();
    let placed = |pairs: &[(&str, Option<&str>)]| {
        pairs
            .iter()
            .map(|(member, column)| ((*member).to_owned(), column.map(str::to_owned)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        mapping(entity(&typed, "CardPayment")),
        placed(&[
            ("amount", Some("amount")),
            ("id", Some("id")),
            ("lastFour", Some("last_four")),
        ])
    );
    assert_eq!(
        mapping(entity(&typed, "CashPayment")),
        placed(&[("amount", Some("amount")), ("id", Some("id"))])
    );
    assert_eq!(
        mapping(entity(&typed, "Note")),
        placed(&[("id", Some("id")), ("text", None)]),
        "a member its document carries has no column of its own"
    );
    assert!(
        entity(&typed, "Payment").mapping().is_none(),
        "an abstract position owns no rows"
    );
}
