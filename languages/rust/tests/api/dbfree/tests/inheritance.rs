use parallax::prelude::*;
use parallax::{
    AbstractEntity, AttributeMetadata, BuildError, ConcreteEntity, DomainModel, EntityIdentity,
    EntityMetadata, InheritanceMetadata, InheritanceStrategy, IsA, ModelIssues, PersistenceMode,
    TemporalDimension, Temporality,
};
use parallax_descriptor::{LoadError, check_drift, from_json, from_yaml, to_json, to_yaml};

#[derive(Entity)]
#[parallax(namespace = "billing", table = "payments", persistence = read_only)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i64))]
#[parallax(variants(CardPayment, ChequePayment, Refund, VoucherPayment, WalletPayment))]
pub struct Payment {
    #[parallax(primary_key, key_sequence("payment_id"))]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", role = abstract_subtype)]
#[parallax(variants(CardPayment, WalletPayment))]
pub struct OnlinePayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub gateway: String,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub online: OnlinePayment,
    pub last_four: String,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "wallet")]
pub struct WalletPayment {
    #[parallax(parent)]
    pub online: OnlinePayment,
}

#[derive(Entity)]
#[parallax(namespace = "ledger", temporality = bitemporal)]
#[parallax(strategy = table_per_concrete_subtype)]
#[parallax(variants(Credit))]
pub struct Entry {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "ledger", table = "credits")]
pub struct Credit {
    #[parallax(parent)]
    pub entry: Entry,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "refund")]
pub struct Refund {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(primary_key, key_sequence("refund_id"))]
    pub refund_id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "cheque")]
pub struct ChequePayment {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(column = "amount")]
    pub face_value: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "voucher")]
pub struct VoucherPayment {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(name = "voucherAmount")]
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(strategy = table_per_concrete_subtype)]
#[parallax(variants(Truck, Van))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "vans")]
pub struct Van {
    #[parallax(parent)]
    pub vehicle: Vehicle,
}

#[derive(Entity)]
#[parallax(namespace = "fleet", table = "trucks")]
pub struct Truck {
    #[parallax(parent)]
    pub vehicle: Vehicle,
}

mod spelled_like_the_path {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(table = "routes", strategy = table_per_hierarchy, tag(column = "kind"))]
    #[parallax(variants(Hike))]
    pub struct Route {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(name = "path")]
        pub __path: String,
    }

    #[derive(Entity)]
    #[parallax(tag_value = "hike")]
    pub struct Hike {
        #[parallax(parent)]
        pub __path: Route,
    }
}

mod spelled_like_the_position {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(table = "ps", strategy = table_per_hierarchy, tag(column = "kind"))]
    #[parallax(variants(Q))]
    #[parallax(many_to_one(next: P, join(next_id = id)))]
    pub struct P {
        #[parallax(primary_key)]
        pub id: i64,
        pub next_id: i64,
    }

    #[derive(Entity)]
    #[parallax(tag_value = "q")]
    pub struct Q {
        #[parallax(parent)]
        pub p: P,
    }
}

const SHARED_YAML: &str = "\
entities:
  - name: CardPayment
    namespace: billing
    attributes:
      - { name: lastFour, type: string }
    inheritance: { role: concrete-subtype, parent: OnlinePayment, tagValue: card }
  - name: OnlinePayment
    namespace: billing
    attributes:
      - { name: gateway, type: string }
    inheritance: { role: abstract-subtype, parent: billing.Payment }
  - name: Payment
    namespace: billing
    table: payments
    persistence: read-only
    attributes:
      - name: id
        type: int64
        primaryKey: true
        pkGeneration: { strategy: key-sequence, name: payment_id }
      - { name: amount, type: int64 }
      - { name: version, type: int64, optimisticLocking: true }
    inheritance:
      strategy: table-per-hierarchy
      role: root
      tag: { column: kind }
  - name: WalletPayment
    namespace: billing
    inheritance: { role: concrete-subtype, parent: OnlinePayment, tagValue: wallet }
  - name: Credit
    namespace: ledger
    table: credits
    attributes:
      - { name: amount, type: int64 }
    inheritance: { role: concrete-subtype, parent: Entry }
  - name: Entry
    namespace: ledger
    temporality: bitemporal
    attributes:
      - { name: id, type: int64, primaryKey: true }
    inheritance: { strategy: table-per-concrete-subtype, role: root }
