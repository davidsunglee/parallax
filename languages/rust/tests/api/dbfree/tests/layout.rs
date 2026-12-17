use parallax::prelude::*;
use parallax::{
    ColumnType, EntityMetadata, FieldForm, FieldPlacement, FieldPosition, NeutralType, ValueObject,
};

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

#[derive(Entity)]
#[parallax(table = "tenders", storage(document(column = "payload")))]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i32))]
#[parallax(variants(CardTender, CashTender))]
pub struct Tender {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "card")]
pub struct CardTender {
    #[parallax(parent)]
    pub tender: Tender,
    pub detail: String,
}

#[derive(Entity)]
#[parallax(tag_value = "cash")]
pub struct CashTender {
    #[parallax(parent)]
    pub tender: Tender,
    #[parallax(numeric(18, 2))]
    pub detail: Option<parallax::Numeric>,
}

#[derive(Entity)]
#[parallax(strategy = table_per_concrete_subtype, variants(Flat, Lot))]
#[parallax(storage(document(column = "payload")))]
pub struct Listing {
    #[parallax(primary_key)]
    pub id: i64,
    pub title: String,
}

#[derive(Entity)]
#[parallax(table = "flats")]
pub struct Flat {
    #[parallax(parent)]
    pub listing: Listing,
    pub rooms: i32,
}

#[derive(Entity)]
#[parallax(table = "lots")]
pub struct Lot {
    #[parallax(parent)]
    pub listing: Listing,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Account>()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<CashPayment>()
        .entity::<Note>()
        .entity::<Tender>()
        .entity::<CardTender>()
        .entity::<CashTender>()
        .entity::<Listing>()
        .entity::<Flat>()
        .entity::<Lot>()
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
    let note = entity(&typed, "Note");
    let own = |position| {
        let placement = note
            .mapping()
            .unwrap()
            .placement(FieldPosition::new(position));
        placement.column().map(|column| column.name().to_owned())
    };
    assert_eq!((own(0).as_deref(), own(1)), (Some("id"), None));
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

#[test]
fn a_document_family_keeps_its_direct_roles_in_columns_and_every_other_field_in_one_document() {
    let typed = model();
    assert_eq!(
        columns(entity(&typed, "Tender")),
        [
            "id Int64 Identity",
            "kind String Discriminator",
            "version Int32 Domain",
            "payload document Document",
        ],
        "the shared document is never nullable, whichever concretes a row holds"
    );
    assert_eq!(
        mapping(entity(&typed, "CardTender")),
        [
            ("id".to_owned(), "id".to_owned()),
            ("amount".to_owned(), "payload.amount".to_owned()),
            ("version".to_owned(), "version".to_owned()),
            ("detail".to_owned(), "payload.detail".to_owned()),
        ]
    );
    for name in ["Flat", "Lot"] {
        let table = entity(&typed, name).owned_table().unwrap();
        assert_eq!(
            table.document_root().map(|root| table.column(root).name()),
            Some("payload"),
            "{name} lays its fields out in a document of its own table"
        );
    }
    assert_eq!(
        mapping(entity(&typed, "Lot")),
        [
            ("id".to_owned(), "id".to_owned()),
            ("title".to_owned(), "payload.title".to_owned()),
        ]
    );
}

#[test]
fn siblings_read_one_document_key_by_their_own_shapes() {
    let typed = model();
    let detail = |name| {
        let concrete = entity(&typed, name);
        let field = concrete
            .fields()
            .position(|field| field.name() == "detail")
            .map(FieldPosition::new)
            .unwrap();
        let shape = concrete.mapping().unwrap().shape(field);
        let form = match shape.form() {
            FieldForm::Scalar(NeutralType::String) => "string",
            FieldForm::Scalar(NeutralType::Numeric(_)) => "numeric",
            _ => "other",
        };
        (form, shape.nullable())
    };
    assert_eq!(detail("CardTender"), ("string", false));
    assert_eq!(detail("CashTender"), ("numeric", true));
}
