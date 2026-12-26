use parallax::prelude::*;
use parallax::{Numeric, Predicate, TypedQuery};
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

fn price(amount: &str) -> Numeric {
    amount.parse().unwrap()
}

/// The lower bound of the range is above its upper one.
pub fn orders_in_an_inverted_price_range() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.price.between(price("50.75"), price("20.00"))))
}

pub fn items_sharing_an_order() -> TypedCalls {
    ApiCalls::typed().read(|| {
        OrderItem::filter(|i| i.id.is_in([11_i64, 12]))
            .order_by(|i| i.id.asc())
            .include(|i| i.order().items().order())
    })
}

pub fn orders_with_a_large_item() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.items().any(|i| i.quantity.ge(4))))
}

pub fn active_orders_without_an_item() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.items().is_empty().and(o.active.eq(true))))
}

pub fn orders_without_a_tracked_item() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.items().none(|i| i.statuses().not_empty())))
}

pub fn two_orders_by_sku() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Order::all()
            .order_by(|o| o.sku.desc().nulls_last())
            .limit(2)
    })
}

pub fn orders_sorted_twice_by_quantity() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Order::all().order_by(|o| (o.qty.desc(), o.name.asc(), o.qty.asc().nulls_first())))
}

pub fn orders_of_another_quantity() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.qty.ne(20)))
}

pub fn orders_in_a_price_range() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.price.between(price("20.00"), price("50.75"))))
}

pub fn orders_with_a_sku() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.is_not_null()))
}

pub fn orders_like_a_sku() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.like("A-%")))
}

pub fn orders_unlike_a_sku() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.not_like("A-%")))
}

pub fn orders_whose_sku_contains_a_wildcard() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.contains("50%")))
}

pub fn orders_named_ada_in_any_case() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.name.ignoring_case().like("ada")))
}

pub fn orders_beside_three_keys() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.id.not_in([1_i64, 2, 42])))
}

pub fn orders_of_an_extreme_quantity() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.qty.lt(10).or(o.qty.gt(25))))
}

pub fn no_orders() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|_| Predicate::never()))
}

pub fn large_orders_and_small_active_ones() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Order::filter(|o| o.qty.ge(25).or(o.qty.le(5).and(o.active.eq(true)))))
}

pub fn orders_beside_two_skus() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.not_in(["A-100", "B-200"])))
}

pub fn orders_not_among_no_skus() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.sku.is_in(Vec::<String>::new()).not()))
}

pub fn orders_active_first_then_by_sku() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Order::all().order_by(|o| (o.active.desc(), o.sku.asc().nulls_first())))
}

pub fn orders_whose_items_return_past_them() -> TypedCalls {
    ApiCalls::typed().read(|| Order::all().include(|o| o.items().order().items()))
}

pub fn orders_containing_a_name_in_any_case() -> TypedCalls {
    objects().read(|| Order::filter(|o| o.name.ignoring_case().contains("\u{39f}\u{3a3}")))
}

pub fn an_item() -> TypedCalls {
    objects().read(|| OrderItem::filter(|i| i.id.eq(21)))
}