";

fn compiled() -> DomainModel {
    TypedModel::builder()
        .entity::<Payment>()
        .entity::<OnlinePayment>()
        .entity::<CardPayment>()
        .entity::<WalletPayment>()
        .entity::<Entry>()
        .entity::<Credit>()
        .build()
        .unwrap()
        .domain_model()
        .clone()
}

fn entity<'m>(
    model: &'m DomainModel,
    namespace: &'static str,
    name: &'static str,
) -> EntityMetadata<'m> {
    model
        .entity(&EntityIdentity::new(Some(namespace), name))
        .unwrap()
}

fn names<'m>(attributes: impl Iterator<Item = AttributeMetadata<'m>>) -> Vec<&'m str> {
    attributes.map(|attribute| attribute.name()).collect()
}

#[test]
fn a_typed_family_matches_its_descriptor_under_both_strategies() {
    let compiled = compiled();
    let shared = from_yaml(SHARED_YAML).unwrap();
    check_drift(&compiled, &shared).unwrap();
    let yaml = to_yaml(&compiled).unwrap();
    assert_eq!(yaml, to_yaml(&shared).unwrap());
    check_drift(&compiled, &from_yaml(&yaml).unwrap()).unwrap();
    check_drift(&compiled, &from_json(&to_json(&compiled).unwrap()).unwrap()).unwrap();
}

#[test]
fn a_descendant_sees_its_ancestors_members_and_declares_only_its_own() {
    for model in [compiled(), from_yaml(SHARED_YAML).unwrap()] {
        let card = entity(&model, "billing", "CardPayment");
        assert_eq!(
            names(card.attributes()),
            ["id", "amount", "version", "gateway", "lastFour"]
        );
        assert_eq!(names(card.declared_attributes()), ["lastFour"]);
        assert_eq!(names(card.authored_attributes()), ["lastFour"]);
        assert_eq!(card.attribute("amount").unwrap().name(), "amount");
        assert_eq!(card.primary_key().name(), "id");
        assert_eq!(
            card.primary_key().key_sequence().unwrap().name(),
            "payment_id"
        );
        assert_eq!(card.version().unwrap().name(), "version");
        assert_eq!(card.persistence(), PersistenceMode::ReadOnly);
        assert_eq!(card.declared_persistence(), None);
        assert!(card.table().is_none());
        assert_eq!(
            names(entity(&model, "billing", "WalletPayment").declared_attributes()),
            Vec::<&str>::new()
        );
    }
}

