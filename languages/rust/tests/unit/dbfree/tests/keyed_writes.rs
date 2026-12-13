//! A write of an existing object judged against the model alone, through
//! the judgment preparation runs before it admits what licenses the write.

use std::borrow::Cow;

use parallax_core::{
    AttributeDeclaration, AuthoredMembers, DomainModel, EntityDeclaration, EntityIdentity,
    EntityReference, Inheritance, InheritanceStrategy, NeutralType, PersistenceMode,
    PrimaryKeyGeneration, StatedKey, Value, WriteIntent, form_model, judge_keyed,
};

const PAYMENT: EntityIdentity = EntityIdentity::new(Some("billing"), "Payment");
const CARD: EntityIdentity = EntityIdentity::new(Some("billing"), "Card");
const CASH: EntityIdentity = EntityIdentity::new(Some("billing"), "Cash");
const RATE: EntityIdentity = EntityIdentity::new(Some("billing"), "Rate");

/// Card and cash payments in one shared table, and read-only rates.
fn billing() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let member = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let concrete = |identity, tag, attribute| {
        EntityDeclaration::new(identity)
            .attributes([member(attribute)])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(PAYMENT),
                tag_value: Some(Cow::Borrowed(tag)),
            }))
    };
    form_model(vec![
        EntityDeclaration::new(PAYMENT)
            .table(Some("payment"))
            .attributes([key(), member("amount")])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerHierarchy {
                    tag_column: Cow::Borrowed("kind"),
                },
            ))),
        concrete(CARD, "card", "network"),
        concrete(CASH, "cash", "tendered"),
        EntityDeclaration::new(RATE)
            .table(Some("rate"))
            .persistence(Some(PersistenceMode::ReadOnly))
            .attributes([key(), member("label")]),
    ])
    .unwrap()
}

fn amending(members: &[(&str, Value)]) -> WriteIntent<'static> {
    let members: Vec<(String, Value)> = members
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    WriteIntent::Amend(Box::new(move |_| Ok(AuthoredMembers::ByName(members))))
}

fn refusal(entity: &EntityIdentity, key: Value, intent: WriteIntent<'_>) -> &'static str {
    let model = billing();
    judge_keyed(model.entity(entity).unwrap(), StatedKey::Wire(key), intent)
        .unwrap_err()
        .code()
}

#[test]
fn a_member_of_a_sibling_subtype_is_refused() {
    assert_eq!(
        refusal(
            &CARD,
            Value::Int64(10),
            amending(&[("tendered", Value::String("25.00".to_owned()))])
        ),
        "subtype-write-sibling-attribute"
    );
}

#[test]
fn a_read_only_target_is_refused_before_its_key_and_payload() {
    assert_eq!(
        refusal(
            &RATE,
            Value::Null,
            amending(&[("undeclared", Value::Int64(1))])
        ),
        "read-only-write-target"
    );
}

#[test]
fn an_amendment_assigning_the_key_is_refused() {
    assert_eq!(
        refusal(
            &CARD,
            Value::Int64(10),
            amending(&[("id", Value::Int64(11))])
        ),
        "write-attribute-not-assignable"
    );
}

#[test]
fn an_amendment_assigning_nothing_asks_nothing() {
    let model = billing();
    let card = model.entity(&CARD).unwrap();
    let judged = |intent| judge_keyed(card, StatedKey::Wire(Value::Int64(10)), intent).unwrap();

    assert!(judged(amending(&[])).is_none());
    assert!(judged(amending(&[("network", Value::String("visa".to_owned()))])).is_some());
}
