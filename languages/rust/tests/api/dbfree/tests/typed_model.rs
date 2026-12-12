use parallax::prelude::*;
use parallax::{
    BuildError, EntityIdentity, ModelIssues, ModelLocation, NeutralType, PersistenceMode,
    RegistrationIssue,
};

#[derive(Entity)]
#[parallax(namespace = "sales", table = "products")]
#[parallax(index("products_sku", attributes(sku), unique))]
pub struct Product {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(name = "stockCode", max_length = 20)]
    pub sku: String,
    #[parallax(column = "bin_no", read_only)]
    pub bin_number: i32,
}

#[derive(Entity)]
#[parallax(table = "rates", persistence = read_only)]
pub struct Rate {
    #[parallax(primary_key)]
    pub code: String,
}

fn formation_issues(model: Result<TypedModel, BuildError>) -> ModelIssues {
    match model {
        Err(BuildError::Model(issues)) => issues,
        other => panic!("formation did not refuse the model: {other:?}"),
    }
}

fn issues(issues: &ModelIssues) -> Vec<(String, &'static str)> {
    issues
        .iter()
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect()
}

#[test]
fn a_derived_entity_forms_with_its_declared_facts() {
    let typed = TypedModel::builder()
        .entity::<Rate>()
        .entity::<Product>()
        .build()
        .unwrap();
    let model = typed.domain_model();
    let identities: Vec<String> = model
        .entities()
        .map(|entity| entity.identity().to_string())
        .collect();
    assert_eq!(identities, ["Rate", "sales.Product"]);

    let product = model
        .entity(&EntityIdentity::new(Some("sales"), "Product"))
        .unwrap();
    assert_eq!(product.table(), Some("products"));
    assert_eq!(product.persistence(), PersistenceMode::ReadWrite);
    assert_eq!(product.primary_key().name(), "id");
    let attributes: Vec<_> = product
        .attributes()
        .map(|attribute| {
            (
                attribute.name(),
                attribute.column(),
                attribute.neutral_type(),
                attribute.is_primary_key(),
                attribute.read_only(),
                attribute.max_length(),
                attribute.nullable(),
            )
        })
        .collect();
    assert_eq!(
        attributes,
        [
            ("id", "id", NeutralType::Int64, true, false, None, false),
            (
                "stockCode",
                "stock_code",
                NeutralType::String,
                false,
                false,
                Some(20),
                false
            ),
            (
                "binNumber",
                "bin_no",
                NeutralType::Int32,
                false,
                true,
                None,
                false
            ),
        ]
    );
    let declared: Vec<&str> = product.declared_attributes().map(|a| a.name()).collect();
    assert_eq!(declared, ["id", "stockCode", "binNumber"]);
    assert_eq!(
        product.attribute("stockCode").unwrap().column(),
        "stock_code"
    );
    assert!(product.attribute("sku").is_none());

    let indices: Vec<(&str, Vec<&str>, bool)> = product
        .indices()
        .map(|index| {
            (
                index.name(),
                index.attributes().map(|a| a.name()).collect(),
                index.unique(),
            )
        })
        .collect();
    assert_eq!(
        indices,
        [
            ("products_pk", vec!["id"], true),
            ("products_sku", vec!["stockCode"], true),
        ]
    );
    let authored: Vec<&str> = product
        .authored_indices()
        .map(|index| index.name())
        .collect();
    assert_eq!(authored, ["products_sku"]);

    let rate = model.entity(&EntityIdentity::new(None, "Rate")).unwrap();
    assert_eq!(rate.persistence(), PersistenceMode::ReadOnly);
    assert_eq!(rate.table(), Some("rates"));
    let rate_indices: Vec<&str> = rate.indices().map(|index| index.name()).collect();
    assert_eq!(rate_indices, ["rates_pk"]);
    assert!(
        model
            .entity(&EntityIdentity::new(None, "Missing"))
            .is_none()
    );
}

#[derive(Entity)]
#[parallax(namespace = "Sales", table = "orders")]
pub struct Order {
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "lines")]
pub struct Line {
    #[parallax(primary_key)]
    pub order_id: i64,
    #[parallax(primary_key)]
    pub line_no: i32,
    #[parallax(name = "validStart")]
    pub starts: i64,
}

