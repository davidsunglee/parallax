use std::collections::BTreeSet;

use super::RULE_SETS;
use crate::EntityIdentity;
use crate::concurrency::ConcurrencyCode;
use crate::form_model;
use crate::formation::{self, Contribution};
use crate::inheritance::InheritanceCode;
use crate::model::ResolutionCode;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityReference, Issue, ModelElement,
    PrimaryKeyGeneration, RelationshipCardinality, RelationshipDeclaration,
};
use crate::pk_gen::PkGenCode;
use crate::relationship::RelationshipCode;
use crate::storage_layout::StorageLayoutCode;
use crate::value::NeutralType;
use crate::value_object::ValueObjectCode;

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

#[test]
fn issues_equal_in_code_location_and_related_are_one_issue_whatever_their_messages() {
    let element =
        || ModelElement::ValueObject(EntityIdentity::new(None, "Customer"), vec!["phones".into()]);
    let cycle = |message: &str| {
        Issue::new(
            ValueObjectCode::ContainmentCycle,
            element(),
            Vec::new(),
            message.to_owned(),
        )
    };
    let conflict = Issue::new(
        PkGenCode::KeySequenceConflict,
        element(),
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

const ALPHA: EntityIdentity = EntityIdentity::new(Some("references"), "Alpha");
const BETA: EntityIdentity = EntityIdentity::new(Some("references"), "Beta");
const GAMMA: EntityIdentity = EntityIdentity::new(Some("references"), "Gamma");
const DELTA: EntityIdentity = EntityIdentity::new(Some("references"), "Delta");

fn key() -> AttributeDeclaration {
    AttributeDeclaration::new("id", NeutralType::Int64, None)
        .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
}

fn reference(name: &'static str) -> AttributeDeclaration {
    AttributeDeclaration::new(name, NeutralType::Int64, None).nullable(true)
}

fn defining(
    name: &'static str,
    cardinality: RelationshipCardinality,
    source: &'static str,
    target: EntityIdentity,
    attribute: &'static str,
) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        name,
        cardinality,
        source,
        EntityReference::Exact(target),
        attribute,
        false,
    )
}

/// Alpha references Beta, Beta references its lead Alpha one to one, Delta
/// references Beta through Beta's one-to-many and Alpha through its own
/// declaration, and Gamma references itself and shares Alpha's key one to
/// one, declared by neither as dependent.
fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(ALPHA)
            .table(Some("alpha"))
            .attributes([key(), reference("betaId")])
            .relationships([defining(
                "beta",
                RelationshipCardinality::ManyToOne,
                "betaId",
                BETA,
                "id",
            )]),
        EntityDeclaration::new(BETA)
            .table(Some("beta"))
            .attributes([key(), reference("leadId")])
            .relationships([
                defining(
                    "deltas",
                    RelationshipCardinality::OneToMany,
                    "id",
                    DELTA,
                    "betaId",
                ),
                defining(
                    "lead",
                    RelationshipCardinality::OneToOne,
                    "leadId",
                    ALPHA,
                    "id",
                ),
            ]),
        EntityDeclaration::new(DELTA)
            .table(Some("delta"))
            .attributes([key(), reference("betaId"), reference("alphaId")])
            .relationships([defining(
                "alpha",
                RelationshipCardinality::ManyToOne,
                "alphaId",
                ALPHA,
                "id",
            )]),
        EntityDeclaration::new(GAMMA)
            .table(Some("gamma"))
            .attributes([key(), reference("parentId")])
            .relationships([
                defining(
                    "parent",
                    RelationshipCardinality::ManyToOne,
                    "parentId",
                    GAMMA,
                    "id",
                ),
                defining("twin", RelationshipCardinality::OneToOne, "id", ALPHA, "id"),
            ]),
    ])
    .unwrap()
}

#[test]
fn each_entity_holds_the_references_its_many_side_or_non_key_side_forms_and_a_shared_key_both() {
    let model = model();
    let references = |identity: &EntityIdentity| {
        let entity = model.entity(identity).unwrap();
        entity
            .references()
            .iter()
            .map(|reference| {
                (
                    entity.field(reference.field).name().to_owned(),
                    model.entity_by_id(reference.target).identity().clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let held = |pairs: &[(&str, EntityIdentity)]| {
        pairs
            .iter()
            .map(|(field, target)| ((*field).to_owned(), target.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        [ALPHA, BETA, DELTA, GAMMA].map(|identity| references(&identity)),
        [
            held(&[("betaId", BETA), ("id", GAMMA)]),
            held(&[("leadId", ALPHA)]),
            held(&[("betaId", BETA), ("alphaId", ALPHA)]),
            held(&[("parentId", GAMMA), ("id", ALPHA)]),
        ]
    );
}
