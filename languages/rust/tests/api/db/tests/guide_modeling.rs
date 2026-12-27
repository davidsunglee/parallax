//! The examples of the usage guide's chapter on modeling.

mod common;
mod shop;

use common::stored_rows;
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};

#[test]
fn the_shop_s_structs_declare_the_model_every_page_uses() {
    // example: modeling-customers
    use parallax::prelude::*;
    use parallax::{BuildError, Timestamp};
    use rust_decimal::Decimal;

    #[derive(ValueObject)]
    pub struct Address {
        pub street: String,
        pub city: String,
        pub postcode: Option<String>,
    }

    #[derive(Entity)]
    #[parallax(table = "customer")]
    #[parallax(index("customer_email", attributes(email), unique))]
    #[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at.desc())))]
    pub struct Customer {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 100)]
        pub name: String,
        pub email: Option<String>,
        pub address: Option<Address>,
    }
    // /example

    // example: modeling-orders
    #[derive(Entity)]
    #[parallax(table = "orders", optimistic_locking(version: i64))]
    #[parallax(reverse_of(customer: Customer.orders))]
    #[parallax(one_to_many(lines: OrderLine, join(id = order_id), order_by(line_no)))]
    pub struct Order {
        #[parallax(
            primary_key,
            key_sequence("order_id", batch_size = 50, initial_value = 1000)
        )]
        pub id: i64,
        pub customer_id: i64,
        #[parallax(max_length = 20)]
        pub status: String,
        #[parallax(numeric(10, 2))]
        pub total: Decimal,
        pub placed_at: Timestamp,
        pub note: Option<String>,
    }

    #[derive(Entity)]
    #[parallax(table = "order_line")]
    #[parallax(reverse_of(order: Order.lines))]
    pub struct OrderLine {
        #[parallax(primary_key)]
        pub id: i64,
        pub order_id: i64,
        pub line_no: i32,
        pub product: String,
        pub quantity: i32,
    }
    // /example

    // example: modeling-payments
    #[derive(Entity)]
    #[parallax(table = "payment", strategy = table_per_hierarchy, tag(column = "kind"))]
    #[parallax(variants(CardPayment, BankTransfer))]
    pub struct Payment {
        #[parallax(primary_key)]
        pub id: i64,
        pub order_id: i64,
        #[parallax(numeric(10, 2))]
        pub amount: Decimal,
    }

    #[derive(Entity)]
    #[parallax(tag_value = "card")]
    pub struct CardPayment {
        #[parallax(parent)]
        pub payment: Payment,
        pub last_four: String,
    }

    #[derive(Entity)]
    #[parallax(tag_value = "transfer")]
    pub struct BankTransfer {
        #[parallax(parent)]
        pub payment: Payment,
        pub reference: String,
    }
    // /example

    // example: modeling-prices
    #[derive(Entity)]
    #[parallax(table = "price", temporality = bitemporal)]
    pub struct Price {
        #[parallax(primary_key)]
        pub sku: String,
        #[parallax(numeric(10, 2))]
        pub amount: Decimal,
    }
    // /example

    // example: modeling-model
    pub fn model() -> Result<TypedModel, BuildError> {
        TypedModel::builder()
            .entity::<Customer>()
            .entity::<Order>()
            .entity::<OrderLine>()
            .entity::<Payment>()
            .entity::<CardPayment>()
            .entity::<BankTransfer>()
            .entity::<Price>()
            .build()
    }
    // /example

    model().unwrap();
}

/// The code this file marks as the example `id`, without its indentation.
fn marked(id: &str) -> String {
    let opening = format!("// example: {id}");
    let lines: Vec<_> = include_str!("guide_modeling.rs")
        .lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line))
        .skip_while(|line| *line != opening)
        .skip(1)
        .take_while(|line| *line != "// /example")
        .collect();
    lines.join("\n")
}

#[test]
fn the_shop_s_module_is_the_code_those_examples_show() {
    let declared = [
        "modeling-customers",
        "modeling-orders",
        "modeling-payments",
        "modeling-prices",
        "modeling-model",
    ];
    let module: Vec<_> = include_str!("shop/model.rs").lines().collect();
    assert_eq!(declared.map(marked).join("\n\n"), module.join("\n"));
}

#[test]
fn a_model_without_a_struct_another_names_is_refused() {
    // example: modeling-mistake
    use parallax::BuildError;
    use parallax::prelude::*;

    use crate::shop::Customer;

    fn customers_alone() -> Result<TypedModel, BuildError> {
        TypedModel::builder().entity::<Customer>().build()
    }
    // /example

    assert_eq!(
        customers_alone().unwrap_err().to_string(),
        "model refused, 1 issue:\n  \
         Customer.orders  metamodel-unresolved-entity-reference  \
         no declaration resolves to the entity Order"
    );
}

/// What the server holds of the tables of schema `shop`: each column, and the
/// definition of each constraint, index and sequence. An index is a
/// deployment's to name, so its name is left out.
async fn described(database: &TestDatabase) -> Vec<String> {
    let mut described = Vec::new();
    for query in [
        "select table_name, column_name, udt_name, character_maximum_length, \
         numeric_precision, numeric_scale, datetime_precision, is_nullable \
         from information_schema.columns where table_schema = 'shop'",
        "select conrelid::regclass, case contype when 'p' then '' else conname end, \
         pg_get_constraintdef(oid) from pg_constraint \
         where connamespace = 'shop'::regnamespace",
        "select regexp_replace(indexdef, 'INDEX \\S+', 'INDEX') from pg_indexes \
         where schemaname = 'shop'",
        "select sequencename, data_type, start_value, min_value, max_value, increment_by, cycle \
         from pg_sequences where schemaname = 'shop'",
    ] {
        described.extend(stored_rows(database, query).await);
    }
    described.sort();
    described
}

#[tokio::test]
async fn the_shop_s_script_makes_the_tables_its_model_maps_to() {
    let scripted = shop::database().await;
    let provisioned = provisioner().provision(&PINNED_POSTGRES).await;
    provisioned
        .create_tables(shop::model().unwrap().domain_model(), shop::binding())
        .await;
    let scripted = described(&scripted).await;
    assert!(scripted.len() > 40, "{scripted:#?}");
    assert_eq!(scripted, described(&provisioned).await);
}
