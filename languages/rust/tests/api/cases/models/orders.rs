use parallax::prelude::*;
use parallax::{BuildError, Date, Numeric};

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "orders")]
#[parallax(one_to_many(items: OrderItem, join(id = order_id), dependent, order_by(id.desc())))]
#[parallax(one_to_many(statuses: OrderStatus, join(id = order_id), dependent))]
#[parallax(one_to_many(tags: OrderTag, join(id = order_id), order_by(priority.desc(), label)))]
#[parallax(one_to_many(items_by_ship_date: OrderItem, join(id = order_id), order_by(shipped_on)))]
#[parallax(one_to_many(
    notes_asc_nulls_first: OrderNote,
    join(id = order_id),
    order_by(resolved_on.asc().nulls_first())
))]
#[parallax(one_to_many(
    notes_desc_nulls_last: OrderNote,
    join(id = order_id),
    order_by(resolved_on.desc())
))]
#[parallax(one_to_many(
    notes_desc_nulls_first: OrderNote,
    join(id = order_id),
    order_by(resolved_on.desc().nulls_first())
))]
#[parallax(index("orders_sku", attributes(sku)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 255)]
    pub name: String,
    #[parallax(max_length = 32)]
    pub sku: Option<String>,
    pub qty: i32,
    #[parallax(numeric(18, 2))]
    pub price: Numeric,
    pub active: bool,
    pub ordered_on: Date,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "order_item")]
#[parallax(reverse_of(order: Order.items))]
#[parallax(one_to_many(
    statuses: OrderStatus,
    join(id = order_item_id),
    dependent,
    order_by(code)
))]
#[parallax(index("order_item_order_id", attributes(order_id)))]
pub struct OrderItem {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    #[parallax(max_length = 32)]
    pub sku: String,
    pub quantity: i32,
    pub shipped_on: Option<Date>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "order_status")]
#[parallax(reverse_of(order: Order.statuses))]
#[parallax(reverse_of(order_item: OrderItem.statuses))]
#[parallax(index("order_status_order_id", attributes(order_id)))]
pub struct OrderStatus {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub order_item_id: Option<i64>,
    #[parallax(max_length = 16)]
    pub code: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "order_tag")]
#[parallax(reverse_of(order: Order.tags))]
#[parallax(index("order_tag_order_id", attributes(order_id)))]
pub struct OrderTag {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    #[parallax(max_length = 32)]
    pub label: String,
    pub priority: i32,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "order_note")]
#[parallax(index("order_note_order_id", attributes(order_id)))]
pub struct OrderNote {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    #[parallax(max_length = 32)]
    pub body: String,
    pub resolved_on: Option<Date>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<OrderItem>()
        .entity::<OrderStatus>()
        .entity::<OrderTag>()
        .entity::<OrderNote>()
        .build()
}
