use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "orders")]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Entity)]
#[parallax(table = "a")]
#[parallax(one_to_many(orders: Order))]
pub struct WithoutJoin {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), cascade))]
pub struct UnknownKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c")]
#[parallax(reverse_of(order: Order.id, dependent))]
pub struct DependentReverse {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), join(id = customer_id)))]
pub struct RepeatedJoin {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e")]
#[parallax(one_to_many(orders: Order, join(id = customer_id, id = id)))]
pub struct JoinOfTwoPairs {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by()))]
pub struct EmptyOrdering {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "g")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id.asc().desc())))]
pub struct TwoDirections {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "h")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id.nulls_first().nulls_last())))]
pub struct TwoPlacements {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "i")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id.descending())))]
pub struct UnknownModifier {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "j")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id.desc(true))))]
pub struct ModifierWithArgument {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "k")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id), order_by(id)))]
pub struct RepeatedOrdering {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "l")]
#[parallax(many_to_many(orders: Order, join(id = customer_id)))]
pub struct ManyToMany {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "m")]
#[parallax(reverse_of(order: Order.id, join(id = customer_id)))]
pub struct JoinedReverse {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "n")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), dependent, dependent))]
pub struct RepeatedDependent {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "o")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), name = "a", name = "b"))]
pub struct RepeatedName {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "p")]
#[parallax(one_to_many(orders: Order, join(id = type)))]
pub struct KeywordMember {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
