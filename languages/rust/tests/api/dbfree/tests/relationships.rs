use parallax::prelude::*;
use parallax::{
    BuildError, DomainModel, EntityIdentity, EntityMetadata, ModelIssues, Node, NullPlacement,
    RelationshipCardinality, RelationshipKind, SortDirection, StorageLayout, Unloaded,
};
use parallax_descriptor::{
    DriftError, LoadError, check_drift, from_json, from_yaml, to_json, to_yaml,
};

#[derive(Entity)]
#[parallax(namespace = "sales", table = "customers")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at.desc().nulls_first(), id)))]
#[parallax(reverse_of(accounts: BusinessAccount.owner))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub display_name: String,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "orders")]
#[parallax(reverse_of(customer: Customer.orders))]
#[parallax(one_to_one(invoice: Invoice, join(id = order_id), dependent))]
#[parallax(one_to_many(order_notes: Note, name = "notes", join(id = order_id), order_by(id.asc().nulls_last())))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(name = "customerRef")]
    pub customer_id: i64,
    pub placed_at: i64,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
}

#[derive(Entity)]
#[parallax(
    namespace = "sales",
    table = "notes",
    storage(document(column = "body"))
)]
pub struct Note {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub text: String,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "accounts")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(BusinessAccount))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "sales", tag_value = "business")]
#[parallax(many_to_one(owner: Customer, join(owner_id = id)))]
pub struct BusinessAccount {
    #[parallax(parent)]
    pub account: Account,
}

const SHARED_YAML: &str = "\
entities:
  - name: Account
    namespace: sales
    table: accounts
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: ownerId, type: int64 }
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }
  - name: BusinessAccount
    namespace: sales
    relationships:
      - name: owner
        cardinality: many-to-one
        join: { source: ownerId, target: { entity: sales.Customer, attribute: id } }
    inheritance: { role: concrete-subtype, parent: sales.Account, tagValue: business }
  - name: Customer
    namespace: sales
    table: customers
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: displayName, type: string }
    relationships:
      - name: orders
        cardinality: one-to-many
        join: { source: id, target: { entity: Order, attribute: customerRef } }
        orderBy:
          - { attribute: placedAt, direction: desc, nulls: first }
          - { attribute: id, direction: asc, nulls: last }
      - { name: accounts, reverseOf: BusinessAccount.owner }
  - name: Invoice
    namespace: sales
    table: invoices
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: orderId, type: int64 }
  - name: Note
    namespace: sales
    table: notes
    layout: { document: { column: body } }
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: orderId, type: int64 }
      - { name: text, type: string }
  - name: Order
    namespace: sales
    table: orders
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: customerRef, type: int64 }
      - { name: placedAt, type: int64 }
    relationships:
      - { name: customer, reverseOf: sales.Customer.orders }
      - name: invoice
        cardinality: one-to-one
        join: { source: id, target: { entity: Invoice, attribute: orderId } }
        dependent: true
      - name: notes
        cardinality: one-to-many
        join: { source: id, target: { entity: Note, attribute: orderId } }
        orderBy: [{ attribute: id }]
";

fn compiled() -> DomainModel {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<Invoice>()
        .entity::<Note>()
        .entity::<Account>()
        .entity::<BusinessAccount>()
        .build()
        .unwrap()
        .domain_model()
        .clone()
}

fn entity<'m>(model: &'m DomainModel, name: &'static str) -> EntityMetadata<'m> {
    model
        .entity(&EntityIdentity::new(Some("sales"), name))
        .unwrap()
}

/// Each issue's element, code and related elements.
fn formation_issues(model: Result<TypedModel, BuildError>) -> ModelIssues {
    match model {
        Err(BuildError::Model(issues)) => issues,
        other => panic!("formation did not refuse the model: {other:?}"),
    }
}