#[test]
fn build_reports_every_formation_issue_in_canonical_order() {
    let refused = formation_issues(
        TypedModel::builder()
            .entity::<Order>()
            .entity::<Line>()
            .entity::<Line>()
            .build(),
    );
    assert_eq!(
        issues(&refused),
        [
            ("Line".to_owned(), "metamodel-duplicate-entity-identity"),
            ("Line".to_owned(), "metamodel-primary-key-multiple"),
            (
                "Line.validStart".to_owned(),
                "metamodel-temporal-member-reserved"
            ),
            (
                "Sales.Order".to_owned(),
                "metamodel-invalid-entity-identity"
            ),
            ("Sales.Order".to_owned(), "metamodel-primary-key-missing"),
        ]
    );
    let multiple = (&refused)
        .into_iter()
        .find(|issue| issue.code() == "metamodel-primary-key-multiple")
        .unwrap();
    let related: Vec<String> = multiple.related().iter().map(ToString::to_string).collect();
    assert_eq!(related, ["Line.orderId", "Line.lineNo"]);
    assert_eq!(
        multiple.message(),
        "2 primary-key attributes are declared; exactly one is allowed"
    );
    let report = refused.to_string();
    assert!(
        report
            .starts_with("model refused, 5 issues:\n  Line  metamodel-duplicate-entity-identity  ")
    );
}

#[test]
fn a_single_issue_reads_in_the_singular() {
    let refused = formation_issues(
        TypedModel::builder()
            .entity::<Rate>()
            .entity::<Rate>()
            .build(),
    );
    assert_eq!(
        issues(&refused),
        [("Rate".to_owned(), "metamodel-duplicate-entity-identity")]
    );
    assert!(refused.to_string().starts_with("model refused, 1 issue:\n"));
    let error: &dyn std::error::Error = &refused;
    assert!(error.source().is_none());

    let refused = TypedModel::builder()
        .entity::<Rate>()
        .entity::<Rate>()
        .build()
        .unwrap_err();
    assert!(refused.to_string().starts_with("model refused, 1 issue:\n"));
    let error: &dyn std::error::Error = &refused;
    assert!(error.source().is_some());
}

mod first {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "fleet", table = "roots")]
    #[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
    #[parallax(variants(Leaf, Low))]
    pub struct Root {
        #[parallax(primary_key)]
        pub id: i64,
    }

    #[derive(Entity)]
    #[parallax(namespace = "fleet", tag_value = "leaf")]
    pub struct Leaf {
        #[parallax(parent)]
        pub root: Root,
    }

    #[derive(Entity)]
    #[parallax(namespace = "fleet", role = abstract_subtype)]
    #[parallax(variants(Low))]
    pub struct Mid {
        #[parallax(parent)]
        pub root: Root,
        pub grade: i32,
    }

    #[derive(Entity)]
    #[parallax(namespace = "fleet", tag_value = "low")]
    pub struct Low {
        #[parallax(parent)]
        pub mid: Mid,
    }
}

mod second {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "fleet", table = "roots")]
    #[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
    pub struct Root {
        #[parallax(primary_key)]
        pub id: i64,
    }

    #[derive(Entity)]
    #[parallax(namespace = "fleet", role = abstract_subtype)]
    pub struct Mid {
        #[parallax(parent)]
        pub root: super::first::Root,
        pub grade: i32,
    }
}

fn registration_issues(model: Result<TypedModel, BuildError>) -> Vec<RegistrationIssue> {
    match model {
        Err(BuildError::Registration(issues)) => issues,
        other => panic!("build did not refuse a registration: {other:?}"),
    }
}

#[test]
fn a_subtype_whose_parent_struct_is_not_the_one_registered_for_its_parent_is_refused() {
    TypedModel::builder()
        .entity::<first::Root>()
        .entity::<first::Leaf>()
        .entity::<first::Mid>()
        .entity::<first::Low>()
        .build()
        .unwrap();

    let refused = registration_issues(
        TypedModel::builder()
            .entity::<second::Root>()
            .entity::<first::Leaf>()
            .build(),
    );
    let [issue] = &refused[..] else {
        panic!("one issue, not {refused:?}");
    };
    assert_eq!(issue.code(), "entity-type-parent-mismatch");
    assert!(issue.subtype().ends_with("::first::Leaf"));
    assert_eq!(
        issue.parent_entity(),
        &EntityIdentity::new(Some("fleet"), "Root")
    );
    assert!(issue.registered_parent().ends_with("::second::Root"));
    assert!(issue.declared_parent().ends_with("::first::Root"));
    let report = BuildError::Registration(refused.clone()).to_string();
    assert!(report.starts_with("typed model refused, 1 registration issue:\n  "));

    let refused = TypedModel::builder()
        .entity::<second::Root>()
        .entity::<first::Leaf>()
        .entity::<second::Mid>()
        .build()
        .unwrap_err();
    let BuildError::Registration(issues) = &refused else {
        panic!("a registration refusal, not {refused:?}");
    };
    let [leaf, mid] = &issues[..] else {
        panic!("two issues, not {issues:?}");
    };
    assert!(leaf.subtype().ends_with("::first::Leaf"));
    assert!(mid.subtype().ends_with("::second::Mid"));
    let report = refused.to_string();
    assert!(report.starts_with("typed model refused, 2 registration issues:\n  "));
    assert!(report.contains("  entity-type-parent-mismatch  "));
    let error: &dyn std::error::Error = &refused;
    assert!(error.source().is_none());
}

