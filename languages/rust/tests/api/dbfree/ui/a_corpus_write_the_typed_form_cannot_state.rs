#![allow(dead_code)]

#[path = "../../cases/models/account.rs"]
mod account;
#[path = "../../cases/models/animal.rs"]
mod animal;
#[path = "../../cases/models/contact.rs"]
mod contact;
#[path = "../../cases/models/position.rs"]
mod position;
#[path = "../../cases/models/shipment.rs"]
mod shipment;

use std::collections::BTreeMap;

use account::Account;
use animal::{Dog, Pet};
use contact::{Address, Contact, Geo, Phone, Point};
use parallax::prelude::*;
use parallax::{Node, Numeric, Timestamp, TransactionContext, Version};
use position::Position;
use shipment::Shipment;

/// A member the framework owns, assigned.
fn framework_owned(account: &Node<Account>, position: &Node<Position>, at: Timestamp) {
    let _ = account.edit(|a| a.version.set(2));
    let _ = position.edit(|p| p.tx_start.set(at));
    let _ = position.edit(|p| p.tx_end.set(at));
    let _ = position.edit(|p| p.valid_start.set(at));
    let _ = position.edit(|p| p.valid_end.set(at));
}

/// A target's key null, left out, or of another type.
fn aimed_amiss(seen: Version, at: Timestamp) {
    let _ = Account::if_version(None, seen);
    let _ = Position::if_tx_start(None, at);
    let _ = Account::if_version(seen);
    let _ = Account::if_version("bad-key", seen);
}

/// An inserted key left out, null, of another type, or past its own.
fn keyed_amiss(name: String) {
    let _ = Contact { name, address: None };
    let _ = Contact { id: None, name, address: None };
    let _ = Contact { id: "five", name, address: None };
    let _ = Contact { id: 9_223_372_036_854_775_808_i128, name, address: None };
}

/// A member's value of another type than its field's.
fn mistyped(account: &Node<Account>, city: String, geo: Geo) {
    let _ = account.edit(|a| a.balance.set(BTreeMap::from([("increment", 5)])));
    let _ = Address { street: 42, city, geo, phones: Vec::new() };
}

/// A required member left out, at each depth.
fn left_out(text: String, point: Point, phones: Vec<Phone>) {
    let _ = Contact { id: 1, address: None };
    let _ = Shipment { id: 5, name: text };
    let _ = Address { street: text, city: text, phones };
    let _ = Address { city: text, geo: Geo { country: text, point }, phones };
    let _ = Geo { point };
    let _ = Point { lon: 5.3 };
}

/// A value object or a list of them, stated in another form.
fn misshapen(text: String, geo: Geo) {
    let _ = Contact { id: 1, name: text, address: Some("1 Main St") };
    let _ = Address { street: text, city: text, geo, phones: "555" };
    let _ = Address { street: text, city: text, geo, phones: vec!["555"] };
}

/// A member the struct does not declare: the version, a sibling subtype's, or
/// what the framework tells a subtype by.
fn undeclared(dog: &Node<Dog>, pet: Pet, owner: String, balance: Numeric) {
    let _ = Account { id: 7, owner, balance, version: 1 };
    let _ = Dog { pet, bark_volume: None, indoor: Some(true) };
    let _ = dog.edit(|d| d.indoor.set(true));
    let _ = Dog { pet, bark_volume: None, tag_value: "dog" };
    let _ = Dog { pet, bark_volume: None, _type: "parallax.compatibility.Dog" };
}

async fn abstractly(tx: &TransactionContext, pet: Pet) {
    let _ = tx.insert(pet).await;
}

fn main() {}
