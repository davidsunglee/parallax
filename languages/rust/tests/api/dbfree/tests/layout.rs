use parallax::prelude::*;
use parallax::{ColumnType, EntityMetadata, FieldPlacement, FieldPosition, ValueObject};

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
    pub sender: Option<Address>,
    pub tags: Vec<String>,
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

/// Each field of the entity and where its mapping places it: the name of
/// its own column, or its shared document's column and its key there.
fn mapping(entity: EntityMetadata<'_>) -> Vec<(String, String)> {
    let mapping = entity.mapping().unwrap();
    (0..entity.fields().count())
        .map(|position| {
            let field = FieldPosition::new(position);
            let placed = match mapping.placement(field) {
                FieldPlacement::Column(column) => column.name().to_owned(),
                FieldPlacement::DocumentKey { column, key } => format!("{}.{key}", column.name()),
            };
            (entity.field_at(field).name().to_owned(), placed)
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
fn a_mapping_places_each_field_in_its_owners_table() {
    let typed = model();
    let placed = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(field, placed)| ((*field).to_owned(), (*placed).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        mapping(entity(&typed, "CardPayment")),
        placed(&[
            ("amount", "amount"),
            ("id", "id"),
            ("lastFour", "last_four"),
            ("billing", "card_billing"),
        ])
    );
    assert_eq!(
        mapping(entity(&typed, "CashPayment")),
        placed(&[
            ("amount", "amount"),
            ("id", "id"),
            ("billing", "cash_billing")
        ])
    );
    assert_eq!(
        mapping(entity(&typed, "Note")),
        placed(&[
            ("id", "id"),
            ("text", "body.text"),
            ("tags", "body.tags"),
            ("sender", "body.sender"),
        ]),
        "a field its document carries is a key of the shared column"
    );
    assert!(
        entity(&typed, "Payment").mapping().is_none(),
        "an abstract position owns no rows"
    );
}

#[test]
fn only_a_document_table_requires_its_root_to_be_an_object() {
    let typed = model();
    let root = |name| {
        let table = entity(&typed, name).owned_table().unwrap();
        table
            .document_root()
            .map(|column| table.column(column).name().to_owned())
    };
    assert_eq!(root("Note").as_deref(), Some("body"));
    assert_eq!(
        root("Account"),
        None,
        "a value object's own column holds no root"
    );
}
