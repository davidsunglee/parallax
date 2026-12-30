//! The fixture's provisioning graded against the corpus: for each provisioning
//! case the binding claims, the statements the fixture creates tables with are
//! the shipped schema generator's, and they provision a live database. The
//! temporal and structured-column schema-delta goldens grade the history
//! constraints, the shared document's root check and the names production
//! resolves for them, which the live database then enforces.

use std::collections::BTreeSet;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use parallax_conformance::Adapter;
use parallax_core::{
    Bind, DatabaseAdapter, DatabaseError, DatabaseErrorKind, DomainModel, EntityIdentity,
    PortConnection, PortError, ReadPolicy, ResourceReportSink, Statement, TemporalConstraintNames,
    TemporalDimension, resolve,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner, provisioning_statements};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresTable};
use parallax_yaml_json::{JsonValue, Mapping, parse_json, parse_yaml};

/// The tags every provisioning case carries for the generator itself, which
/// the fixture stands in for.
const GENERATOR: [&str; 4] = [
    "m-model-evolution",
    "m-schema-delta",
    "evolution",
    "provisioning",
];

fn compatibility(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility")
        .join(path)
}

fn read(path: &str) -> JsonValue {
    parse_yaml(&fs::read_to_string(compatibility(path)).unwrap()).unwrap()
}

fn mapping(value: &JsonValue) -> &Mapping {
    let JsonValue::Mapping(mapping) = value else {
        panic!("not a mapping: {value:?}")
    };
    mapping
}

fn get<'v>(value: &'v JsonValue, key: &str) -> &'v JsonValue {
    mapping(value)
        .get(key)
        .unwrap_or_else(|| panic!("no `{key}` in {value:?}"))
}

fn text(value: &JsonValue) -> &str {
    let JsonValue::String(text) = value else {
        panic!("not a string: {value:?}")
    };
    text
}

fn texts(value: &JsonValue) -> Vec<&str> {
    let JsonValue::Sequence(items) = value else {
        panic!("not a sequence: {value:?}")
    };
    items.iter().map(text).collect()
}

fn model(path: &str) -> DomainModel {
    parallax_descriptor::from_yaml(&fs::read_to_string(compatibility(path)).unwrap())
        .unwrap_or_else(|error| panic!("{path} is refused: {error}"))
}

struct Case {
    name: String,
    document: JsonValue,
}

impl Case {
    /// The corpus case whose file is named `name`, whatever the claim
    /// selects.
    fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            document: read(&format!("cases/{name}.yaml")),
        }
    }

    fn evolve(&self) -> &JsonValue {
        get(get(&self.document, "when"), "evolve")
    }

    fn model(&self) -> DomainModel {
        model(text(get(self.evolve(), "later")))
    }

    fn earlier_model(&self) -> DomainModel {
        model(text(get(self.evolve(), "earlier")))
    }

    /// The case's later Postgres binding, else the corpus default.
    fn binding(&self) -> PostgresBinding {
        let document = mapping(self.evolve())
            .get("laterBinding")
            .map_or_else(|| read("bindings/default.yaml"), Clone::clone);
        postgres_binding(get(&document, "postgres"))
    }

    fn delta(&self) -> &JsonValue {
        get(
            get(get(get(&self.document, "then"), "schema"), "postgres"),
            "delta",
        )
    }

    fn statements(&self) -> Vec<&str> {
        texts(get(self.delta(), "statements"))
    }

    fn created_indices(&self) -> Vec<&str> {
        let JsonValue::Sequence(created) = get(self.delta(), "createdIndices") else {
            panic!("{}: createdIndices is not a sequence", self.name)
        };
        created
            .iter()
            .map(|index| text(get(index, "physicalIndexName")))
            .collect()
    }
}

