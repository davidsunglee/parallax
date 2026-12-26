use parallax::prelude::*;
use parallax::{Numeric, TypedQuery};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::orders::{
    Order, OrderFields, OrderItem, OrderItemFields, OrderItemRelationships, OrderRelationships,
};

/// The writes and relationships of an order and of its items.
fn objects() -> TypedCalls {
    let orders = EntityCalls::new(
        |ids| Order::filter(|o| o.id.is_in(ids)),
        |row| {
            Ok(Order {
                id: row.get("id")?,
                name: row.get("name")?,
                sku: row.get("sku")?,
                qty: row.get("qty")?,
                price: row.get("price")?,
                active: row.get("active")?,
                ordered_on: row.get("orderedOn")?,
            })
        },
        |draft, row| {
            row.assign("name", &mut draft.name)?;
            row.assign("sku", &mut draft.sku)?;
            row.assign("qty", &mut draft.qty)?;
            row.assign("price", &mut draft.price)?;
            row.assign("active", &mut draft.active)?;
            row.assign("orderedOn", &mut draft.ordered_on)
        },
    );
    let items = EntityCalls::new(
        |ids| OrderItem::filter(|i| i.id.is_in(ids)),
        |row| {
            Ok(OrderItem {
                id: row.get("id")?,
                order_id: row.get("orderId")?,
                sku: row.get("sku")?,
                quantity: row.get("quantity")?,
                shipped_on: row.get("shippedOn")?,
            })
        },
        |draft, row| {
            row.assign("orderId", &mut draft.order_id)?;
            row.assign("sku", &mut draft.sku)?;
            row.assign("quantity", &mut draft.quantity)?;
            row.assign("shippedOn", &mut draft.shipped_on)
        },
    );
    ApiCalls::typed()
        .objects(
            orders
                .follow("items", OrderRelationships::items)
                .follow("statuses", OrderRelationships::statuses),
        )
        .objects(items.follow("order", OrderItemRelationships::order))
}

fn order(id: i64) -> TypedQuery<Order> {
    Order::filter(|o| o.id.eq(id))
}

pub fn first_order() -> TypedCalls {
    objects().read(|| order(1))
}

pub fn third_order() -> TypedCalls {
    objects().read(|| order(3))
}

pub fn first_order_with_its_items() -> TypedCalls {
    objects().read(|| order(1).include(OrderFields::items))
}

pub fn first_order_then_the_items_left() -> TypedCalls {
    first_order_with_its_items().read_step(3, || OrderItem::filter(|i| i.order_id.eq(1)))
}

pub fn third_order_with_its_items() -> TypedCalls {
    objects().read(|| order(3).include(OrderFields::items))
}

pub fn first_item_with_its_order() -> TypedCalls {
    objects().read(|| OrderItem::filter(|i| i.id.eq(11)).include(OrderItemFields::order))
}

pub fn order_whose_items_return_to_it() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.id.eq(1)).include(|o| o.items().order()))
}

/// The lower bound of the range is above its upper one.
pub fn orders_in_an_inverted_price_range() -> TypedCalls {
    let price = |amount: &str| amount.parse::<Numeric>().unwrap();
    ApiCalls::typed()
        .read(move || Order::filter(|o| o.price.between(price("50.75"), price("20.00"))))
}

pub fn items_sharing_an_order() -> TypedCalls {
    ApiCalls::typed().read(|| {
        OrderItem::filter(|i| i.id.is_in([11_i64, 12]))
            .order_by(|i| i.id.asc())
            .include(|i| i.order().items().order())
    })
}