fn found(issues: &ModelIssues) -> Vec<(String, &str, Vec<String>)> {
    issues
        .iter()
        .map(|issue| {
            (
                issue.element().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

#[test]
fn a_typed_model_matches_its_descriptor_with_inherited_and_renamed_join_fields() {
    let compiled = compiled();
    let shared = from_yaml(SHARED_YAML).unwrap();
    check_drift(&compiled, &shared).unwrap();
    let yaml = to_yaml(&compiled).unwrap();
    assert_eq!(yaml, to_yaml(&shared).unwrap());
    check_drift(&compiled, &from_yaml(&yaml).unwrap()).unwrap();
    check_drift(&compiled, &from_json(&to_json(&compiled).unwrap()).unwrap()).unwrap();
}

#[test]
fn export_writes_each_relationship_s_form_and_ordering_canonically() {
    let yaml = to_yaml(&compiled()).unwrap();
    assert!(
        yaml.contains(
            "\
    relationships:
      - name: orders
        cardinality: one-to-many
        join:
          source: id
          target:
            entity: sales.Order
            attribute: customerRef
        orderBy:
          - attribute: placedAt
            direction: desc
            nulls: first
          - attribute: id
      - name: accounts
        reverseOf: sales.BusinessAccount.owner
"
        ),
        "{yaml}"
    );
    assert!(
        yaml.contains(
            "\
      - name: invoice
        cardinality: one-to-one
        join:
          source: id
          target:
            entity: sales.Invoice
            attribute: orderId
        dependent: true
"
        ),
        "{yaml}"
    );
    assert!(
        yaml.contains("    layout:\n      document:\n        column: body\n"),
        "{yaml}"
    );
}

fn models() -> [DomainModel; 2] {
    [compiled(), from_yaml(SHARED_YAML).unwrap()]
}

#[test]
fn a_defining_relationship_reads_its_join_and_ordering() {
    for model in models() {
        let customer = entity(&model, "Customer");
        let orders = customer.relationship("orders").unwrap();
        assert_eq!(orders.entity().identity(), customer.identity());
        assert_eq!(orders.target().identity().name(), "Order");
        let RelationshipKind::Defining {
            cardinality,
            join,
            dependent,
        } = orders.kind()
        else {
            panic!("orders defines its join");
        };
        assert_eq!(cardinality, RelationshipCardinality::OneToMany);
        assert!(!dependent);
        assert_eq!(join.source().name(), "id");
        assert_eq!(join.target().name(), "customerRef");
        assert_eq!(join.target_entity().identity().name(), "Order");
        let terms: Vec<(&str, SortDirection, NullPlacement)> = orders
            .order_by()
            .map(|term| (term.attribute().name(), term.direction(), term.nulls()))
            .collect();
        assert_eq!(
            terms,
            [
                (
                    "placedAt",
                    SortDirection::Descending,
                    NullPlacement::NullsFirst
                ),
                ("id", SortDirection::Ascending, NullPlacement::NullsLast),
            ]
        );
    }
}

#[test]
fn a_reverse_relationship_reads_its_defining_peer() {
    for model in models() {
        let order = entity(&model, "Order");
        let RelationshipKind::Reverse { reverse_of } =
            order.relationship("customer").unwrap().kind()
        else {
            panic!("customer reverses Customer.orders");
        };
        assert_eq!(reverse_of.name(), "orders");
        assert_eq!(reverse_of.entity().identity().name(), "Customer");
        assert_eq!(
            order
                .relationships()
                .map(|relationship| relationship.name())
                .collect::<Vec<_>>(),
            ["customer", "invoice", "notes"]
        );
    }
}

#[test]
fn a_join_source_may_be_inherited_and_a_layout_is_the_root_s() {
    for model in models() {
        let business = entity(&model, "BusinessAccount");
        let RelationshipKind::Defining { join, .. } =
            business.relationship("owner").unwrap().kind()
        else {
            panic!("owner defines its join");
        };
        assert_eq!(join.source().name(), "ownerId");
        assert_eq!(join.source().entity().name(), "Account");
        assert_eq!(
            entity(&model, "Note").storage(),
            &StorageLayout::Document {
                column: "body".into()
            }
        );
        assert_eq!(
            entity(&model, "Customer").storage(),
            &StorageLayout::Columns
        );
    }
}

#[test]
fn a_descendant_inherits_its_ancestors_relationships() {
    let model = compiled();
    let account = entity(&model, "Account");
    assert!(account.relationship("owner").is_none());
    let business = entity(&model, "BusinessAccount");
    assert_eq!(business.declared_relationships().count(), 1);
    assert_eq!(business.declared_storage(), None);
}

#[test]
fn drift_tells_reordered_relationships_from_missing_ones_and_shows_both_values_of_a_change() {
    let shared = SHARED_YAML
        .replace(
            "      - name: orders\n        cardinality: one-to-many\n        join: { source: id, target: { entity: Order, attribute: customerRef } }\n        orderBy:\n          - { attribute: placedAt, direction: desc, nulls: first }\n          - { attribute: id, direction: asc, nulls: last }\n      - { name: accounts, reverseOf: BusinessAccount.owner }\n",
            "      - { name: accounts, reverseOf: BusinessAccount.owner }\n      - name: orders\n        cardinality: one-to-many\n        join: { source: id, target: { entity: Order, attribute: customerRef } }\n        orderBy:\n          - { attribute: placedAt, direction: desc }\n          - { attribute: id, direction: asc, nulls: last }\n",
        )
        .replace(
            "        dependent: true\n",
            "",
        )
        .replace(
            "      - name: notes\n        cardinality: one-to-many\n        join: { source: id, target: { entity: Note, attribute: orderId } }\n        orderBy: [{ attribute: id }]\n",
            "",
        );
    let Err(DriftError::Drift(drift)) = check_drift(&compiled(), &from_yaml(&shared).unwrap())
    else {
        panic!("the models differ");
    };
    assert_eq!(
        drift.to_string(),
        "\
drift between the compiled model and the shared descriptor:
  sales.Customer.orders  orderBy[0].nulls: absent shared, \"first\" compiled
  sales.Customer  relationships order: [accounts, orders] shared, [orders, accounts] compiled
  sales.Order.invoice  dependent: absent shared, true compiled
  sales.Order.notes  missing from the shared descriptor"
    );
}

#[derive(Entity)]
#[parallax(table = "products")]
pub struct Product {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "stock_lines")]
#[parallax(many_to_one(product: Product, join(product_id = id)))]
pub struct StockLine {
    #[parallax(primary_key)]
    pub id: i64,
    pub product_id: i64,
}

#[test]
fn a_join_target_the_descriptor_cannot_spell_is_refused() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Product>()
            .entity::<StockLine>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [(
            "sales.StockLine.product".to_owned(),
            "metamodel-entity-reference-not-expressible",
            vec!["Product".to_owned()]
        )]
    );
}

#[derive(Entity)]
#[parallax(table = "catalogs")]
#[parallax(one_to_many(entries: CatalogEntry, join(id = catalog_id)))]
pub struct Catalog {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "catalog_entries")]
pub struct CatalogEntry {
    #[parallax(primary_key)]
    pub id: i64,
    pub catalog_id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "listings")]