/// The Postgres binding document's placement, for the keys provisioning
/// cases use.
fn postgres_binding(document: &JsonValue) -> PostgresBinding {
    mapping(document).iter().fold(
        PostgresBinding::default(),
        |binding, (key, value)| match key {
            "format_version" | "backend" => binding,
            "default" => binding.default_schema(text(get(value, "schema"))),
            "entities" => mapping(value)
                .iter()
                .fold(binding, |binding, (entity, table)| {
                    binding.entity(identity(entity), postgres_table(table))
                }),
            other => panic!("the sweep translates no binding key `{other}`"),
        },
    )
}

/// The Entity Identity spelled canonically as `entity`.
fn identity(entity: &str) -> EntityIdentity {
    entity.rsplit_once('.').map_or_else(
        || EntityIdentity::from_strings(None, entity.to_owned()),
        |(namespace, name)| {
            EntityIdentity::from_strings(Some(namespace.to_owned()), name.to_owned())
        },
    )
}

fn postgres_table(document: &JsonValue) -> PostgresTable {
    mapping(document)
        .iter()
        .fold(PostgresTable::default(), |table, (key, value)| match key {
            "schema" => table.schema(text(value)),
            "table" => table.name(text(value)),
            other => panic!("the sweep translates no table key `{other}`"),
        })
}

/// The modules and slices the adapter's described claim names.
fn claimed() -> Vec<String> {
    let adapter = Adapter::load(compatibility("../..")).unwrap();
    let capabilities = get(
        &parse_json(&adapter.describe().to_json()).unwrap(),
        "capabilities",
    )
    .clone();
    texts(get(&capabilities, "modules"))
        .into_iter()
        .chain(texts(get(get(&capabilities, "caseTags"), "include")))
        .map(str::to_owned)
        .collect()
}

