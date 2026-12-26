#![allow(dead_code)]

#[path = "../../cases/models/animal.rs"]
mod animal;
#[path = "../../cases/models/contact.rs"]
mod contact;
#[path = "../../cases/models/customer.rs"]
mod customer;
#[path = "../../cases/models/orders.rs"]
mod orders;
#[path = "../../cases/models/position.rs"]
mod position;
#[path = "../../cases/models/predicate_collections.rs"]
mod predicate_collections;
#[path = "../../cases/models/scalar_collections.rs"]
mod scalar_collections;

use animal::{Animal, Cat, Dog, Person, WildBoar};
use contact::Contact;
use customer::Customer;
use orders::{Order, OrderItem};
use parallax::prelude::*;
use parallax::{Latest, Predicate, ScopedDatabase};
use position::Position;
use predicate_collections::Basket;
use scalar_collections::CollectionTwinItem;

async fn position_without_valid_time(db: &ScopedDatabase) {
    let _ = db.find(Position::all().tx_time(Latest)).await;
}

fn main() {
    // An attribute of an entity the query does not reach.
    let _ = Animal::all().order_by(|_| Person::FIELDS.name.asc());
    let _ = Animal::filter(|_| Person::FIELDS.name.eq("Ada"));
    let _ = Order::filter(|_| OrderItem::FIELDS.sku.eq("SKU-1"));
    // A subtype's attribute outside a narrowing to it, its own or inherited.
    let _ = Animal::filter(|a| a.bark_volume.gt(5));
    let _ = Animal::filter(|_| Dog::FIELDS.name.eq("Rex"));
    // A narrowing outside what the relationship reaches, and one of the result.
    let _ = Person::filter(|p| p.pets().any(|pet| pet.is_a::<WildBoar>()));
    let _ = Animal::all().narrow::<Dog>();
    // A narrowing or a guard naming two subtypes.
    let _ = Person::all().include(|p| p.pets().narrow::<(Cat, Dog)>());
    let _ = Animal::all().include_for::<(Cat, Dog)>(|a| a.owner());
    // A Sort Key without a direction.
    let _ = Order::all().order_by(|o| o.sku);
    // A null check of a member that is never null.
    let _ = Order::filter(|o| o.name.is_null());
    // A path that crosses a list or a to-many relationship unquantified.
    let _ = Customer::filter(|c| c.address.phones.r#type.eq("home"));
    let _ = Order::filter(|o| o.items().sku.eq("A-100"));
    // A member of the wrong kind, or none.
    let _ = Order::filter(|o| o.items().exists());
    let _ = Customer::filter(|c| c.address.geo.exists_where(|g| g.country.eq("US")));
    let _ = Customer::filter(|c| c.address.any(|_| Predicate::always()));
    let _ = Customer::filter(|c| c.contact.city.eq("Oslo"));
    let _ = Customer::all().include(|c| c.address);
    // A subject of another scope, or the element of no quantifier.
    let _ = Order::filter(|o| o.items().any(|_| o.name.eq("Ada")));
    let _ = Basket::filter(|b| b.owner().exists_where(|_| b.label.eq("one")));
    let _ = CollectionTwinItem::filter(|c| {
        let mut element = Predicate::never();
        let _: Predicate<CollectionTwinItem> = c.tags.any(|tag| {
            element = tag.eq("urgent");
            Predicate::always()
        });
        element
    });
    // A list compared or sorted whole.
    let _ = CollectionTwinItem::filter(|c| c.tags.eq("urgent"));
    let _ = CollectionTwinItem::filter(|c| c.detail.labels.eq("x"));
    let _ = CollectionTwinItem::all().order_by(|c| c.counts.asc());
    // A string operator on a number or a date, and an operand of another type.
    let _ = Customer::filter(|c| c.address.geo.elevation.starts_with("1"));
    let _ = Contact::filter(|c| c.address.phones.any(|p| p.expires.starts_with("2024")));
    let _ = Contact::filter(|c| c.address.phones.any(|p| p.expires.ends_with("-01")));
    let _ = Customer::filter(|c| c.address.city.eq(42));
    let _ = Customer::filter(|c| c.address.phones.any(|p| p.number.between(42, 7)));
}