#[parallax(reverse_of(catalog: Catalog.entries))]
pub struct Listing {
    #[parallax(primary_key)]
    pub id: i64,
}

#[test]
fn a_reverse_peer_the_descriptor_cannot_spell_is_refused() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Catalog>()
            .entity::<CatalogEntry>()
            .entity::<Listing>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [(
            "sales.Listing.catalog".to_owned(),
            "metamodel-entity-reference-not-expressible",
            vec!["Catalog".to_owned()]
        )]
    );
}

#[derive(Entity)]
#[parallax(table = "shelves")]
#[parallax(one_to_many(bins: Slot, join(id = shelf_id), order_by(shelf)))]
#[parallax(index("shelves_bins", attributes(bins)))]
pub struct Shelf {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "slots")]
#[parallax(reverse_of(shelf: Shelf.bins))]
pub struct Slot {
    #[parallax(primary_key)]
    pub id: i64,
    pub shelf_id: i64,
}

#[derive(Entity)]
#[parallax(table = "racks")]
#[parallax(one_to_many(pegs: Peg, join(pegs = rack_id)))]
pub struct Rack {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "pegs")]
pub struct Peg {
    #[parallax(primary_key)]
    pub id: i64,
    pub rack_id: i64,
}

#[derive(Entity)]
#[parallax(table = "rack_returns")]
#[parallax(reverse_of(rack: Rack.id))]
pub struct RackReturn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[test]
fn a_field_of_the_wrong_kind_reaches_resolution() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Shelf>()
            .entity::<Slot>()
            .entity::<Rack>()
            .entity::<Peg>()
            .entity::<RackReturn>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [
            (
                "RackReturn.rack".to_owned(),
                "metamodel-unresolved-relationship-reference",
                vec!["Rack.id".to_owned()]
            ),
            (
                "Shelf.bins".to_owned(),
                "metamodel-unresolved-attribute-reference",
                vec!["Slot.shelf".to_owned()]
            ),
            (
                "Shelf.shelves_bins".to_owned(),
                "metamodel-index-attribute-missing",
                vec!["Shelf.bins".to_owned()]
            ),
        ]
    );
}

#[test]
fn a_join_source_of_the_wrong_kind_reaches_the_relationship_rule_set() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Rack>()
            .entity::<Peg>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [(
            "Rack.pegs".to_owned(),
            "relationship-join-source-invalid",
            vec!["Rack.pegs".to_owned()]
        )]
    );
}

