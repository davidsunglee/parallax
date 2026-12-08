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

struct Tree;

/// A value object type that holds itself one level down.
fn tree() -> ValueObjectDeclaration {
    ValueObjectDeclaration::new(
        [scalar("label")],
        [NestedValueObjectOccurrence::new(
            "child",
            Multiplicity::One,
            true,
            ValueObjectSource::Type {
                key: TypeId::of::<Tree>(),
                declare: tree,
            },
        )],
    )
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
fn an_occurrence_with_neither_attributes_nor_nested_occurrences_is_empty_at_every_depth() {
    let declaration = entity([top(
        "outer",
        Multiplicity::One,
        false,
        inline(
            [],
            [NestedValueObjectOccurrence::new(
                "inner",
                Multiplicity::One,
                false,
                inline([], []),
            )],
        ),
    )]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.outer.inner".to_owned(),
            "value-object-empty",
            Vec::new()
        )]
    );
}

#[test]
fn a_many_nullable_occurrence_is_refused_at_its_own_depth() {
    let declaration = entity([top(
        "phones",
        Multiplicity::Many,
        true,
        inline(
            [scalar("number")],
            [NestedValueObjectOccurrence::new(
                "extensions",
                Multiplicity::Many,
                true,
                inline([scalar("digits")], []),
            )],
        ),
    )]);
    assert_eq!(
        found(vec![declaration]),
        [
            (
                "Customer.phones".to_owned(),
                "value-object-many-nullable",
                Vec::new()
            ),
            (
                "Customer.phones.extensions".to_owned(),
                "value-object-many-nullable",
                Vec::new()
            ),
        ]
    );
}

#[test]
fn a_type_that_contains_itself_is_one_cycle_at_the_occurrence_that_closes_it() {
    let source = ValueObjectSource::Type {
        key: TypeId::of::<Tree>(),
        declare: tree,
    };
    let declaration = entity([top("tree", Multiplicity::One, true, source)]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.tree.child".to_owned(),
            "value-object-containment-cycle",
            vec!["Customer.tree".to_owned()]
        )]
    );
}

#[test]
fn a_cycle_relates_every_occurrence_from_the_first_expanding_its_shape() {
    let source = inline(
        [scalar("name")],
        [NestedValueObjectOccurrence::new(
            "tree",
            Multiplicity::One,
            true,
            ValueObjectSource::Type {
                key: TypeId::of::<Tree>(),
                declare: tree,
            },
        )],
    );
    let declaration = entity([top("forest", Multiplicity::One, false, source)]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.forest.tree.child".to_owned(),
            "value-object-containment-cycle",
            vec!["Customer.forest.tree".to_owned()]
        )]
    );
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
fn a_scalar_and_a_nested_occurrence_of_one_name_collide_in_their_shape() {
    let source = inline(
        [scalar("geo")],
        [NestedValueObjectOccurrence::new(
            "geo",
            Multiplicity::One,
            false,
            inline([scalar("lat")], []),
        )],
    );
    let declaration = entity([top("address", Multiplicity::One, false, source)]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.address.geo".to_owned(),
            "metamodel-local-member-collision",
            vec!["Customer.address.geo".to_owned()]
        )]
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
fn a_repeated_attribute_name_collides_at_the_later_attribute() {
    let repeated = || inline([scalar("street"), scalar("street")], []);
    let declaration = entity([
        top("billing", Multiplicity::One, false, repeated()),
        top("shipping", Multiplicity::One, false, repeated()),
    ]);
    assert_eq!(
        found(vec![declaration]),
        [
            (
                "Customer.billing.street".to_owned(),
                "metamodel-local-member-collision",
                vec!["Customer.billing.street".to_owned()]
            ),
            (
                "Customer.shipping.street".to_owned(),
                "metamodel-local-member-collision",
                vec!["Customer.shipping.street".to_owned()]
            ),
        ]
    );
}
