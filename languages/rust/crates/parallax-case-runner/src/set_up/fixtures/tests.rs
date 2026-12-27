use std::path::Path;

use parallax::DomainModel;
use parallax_yaml_json::{JsonValue, Mapping, parse_json, parse_yaml};

use super::{corruptions, one_document, replaced, row_cells, target};
use crate::corpus;

fn document_layout() -> DomainModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    corpus::model(&root, "models/document-layout.yaml").unwrap()
}

fn columns_layout() -> DomainModel {
    parallax_descriptor::from_yaml(
        "entity:
  name: Shipment
  namespace: parallax.compatibility
  table: shipment
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: codes, type: string, multiplicity: many }
  valueObjects:
    - name: origin
      nullable: true
      attributes:
        - { name: port, type: string }
        - { name: fee, type: 'numeric(9,2)', nullable: true }
",
    )
    .unwrap()
}

fn yaml(text: &str) -> JsonValue {
    parse_yaml(text).unwrap()
}

fn mapping(text: &str) -> Mapping {
    match yaml(text) {
        JsonValue::Mapping(mapping) => mapping,
        other => panic!("not a mapping: {other:?}"),
    }
}

/// The cells `row` fills for `entity`, each document literal read back as
/// the JSON it holds.
fn cells(model: &DomainModel, entity: &str, row: &str) -> Result<Vec<(String, JsonValue)>, String> {
    let entity = corpus::entity(model, entity)?;
    Ok(row_cells(entity, &mapping(row))?
        .into_iter()
        .map(|(column, literal)| {
            let read = literal
                .strip_prefix('\'')
                .and_then(|text| text.strip_suffix('\''))
                .map_or_else(
                    || yaml(&literal),
                    |text| parse_json(&text.replace("''", "'")).unwrap_or_else(|_| yaml(text)),
                );
            (column, read)
        })
        .collect())
}

#[test]
fn a_document_row_lays_each_resident_field_out_in_one_object_spelled_as_stored() {
    let cells = cells(
        &document_layout(),
        "parallax.compatibility.Traveler",
        "{ id: 1, displayName: \"Ada's\", score: 7, joinedOn: '2026-01-15', note: null,
           address: { city: Oslo, geo: 'north', legacy: 3 } }",
    )
    .unwrap();
    assert_eq!(
        cells,
        [
            ("id".to_owned(), yaml("1")),
            (
                "payload".to_owned(),
                yaml(
                    "{ displayName: \"Ada's\", score: 7, joinedOn: '2026-01-15', note: null,
                       address: { city: Oslo, geo: north, legacy: 3 }, tags: [] }"
                )
            ),
        ],
        "an absent collection stores empty, a wrong kind and an undeclared key as authored"
    );
    assert_eq!(
        cells_of_beacon(),
        [
            ("id".to_owned(), yaml("9")),
            ("payload".to_owned(), yaml("{}"))
        ]
    );
}

fn cells_of_beacon() -> Vec<(String, JsonValue)> {
    cells(
        &document_layout(),
        "parallax.compatibility.Beacon",
        "{ id: 9 }",
    )
    .unwrap()
}

#[test]
fn a_columns_row_stores_each_document_in_its_own_column() {
    let model = columns_layout();
    assert_eq!(
        cells(
            &model,
            "parallax.compatibility.Shipment",
            "{ id: 1, codes: [a, b], origin: { port: Oslo, fee: '7.00' } }"
        )
        .unwrap(),
        [
            ("id".to_owned(), yaml("1")),
            ("codes".to_owned(), yaml("[a, b]")),
            ("origin".to_owned(), yaml("{ port: Oslo, fee: '7.00' }")),
        ]
    );
    assert_eq!(
        cells(
            &model,
            "parallax.compatibility.Shipment",
            "{ id: 2, codes: north, origin: null }"
        )
        .unwrap(),
        [
            ("id".to_owned(), yaml("2")),
            ("codes".to_owned(), yaml("north")),
            ("origin".to_owned(), JsonValue::Null),
        ]
    );
}

#[test]
fn a_fixture_row_naming_no_field_or_spelling_a_leaf_outside_its_type_is_refused() {
    let model = document_layout();
    let traveler = "parallax.compatibility.Traveler";
    assert_eq!(
        cells(&model, traveler, "{ id: 1, nickname: A }").unwrap_err(),
        "parallax.compatibility.Traveler has no field nickname"
    );
    assert!(
        cells(&model, traveler, "{ id: 1, score: seven }")
            .unwrap_err()
            .contains("is not its declared type")
    );
    assert!(
        cells(&model, traveler, "{ id: one }")
            .unwrap_err()
            .contains("is not its declared type")
    );
    assert!(
        cells(&model, traveler, "{ id: 1, tags: [{ label: a }, b] }")
            .unwrap_err()
            .contains("every element of a list of value objects is a mapping")
    );
}

