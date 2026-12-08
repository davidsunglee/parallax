use std::any::TypeId;

use crate::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, Multiplicity,
    NestedValueObjectOccurrence, NeutralType, PrimaryKeyGeneration,
    ValueObjectAttributeDeclaration, ValueObjectDeclaration, ValueObjectOccurrence,
    ValueObjectSource, form_model,
};

fn entity(occurrences: impl IntoIterator<Item = ValueObjectOccurrence>) -> EntityDeclaration {
    EntityDeclaration::new(EntityIdentity::new(None, "Customer"))
        .table(Some("customers"))
        .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
        .value_objects(occurrences)
}

fn scalar(name: &'static str) -> ValueObjectAttributeDeclaration {
    ValueObjectAttributeDeclaration::new(name, NeutralType::String, false, Multiplicity::One)
}

fn inline(
    attributes: impl IntoIterator<Item = ValueObjectAttributeDeclaration>,
    nested: impl IntoIterator<Item = NestedValueObjectOccurrence>,
) -> ValueObjectSource {
    ValueObjectSource::Inline(Box::new(ValueObjectDeclaration::new(attributes, nested)))
}

fn top(
    name: &'static str,
    multiplicity: Multiplicity,
    nullable: bool,
    source: ValueObjectSource,
) -> ValueObjectOccurrence {
    ValueObjectOccurrence::new(name, None, multiplicity, nullable, source)
}

/// Each issue as its location, code and related locations.
fn found(declarations: Vec<EntityDeclaration>) -> Vec<(String, &'static str, Vec<String>)> {
    form_model(declarations)
        .unwrap_err()
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

struct Address;

fn address() -> ValueObjectDeclaration {
    ValueObjectDeclaration::new([scalar("street"), scalar("city")], [])
}

fn typed_address() -> ValueObjectSource {
    ValueObjectSource::Type {
        key: TypeId::of::<Address>(),
        declare: address,
    }
}

#[test]
fn one_type_at_several_paths_is_one_shape_and_no_cycle() {
    let holder = inline(
        [scalar("label")],
        [
            NestedValueObjectOccurrence::new("home", Multiplicity::One, false, typed_address()),
            NestedValueObjectOccurrence::new("work", Multiplicity::One, true, typed_address()),
        ],
    );
    let declaration = entity([
        top("billing", Multiplicity::One, false, typed_address()),
        top("shipping", Multiplicity::Many, false, typed_address()),
        top("contacts", Multiplicity::One, false, holder),
    ]);
    let model = form_model(vec![declaration]).unwrap();
    let customer = model
        .entity(&EntityIdentity::new(None, "Customer"))
        .unwrap();
    let shapes: Vec<_> = customer
        .value_objects()
        .map(|occurrence| occurrence.shape())
        .collect();
    assert_eq!(shapes[0], shapes[1]);
    let contacts = customer.value_object("contacts").unwrap();
    let home = contacts.value_object("home").unwrap();
    assert_eq!(home.shape(), shapes[0]);
    assert_eq!(home.path().collect::<Vec<_>>(), ["contacts", "home"]);
    assert_eq!(
        home.attributes()
            .map(|attribute| attribute.name())
            .collect::<Vec<_>>(),
        ["street", "city"]
    );
    assert_eq!(
        home.attribute("city").unwrap().path().collect::<Vec<_>>(),
        ["contacts", "home"]
    );
}

#[test]
fn a_collision_inside_a_recursive_type_is_reported_once_per_path_before_the_cycle() {
    struct Knot;
    fn knot() -> ValueObjectDeclaration {
        ValueObjectDeclaration::new(
            [scalar("next")],
            [NestedValueObjectOccurrence::new(
                "next",
                Multiplicity::One,
                true,
                ValueObjectSource::Type {
                    key: TypeId::of::<Knot>(),
                    declare: knot,
                },
            )],
        )
    }
    let source = ValueObjectSource::Type {
        key: TypeId::of::<Knot>(),
        declare: knot,
    };
    let declaration = entity([top("knot", Multiplicity::One, true, source)]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.knot.next".to_owned(),
            "metamodel-local-member-collision",
            vec!["Customer.knot.next".to_owned()]
        )]
    );
}

#[test]
#[should_panic(expected = "a Many value object attribute is never nullable")]
fn a_nullable_many_value_object_attribute_is_unconstructible() {
    let _ =
        ValueObjectAttributeDeclaration::new("tags", NeutralType::String, true, Multiplicity::Many);
}

#[test]
#[should_panic(expected = "name is nonempty")]
fn an_unnamed_value_object_attribute_is_unconstructible() {
    let _ = scalar("");
}

#[test]
#[should_panic(expected = "name is nonempty")]
fn an_unnamed_occurrence_is_unconstructible() {
    let _ = top("", Multiplicity::One, false, typed_address());
}

#[test]
#[should_panic(expected = "name is nonempty")]
fn an_occurrence_in_an_empty_column_is_unconstructible() {
    let _ = ValueObjectOccurrence::new(
        "address",
        Some("".into()),
        Multiplicity::One,
        false,
        typed_address(),
    );
}

#[test]
#[should_panic(expected = "name is nonempty")]
fn an_unnamed_nested_occurrence_is_unconstructible() {
    let _ = NestedValueObjectOccurrence::new("", Multiplicity::One, false, typed_address());
}