#[derive(Entity)]
#[parallax(strategy = table_per_concrete_subtype)]
#[parallax(variants(Bus, Truck, Van))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
    pub code: String,
}

#[derive(Entity)]
#[parallax(table = "vans")]
pub struct Van {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    #[parallax(column = "code")]
    pub van_code: String,
}

#[derive(Entity)]
#[parallax(table = "trucks")]
pub struct Truck {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    #[parallax(column = "load")]
    pub capacity: i64,
}

#[derive(Entity)]
#[parallax(table = "buses")]
pub struct Bus {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    #[parallax(column = "load")]
    pub seats: i64,
}

#[test]
fn a_concrete_table_claims_its_inherited_columns_and_siblings_do_not_share_one() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Vehicle>()
            .entity::<Van>()
            .entity::<Truck>()
            .entity::<Bus>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [
            (
                "Van.vanCode".to_owned(),
                "inheritance-materialization-key-collision",
                vec!["Vehicle.code".to_owned()]
            ),
            (
                "Van.vanCode".to_owned(),
                "storage-layout-column-collision",
                vec!["Vehicle.code".to_owned()]
            ),
        ]
    );
}

#[derive(Entity)]
#[parallax(table = "documents", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Memo))]
pub struct Document {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "memo", storage(document(column = "body")))]
pub struct Memo {
    #[parallax(parent)]
    pub document: Document,
}

#[test]
fn a_descendant_s_layout_is_refused_at_the_descendant() {
    let issues = formation_issues(
        TypedModel::builder()
            .entity::<Document>()
            .entity::<Memo>()
            .build(),
    );
    assert_eq!(
        found(&issues),
        [(
            "Memo".to_owned(),
            "inheritance-layout-not-root-owned",
            vec!["Document".to_owned()]
        )]
    );
}

/// Each issue of a descriptor's model that formation refuses.
fn refused(yaml: &str) -> Vec<(String, &'static str, Vec<String>)> {
    let Err(LoadError::Model(issues)) = from_yaml(yaml) else {
        panic!("formation refuses the model");
    };
    issues
        .iter()
        .map(|issue| {
            (
                issue.element().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

fn issue(
    element: &str,
    code: &'static str,
    related: &[&str],
) -> (String, &'static str, Vec<String>) {
    (
        element.to_owned(),
        code,
        related
            .iter()
            .map(|related| (*related).to_owned())
            .collect(),
    )
}

#[test]
fn a_chain_of_reverses_that_closes_on_itself_is_a_cycle_at_each_reverse() {
    assert_eq!(
        refused(
            "\
entities:
  - name: A
    table: a
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: bId, type: int64}
    relationships:
      - {name: toB, reverseOf: B.toA}
      - {name: viaC, reverseOf: C.toA}
  - name: B
    table: b
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - {name: toA, reverseOf: A.toB}
  - name: C
    table: c
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - {name: toA, reverseOf: B.toA}
"
        ),
        [
            issue("A.toB", "relationship-reverse-cycle", &["B.toA"]),
            issue("A.viaC", "relationship-reverse-cycle", &["C.toA"]),
            issue("B.toA", "relationship-reverse-cycle", &["A.toB"]),
            issue("C.toA", "relationship-reverse-cycle", &["B.toA"]),
        ]
    );
}

#[test]
fn reverses_of_a_reverse_claim_nothing_and_an_ordering_over_a_scalar_collection_is_refused() {
    assert_eq!(
        refused(
            "\
entities:
  - name: Customer
    table: customers
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - name: orders
        cardinality: one-to-many
        join: {source: id, target: {entity: Order, attribute: customerId}}
        orderBy: [{attribute: tags}, {attribute: tags, direction: desc}]
  - name: Order
    table: orders
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: customerId, type: int64}
      - {name: tags, type: string, multiplicity: many}
    relationships:
      - {name: customer, reverseOf: Customer.orders}
  - name: Audit
    table: audits
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - {name: order, reverseOf: Order.customer}
  - name: Review
    table: reviews
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - {name: order, reverseOf: Order.customer}
"
        ),
        [
            issue(
                "Audit.order",
                "relationship-reverse-not-defining",
                &["Order.customer"]
            ),
            issue(
                "Customer.orders",
                "relationship-order-attribute-invalid",
                &["Order.tags"]
            ),
            issue(
                "Review.order",
                "relationship-reverse-not-defining",
                &["Order.customer"]
            ),
        ]
    );
}

#[test]
fn a_reverse_that_reaches_one_entity_declares_no_ordering() {
    assert_eq!(
        refused(
            "\
entities:
  - name: Customer
    table: customers
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - name: orders
        cardinality: one-to-many
        join: {source: id, target: {entity: Order, attribute: customerId}}
  - name: Order
    table: orders
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: customerId, type: int64}
      - {name: tags, type: string, multiplicity: many}
    relationships:
      - name: customer
        reverseOf: Customer.orders
        orderBy: [{attribute: id}]
"
        ),
        [issue("Order.customer", "relationship-order-on-to-one", &[])]
    );
}

#[test]
fn a_relationship_shares_the_field_namespace_and_the_rendered_keys() {
    assert_eq!(
        refused(
            "\
entities:
  - name: Party
    table: parties
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: owner, type: int64}
      - {name: notes, type: string, column: \"contacts[0]\"}
    relationships:
      - name: contacts
        cardinality: one-to-many
        join: {source: id, target: {entity: Contact, attribute: partyId}}
    inheritance: {role: root, strategy: table-per-hierarchy, tag: {column: kind}}
  - name: Firm
    relationships:
      - name: owner
        cardinality: many-to-one
        join: {source: id, target: {entity: Contact, attribute: id}}
    inheritance: {role: concrete-subtype, parent: Party, tagValue: firm}
  - name: Contact
    table: contacts
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: partyId, type: int64}
"
        ),
        [
            issue(
                "Firm.owner",
                "inheritance-materialization-key-collision",
                &["Party.owner"]
            ),
            issue(
                "Firm.owner",
                "inheritance-member-shadowing",
                &["Party.owner"]
            ),
            issue(
                "Party.notes",
                "inheritance-materialization-key-collision",
                &["Party.contacts"]
            ),
        ]
    );
}