#[test]
fn a_descendant_inherits_its_root_s_temporality_and_axes_and_declares_neither() {
    for model in [compiled(), from_yaml(SHARED_YAML).unwrap()] {
        let credit = entity(&model, "ledger", "Credit");
        assert_eq!(credit.temporality(), Temporality::Bitemporal);
        assert_eq!(credit.declared_temporality(), None);
        assert_eq!(credit.declared_as_of_axes().count(), 0);
        let axes: Vec<TemporalDimension> =
            credit.as_of_axes().map(|axis| axis.dimension()).collect();
        assert_eq!(
            axes,
            [
                TemporalDimension::ValidTime,
                TemporalDimension::TransactionTime
            ]
        );
        assert!(
            credit
                .as_of_axis(TemporalDimension::TransactionTime)
                .is_some()
        );
        let entry = entity(&model, "ledger", "Entry");
        assert_eq!(entry.declared_temporality(), Some(Temporality::Bitemporal));
        assert_eq!(
            names(credit.attributes()),
            names(entry.attributes())
                .into_iter()
                .chain(["amount"])
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn each_position_states_its_role_strategy_and_parent() {
    let model = compiled();
    let payment = entity(&model, "billing", "Payment");
    assert!(matches!(
        payment.inheritance(),
        Some(InheritanceMetadata::Root(InheritanceStrategy::TablePerHierarchy { tag_column })) if tag_column == "kind"
    ));
    assert!(payment.inheritance().unwrap().parent().is_none());
    let online = entity(&model, "billing", "OnlinePayment");
    assert!(matches!(
        online.inheritance(),
        Some(InheritanceMetadata::AbstractSubtype { parent }) if parent.identity() == payment.identity()
    ));
    let card = entity(&model, "billing", "CardPayment");
    assert!(matches!(
        card.inheritance(),
        Some(InheritanceMetadata::ConcreteSubtype { parent, tag_value: Some("card") }) if parent.identity() == online.identity()
    ));
    assert!(matches!(
        entity(&model, "ledger", "Entry").inheritance(),
        Some(InheritanceMetadata::Root(
            InheritanceStrategy::TablePerConcreteSubtype
        ))
    ));
    assert!(matches!(
        entity(&model, "ledger", "Credit").inheritance(),
        Some(InheritanceMetadata::ConcreteSubtype {
            tag_value: None,
            ..
        })
    ));
}

#[test]
fn a_subtype_s_field_tokens_reach_every_inherited_member() {
    assert_eq!(CardPayment::FIELDS.last_four.name(), "lastFour");
    assert_eq!(CardPayment::FIELDS.gateway.name(), "gateway");
    assert_eq!(CardPayment::FIELDS.amount.name(), "amount");
    assert_eq!(CardPayment::FIELDS.id.name(), "id");
}

#[test]
fn a_subtype_s_field_tokens_reach_each_ancestor_s_through_its_parent_field() {
    assert_eq!(CardPayment::FIELDS.online.gateway.name(), "gateway");
    assert_eq!(CardPayment::FIELDS.online.payment.id.name(), "id");
    assert_eq!(VoucherPayment::FIELDS.amount.name(), "voucherAmount");
    assert_eq!(VoucherPayment::FIELDS.payment.amount.name(), "amount");
}

#[test]
fn a_family_member_s_tokens_hold_their_own_path_apart_from_every_declared_member() {
    use spelled_like_the_path::{Hike, HikeFields, Route, RouteFields};
    assert_eq!(Route::FIELDS.__path.name(), "path");
    assert_eq!(Hike::FIELDS.__path.__path.name(), "path");
    let _ = Route::filter(RouteFields::is_a::<Hike>);
    let _ = Hike::filter(HikeFields::is_a::<Hike>);
}

#[test]
fn a_family_member_s_tokens_name_their_position_apart_from_the_entity_and_its_targets() {
    use spelled_like_the_position::{P, PFields, Q};
    let _: &PFields<Q, Q> = &Q::FIELDS.p;
    let _ = P::filter(PFields::is_a::<Q>);
    let _ = Q::filter(|q| q.p.is_a::<Q>());
    let _ = Q::filter(|q| q.next().narrow::<Q>().is_a::<Q>());
}

fn card() -> CardPayment {
    CardPayment {
        online: OnlinePayment {
            payment: Payment { id: 7, amount: 40 },
            gateway: "stripe".to_owned(),
        },
        last_four: "4242".to_owned(),
    }
}

fn amount<T: AsRef<Payment>>(payment: &T) -> i64 {
    payment.as_ref().amount
}

fn is_a<T: IsA<P>, P: Entity>() {}

fn concrete<T: ConcreteEntity>() {}

fn abstract_position<T: AbstractEntity>() {}

#[test]
fn a_subtype_struct_reads_each_ancestor_s_members_flat_and_is_each_ancestor() {
    let mut card = card();
    assert_eq!((card.id, card.gateway.as_str()), (7, "stripe"));
    card.amount = 45;
    assert_eq!(card.online.payment.amount, 45);
    assert_eq!(amount(&card), 45);
    assert_eq!(amount(&card.online), 45);
    assert_eq!(AsRef::<OnlinePayment>::as_ref(&card).gateway, "stripe");
    assert_eq!(AsRef::<CardPayment>::as_ref(&card).last_four, "4242");
    is_a::<CardPayment, Payment>();
    is_a::<CardPayment, OnlinePayment>();
    is_a::<CardPayment, CardPayment>();
    is_a::<Payment, Payment>();
    concrete::<CardPayment>();
    concrete::<Credit>();
    abstract_position::<Payment>();
    abstract_position::<OnlinePayment>();
    abstract_position::<Entry>();
}

#[derive(Entity)]
#[parallax(namespace = "aviation", table = "crafts")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Glider))]
pub struct Craft {
    #[parallax(primary_key)]
    pub id: i64,
}

pub trait Lineage {
    type Parent;
}

#[derive(Entity)]
#[parallax(namespace = "aviation", tag_value = "glider")]
pub struct Glider {
    #[parallax(parent)]
    pub craft: <Self as Lineage>::Parent,
    pub wingspan: i32,
}

impl Lineage for Glider {
    type Parent = Craft;
}

#[test]
fn a_parent_type_spelled_through_self_reads_self_as_its_entity() {
    let _: &CraftFields<Glider, Glider> = &Glider::FIELDS.craft;
    assert_eq!(Glider::FIELDS.id.name(), "id");
    let model = TypedModel::builder()
        .entity::<Craft>()
        .entity::<Glider>()
        .build()
        .unwrap();
    let craft = entity(model.domain_model(), "aviation", "Craft");
    assert!(matches!(
        entity(model.domain_model(), "aviation", "Glider").inheritance(),
        Some(InheritanceMetadata::ConcreteSubtype { parent, tag_value: Some("glider") }) if parent.identity() == craft.identity()
    ));
}

#[test]
fn an_inherited_attribute_names_the_entity_that_declares_it() {
    for model in [compiled(), from_yaml(SHARED_YAML).unwrap()] {
        let card = entity(&model, "billing", "CardPayment");
        let declaring = |name: &str| card.attribute(name).unwrap().entity().to_string();
        assert_eq!(declaring("amount"), "billing.Payment");
        assert_eq!(declaring("gateway"), "billing.OnlinePayment");
        assert_eq!(declaring("lastFour"), "billing.CardPayment");
        assert_eq!(card.primary_key().entity().to_string(), "billing.Payment");
        let credit = entity(&model, "ledger", "Credit");
        let axis = credit.as_of_axis(TemporalDimension::ValidTime).unwrap();
        assert_eq!(axis.start().entity().to_string(), "ledger.Entry");
    }
}

#[test]
fn an_index_on_an_inherited_member_is_judged_by_every_declaration_of_the_ancestor() {
    const CHILD: &str = "
  - name: Child
    indices:
      - { name: byNote, attributes: [note] }
    inheritance: { role: concrete-subtype, parent: Parent, tagValue: child }";
    const PARENT_WITH_NOTE: &str = "
  - name: Parent
    table: parents
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: note, type: string }
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }";
    const PARENT_WITHOUT_NOTE: &str = "
  - name: Parent
    table: parents
    attributes:
      - { name: id, type: int64, primaryKey: true }
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }";
    let issues = |parents: [&str; 2]| -> Vec<(String, &'static str)> {
        let Err(LoadError::Model(issues)) =
            from_yaml(&format!("entities:{CHILD}{}{}", parents[0], parents[1]))
        else {
            panic!("formation refuses two declarations of one entity");
        };
        issues
            .iter()
            .map(|issue| (issue.location().to_string(), issue.code()))
            .collect()
    };
    let noted_first = issues([PARENT_WITH_NOTE, PARENT_WITHOUT_NOTE]);
    assert_eq!(noted_first, issues([PARENT_WITHOUT_NOTE, PARENT_WITH_NOTE]));
    assert!(
        noted_first.contains(&(
            "Child.byNote".to_owned(),
            "metamodel-index-attribute-not-local"
        )),
        "{noted_first:?}"
    );
}

