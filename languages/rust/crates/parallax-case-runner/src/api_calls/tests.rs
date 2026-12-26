//! Calls that differ from their case where neither the corpus nor a live run can
//! tell.

use std::path::{Path, PathBuf};

use parallax::prelude::*;
use parallax::{AsOf, DomainModel, EntityIdentity, EntityRow, Numeric, Timestamp, Value};
use parallax_core::{FieldValue, ObjectQuery};
use parallax_yaml_json::{JsonValue, parse_yaml};

use super::authored::{self, Speller};
use super::objects::Writer as _;
use super::wire::WireWriter;
use super::{ApiCalls, EntityCalls, TypedCalls};
use crate::case::Case;
use crate::corpus::{self, Unassembled};

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "balance",
    temporality = transaction_time
)]
#[parallax(index("balance_acct", attributes(acct_num)))]
struct Balance {
    #[parallax(primary_key, column = "bal_id")]
    id: i64,
    #[parallax(max_length = 32)]
    acct_num: String,
    #[parallax(numeric(18, 2), column = "val")]
    value: Numeric,
}

fn root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    root.canonicalize().unwrap()
}

fn checked(id: &str, calls: TypedCalls, speller: Speller) -> Result<(), String> {
    let mirror = TypedModel::builder().entity::<Balance>().build().unwrap();
    let case = Case::identified(&root(), id).unwrap();
    let case = case.mirrored_by(mirror).unwrap();
    case.check_calls_spelled_by(&calls.into(), speller)
        .map_err(|refusal| refusal.to_string())
}

/// The read of `m-temporal-write-092`, of the balance `id`.
fn march(id: i64) -> TypedCalls {
    let march: Timestamp = "2024-03-01T00:00:00Z".parse().unwrap();
    ApiCalls::typed().read(move || Balance::filter(|b| b.id.eq(id)).tx_time(AsOf(march)))
}

/// Writes that read the balances of `keys`, whichever a step addresses.
fn addressing(keys: &'static [i64]) -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |_| Balance::filter(|b| b.id.is_in(keys.iter().copied())),
        |_| Err("the check inserts nothing".to_owned()),
        |_, _| Ok(()),
    ))
}

fn march_as_stated(
    _: &DomainModel,
    _: &EntityIdentity,
    _: ObjectQuery,
) -> Result<JsonValue, Unassembled> {
    let stated = r#"
target: parallax.compatibility.Balance
predicate: {eq: {path: parallax.compatibility.Balance.id, value: 1}}
temporal: {transaction-time: {asOf: "2024-03-01T00:00:00.000000Z"}}
"#;
    parse_yaml(stated).map_err(|error| error.to_string())
}

fn keyed_as_stated(
    _: &DomainModel,
    _: &EntityIdentity,
    _: ObjectQuery,
) -> Result<JsonValue, Unassembled> {
    let stated = r"
target: parallax.compatibility.Balance
predicate: {in: {path: parallax.compatibility.Balance.id, values: [1]}}
temporal: {transaction-time: {asOf: latest}}
";
    parse_yaml(stated).map_err(|error| error.to_string())
}

/// The drifting spellers write what the case states whatever they are handed, so
/// only the public export can tell.
#[test]
fn a_query_spelled_unlike_the_public_export_is_refused_though_the_case_states_it() {
    let drifted = "the runner spells the typed query";
    for (id, stated, other, drifting) in [
        (
            "m-temporal-write-092",
            march(1),
            march(2),
            march_as_stated as Speller,
        ),
        (
            "m-temporal-write-002",
            addressing(&[1]),
            addressing(&[2]),
            keyed_as_stated,
        ),
    ] {
        assert_eq!(checked(id, stated, authored::document), Ok(()), "{id}");
        let refusal = checked(id, other, drifting).unwrap_err();
        assert!(refusal.starts_with(drifted), "{id}: {refusal}");
    }
}