#[test]
fn a_document_storage_keeps_a_temporal_entity_s_endpoints_in_their_own_columns() {
    let yaml = "\
entity:
  name: Note
  table: notes
  temporality: transaction-time
  layout: { document: { column: in_z } }
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: text, type: string }
";
    assert_eq!(
        refused(yaml),
        [issue(
            "Note",
            "storage-layout-column-collision",
            &["Note.txStart"]
        )]
    );
    from_yaml(&yaml.replace("column: in_z", "column: body")).unwrap();
}

#[test]
fn an_attribute_that_hides_an_inherited_relationship_is_refused() {
    assert_eq!(
        refused(
            "\
entities:
  - name: Party
    table: parties
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - name: contacts
        cardinality: one-to-many
        join: {source: id, target: {entity: Contact, attribute: partyId}}
    inheritance: {role: root, strategy: table-per-hierarchy, tag: {column: kind}}
  - name: Firm
    attributes:
      - {name: contacts, type: string}
    inheritance: {role: concrete-subtype, parent: Party, tagValue: firm}
  - name: Contact
    table: contacts
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: partyId, type: int64}
"
        ),
        [
            issue(
                "Firm.contacts",
                "inheritance-member-shadowing",
                &["Party.contacts"]
            ),
            issue(
                "Party.contacts",
                "inheritance-materialization-key-collision",
                &["Firm.contacts"]
            ),
        ]
    );
}

#[derive(Entity)]
#[parallax(table = "employees")]
#[parallax(many_to_one(manager: Self, join(manager_id = id)))]
#[parallax(reverse_of(reports: Self.manager))]
pub struct Employee {
    #[parallax(primary_key)]
    pub id: i64,
    pub manager_id: i64,
}

trait Reporting {
    type Line;
}

#[derive(Entity)]
#[parallax(table = "teams")]
#[parallax(many_to_one(lead: <Self as Reporting>::Line, join(lead_id = id)))]
pub struct Team {
    #[parallax(primary_key)]
    pub id: i64,
    pub lead_id: i64,
}

impl Reporting for Team {
    type Line = Employee;
}

#[test]
fn a_relationship_to_its_own_entity_is_a_token_reaching_that_entity() {
    let _: parallax::ToOne<Employee, Employee> = Employee::FIELDS.manager();
    let _: parallax::ToMany<Employee, Employee> = Employee::FIELDS.reports();
    let model = TypedModel::builder().entity::<Employee>().build().unwrap();
    let employee = model
        .domain_model()
        .entity(&EntityIdentity::new(None, "Employee"))
        .unwrap();
    assert!(["manager", "reports"].iter().all(|name| {
        employee.relationship(name).unwrap().target().identity() == employee.identity()
    }));
}