#[test]
fn a_subtype_s_profile_derives_no_endpoint_its_attributes_could_repeat() {
    let Err(LoadError::Model(issues)) = from_yaml(
        "
entities:
  - name: Animal
    table: animal
    attributes:
      - { name: id, type: int64, primaryKey: true }
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }
  - name: Dog
    temporality: transaction-time
    attributes:
      - { name: txStart, type: timestamp }
    inheritance: { role: concrete-subtype, parent: Animal, tagValue: dog }
",
    ) else {
        panic!("formation judges the subtype's authored endpoint name");
    };
    let codes: Vec<&str> = issues.iter().map(parallax::ModelIssue::code).collect();
    assert_eq!(codes, ["metamodel-temporal-member-reserved"]);
}

fn formation_issues(model: Result<TypedModel, BuildError>) -> ModelIssues {
    match model {
        Err(BuildError::Model(issues)) => issues,
        other => panic!("formation did not refuse the model: {other:?}"),
    }
}

#[test]
fn a_subtype_that_declares_a_key_sequence_is_refused() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Payment>()
            .entity::<Refund>()
            .build(),
    );
    let found: Vec<(String, &str)> = issues
        .iter()
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect();
    assert!(
        found.contains(&(
            "billing.Refund.refundId".to_owned(),
            "pk-gen-key-sequence-subtype-override"
        )),
        "{found:?}"
    );
}