#[test]
fn a_query_the_model_refuses_is_an_error_where_its_case_is_not_rejected() {
    let inverted = || Balance::filter(|b| b.id.between(9, 1));
    let addressing = EntityCalls::new(
        move |_| inverted(),
        |_| Err("the check inserts nothing".to_owned()),
        |_, _| Ok(()),
    );
    for (id, calls, drifting) in [
        (
            "m-temporal-write-092",
            ApiCalls::typed().read(inverted),
            march_as_stated as Speller,
        ),
        (
            "m-temporal-write-002",
            ApiCalls::typed().objects(addressing),
            keyed_as_stated,
        ),
    ] {
        let refusal = checked(id, calls, drifting).unwrap_err();
        assert!(refusal.contains("between"), "{id}: {refusal}");
    }
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "publication",
    persistence = read_only,
    optimistic_locking(version: i32)
)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Magazine))]
struct Publication {
    #[parallax(primary_key)]
    id: i64,
    #[parallax(max_length = 64)]
    title: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", role = abstract_subtype)]
#[parallax(variants(Magazine))]
struct Periodical {
    #[parallax(parent)]
    publication: Publication,
    #[parallax(max_length = 16)]
    frequency: Option<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "magazine")]
struct Magazine {
    #[parallax(parent)]
    periodical: Periodical,
    issue: Option<i32>,
}

/// The insertion of a magazine, whose family accepts no write.
#[test]
fn a_rejected_insertion_states_no_member_its_row_leaves_out_but_a_null_one() {
    let inserted = "
shape: rejected
model: models/read-only-inheritance.yaml
when:
  write:
    mutation: insert
    entity: parallax.compatibility.Magazine
    row: { id: 2, title: Annual report }
";
    let checked = |frequency: Option<&'static str>, issue| {
        let mirror = TypedModel::builder()
            .entity::<Publication>()
            .entity::<Periodical>()
            .entity::<Magazine>()
            .build()
            .unwrap();
        let case = Case::decode(&root(), "case.yaml".to_owned(), inserted).unwrap();
        let case = case.mirrored_by(mirror).unwrap();
        let calls = ApiCalls::typed().objects(EntityCalls::new(
            |ids| Magazine::filter(|m| m.id.is_in(ids)),
            move |row| {
                let publication = Publication {
                    id: row.get("id")?,
                    title: row.get("title")?,
                };
                let frequency = frequency.map(str::to_owned);
                let periodical = Periodical {
                    publication,
                    frequency,
                };
                Ok(Magazine { periodical, issue })
            },
            |_, _| Ok(()),
        ));
        case.check_calls(&calls.into())
            .map_err(|refusal| refusal.to_string())
    };
    assert_eq!(checked(None, None), Ok(()));
    for (frequency, issue, member) in [
        (Some("monthly"), None, "frequency"),
        (None, Some(4), "issue"),
    ] {
        let refusal = checked(frequency, issue).unwrap_err();
        let unstated = format!("the row states no {member}");
        assert!(refusal.ends_with(&unstated), "{refusal}");
    }
}

/// The Wire projection reads each of these rows as holding null.
#[test]
fn a_wire_row_lacking_a_field_or_holding_another_form_is_no_null() {
    let model = corpus::model(&root(), "models/note.yaml").unwrap();
    let note = corpus::entity(&model, "Note").unwrap();
    let null = || FieldValue::Scalar(Value::Null);
    let untagged = || FieldValue::Document(None);
    let members = |body: Option<FieldValue>, tag: FieldValue| {
        let row: EntityRow = [
            Some(FieldValue::Scalar(Value::Int64(1))),
            Some(FieldValue::Scalar(Value::from("alpha"))),
            body,
            Some(tag),
            Some(FieldValue::Documents([].into())),
        ]
        .into_iter()
        .collect();
        WireWriter.members(note, &row)
    };
    let nulls = parse_yaml("{id: 1, title: alpha, body: null, tag: null, marks: []}").unwrap();
    assert_eq!(members(Some(null()), untagged()), Ok(nulls));
    assert_eq!(
        members(None, untagged()),
        Err("the row lacks body".to_owned())
    );
    for (body, tag, member) in [
        (untagged(), untagged(), "body"),
        (null(), FieldValue::Documents([].into()), "tag"),
    ] {
        let refused = format!("the row holds {member} in another form than its field's");
        assert_eq!(members(Some(body), tag), Err(refused));
    }
}