type ToOneAccessor<T, U = T> = fn(&Node<T>) -> Result<Option<Node<U>>, Unloaded>;

macro_rules! seated {
    (Self) => {
        Desk
    };
    (Desk) => {
        Employee
    };
}

macro_rules! same {
    ($target:ty) => {
        $target
    };
}

#[derive(Entity)]
#[parallax(table = "desks")]
#[parallax(many_to_one(occupant: seated!(Self), join(occupant_id = id)))]
#[parallax(many_to_one(neighbour: same!(Self), join(neighbour_id = id)))]
pub struct Desk {
    #[parallax(primary_key)]
    pub id: i64,
    pub occupant_id: i64,
    pub neighbour_id: i64,
}

#[test]
fn self_in_a_type_macro_s_target_names_the_entity_in_metadata_tokens_and_accessors() {
    let _: parallax::ToOne<Desk, Employee> = Desk::FIELDS.occupant();
    let _: parallax::ToOne<Desk, Desk> = Desk::FIELDS.neighbour();
    let _: ToOneAccessor<Desk, Employee> = Node::<Desk>::occupant;
    let _: ToOneAccessor<Desk> = Node::<Desk>::neighbour;
    let model = TypedModel::builder()
        .entity::<Desk>()
        .entity::<Employee>()
        .build()
        .unwrap();
    let desk = model
        .domain_model()
        .entity(&EntityIdentity::new(None, "Desk"))
        .unwrap();
    for (relationship, target) in [("occupant", "Employee"), ("neighbour", "Desk")] {
        assert_eq!(
            desk.relationship(relationship).unwrap().target().identity(),
            &EntityIdentity::new(None, target),
            "{relationship}"
        );
    }
}

#[derive(Entity)]
#[parallax(table = "matches")]
#[parallax(many_to_one(previous: Self, join(previous_id = id)))]
pub struct r#Match {
    #[parallax(primary_key)]
    pub id: i64,
    pub previous_id: i64,
}

#[test]
fn a_raw_named_entity_reaches_itself() {
    let _: parallax::ToOne<Match, Match> = Match::FIELDS.previous();
    let _: ToOneAccessor<Match> = Node::<Match>::previous;
}

mod staff {
    use parallax::Entity;

    pub type S = Staffer;

    #[derive(Entity)]
    #[parallax(table = "staffers")]
    #[parallax(many_to_one(manager: S, join(manager_id = id)))]
    #[parallax(reverse_of(reports: S.manager))]
    pub struct Staffer {
        #[parallax(primary_key)]
        pub id: i64,
        pub manager_id: i64,
    }
}

#[test]
fn a_target_named_like_the_tokens_scope_parameter_reaches_its_own_type() {
    use parallax::NodeList;
    use staff::{Staffer, StafferRelationships};
    let _: parallax::ToOne<Staffer, Staffer> = Staffer::FIELDS.manager();
    let _: parallax::ToMany<Staffer, Staffer> = Staffer::FIELDS.reports();
    let _: ToOneAccessor<Staffer> = Node::<Staffer>::manager;
    let _: fn(&Node<Staffer>) -> Result<NodeList<Staffer>, Unloaded> = Node::<Staffer>::reports;
}

#[derive(Entity)]
#[parallax(table = "branches")]
#[parallax(one_to_many(tellers: Teller, join(id = branch_id)))]
pub struct Branch {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "tellers")]
#[parallax(reverse_of(branch: Branch.tellers))]
pub(crate) struct Teller {
    #[parallax(primary_key)]
    pub id: i64,
    pub branch_id: i64,
}

#[test]
fn a_public_entity_reaches_a_less_visible_one() {
    let _: parallax::ToMany<Branch, Teller> = Branch::FIELDS.tellers();
    let _: parallax::ToOne<Teller, Branch> = Teller::FIELDS.branch();
    let model = TypedModel::builder()
        .entity::<Branch>()
        .entity::<Teller>()
        .build()
        .unwrap();
    let tellers = model
        .domain_model()
        .entity(&EntityIdentity::new(None, "Branch"))
        .unwrap()
        .relationship("tellers")
        .unwrap();
    assert_eq!(
        tellers.target().identity(),
        &EntityIdentity::new(None, "Teller")
    );
}

