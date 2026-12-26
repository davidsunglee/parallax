use parallax::prelude::*;
use parallax_case_runner::api_calls::ApiCalls;

use super::super::models::orders::{Order, OrderItem};

pub fn order_whose_items_return_to_it() -> ApiCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.id.eq(1)).include(|o| o.items().order()))
}

pub fn items_sharing_an_order() -> ApiCalls {
    ApiCalls::typed().read(|| {
        OrderItem::filter(|i| i.id.is_in([11_i64, 12]))
            .order_by(|i| i.id.asc())
            .include(|i| i.order().items().order())
    })
}