/// The member renders under the inherited key in the subtype's node and
/// claims the inherited column in the family's one table.
#[test]
fn a_subtype_member_rendered_under_an_inherited_column_is_refused_twice() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Payment>()
            .entity::<ChequePayment>()
            .build(),
    );
    let found: Vec<(String, &str, Vec<String>)> = issues
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "billing.ChequePayment.faceValue".to_owned(),
                "inheritance-materialization-key-collision",
                vec!["billing.Payment.amount".to_owned()]
            ),
            (
                "billing.ChequePayment.faceValue".to_owned(),
                "storage-layout-column-collision",
                vec!["billing.Payment.amount".to_owned()]
            )
        ]
    );
}

#[test]
fn a_namespaced_subtype_of_an_ownerless_parent_is_refused_because_no_descriptor_spells_it() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Vehicle>()
            .entity::<Truck>()
            .build(),
    );
    let found: Vec<(String, &str, Vec<String>)> = issues
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [(
            "fleet.Truck".to_owned(),
            "metamodel-entity-reference-not-expressible",
            vec!["Vehicle".to_owned()]
        )]
    );
    assert!(
        TypedModel::builder()
            .entity::<Vehicle>()
            .entity::<Van>()
            .build()
            .is_ok()
    );
    assert!(
        TypedModel::builder()
            .entity::<Entry>()
            .entity::<Credit>()
            .build()
            .is_ok()
    );
}

#[test]
fn a_deep_ancestry_resolves_to_its_issues() {
    const DEPTH: usize = 20_000;
    let subtypes = (0..DEPTH).map(|level| {
        let index = if level == 0 {
            "\n    indices:\n      - {name: byShelf, attributes: [shelf]}"
        } else {
            ""
        };
        format!(
            "\n  - name: L{level:05}\n    inheritance: {{role: abstract-subtype, parent: L{:05}}}{index}",
            level + 1
        )
    });
    let yaml = format!(
        "entities:{}
  - name: L{DEPTH:05}
    table: levels
    inheritance: {{role: root, strategy: table-per-hierarchy, tag: {{column: kind}}}}
    attributes:
      - {{name: id, type: int64, primaryKey: true}}
",
        subtypes.collect::<String>()
    );
    let Err(LoadError::Model(issues)) = from_yaml(&yaml) else {
        panic!("formation refuses the model");
    };
    let found: Vec<(String, &str)> = issues
        .iter()
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect();
    assert_eq!(
        found,
        [(
            "L00000.byShelf".to_owned(),
            "metamodel-index-attribute-missing"
        )]
    );
}