#[test]
fn a_target_selected_through_a_private_trait_is_its_entity() {
    let _: parallax::ToOne<Team, Employee> = Team::FIELDS.lead();
    let model = TypedModel::builder()
        .entity::<Team>()
        .entity::<Employee>()
        .build()
        .unwrap();
    let lead = model
        .domain_model()
        .entity(&EntityIdentity::new(None, "Team"))
        .unwrap()
        .relationship("lead")
        .unwrap();
    assert_eq!(
        lead.target().identity(),
        &EntityIdentity::new(None, "Employee")
    );
}

#[derive(Entity)]
#[parallax(table = "ledgers", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(CompanyLedger))]
pub struct Ledger {
    #[parallax(primary_key)]
    pub id: i64,
    pub ledger: i64,
    pub code: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "company")]
#[parallax(many_to_one(holder: Holder, join(ledger.ledger = id)))]
pub struct CompanyLedger {
    #[parallax(parent)]
    pub ledger: Ledger,
    #[parallax(name = "companyCode")]
    pub code: i64,
}

#[derive(Entity)]
#[parallax(table = "holders")]
#[parallax(one_to_many(ledgers: CompanyLedger, join(id = ledger.ledger), order_by(ledger.code.desc(), code)))]
pub struct Holder {
    #[parallax(primary_key)]
    pub id: i64,
}

#[test]
fn a_hidden_inherited_field_is_named_through_the_parent_token() {
    let typed = TypedModel::builder()
        .entity::<Ledger>()
        .entity::<CompanyLedger>()
        .entity::<Holder>()
        .build()
        .unwrap();
    let described = from_yaml(
        "\
entities:
  - name: CompanyLedger
    attributes:
      - {name: companyCode, type: int64}
    relationships:
      - name: holder
        cardinality: many-to-one
        join: {source: ledger, target: {entity: Holder, attribute: id}}
    inheritance: {role: concrete-subtype, parent: Ledger, tagValue: company}
  - name: Holder
    table: holders
    attributes:
      - {name: id, type: int64, primaryKey: true}
    relationships:
      - name: ledgers
        cardinality: one-to-many
        join: {source: id, target: {entity: CompanyLedger, attribute: ledger}}
        orderBy: [{attribute: code, direction: desc}, {attribute: companyCode}]
  - name: Ledger
    table: ledgers
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: ledger, type: int64}
      - {name: code, type: int64}
    inheritance: {strategy: table-per-hierarchy, role: root, tag: {column: kind}}
",
    )
    .unwrap();
    check_drift(typed.domain_model(), &described).unwrap();
}

/// A pair of abstract subtypes whose parents form a cycle, the first with
/// the relationships `extra` declares.
fn cyclic_family(extra: &str) -> String {
    format!(
        "\
entities:
  - name: Pet
    inheritance: {{role: abstract-subtype, parent: Paw}}
    attributes:
      - {{name: licenseId, type: int64}}
{extra}
  - name: Paw
    inheritance: {{role: abstract-subtype, parent: Pet}}
    attributes:
      - {{name: pawCount, type: int64}}
  - name: Clinic
    table: clinics
    attributes:
      - {{name: id, type: int64, primaryKey: true}}
      - {{name: pawCount, type: int64}}
"
    )
}

#[test]
fn an_entity_on_a_parent_cycle_has_only_its_own_fields_at_every_reference() {
    assert_eq!(
        refused(&cyclic_family(
            "    relationships:
      - name: clinic
        cardinality: many-to-one
        join: {source: pawCount, target: {entity: Clinic, attribute: id}}"
        )),
        [
            issue("Paw", "inheritance-cycle", &["Pet"]),
            issue(
                "Pet.clinic",
                "relationship-join-source-invalid",
                &["Pet.pawCount"]
            ),
        ]
    );
    assert_eq!(
        refused(&cyclic_family(
            "    relationships:
      - name: paws
        cardinality: one-to-many
        join: {source: licenseId, target: {entity: Paw, attribute: pawCount}}
        orderBy: [{attribute: licenseId}]
      - name: twin
        cardinality: one-to-one
        join: {source: licenseId, target: {entity: Paw, attribute: licenseId}}"
        )),
        [
            issue(
                "Pet.paws",
                "metamodel-unresolved-attribute-reference",
                &["Paw.licenseId"]
            ),
            issue(
                "Pet.twin",
                "metamodel-unresolved-attribute-reference",
                &["Paw.licenseId"]
            ),
        ]
    );
}

