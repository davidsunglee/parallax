#![allow(dead_code)]

#[path = "../../cases/models/account.rs"]
mod account;
#[path = "../../cases/models/customer.rs"]
mod customer;
#[path = "../../cases/models/position.rs"]
mod position;
#[path = "../../cases/models/predicate_traversal.rs"]
mod predicate_traversal;

use account::Account;
use customer::{Address, Customer};
use parallax::prelude::*;
use parallax::{Node, Numeric, Timestamp, TxnContext};
use position::Position;
use predicate_traversal::{Car, Pet, Vehicle};

/// A member the framework owns, assigned.
fn framework_owned(account: &Node<Account>, position: &Node<Position>, at: Timestamp) {
    let _ = account.edit(|a| a.version.set(2));
    let _ = position.edit(|p| p.tx_start.set(at));
    let _ = position.edit(|p| p.tx_end.set(at));
    let _ = position.edit(|p| p.valid_start.set(at));
    let _ = position.edit(|p| p.valid_end.set(at));
}

/// A literal of another type than its member's.
fn mistyped(account: &Node<Account>) {
    let _ = account.edit(|a| a.balance.set("5.00"));
    let _ = Account::if_version("bad-key", account.version());
}

/// A key left out, null, or past its type.
fn keyed_amiss(owner: String, balance: Numeric) {
    let _ = Account { owner, balance };
    let _ = Account { id: None, owner, balance };
    let _ = Account { id: 9_223_372_036_854_775_808_i128, owner, balance };
}

/// A member left out, null, of the wrong kind, or undeclared.
fn shaped_amiss(vehicle: Vehicle, name: String, balance: Numeric) {
    let _ = Account { id: 7, owner: name, balance, version: 1 };
    let _ = Car { vehicle, seats: Some(4), gears: 3 };
    let _ = Car { vehicle, seats: Some(4), tag_value: "car" };
    let _ = Address { city: None, geo: None, phones: Vec::new() };
    let _ = Address { street: None, city: None, geo: None, phones: Vec::new() };
    let _ = Address { street: name, city: None, geo: None, phones: 555 };
    let _ = Address { street: name, city: None, geo: None, phones: vec![555] };
    let _ = Customer { id: 1, name, address: Some("1 Main St") };
}

async fn abstractly(tx: &TxnContext, pet: Pet) {
    let _ = tx.insert(pet).await;
}

fn main() {}