#[test]
fn a_subtype_below_an_intermediate_struct_registered_from_elsewhere_is_refused() {
    let refused = registration_issues(
        TypedModel::builder()
            .entity::<first::Root>()
            .entity::<second::Mid>()
            .entity::<first::Low>()
            .build(),
    );
    let found: Vec<_> = refused
        .iter()
        .map(|issue| {
            (
                issue.code(),
                issue.parent_entity().to_string(),
                issue.registered_parent().ends_with("::second::Mid"),
                issue.declared_parent().ends_with("::first::Mid"),
            )
        })
        .collect();
    assert_eq!(
        found,
        [(
            "entity-type-parent-mismatch",
            "fleet.Mid".to_owned(),
            true,
            true
        )]
    );
}

#[derive(Entity)]
#[parallax(table = "shadows")]
#[parallax(index("shadows_code", attributes(code)))]
pub struct Shadow {
    #[parallax(primary_key)]
    pub id: i64,
    pub code: String,
}

impl Shadow {
    pub const IDENTITY: EntityIdentity = EntityIdentity::new(None, "Other");
    pub const FIELDS: () = ();
}

#[test]
fn the_derive_reads_its_own_constants_past_inherent_ones() {
    let typed = TypedModel::builder().entity::<Shadow>().build().unwrap();
    let shadow = typed
        .domain_model()
        .entity(&<Shadow as Entity>::IDENTITY)
        .unwrap();
    let indices: Vec<&str> = shadow.indices().map(|index| index.name()).collect();
    assert_eq!(indices, ["shadows_pk", "shadows_code"]);
}

mod shadowed_primitives {
    #![expect(
        unused_imports,
        reason = "the imports shadow names a derive must not read"
    )]
    #![expect(dead_code, reason = "the test builds a model and no objects")]
    use core::num::NonZeroU32 as u32;
    use core::num::NonZeroUsize as usize;
    use std::convert::Infallible as bool;
    use std::convert::Infallible as str;

    use parallax::prelude::*;

    #[derive(ValueObject)]
    pub struct Note {
        pub text: String,
    }

    #[derive(Entity)]
    #[parallax(table = "ledgers")]
    #[parallax(many_to_one(previous: Self, join(previous_id = id)))]
    pub struct Ledger {
        #[parallax(primary_key)]
        pub id: i64,
        pub previous_id: Option<i64>,
        pub note: Option<Note>,
    }
}

#[test]
fn the_derive_reads_no_name_an_application_import_shadows() {
    TypedModel::builder()
        .entity::<shadowed_primitives::Ledger>()
        .build()
        .unwrap();
}

#[derive(Entity)]
#[parallax(table = "matches")]
pub struct r#Match {
    #[parallax(primary_key)]
    pub id: i64,
}

#[test]
fn a_raw_struct_name_is_the_entity_name() {
    let typed = TypedModel::builder().entity::<r#Match>().build().unwrap();
    assert!(
        typed
            .domain_model()
            .entity(&EntityIdentity::new(None, "Match"))
            .is_some()
    );
}

#[test]
fn identities_order_and_print_canonically() {
    let mut identities = [
        EntityIdentity::from_strings(Some("sales".to_owned()), "Order".to_owned()),
        EntityIdentity::new(None, "Zone"),
        EntityIdentity::new(Some("billing"), "Payment"),
    ];
    identities.sort();
    let printed: Vec<String> = identities.iter().map(ToString::to_string).collect();
    assert_eq!(printed, ["Zone", "billing.Payment", "sales.Order"]);
}

#[test]
fn an_index_is_found_by_name_whether_derived_or_authored() {
    let typed = TypedModel::builder().entity::<Product>().build().unwrap();
    let product = typed
        .domain_model()
        .entity(&<Product as Entity>::IDENTITY)
        .unwrap();
    let by_name = |name| product.index(name).map(|index| index.name());
    assert_eq!(by_name("products_pk"), Some("products_pk"));
    assert_eq!(by_name("products_sku"), Some("products_sku"));
    assert_eq!(by_name("stockCode"), None);
}

#[test]
fn an_entity_sorts_before_its_attributes_and_its_attributes_before_its_indices() {
    let entity = || EntityIdentity::new(None, "Order");
    let locations = [
        ModelLocation::Entity(entity()),
        ModelLocation::Attribute(entity(), "z".into()),
        ModelLocation::Index(entity(), "a".into()),
        ModelLocation::Entity(EntityIdentity::new(None, "Product")),
    ];
    assert!(locations.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn numeric_holds_core_bounds() {
    let numeric = NeutralType::numeric(18, 2);
    assert!(
        matches!(numeric, Some(NeutralType::Numeric(numeric)) if (numeric.precision(), numeric.scale()) == (18, 2))
    );
    assert!(NeutralType::numeric(1, 1).is_some());
    assert_eq!(NeutralType::numeric(0, 0), None);
    assert_eq!(NeutralType::numeric(2, 5), None);
}