#[test]
fn a_cycle_through_either_declaration_of_a_repeated_parent_leaves_its_subtype_its_own_fields() {
    let cyclic_root = "
  - name: Root
    inheritance: {role: abstract-subtype, parent: Branch}
    attributes:
      - {name: note, type: int64}";
    let keyed_root = "
  - name: Root
    table: roots
    inheritance: {role: root, strategy: table-per-hierarchy, tag: {column: kind}}
    attributes:
      - {name: id, type: int64, primaryKey: true}
      - {name: code, type: int64}";
    let model = |roots: [&str; 2]| {
        format!(
            "\
entities:{}{}
  - name: Branch
    inheritance: {{role: abstract-subtype, parent: Root}}
    attributes:
      - {{name: shelf, type: int64}}
    indices:
      - {{name: byCode, attributes: [code]}}
  - name: Clinic
    table: clinics
    attributes:
      - {{name: id, type: int64, primaryKey: true}}
    relationships:
      - name: branch
        cardinality: many-to-one
        join: {{source: id, target: {{entity: Branch, attribute: code}}}}
        orderBy: [{{attribute: code}}]
",
            roots[0], roots[1]
        )
    };
    let expected = [
        issue(
            "Branch.byCode",
            "metamodel-index-attribute-missing",
            &["Branch.code"],
        ),
        issue(
            "Clinic.branch",
            "metamodel-unresolved-attribute-reference",
            &["Branch.code"],
        ),
        issue("Root", "metamodel-duplicate-entity-identity", &[]),
    ];
    assert_eq!(refused(&model([cyclic_root, keyed_root])), expected);
    assert_eq!(refused(&model([keyed_root, cyclic_root])), expected);
}

mod shop {
    use parallax::Entity;

    #[derive(Entity)]
    #[parallax(namespace = "shop", table = "customers")]
    #[parallax(one_to_many(orders: Order, join(id = customer_id)))]
    pub struct Customer {
        #[parallax(primary_key)]
        pub id: i64,
        pub name: String,
    }

    #[derive(Entity)]
    #[parallax(namespace = "shop", table = "orders")]
    #[parallax(reverse_of(customer: Customer.orders))]
    #[parallax(one_to_many(items: Item, join(id = order_id)))]
    pub struct Order {
        #[parallax(primary_key)]
        pub id: i64,
        pub customer_id: Option<i64>,
        pub status: String,
    }

    #[derive(Entity)]
    #[parallax(namespace = "shop", table = "items")]
    #[parallax(reverse_of(order: Order.items))]
    pub struct Item {
        #[parallax(primary_key)]
        pub id: i64,
        pub order_id: i64,
        pub sku: String,
    }

    #[derive(Entity)]
    #[parallax(namespace = "shop", table = "accounts")]
    #[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
    #[parallax(many_to_one(holder: Customer, join(holder_id = id)))]
    #[parallax(variants(GiftAccount))]
    pub struct Account {
        #[parallax(primary_key)]
        pub id: i64,
        pub holder_id: i64,
    }

    #[derive(Entity)]
    #[parallax(namespace = "shop", tag_value = "gift")]
    pub struct GiftAccount {
        #[parallax(parent)]
        pub account: Account,
        pub message: String,
    }
}

#[test]
fn a_module_reaches_the_relationships_of_entities_another_module_declares() {
    use parallax::NodeList;
    use shop::{
        Account, AccountRelationships, Customer, GiftAccount, GiftAccountDraft, Item, Order,
        OrderFields, OrderRelationships,
    };
    type ReachesCustomer<T> = fn(&Node<T>) -> Result<Option<Node<Customer>>, Unloaded>;

    let _: parallax::ToOne<Item, Order> = Item::FIELDS.order();
    let _: parallax::ToMany<Customer, Order> = Customer::FIELDS.orders();
    let _ = Item::filter(|i| i.order().customer().name.eq("Ada"));
    let _ = Customer::filter(|c| c.orders().any(|o| o.items().any(|i| i.sku.eq("a"))));
    let _ = Customer::filter(|c| c.orders().items().is_empty());
    let _ = Order::filter(|o| o.customer().exists_where(|c| c.name.eq("Ada")));
    let _ = Order::filter(|o| o.status.eq("open"))
        .include(OrderFields::items)
        .include(OrderFields::customer);
    let _: fn(&Node<Order>) -> Result<NodeList<Item>, Unloaded> = Node::<Order>::items;
    let _: ReachesCustomer<Order> = Node::<Order>::customer;
    let _ = GiftAccount::filter(|g| g.holder().name.eq("Ada").and(g.message.eq("hi")));
    let _: ReachesCustomer<Account> = Node::<Account>::holder;
    let mut draft = GiftAccountDraft::default();
    draft.message.set("hi");
    draft.holder_id.set(1);
}
