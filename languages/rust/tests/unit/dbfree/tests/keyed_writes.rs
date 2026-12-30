//! A write of an existing object judged against the model alone, through
//! the judgment preparation runs before it admits what licenses the write.

use std::borrow::Cow;

use parallax_core::{
    Assignments, AttributeDeclaration, AuthoredPayload, DocumentValue, DomainModel,
    EntityDeclaration, EntityIdentity, EntityReference, FieldPosition, FieldValue, Inheritance,
    InheritanceStrategy, Multiplicity, NeutralType, PersistenceMode, PrimaryKeyGeneration,
    StatedKey, Value, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource, WireInputs, WriteIntent, form_model, judge_keyed,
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
    let field = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let concrete = |identity, tag, attribute| {
        EntityDeclaration::new(identity)
            .attributes([field(attribute)])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(PAYMENT),
                tag_value: Some(Cow::Borrowed(tag)),
            }))
    };
    form_model(vec![
        EntityDeclaration::new(PAYMENT)
            .table(Some("payment"))
            .attributes([key(), field("amount")])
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
            .attributes([key(), field("label")]),
    ])
    .unwrap()
}

fn amending(fields: &[(&str, Value)]) -> WriteIntent<'static> {
    let fields = fields
        .iter()
        .fold(WireInputs::default(), |inputs, (name, value)| {
            inputs.set(*name, value.clone())
        });
    WriteIntent::Amend(Box::new(move |entity| {
        Assignments::judged(entity, AuthoredPayload::Wire(fields))
    }))
}

fn refusal(entity: &EntityIdentity, key: Value, intent: WriteIntent<'_>) -> &'static str {
    let model = billing();
    judge_keyed(model.entity(entity).unwrap(), StatedKey::Wire(key), intent)
        .unwrap_err()
        .code()
}

#[test]
fn a_field_of_a_sibling_subtype_is_refused() {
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

const SHOPPER: EntityIdentity = EntityIdentity::new(Some("billing"), "Shopper");

/// A shopper with a name, codes, a required address of one street, and
/// previous addresses.
fn shoppers() -> DomainModel {
    let street = || {
        ValueObjectSource::Inline(Box::new(ValueObjectDeclaration::new(
            [ValueObjectAttributeDeclaration::new(
                "street",
                NeutralType::String,
                false,
                Multiplicity::One,
            )],
            [],
        )))
    };
    form_model(vec![
        EntityDeclaration::new(SHOPPER)
            .table(Some("shopper"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("name", NeutralType::String, None),
                AttributeDeclaration::new("codes", NeutralType::String, None)
                    .multiplicity(Multiplicity::Many),
            ])
            .value_objects([
                ValueObjectOccurrence::new("address", None, Multiplicity::One, false, street()),
                ValueObjectOccurrence::new("previous", None, Multiplicity::Many, false, street()),
            ]),
    ])
    .unwrap()
}

/// The code a Typed amendment of shopper 1 assigning `value` to the field
/// at `field` is refused with.
fn typed_refusal(field: usize, value: FieldValue) -> &'static str {
    let model = shoppers();
    let intent = WriteIntent::Amend(Box::new(move |entity| {
        let payload = AuthoredPayload::Typed(vec![(FieldPosition::new(field), Ok(value))]);
        Assignments::judged(entity, payload)
    }));
    judge_keyed(
        model.entity(&SHOPPER).unwrap(),
        StatedKey::Wire(Value::Int64(1)),
        intent,
    )
    .unwrap_err()
    .code()
}

#[test]
fn a_typed_value_of_another_form_than_its_field_or_holding_no_value_it_requires_is_refused() {
    let street =
        |street: &str| DocumentValue::new([FieldValue::Scalar(Value::String(street.to_owned()))]);
    let no_street = DocumentValue::new([]);
    assert_eq!(
        typed_refusal(1, FieldValue::Scalars(Box::new([]))),
        "field-value-unstorable"
    );
    assert_eq!(
        typed_refusal(2, FieldValue::Scalars(Box::new([Value::Null]))),
        "write-required-attribute-missing"
    );
    assert_eq!(
        typed_refusal(3, FieldValue::Document(None)),
        "write-required-value-object-missing"
    );
    assert_eq!(
        typed_refusal(3, FieldValue::Scalar(Value::Null)),
        "write-value-type-mismatch"
    );
    assert_eq!(
        typed_refusal(3, FieldValue::Document(Some(no_street.clone()))),
        "write-value-type-mismatch"
    );
    assert_eq!(
        typed_refusal(4, FieldValue::Documents(Box::new([street("s"), no_street]))),
        "write-value-type-mismatch"
    );
}
