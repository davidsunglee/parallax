//! Derived entities compile in a crate that holds generated code to the
//! strictest lint levels an application may choose.
#![forbid(non_camel_case_types)]
#![deny(missing_docs, private_bounds, private_interfaces, unreachable_pub)]
#![deny(clippy::pedantic)]

use parallax::prelude::*;
use parallax::{EntityIdentity, TypedModel};
use rust_decimal::Decimal;

/// A postal address.
#[derive(ValueObject)]
pub struct Address {
    /// The street.
    pub street: String,
    /// The postal code.
    #[parallax(name = "postCode")]
    pub zip: Option<String>,
    /// Where the address is.
    pub point: Option<GeoPoint>,
}

/// A point on the globe.
#[derive(ValueObject)]
pub struct GeoPoint {
    /// The latitude.
    #[parallax(numeric(9, 6))]
    pub latitude: Decimal,
    /// The longitude.
    #[parallax(numeric(9, 6))]
    pub longitude: Decimal,
}

/// A branch.
#[derive(Entity)]
#[parallax(namespace = "bank", table = "branches", temporality = bitemporal)]
#[parallax(one_to_many(targets: BranchTypes, join(id = branch_id), order_by(code.desc())))]
#[parallax(many_to_one(parent_branch: Self, join(parent_id = id)))]
#[parallax(index("branches_code", attributes(code), unique))]
pub struct Branch {
    /// The key.
    #[parallax(primary_key)]
    pub id: i64,
    /// The code.
    pub code: String,
    /// The branch this one reports to.
    pub parent_id: Option<i64>,
    /// Where the branch is.
    pub address: Address,
    /// Where the branch was.
    #[parallax(column = "past_addresses")]
    pub history: Vec<Address>,
}

/// An entity whose name is the one a branch's helpers would take beside
/// `Branch`.
#[derive(Entity)]
#[parallax(
    namespace = "bank",
    table = "branch_types",
    storage(document(column = "body"))
)]
#[parallax(reverse_of(branch: Branch.targets))]
pub struct BranchTypes {
    /// The key.
    #[parallax(primary_key, key_sequence("branch_type_id", batch_size = 10))]
    pub id: i64,
    /// The branch.
    pub branch_id: i64,
    /// The code.
    pub code: String,
    /// The mailing address, resident in the document.
    pub mailing: Option<Address>,
}

/// A teller, reaching a counter less visible than itself.
#[derive(Entity)]
#[parallax(namespace = "bank", table = "tellers")]
#[parallax(reverse_of(counter: Counter.tellers))]
pub struct Teller {
    /// The key.
    #[parallax(primary_key)]
    pub id: i64,
    /// The counter.
    pub counter_id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "bank", table = "counters")]
#[parallax(one_to_many(tellers: Teller, join(id = counter_id)))]
pub(crate) struct Counter {
    #[parallax(primary_key)]
    pub(crate) id: i64,
}

/// An account at the root of a hierarchy table.
#[derive(Entity)]
#[parallax(namespace = "bank", table = "accounts", optimistic_locking(version: i64))]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(SavingsAccount))]
pub struct Account {
    /// The key.
    #[parallax(primary_key)]
    pub id: i64,
    /// The balance.
    #[parallax(numeric(18, 2))]
    pub balance: Decimal,
}

/// An account held online.
#[derive(Entity)]
#[parallax(namespace = "bank", role = abstract_subtype, variants(SavingsAccount))]
pub struct OnlineAccount {
    /// The account.
    #[parallax(parent)]
    pub account: Account,
    /// The login.
    pub login: String,
}

/// A savings account.
#[derive(Entity)]
#[parallax(namespace = "bank", tag_value = "savings")]
#[parallax(many_to_one(branch: Branch, join(branch_id = id)))]
pub struct SavingsAccount {
    /// The online account.
    #[parallax(parent)]
    pub online: OnlineAccount,
    /// The branch.
    pub branch_id: i64,
}

#[expect(
    dead_code,
    reason = "the test forms a model from these declarations and builds no object"
)]
mod ledger {
    use parallax::Entity;

    #[derive(Entity)]
    #[parallax(namespace = "ledger", temporality = transaction_time)]
    #[parallax(strategy = table_per_concrete_subtype, variants(Credit))]
    pub(crate) struct Entry {
        #[parallax(primary_key)]
        pub(crate) id: i64,
        pub(crate) memo: Option<Memo>,
    }

    #[derive(parallax::ValueObject)]
    pub(crate) struct Memo {
        pub(crate) text: String,
    }

    #[derive(Entity)]
    #[parallax(namespace = "ledger", table = "credits")]
    pub(crate) struct Credit {
        #[parallax(parent)]
        pub(crate) entry: Entry,
        pub(crate) amount: i64,
    }
}

#[test]
fn every_construct_the_derive_supports_forms_a_model_under_strict_lints() {
    let _: parallax::ToMany<Branch, BranchTypes> = Branch::FIELDS.targets();
    let _: parallax::ToOne<Branch, Branch> = Branch::FIELDS.parent_branch();
    let _: parallax::ToOne<BranchTypes, Branch> = BranchTypes::FIELDS.branch();
    let _: parallax::ToOne<Teller, Counter> = Teller::FIELDS.counter();
    let model = TypedModel::builder()
        .entity::<Branch>()
        .entity::<BranchTypes>()
        .entity::<Teller>()
        .entity::<Counter>()
        .entity::<Account>()
        .entity::<OnlineAccount>()
        .entity::<SavingsAccount>()
        .entity::<ledger::Entry>()
        .entity::<ledger::Credit>()
        .build()
        .unwrap();
    assert!(
        model
            .domain_model()
            .entity(&EntityIdentity::new(Some("bank"), "BranchTypes"))
            .is_some()
    );
}