/// Every corpus case tagged `provisioning` whose other tags are each a
/// module or slice the claim names, or the generator's own.
fn provisioning_cases() -> Vec<Case> {
    let claimed = claimed();
    let mut paths: Vec<PathBuf> = fs::read_dir(compatibility("cases"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml")
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| Case {
            name: path.file_stem().unwrap().to_string_lossy().into_owned(),
            document: parse_yaml(&fs::read_to_string(&path).unwrap()).unwrap(),
        })
        .filter(|case| {
            let tags = mapping(&case.document).get("tags").map_or_default(texts);
            tags.contains(&"provisioning")
                && tags.iter().all(|tag| {
                    claimed.iter().any(|claimed| claimed == tag) || GENERATOR.contains(tag)
                })
        })
        .collect()
}

#[test]
fn the_rule_selects_the_qualifying_provisioning_cases() {
    let names: Vec<String> = provisioning_cases()
        .into_iter()
        .map(|case| case.name)
        .collect();
    assert_eq!(
        names,
        [
            "m-model-evolution-001-provisioning-from-absent",
            "m-model-evolution-074-provisioning-equal-table-names-in-two-qualifiers",
            "m-schema-delta-001-identifier-limit-truncation",
            "m-schema-delta-012-a-shared-allocator-is-created-once",
        ]
    );
}

#[test]
fn the_fixture_provisions_with_the_shipped_statements() {
    for case in provisioning_cases() {
        assert_eq!(
            get(case.evolve(), "earlier"),
            &JsonValue::Null,
            "{}: provisioning starts from nothing",
            case.name
        );
        assert_eq!(
            provisioning_statements(&case.model(), case.binding()),
            case.statements(),
            "{}",
            case.name
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_statements_provision_a_live_database() {
    for case in provisioning_cases() {
        let model = case.model();
        let database = provisioner().provision(&PINNED_POSTGRES).await;
        database.create_tables(&model, case.binding()).await;
        let held: Vec<String> = database
            .query("select indexname from pg_indexes where indexname like 'pxi\\_%' order by 1")
            .await
            .into_iter()
            .filter_map(|row| row.into_iter().next().flatten())
            .collect();
        let mut created = case.created_indices();
        created.sort_unstable();
        assert_eq!(held, created, "{}", case.name);
    }
}

const TEMPORAL_TABLE_ARRIVES: &str =
    "m-schema-delta-010-a-temporal-table-arrives-with-its-constraints";
const TEMPORAL_PROVISIONING: &str =
    "m-schema-delta-011-temporal-authored-indices-end-with-the-axis-ends";

fn corpus_identity(name: &str) -> EntityIdentity {
    identity(&format!("parallax.compatibility.{name}"))
}

fn default_binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

/// The names production resolves for `entity`'s table under `binding`.
fn names(model: &DomainModel, binding: PostgresBinding, entity: &str) -> TemporalConstraintNames {
    let resolved = resolve(&binding.into(), model).unwrap();
    let entity = model.entity(&corpus_identity(entity)).unwrap();
    resolved
        .table(entity)
        .and_then(|table| table.temporal_constraint_names())
        .unwrap_or_else(|| panic!("{} has no temporal constraint names", entity.identity()))
        .clone()
}

/// Every name, with the kind Postgres records for it, that the `pxc_`
/// constraints in `statements` take: `p` a key, `c` a check, `x` an
/// exclusion.
fn named_constraints<'s>(
    statements: impl IntoIterator<Item = &'s str>,
) -> BTreeSet<(String, String)> {
    statements
        .into_iter()
        .flat_map(|statement| {
            statement
                .split("constraint ")
                .skip(1)
                .map(|clause| {
                    let (name, definition) = clause.split_once(' ').unwrap();
                    let kind = match definition.split(' ').next().unwrap() {
                        "primary" => "p",
                        "check" => "c",
                        "exclude" => "x",
                        other => panic!("no kind for `{other}`"),
                    };
                    (name.to_owned(), kind.to_owned())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Every `pxc_` constraint the live database holds, with its kind.
async fn held_constraints(database: &TestDatabase) -> BTreeSet<(String, String)> {
    database
        .query("select conname, contype from pg_constraint where conname like 'pxc\\_%'")
        .await
        .into_iter()
        .map(|row| (row[0].clone().unwrap(), row[1].clone().unwrap()))
        .collect()
}

#[test]
fn the_fixture_provisions_temporal_tables_with_the_golden_statements() {
    let provisioning = Case::named(TEMPORAL_PROVISIONING);
    assert_eq!(
        provisioning_statements(&provisioning.model(), provisioning.binding()),
        provisioning.statements(),
        "{}",
        provisioning.name
    );
    let arrival = Case::named(TEMPORAL_TABLE_ARRIVES);
    let earlier = provisioning_statements(&arrival.earlier_model(), arrival.binding());
    let added: Vec<String> = provisioning_statements(&arrival.model(), arrival.binding())
        .into_iter()
        .filter(|statement| !earlier.contains(statement))
        .collect();
    assert_eq!(added, arrival.statements(), "{}", arrival.name);
}

#[test]
fn production_resolves_the_golden_constraint_names() {
    let case = Case::named(TEMPORAL_PROVISIONING);
    let model = case.model();
    let resolved: BTreeSet<(String, String)> = [("Assignment", true), ("Handle", false)]
        .into_iter()
        .flat_map(|(entity, bitemporal)| {
            let names = names(&model, default_binding(), entity);
            assert_eq!(
                names.interval_check(TemporalDimension::ValidTime).is_some(),
                bitemporal,
                "{entity}"
            );
            [
                (names.primary_key().to_owned(), "p"),
                (names.exclusion().to_owned(), "x"),
            ]
            .into_iter()
            .chain(
                [
                    TemporalDimension::ValidTime,
                    TemporalDimension::TransactionTime,
                ]
                .into_iter()
                .filter_map(|dimension| names.interval_check(dimension))
                .map(|name| (name.to_owned(), "c")),
            )
            .map(|(name, kind)| (name, kind.to_owned()))
            .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(resolved, named_constraints(case.statements()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_temporal_statements_provision_a_live_database() {
    let case = Case::named(TEMPORAL_PROVISIONING);
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&case.model(), case.binding()).await;
    let indices: Vec<String> = database
        .query("select indexname from pg_indexes where indexname like 'pxi\\_%' order by 1")
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect();
    let mut created = case.created_indices();
    created.sort_unstable();
    assert_eq!(
        (held_constraints(&database).await, indices),
        (
            named_constraints(case.statements()),
            created.into_iter().map(str::to_owned).collect()
        )
    );
}

const STRUCTURED_COLUMNS_ARRIVE: &str =
    "m-schema-delta-009-scalar-collections-arrive-as-structured-columns";

#[test]
fn the_fixture_provisions_structured_columns_and_the_shared_root_check_with_the_golden_statements()
{
    let case = Case::named(STRUCTURED_COLUMNS_ARRIVE);
    let earlier = provisioning_statements(&case.earlier_model(), case.binding());
    let added: Vec<String> = provisioning_statements(&case.model(), case.binding())
        .into_iter()
        .filter(|statement| !earlier.contains(statement))
        .collect();
    assert_eq!(added, case.statements(), "{}", case.name);
    let model = case.model();
    let resolved = resolve(&case.binding().into(), &model).unwrap();
    let checks: BTreeSet<(String, String)> = model
        .entities()
        .filter_map(|entity| resolved.table(entity)?.document_root_check())
        .map(|name| (name.to_owned(), "c".to_owned()))
        .collect();
    assert_eq!(checks, named_constraints(case.statements()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_document_column_admits_only_an_object() {
    let case = Case::named(STRUCTURED_COLUMNS_ARRIVE);
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&case.model(), case.binding()).await;
    let connection = connection(&database).await;
    let table = "px.evolution_bundle";
    assert_eq!(insert(&*connection, table, "(1, '{}')").await.unwrap(), 1);
    for refused in ["(2, '[]')", "(3, '\"text\"')", "(4, 'null')"] {
        let refusal = insert(&*connection, table, refused).await.unwrap_err();
        assert_eq!(
            violation(&refusal),
            (
                Some("pxc_doc_evolution_bundle_1d9a82b1ce1a8f7d241b364a680a040d"),
                Some(("px", "evolution_bundle")),
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23514")
            ),
            "{refused}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_qualifier_move_keeps_every_name_and_a_table_name_changes_each() {
    let model = model("models/temporal-authored-index.yaml");
    let placed =
        |table: PostgresTable| default_binding().entity(corpus_identity("Assignment"), table);
    let original = names(&model, default_binding(), "Assignment");
    let moved = names(
        &model,
        placed(PostgresTable::default().schema("elsewhere")),
        "Assignment",
    );
    let renamed_binding = || placed(PostgresTable::default().name("renamed"));
    let renamed = names(&model, renamed_binding(), "Assignment");
    let all = |names: &TemporalConstraintNames| {
        [
            names.primary_key().to_owned(),
            names
                .interval_check(TemporalDimension::ValidTime)
                .unwrap()
                .to_owned(),
            names
                .interval_check(TemporalDimension::TransactionTime)
                .unwrap()
                .to_owned(),
            names.exclusion().to_owned(),
        ]
    };
    assert_eq!(moved, original);
    assert!(
        all(&renamed)
            .iter()
            .zip(all(&original))
            .all(|(renamed, original)| *renamed != original && renamed.contains("_renamed_")),
        "{renamed:?}"
    );
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&model, renamed_binding()).await;
    let held: BTreeSet<String> = held_constraints(&database)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.contains("_renamed_"))
        .collect();
    assert_eq!(held, all(&renamed).into_iter().collect());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_table_name_cuts_only_the_readable_prefix() {
    let model = model("models/temporal-authored-index.yaml");
    let table = format!("{}_{}", "a".repeat(20), "b".repeat(42));
    assert_eq!(table.len(), 63);
    let binding = || {
        default_binding().entity(
            corpus_identity("Assignment"),
            PostgresTable::default().name(&table),
        )
    };
    let names = names(&model, binding(), "Assignment");
    let shapes = [
        (names.primary_key(), "pxc_pk_aaaaaaaaaaaaaaaaaaaa_bb_"),
        (
            names.interval_check(TemporalDimension::ValidTime).unwrap(),
            "pxc_valid_aaaaaaaaaaaaaaaaaaaa_",
        ),
        (
            names
                .interval_check(TemporalDimension::TransactionTime)
                .unwrap(),
            "pxc_tx_aaaaaaaaaaaaaaaaaaaa_bb_",
        ),
        (names.exclusion(), "pxc_excl_aaaaaaaaaaaaaaaaaaaa_"),
    ];
    for (name, prefix) in shapes {
        let fingerprint = name
            .strip_prefix(prefix)
            .unwrap_or_else(|| panic!("{name}"));
        assert!(
            name.len() <= 63
                && fingerprint.len() == 32
                && fingerprint
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "{name}"
        );
    }
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&model, binding()).await;
    let held: BTreeSet<String> = held_constraints(&database)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(
        shapes.iter().all(|(name, _)| held.contains(*name)),
        "{held:?}"
    );
}

/// A connection through the shipped adapter to `database`.
async fn connection(database: &TestDatabase) -> Box<dyn PortConnection> {
    let port = PostgresAdapter::builder(database.endpoint())
        .build()
        .open(NonZeroUsize::new(4).unwrap(), ResourceReportSink::inert())
        .await
        .unwrap();
    let routed = port
        .login_source()
        .acquire(ReadPolicy::WriterOnly, None)
        .await;
    routed.unwrap().connection
}

/// What inserting `values` into `table` answers: the rows it wrote, or the
/// database's refusal.
async fn insert(
    connection: &dyn PortConnection,
    table: &str,
    values: &str,
) -> Result<u64, DatabaseError> {
    let statement = Statement::new(
        format!("insert into {table} values {values}"),
        Vec::<Bind>::new(),
    );
    connection
        .execute_count(&statement)
        .await
        .map_err(|error| match error {
            PortError::Database(error) => error,
            other => panic!("the insert failed outside the database: {other}"),
        })
}

/// A violated constraint's name and table, and the failure's kind and
/// native code.
type Violation<'e> = (
    Option<&'e str>,
    Option<(&'e str, &'e str)>,
    Option<DatabaseErrorKind>,
    Option<&'e str>,
);

fn violation(refusal: &DatabaseError) -> Violation<'_> {
    (
        refusal.constraint(),
        refusal
            .constraint_table()
            .map(|table| (table.schema(), table.name())),
        refusal.kind(),
        refusal.native_code(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn bitemporal_history_admits_meeting_and_disjoint_rows_and_refuses_overlaps() {
    let model = model("models/temporal-authored-index.yaml");
    let named = names(&model, default_binding(), "Assignment");
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&model, default_binding()).await;
    let connection = connection(&database).await;
    let row = |id: u8, code: &str, valid: (&str, &str), tx: (&str, &str)| {
        format!(
            "({id}, '{code}', 'label', 1, '{}', '{}', '{}', '{}')",
            valid.0, valid.1, tx.0, tx.1
        )
    };
    let (january, march, june, september) =
        ("2026-01-01Z", "2026-03-01Z", "2026-06-01Z", "2026-09-01Z");
    let admitted = [
        row(1, "a", (january, june), (january, "infinity")),
        row(1, "b", (june, "infinity"), (january, "infinity")),
        row(1, "c", (january, june), ("2025-01-01Z", january)),
        row(2, "d", (january, june), (january, "infinity")),
    ];
    for values in &admitted {
        assert_eq!(
            insert(connection.as_ref(), "px.assignment", values).await,
            Ok(1),
            "{values}"
        );
    }
    let refused = |values: String| {
        let connection = connection.as_ref();
        async move {
            insert(connection, "px.assignment", &values)
                .await
                .unwrap_err()
        }
    };
    let overlap = refused(row(1, "e", (march, september), (march, "2026-12-01Z"))).await;
    let empty_valid = refused(row(3, "f", (june, june), (january, "infinity"))).await;
    let empty_tx = refused(row(3, "g", (january, june), (june, june))).await;
    let table = Some(("px", "assignment"));
    assert_eq!(
        [
            violation(&overlap),
            violation(&empty_valid),
            violation(&empty_tx)
        ],
        [
            (
                Some(named.exclusion()),
                table,
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23P01")
            ),
            (
                named.interval_check(TemporalDimension::ValidTime),
                table,
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23514")
            ),
            (
                named.interval_check(TemporalDimension::TransactionTime),
                table,
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23514")
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn transaction_time_history_admits_meeting_rows_and_refuses_overlaps_and_empty_intervals() {
    let model = model("models/temporal-authored-index.yaml");
    let named = names(&model, default_binding(), "Handle");
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&model, default_binding()).await;
    let connection = connection(&database).await;
    let row =
        |code: &str, tx: (&str, &str)| format!("(1, '{code}', 'label', '{}', '{}')", tx.0, tx.1);
    for values in [
        row("a", ("2026-01-01Z", "2026-06-01Z")),
        row("b", ("2026-06-01Z", "infinity")),
    ] {
        assert_eq!(
            insert(connection.as_ref(), "px.handle", &values).await,
            Ok(1),
            "{values}"
        );
    }
    let refused = |values: String| {
        let connection = connection.as_ref();
        async move { insert(connection, "px.handle", &values).await.unwrap_err() }
    };
    let overlap = refused(row("c", ("2026-03-01Z", "2026-04-01Z"))).await;
    let empty = refused(row("d", ("2026-09-01Z", "2026-09-01Z"))).await;
    let table = Some(("px", "handle"));
    assert_eq!(
        [violation(&overlap), violation(&empty)],
        [
            (
                Some(named.exclusion()),
                table,
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23P01")
            ),
            (
                named.interval_check(TemporalDimension::TransactionTime),
                table,
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23514")
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_table_protects_an_object_whatever_its_concrete_and_concrete_tables_each_their_own()
 {
    let instrument = model("models/instrument.yaml");
    let statements = provisioning_statements(&instrument, default_binding());
    let shared = names(&instrument, default_binding(), "Instrument");
    assert!(
        statements
            .iter()
            .any(|statement| statement.contains(&format!(
                "constraint {} exclude using gist (id with =, tstzrange(from_z, thru_z) with &&, \
             tstzrange(in_z, out_z) with &&)",
                shared.exclusion()
            ))),
        "{statements:?}"
    );
    let rate = model("models/rate.yaml");
    let [deposit, loan] =
        ["DepositRate", "LoanRate"].map(|entity| names(&rate, default_binding(), entity));
    assert_ne!(deposit.exclusion(), loan.exclusion());

    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&instrument, default_binding()).await;
    database.create_tables(&rate, default_binding()).await;
    let connection = connection(&database).await;
    let current = "'2026-01-01Z', 'infinity', '2026-01-01Z', 'infinity'";
    let bond = format!("(1, 'bond', 1.00, 0.05, null, {current})");
    let stock =
        "(1, 'stock', 1.00, null, 'PX', '2026-01-01Z', '2026-12-01Z', '2026-01-01Z', 'infinity')";
    assert_eq!(
        insert(connection.as_ref(), "px.instrument", &bond).await,
        Ok(1)
    );
    let shared_overlap = insert(connection.as_ref(), "px.instrument", stock)
        .await
        .unwrap_err();
    assert_eq!(
        violation(&shared_overlap),
        (
            Some(shared.exclusion()),
            Some(("px", "instrument")),
            Some(DatabaseErrorKind::ConstraintViolation),
            Some("23P01")
        )
    );
    let overlapping = "(1, 1.00, null, '2026-03-01Z', '2026-09-01Z', '2026-03-01Z', 'infinity')";
    for (table, named) in [("deposit_rate", &deposit), ("loan_rate", &loan)] {
        let qualified = format!("px.{table}");
        assert_eq!(
            insert(
                connection.as_ref(),
                &qualified,
                &format!("(1, 1.00, null, {current})")
            )
            .await,
            Ok(1),
            "{table}"
        );
        let overlap = insert(connection.as_ref(), &qualified, overlapping)
            .await
            .unwrap_err();
        assert_eq!(
            violation(&overlap),
            (
                Some(named.exclusion()),
                Some(("px", table)),
                Some(DatabaseErrorKind::ConstraintViolation),
                Some("23P01")
            )
        );
    }
}

/// A table-per-concrete-subtype family whose root declares a unique index,
/// and a table-per-hierarchy family whose concrete subtype and dormant
/// abstract subtype each declare one.
const FAMILY_INDICES: &str = r"
entities:
  - name: Rate
    namespace: parallax.compatibility
    inheritance: { role: root, strategy: table-per-concrete-subtype }
    temporality: bitemporal
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: amount, type: 'numeric(18,2)' }
    indices:
      - { name: rate_amount, attributes: [amount], unique: true }
  - name: DepositRate
    namespace: parallax.compatibility
    table: deposit_rate
    inheritance: { role: concrete-subtype, parent: parallax.compatibility.Rate }
    attributes:
      - { name: grade, type: string, maxLength: 8, nullable: true }
  - name: LoanRate
    namespace: parallax.compatibility
    table: loan_rate
    inheritance: { role: concrete-subtype, parent: parallax.compatibility.Rate }
    attributes:
      - { name: spread, type: 'numeric(18,2)', nullable: true }
  - name: Instrument
    namespace: parallax.compatibility
    table: instrument
    inheritance:
      role: root
      strategy: table-per-hierarchy
      tag: { column: kind }
    temporality: bitemporal
    attributes:
      - { name: id, type: int64, primaryKey: true }
  - name: Stock
    namespace: parallax.compatibility
    inheritance:
      role: concrete-subtype
      parent: parallax.compatibility.Instrument
      tagValue: stock
    attributes:
      - { name: ticker, type: string, maxLength: 8, nullable: true }
    indices:
      - { name: stock_ticker, attributes: [ticker] }
  - name: Bond
    namespace: parallax.compatibility
    inheritance:
      role: abstract-subtype
      parent: parallax.compatibility.Instrument
    attributes:
      - { name: coupon, type: 'numeric(18,4)', nullable: true }
    indices:
      - { name: bond_coupon, attributes: [coupon] }
";

#[tokio::test(flavor = "multi_thread")]
async fn each_table_of_a_family_carries_the_indices_of_every_entity_it_stores_columns_for() {
    let model = parallax_descriptor::from_yaml(FAMILY_INDICES).unwrap();
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&model, default_binding()).await;
    let held = database
        .query(
            "select tablename, indexname, indexdef from pg_indexes \
             where indexname like 'pxi\\_%' order by 1",
        )
        .await;
    let columns: BTreeSet<(&str, &str)> = held
        .iter()
        .map(|row| {
            let definition = row[2].as_deref().unwrap();
            (
                row[0].as_deref().unwrap(),
                &definition[definition.rfind('(').unwrap()..],
            )
        })
        .collect();
    assert_eq!(
        columns,
        BTreeSet::from([
            ("deposit_rate", "(amount, out_z, thru_z)"),
            ("instrument", "(coupon, out_z, thru_z)"),
            ("instrument", "(ticker, out_z, thru_z)"),
            ("loan_rate", "(amount, out_z, thru_z)"),
        ])
    );
    let connection = connection(&database).await;
    let current = "'2026-01-01Z', 'infinity', '2026-01-01Z', 'infinity'";
    for row in held
        .iter()
        .filter(|row| row[0].as_deref() != Some("instrument"))
    {
        let (table, index) = (row[0].as_deref().unwrap(), row[1].as_deref());
        let qualified = format!("px.{table}");
        let same_amount = |id: u8| format!("({id}, 1.00, null, {current})");
        assert_eq!(
            insert(connection.as_ref(), &qualified, &same_amount(1)).await,
            Ok(1)
        );
        let duplicate = insert(connection.as_ref(), &qualified, &same_amount(2))
            .await
            .unwrap_err();
        assert_eq!(
            violation(&duplicate),
            (
                index,
                Some(("px", table)),
                Some(DatabaseErrorKind::UniqueViolation),
                Some("23505")
            )
        );
    }
}
