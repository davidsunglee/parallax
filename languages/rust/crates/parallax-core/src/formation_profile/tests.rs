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
    AttributeDeclaration, EntityDeclaration, EntityIdentity, Multiplicity, NeutralType,
    PrimaryKeyGeneration, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource, form_model,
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

/// Manifest codes whose rule a Rust declaration cannot break: resolution
/// derives the primary-key index and the As-Of attributes rather than
/// reading them, and it reports a join target naming no attribute of the
/// target as an unresolved attribute reference before Relationship runs.
const PRE_EMPTED: [&str; 8] = [
    "metamodel-primary-key-index-noncanonical",
    "metamodel-as-of-dimension-duplicate",
    "metamodel-as-of-attribute-missing",
    "metamodel-as-of-attribute-owner",
    "metamodel-as-of-attribute-type",
    "metamodel-as-of-attribute-noncanonical",
    "metamodel-as-of-attribute-duplicate",
    "relationship-join-target-invalid",
];

#[test]
fn every_owner_emits_its_manifest_row_less_only_the_pre_empted_codes() {
    let rows = manifest();
    let pre_empted: BTreeSet<&str> = PRE_EMPTED.into_iter().collect();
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
        assert!(
            emitted.is_disjoint(&pre_empted),
            "{owner} emits a code recorded as pre-empted"
        );
        let expected: BTreeSet<&str> = row.difference(&pre_empted).copied().collect();
        assert_eq!(emitted, expected, "{owner}'s codes match its manifest row");
    }
    let listed: BTreeSet<&str> = rows
        .iter()
        .flat_map(|(_, _, codes)| codes.iter().map(String::as_str))
        .collect();
    assert!(
        pre_empted.is_subset(&listed),
        "every pre-empted code is a manifest code"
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

fn many_nullable(name: &'static str) -> ValueObjectOccurrence {
    ValueObjectOccurrence::new(
        name,
        None,
        Multiplicity::Many,
        true,
        ValueObjectSource::Inline(Box::new(ValueObjectDeclaration::new(
            [ValueObjectAttributeDeclaration::new(
                "number",
                NeutralType::String,
                false,
                Multiplicity::One,
            )],
            [],
        ))),
    )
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
        .value_objects([many_nullable("phones"), many_nullable("faxes")]);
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
fn issues_from_several_rule_sets_and_entities_are_one_canonical_sequence() {
    let customer = EntityDeclaration::new(EntityIdentity::new(None, "Customer"))
        .table(Some("parties"))
        .attributes([
            key(),
            AttributeDeclaration::new("faxes", NeutralType::String, Some("contact".into())),
        ])
        .value_objects([
            ValueObjectOccurrence::new(
                "phones",
                Some("contact".into()),
                Multiplicity::Many,
                true,
                many_nullable("phones").source,
            ),
            many_nullable("emails"),
        ]);
    let account = EntityDeclaration::new(EntityIdentity::new(None, "Account"))
        .table(Some("accounts"))
        .attributes([key()])
        .value_objects([many_nullable("history")]);
    assert_eq!(
        found(vec![customer, account]),
        [
            (
                "Account.history".to_owned(),
                "value-object-many-nullable",
                Vec::new()
            ),
            (
                "Customer.emails".to_owned(),
                "value-object-many-nullable",
                Vec::new()
            ),
            (
                "Customer.phones".to_owned(),
                "storage-layout-column-collision",
                vec!["Customer.faxes".to_owned()]
            ),
            (
                "Customer.phones".to_owned(),
                "value-object-many-nullable",
                Vec::new()
            ),
        ]
    );
}

#[test]
fn issues_equal_in_code_location_and_related_are_one_issue_whatever_their_messages() {
    let location =
        || ModelLocation::ValueObject(EntityIdentity::new(None, "Customer"), vec!["phones".into()]);
    let issue = |message: &str| {
        Issue::new(
            ValueObjectCode::ManyNullable,
            location(),
            Vec::new(),
            message.to_owned(),
        )
    };
    let other = Issue::new(
        ValueObjectCode::Empty,
        location(),
        Vec::new(),
        String::new(),
    );
    let refused = formation::verdict([
        Contribution::from(vec![issue("first"), other]),
        Contribution::from(vec![issue("second")]),
    ])
    .unwrap_err();
    let codes: Vec<&str> = refused.iter().map(crate::ModelIssue::code).collect();
    assert_eq!(codes, ["value-object-empty", "value-object-many-nullable"]);
}
