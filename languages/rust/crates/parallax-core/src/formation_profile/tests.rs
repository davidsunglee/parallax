use std::any::TypeId;
use std::collections::BTreeSet;

use super::RULE_SETS;
use crate::concurrency::ConcurrencyCode;
use crate::formation::{self, Contribution};
use crate::inheritance::InheritanceCode;
use crate::model::ResolutionCode;
use crate::model::{Issue, ModelLocation};
use crate::pk_gen::PkGenCode;
use crate::relationship::RelationshipCode;
use crate::storage_layout::StorageLayoutCode;
use crate::value_object::ValueObjectCode;
use crate::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, Multiplicity,
    NestedValueObjectOccurrence, NeutralType, PrimaryKeyGeneration,
    ValueObjectAttributeDeclaration, ValueObjectDeclaration, ValueObjectOccurrence,
    ValueObjectSource, form_model,
};

/// Each manifest row's owner, rule-set cell and owned codes, in table order.
fn manifest() -> Vec<(String, String, Vec<String>)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../core/spec/m-model-formation.md");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip_while(|line| *line != "## Authoritative formation manifest")
        .filter(|line| line.starts_with("| `m-"))
        .map(|line| {
            let cells: Vec<&str> = line.split(" | ").collect();
            let codes = cells[2]
                .split(", ")
                .filter(|code| *code != "none")
                .map(|code| code.trim_matches('`').to_owned())
                .collect();
            (
                cells[0]
                    .trim_start_matches("| ")
                    .trim_matches('`')
                    .to_owned(),
                cells[1].to_owned(),
                codes,
            )
        })
        .collect()
}

/// Every code each owner's enum can carry.
const EMITTED: [(&str, &[&str]); 7] = [
    ("m-metamodel", ResolutionCode::CODES),
    ("m-pk-gen", PkGenCode::CODES),
    ("m-inheritance", InheritanceCode::CODES),
    ("m-storage-layout", StorageLayoutCode::CODES),
    ("m-value-object", ValueObjectCode::CODES),
    ("m-relationship", RelationshipCode::CODES),
    ("m-concurrency", ConcurrencyCode::CODES),
];

/// The codes the binding specification lists as never raised by Rust.
fn never_raised() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/declarations.md");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip_while(|line| *line != "### Issue Codes Rust never raises")
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("| `"))
        .map(|row| row.split_once('`').unwrap().0.to_owned())
        .collect()
}

#[test]
fn every_owner_emits_its_manifest_row_less_the_codes_rust_never_raises() {
    let rows = manifest();
    let never_raised = never_raised();
    let never_raised: BTreeSet<&str> = never_raised.iter().map(String::as_str).collect();
    assert!(
        !never_raised.is_empty(),
        "the binding lists its never-raised codes"
    );
    let owners: Vec<&str> = rows
        .iter()
        .filter(|(_, _, codes)| !codes.is_empty())
        .map(|(owner, _, _)| owner.as_str())
        .collect();
    assert_eq!(
        owners,
        EMITTED.map(|(owner, _)| owner),
        "every owner of codes has an enum"
    );
    for ((owner, _, codes), (_, emitted)) in rows
        .iter()
        .filter(|(_, _, codes)| !codes.is_empty())
        .zip(EMITTED)
    {
        let row: BTreeSet<&str> = codes.iter().map(String::as_str).collect();
        let emitted: BTreeSet<&str> = emitted.iter().copied().collect();
        let expected: BTreeSet<&str> = row.difference(&never_raised).copied().collect();
        assert_eq!(emitted, expected, "{owner}'s codes match its manifest row");
    }
    let listed: BTreeSet<&str> = rows
        .iter()
        .flat_map(|(_, _, codes)| codes.iter().map(String::as_str))
        .collect();
    assert!(
        never_raised.is_subset(&listed),
        "every never-raised code is a manifest code"
    );
}

#[test]
fn rule_sets_run_in_manifest_order() {
    let required: Vec<String> = manifest()
        .into_iter()
        .filter(|(_, rule_set, _)| rule_set == "required")
        .map(|(owner, _, _)| owner)
        .collect();
    assert_eq!(RULE_SETS.map(|(owner, _)| owner).to_vec(), required);
}

fn key() -> AttributeDeclaration {
    AttributeDeclaration::new("id", NeutralType::Int64, None)
        .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
}

struct Loop;

/// A value object holding itself, which Value Object's Rule Set refuses.
fn looped() -> ValueObjectDeclaration {
    ValueObjectDeclaration::new(
        [ValueObjectAttributeDeclaration::new(
            "label",
            NeutralType::String,
            false,
            Multiplicity::One,
        )],
        [NestedValueObjectOccurrence::new(
            "next",
            Multiplicity::One,
            true,
            looped_source(),
        )],
    )
}

fn looped_source() -> ValueObjectSource {
    ValueObjectSource::Type {
        key: TypeId::of::<Loop>(),
        declare: looped,
    }
}

fn looped_occurrence(name: &'static str) -> ValueObjectOccurrence {
    ValueObjectOccurrence::new(name, None, Multiplicity::One, false, looped_source())
}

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

#[test]
fn a_resolver_rejection_stops_every_rule_set() {
    let declaration = EntityDeclaration::new(EntityIdentity::new(None, "Customer"))
        .table(Some("customers"))
        .attributes([
            key(),
            AttributeDeclaration::new("phones", NeutralType::String, None),
        ])
        .value_objects([looped_occurrence("phones"), looped_occurrence("faxes")]);
    assert_eq!(
        found(vec![declaration]),
        [(
            "Customer.phones".to_owned(),
            "metamodel-local-member-collision",
            vec!["Customer.phones".to_owned()]
        )]
    );
}

#[test]
fn issues_equal_in_code_location_and_related_are_one_issue_whatever_their_messages() {
    let location =
        || ModelLocation::ValueObject(EntityIdentity::new(None, "Customer"), vec!["phones".into()]);
    let cycle = |message: &str| {
        Issue::new(
            ValueObjectCode::ContainmentCycle,
            location(),
            Vec::new(),
            message.to_owned(),
        )
    };
    let conflict = Issue::new(
        PkGenCode::KeySequenceConflict,
        location(),
        Vec::new(),
        String::new(),
    );
    let refused = formation::verdict([
        Contribution::from(vec![cycle("first")]),
        Contribution::from(vec![conflict]),
        Contribution::from(vec![cycle("second")]),
    ])
    .unwrap_err();
    let codes: Vec<&str> = refused.iter().map(crate::ModelIssue::code).collect();
    assert_eq!(
        codes,
        [
            "pk-gen-key-sequence-conflict",
            "value-object-containment-cycle"
        ]
    );
}
