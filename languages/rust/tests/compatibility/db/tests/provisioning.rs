//! The fixture's provisioning graded against the corpus: for each provisioning
//! case the binding claims, the statements the fixture creates tables with are
//! the shipped schema generator's, and they provision a live database.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_conformance::Adapter;
use parallax_core::{DomainModel, EntityIdentity};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner, provisioning_statements};
use parallax_postgres::{PostgresBinding, PostgresTable};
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

struct Case {
    name: String,
    document: JsonValue,
}

impl Case {
    fn evolve(&self) -> &JsonValue {
        get(get(&self.document, "when"), "evolve")
    }

    fn model(&self) -> DomainModel {
        let later = text(get(self.evolve(), "later"));
        parallax_descriptor::from_yaml(&fs::read_to_string(compatibility(later)).unwrap())
            .unwrap_or_else(|error| panic!("{}: {later} is refused: {error}", self.name))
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