#[test]
fn a_corruption_reaches_a_shared_document_below_its_key_or_an_own_column_below_its_root() {
    let model = document_layout();
    let entries = yaml(
        "[{ entity: parallax.compatibility.Traveler, key: 1, member: [address, geo, country], value: 5 },
          { entity: parallax.compatibility.Traveler, key: 1, member: [displayName], value: null }]",
    );
    let entered = corruptions(&model, &entries).unwrap();
    let targets: Vec<_> = entered
        .iter()
        .map(|corruption| target(corruption).unwrap())
        .collect();
    assert_eq!(
        targets,
        [
            (
                "payload",
                vec![yaml("address"), yaml("geo"), yaml("country")]
            ),
            ("payload", vec![yaml("displayName")]),
        ]
    );
    let model = columns_layout();
    let entries = yaml(
        "[{ entity: parallax.compatibility.Shipment, key: 1, member: [codes, 0], value: 5 },
          { entity: parallax.compatibility.Shipment, key: 1, member: [id], value: 5 },
          { entity: parallax.compatibility.Shipment, key: 1, member: [weight], value: 5 },
          { entity: parallax.compatibility.Shipment, key: 1, member: [0], value: 5 }]",
    );
    let entered = corruptions(&model, &entries).unwrap();
    assert_eq!(target(&entered[0]).unwrap(), ("codes", vec![yaml("0")]));
    let refusals: Vec<String> = entered[1..]
        .iter()
        .map(|corruption| target(corruption).unwrap_err())
        .collect();
    assert_eq!(
        refusals,
        [
            "given.corrupt addresses parallax.compatibility.Shipment.id, which this model does \
             not place inside a Structured Column",
            "given.corrupt addresses parallax.compatibility.Shipment.weight, which this model \
             does not place inside a Structured Column",
            "given.corrupt addresses parallax.compatibility.Shipment.0, which \
             this model does not place inside a Structured Column",
        ]
    );
}

#[test]
fn every_corrupted_entity_is_checked_for_temporality_before_any_entry_is_written() {
    let model = document_layout();
    let entries = yaml(
        "[{ entity: parallax.compatibility.Traveler, key: 1, member: [note], value: 5 },
          { entity: parallax.compatibility.Mooring, key: 1, member: [berth], value: 5 }]",
    );
    assert_eq!(
        corruptions(&model, &entries).err().unwrap(),
        "given.corrupt addresses parallax.compatibility.Mooring, a temporal Entity: its model \
         primary key addresses a milestone chain rather than one row (m-case-format \
         *Corrupting stored state*)"
    );
    let refusal = |entries: &str| corruptions(&model, &yaml(entries)).err().unwrap();
    assert_eq!(refusal("{ entity: x }"), "given.corrupt is not a list");
    assert_eq!(refusal("[5]"), "a given.corrupt entry is not a mapping");
    assert_eq!(
        refusal("[{ key: 1 }]"),
        "a given.corrupt entry names no entity"
    );
    assert_eq!(
        refusal("[{ entity: 5 }]"),
        "a given.corrupt entity is not a name"
    );
    assert_eq!(
        refusal("[{ entity: parallax.compatibility.Traveler, member: note }]"),
        "a given.corrupt member is not a path"
    );
}

#[test]
fn a_corruption_replaces_the_value_at_its_path_inside_the_stored_document() {
    let stored = yaml(
        "{ address: { city: Oslo, geo: { country: NO } }, tags: [{ label: a }, { label: b }] }",
    );
    assert_eq!(
        replaced(
            &stored,
            &[yaml("address"), yaml("geo"), yaml("country")],
            &yaml("5")
        )
        .unwrap(),
        yaml(
            "{ address: { city: Oslo, geo: { country: 5 } }, tags: [{ label: a }, { label: b }] }"
        )
    );
    for second in ["1", "1.0"] {
        assert_eq!(
            replaced(
                &stored,
                &[yaml("tags"), yaml(second), yaml("label")],
                &JsonValue::Null
            )
            .unwrap(),
            yaml(
                "{ address: { city: Oslo, geo: { country: NO } }, tags: [{ label: a }, { label: null }] }"
            )
        );
    }
    assert_eq!(
        replaced(&stored, &[yaml("note")], &yaml("x")).unwrap(),
        yaml(
            "{ address: { city: Oslo, geo: { country: NO } }, tags: [{ label: a }, { label: b }], note: x }"
        )
    );
    assert_eq!(replaced(&stored, &[], &yaml("[]")).unwrap(), yaml("[]"));
    assert_eq!(
        replaced(&stored, &[yaml("tags"), yaml("2")], &yaml("x")).unwrap_err(),
        "given.corrupt indexes past a list at 2"
    );
    assert!(replaced(&stored, &[yaml("tags"), yaml("0.5")], &yaml("x")).is_err());
    assert!(
        replaced(&stored, &[yaml("tags"), yaml("label")], &yaml("x"))
            .unwrap_err()
            .starts_with("given.corrupt cannot step")
    );
}

#[test]
fn a_corruption_addresses_exactly_one_loaded_row() {
    let model = document_layout();
    let entries =
        yaml("[{ entity: parallax.compatibility.Traveler, key: 7, member: [note], value: 5 }]");
    let entered = corruptions(&model, &entries).unwrap();
    assert_eq!(
        one_document(&entered[0], &[vec![Some("{\"note\": 1}".to_owned())]]).unwrap(),
        yaml("{ note: 1 }")
    );
    assert_eq!(
        one_document(&entered[0], &[vec![None]]).unwrap(),
        JsonValue::Null
    );
    assert_eq!(
        one_document(&entered[0], &[]).unwrap_err(),
        "given.corrupt addresses parallax.compatibility.Traveler 7, which the \
         loaded fixtures answer with 0 row(s) rather than one"
    );
}
