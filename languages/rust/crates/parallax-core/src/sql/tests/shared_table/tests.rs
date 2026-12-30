use std::borrow::Cow;
use std::num::NonZeroUsize;

use crate::database_binding::{DatabaseBinding, DatabaseLocation, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::inheritance::SubtypeSelection;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityReference,
    Inheritance, InheritanceStrategy, Multiplicity, PrimaryKeyGeneration, RelationshipCardinality,
    RelationshipDeclaration, ValueObjectAttributeDeclaration, ValueObjectDeclaration,
    ValueObjectOccurrence, ValueObjectSource,
};
use crate::object_query::{IncludePath, IncludeSegment, ObjectQuery};
use crate::port::Bind;
use crate::predicate::{Comparison, FieldPath, Predicate, Quantifier};
use crate::read_planning::ReadPlan;
use crate::sql::tests::{
    IN_STORE, ONLINE, PAYMENT, billing, narrowed, path, presence, quantified, rendered, selecting,
    text, text_eq,
};
use crate::sql::{ReadLock, StatementCache, StatementShape};
use crate::value::{NeutralType, Value};
use crate::wire::ScalarInput;

fn family_read(entity: &EntityIdentity) -> (String, Vec<Bind>) {
    let model = billing();
    let plan = ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    rendered(&model, &plan)
}

#[test]
fn an_abstract_read_projects_its_concretes_columns_and_the_tag_and_guards_below_the_root() {
    assert_eq!(
        family_read(&PAYMENT),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.till, t0.network, t0.tendered, \
             t0.provider from px.payment t0"
                .to_owned(),
            vec![]
        )
    );
    assert_eq!(
        family_read(&ONLINE),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.network, t0.provider from \
             px.payment t0 where t0.kind in (?, ?)"
                .to_owned(),
            vec![text("card"), text("wallet")]
        )
    );
    assert_eq!(
        family_read(&IN_STORE),
        (
            "select t0.id, t0.kind, t0.amount, t0.till, t0.tendered from px.payment t0 \
             where t0.kind = ?"
                .to_owned(),
            vec![text("cash")]
        )
    );
}

#[test]
fn an_authored_narrowing_to_the_whole_family_guards_a_shared_table_and_caches_apart() {
    let model = billing();
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let resolved = resolve(&binding, &model).unwrap();
    let cache = StatementCache::new(NonZeroUsize::new(4).unwrap());
    let read = |narrow_to: Option<SubtypeSelection>| {
        let plan = ReadPlan::new(
            model.entity(&PAYMENT).unwrap(),
            ObjectQuery {
                narrow_to,
                ..ObjectQuery::filtered(Predicate::Constant(true))
            },
        )
        .unwrap();
        cache
            .template(
                &StatementShape::read(&plan, ReadLock::None),
                &model,
                &resolved,
            )
            .sql()
            .to_string()
    };
    let columns = "select t0.id, t0.kind, t0.amount, t0.gateway, t0.till, t0.network, \
         t0.tendered, t0.provider from px.payment t0";
    assert_eq!(read(None), columns);
    assert_eq!(
        read(Some(selecting(&["billing.Payment"]))),
        format!("{columns} where t0.kind in (?, ?, ?)"),
        "an authored narrowing selecting every concrete still tests the tag, so it shares no \
         cached statement with the bare root"
    );
    assert_eq!(read(None), columns);
}

#[test]
fn a_predicate_narrowing_in_a_disjunction_is_grouped_and_binds_its_operand_before_its_tag() {
    let model = billing();
    let plan = ReadPlan::new(
        model.entity(&PAYMENT).unwrap(),
        ObjectQuery::filtered(Predicate::Or(vec![
            narrowed(&["billing.CardPayment"], text_eq("network", "visa")),
            narrowed(&["billing.CashPayment"], text_eq("tendered", "eur")),
        ])),
    )
    .unwrap();
    assert_eq!(
        rendered(&model, &plan),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.till, t0.network, t0.tendered, \
             t0.provider from px.payment t0 where (t0.network = ? and t0.kind = ?) or \
             (t0.tendered = ? and t0.kind = ?)"
                .to_owned(),
            vec![text("visa"), text("card"), text("eur"), text("cash")]
        )
    );
    let top = ReadPlan::new(
        model.entity(&PAYMENT).unwrap(),
        ObjectQuery::filtered(narrowed(
            &["billing.OnlinePayment"],
            Predicate::Or(vec![text_eq("gateway", "a"), text_eq("gateway", "b")]),
        )),
    )
    .unwrap();
    assert_eq!(
        rendered(&model, &top),
        (
            "select t0.id, t0.kind, t0.amount, t0.gateway, t0.till, t0.network, t0.tendered, \
             t0.provider from px.payment t0 where (t0.gateway = ? or t0.gateway = ?) and \
             t0.kind in (?, ?)"
                .to_owned(),
            vec![text("a"), text("b"), text("card"), text("wallet")]
        ),
        "a whole condition's narrowing takes no parentheses of its own, and its disjunctive \
         operand keeps its own"
    );
}

const OWNER: EntityIdentity = EntityIdentity::new(Some("kennel"), "Owner");
const ANIMAL: EntityIdentity = EntityIdentity::new(Some("kennel"), "Animal");
const TRAINER: EntityIdentity = EntityIdentity::new(Some("kennel"), "Trainer");
const DOG: EntityIdentity = EntityIdentity::new(Some("kennel"), "Dog");
const BIRD: EntityIdentity = EntityIdentity::new(Some("kennel"), "Bird");

/// Owners of animals, which dogs and cats share one table of, beside the
/// abstract birds no concrete subtype composes.
fn kennel() -> DomainModel {
    form_model(kennel_declarations()).unwrap()
}

fn kennel_declarations() -> Vec<EntityDeclaration> {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let concrete = |name, tag, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("kennel"), name))
            .attributes([attribute])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(ANIMAL),
                tag_value: Some(Cow::Borrowed(tag)),
            }))
    };
    let to_one = |name, source, target, field| {
        RelationshipDeclaration::defining(
            name,
            RelationshipCardinality::ManyToOne,
            source,
            EntityReference::Exact(target),
            field,
            false,
        )
    };
    vec![
        EntityDeclaration::new(OWNER)
            .table(Some("owner"))
            .attributes([
                key(),
                AttributeDeclaration::new("favoriteId", NeutralType::Int64, None).nullable(true),
            ])
            .relationships([
                RelationshipDeclaration::defining(
                    "animals",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(ANIMAL),
                    "ownerId",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "birds",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(BIRD),
                    "ownerId",
                    false,
                ),
                to_one("favorite", "favoriteId", ANIMAL, "id"),
                to_one("favoriteBird", "favoriteId", BIRD, "id"),
                RelationshipDeclaration::defining(
                    "firstAnimal",
                    RelationshipCardinality::OneToOne,
                    "id",
                    EntityReference::Exact(ANIMAL),
                    "ownerId",
                    false,
                ),
            ]),
        EntityDeclaration::new(ANIMAL)
            .table(Some("animal"))
            .attributes([
                key(),
                AttributeDeclaration::new("ownerId", NeutralType::Int64, None).nullable(true),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerHierarchy {
                    tag_column: Cow::Borrowed("kind"),
                },
            )))
            .relationships([to_one("companion", "ownerId", BIRD, "id")]),
        concrete(
            "Dog",
            "dog",
            AttributeDeclaration::new("bark", NeutralType::Int32, None).nullable(true),
        )
        .attributes([
            AttributeDeclaration::new("trainerId", NeutralType::Int64, None).nullable(true),
        ])
        .relationships([RelationshipDeclaration::defining(
            "trainer",
            RelationshipCardinality::ManyToOne,
            "trainerId",
            EntityReference::Exact(TRAINER),
            "id",
            false,
        )]),
        EntityDeclaration::new(TRAINER)
            .table(Some("trainer"))
            .attributes([
                key(),
                AttributeDeclaration::new("starId", NeutralType::Int64, None).nullable(true),
            ])
            .relationships([to_one("star", "starId", DOG, "id")]),
        concrete(
            "Cat",
            "cat",
            AttributeDeclaration::new("indoor", NeutralType::Boolean, None).nullable(true),
        ),
        bird(),
    ]
}

/// The abstract bird, of which the kennel composes no concrete, with its
/// young and its keeper.
fn bird() -> EntityDeclaration {
    EntityDeclaration::new(BIRD)
        .inheritance(Some(Inheritance::AbstractSubtype {
            parent: EntityReference::Exact(ANIMAL),
        }))
        .relationships([
            RelationshipDeclaration::defining(
                "young",
                RelationshipCardinality::OneToMany,
                "id",
                EntityReference::Exact(ANIMAL),
                "ownerId",
                false,
            ),
            RelationshipDeclaration::defining(
                "keeper",
                RelationshipCardinality::ManyToOne,
                "ownerId",
                EntityReference::Exact(TRAINER),
                "id",
                false,
            ),
        ])
}

#[test]
fn a_quantifier_over_a_shared_table_binds_each_narrowing_s_operand_before_its_tag() {
    let model = kennel();
    let render = |predicate| {
        let plan = ReadPlan::new(
            model.entity(&OWNER).unwrap(),
            ObjectQuery::filtered(predicate),
        )
        .unwrap();
        let (sql, binds) = rendered(&model, &plan);
        let (_, condition) = sql.split_once(" where ").unwrap();
        (condition.to_owned(), binds)
    };
    let bark = || Predicate::Compare {
        operator: Comparison::GreaterThan,
        subject: FieldPath::field("bark"),
        operand: ScalarInput::Value(Value::Int32(3)),
    };
    assert_eq!(
        render(quantified(
            Quantifier::Any,
            "Owner.animals",
            Some(narrowed(&["kennel.Dog"], bark()))
        )),
        (
            "exists (select 1 from px.animal t1 where t1.owner_id = t0.id and t1.bark > ? and \
             t1.kind = ?)"
                .to_owned(),
            vec![Bind::Scalar(Value::Int32(3)), text("dog")]
        ),
        "a quantifier whose whole condition narrows reads the selected candidates alone"
    );
    assert_eq!(
        render(quantified(
            Quantifier::All,
            "Owner.animals",
            Some(Predicate::Or(vec![
                Predicate::Not(Box::new(narrowed(
                    &["kennel.Dog"],
                    Predicate::Constant(true)
                ))),
                narrowed(&["kennel.Dog"], bark()),
            ])),
        )),
        (
            "not exists (select 1 from px.animal t1 where t1.owner_id = t0.id and not (not \
             t1.kind = ? or (t1.bark > ? and t1.kind = ?)) is true)"
                .to_owned(),
            vec![text("dog"), Bind::Scalar(Value::Int32(3)), text("dog")]
        ),
        "a narrowing inside a disjunction is grouped and binds its operand before its tag"
    );
    assert_eq!(
        render(quantified(
            Quantifier::Any,
            "Owner.animals",
            Some(narrowed(
                &["kennel.Dog"],
                Predicate::Presence {
                    path: FieldPath::field("trainer"),
                    condition: None,
                    negated: false,
                }
            )),
        )),
        (
            "exists (select 1 from px.animal t1 where t1.owner_id = t0.id and exists (select 1 \
             from px.trainer t2 where t2.id = t1.trainer_id) and t1.kind = ?)"
                .to_owned(),
            vec![text("dog")]
        ),
        "a relationship only the subtype declares correlates by the subtype's column of the \
         shared table"
    );
}

fn refusal(model: &DomainModel, entity: &EntityIdentity, query: ObjectQuery) -> &'static str {
    ReadPlan::new(model.entity(entity).unwrap(), query)
        .unwrap_err()
        .code()
}

fn narrowed_to(alternatives: &[&str]) -> ObjectQuery {
    ObjectQuery {
        narrow_to: Some(selecting(alternatives)),
        ..ObjectQuery::filtered(Predicate::Constant(true))
    }
}

fn included(applies_to: Option<&[&str]>, segment: Option<&[&str]>) -> ObjectQuery {
    ObjectQuery {
        includes: vec![IncludePath {
            applies_to: applies_to.map(selecting),
            segments: vec![IncludeSegment {
                relationship: FieldPath::field("animals"),
                narrow_to: segment.map(selecting),
            }],
        }],
        ..ObjectQuery::filtered(Predicate::Constant(true))
    }
}

#[test]
fn a_subtype_selection_is_refused_in_core_s_order_with_the_code_of_the_position_it_narrows() {
    let model = kennel();
    for (alternatives, code) in [
        (
            &["Animal", "Dog", "Dog"][..],
            "subtype-selection-duplicate-alternative",
        ),
        (
            &["Dog", "Dog", "Nowhere"],
            "subtype-selection-duplicate-alternative",
        ),
        (
            &["Dog", "kennel.Dog"],
            "subtype-selection-duplicate-alternative",
        ),
        (&["Animal", "Dog", "Nowhere"], "entity-not-in-model"),
        (
            &["Animal", "Dog", "Trainer"],
            "subtype-selection-overlapping-alternatives",
        ),
        (&["Bird"], "narrow-empty-effective-set"),
        (&[], "narrow-empty-effective-set"),
        (&["Trainer"], "narrow-outside-position"),
    ] {
        assert_eq!(
            refusal(&model, &ANIMAL, narrowed_to(alternatives)),
            code,
            "{alternatives:?}"
        );
    }
    let mut shared = kennel_declarations();
    shared.push(
        EntityDeclaration::new(EntityIdentity::new(Some("wild"), "Dog"))
            .table(Some("wild_dog"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    );
    assert_eq!(
        refusal(&form_model(shared).unwrap(), &ANIMAL, narrowed_to(&["Dog"])),
        "reference-ambiguous-entity-name"
    );
    let any_animal_narrowed = |to: &[&str]| {
        ObjectQuery::filtered(quantified(
            Quantifier::Any,
            "Owner.animals",
            Some(narrowed(to, Predicate::Constant(true))),
        ))
    };
    assert_eq!(
        refusal(&model, &OWNER, any_animal_narrowed(&["Trainer"])),
        "narrow-outside-relationship-target"
    );
    assert_eq!(
        refusal(&model, &OWNER, included(Some(&["Trainer"]), None)),
        "narrow-outside-position"
    );
    assert_eq!(
        refusal(&model, &OWNER, included(None, Some(&["Trainer"]))),
        "narrow-outside-relationship-target"
    );
}

#[test]
fn subtype_selections_naming_the_same_alternatives_in_another_order_are_equal() {
    assert_eq!(narrowed_to(&["Dog", "Cat"]), narrowed_to(&["Cat", "Dog"]));
    assert_ne!(narrowed_to(&["Dog", "Cat"]), narrowed_to(&["Dog"]));
}

#[test]
fn an_attribute_a_narrowing_does_not_cover_is_outside_its_scope_however_it_is_spelled() {
    let model = kennel();
    let cats_where = |predicate| ObjectQuery {
        narrow_to: Some(selecting(&["Cat"])),
        ..ObjectQuery::filtered(predicate)
    };
    let barks = |subject| Predicate::Compare {
        operator: Comparison::GreaterThan,
        subject,
        operand: ScalarInput::Value(Value::Int32(3)),
    };
    assert_eq!(
        refusal(&model, &ANIMAL, cats_where(barks(path("Dog.bark")))),
        "subtype-attribute-outside-narrow-scope"
    );
    assert_eq!(
        refusal(&model, &ANIMAL, cats_where(barks(FieldPath::field("bark")))),
        "subtype-attribute-outside-narrow-scope"
    );
    assert_eq!(
        refusal(&model, &ANIMAL, cats_where(barks(path("Trainer.id")))),
        "attribute-outside-active-position"
    );
}

#[test]
fn an_include_view_of_several_concretes_is_published_under_their_variants_in_canonical_order() {
    let model = kennel();
    let plan = ReadPlan::new(
        model.entity(&OWNER).unwrap(),
        included(None, Some(&["Dog", "Cat"])),
    )
    .unwrap();
    let names: Vec<&str> = plan
        .includes()
        .included(0)
        .map(|included| &*included.name)
        .collect();
    assert_eq!(names, ["animals[Cat,Dog]"]);
}

/// The `where` clause `predicate` renders over `entity` of the kennel,
/// after the joins it opens, and the values it binds.
fn kennel_condition(entity: &EntityIdentity, predicate: Predicate) -> (String, Vec<Bind>) {
    let model = kennel();
    let plan = ReadPlan::new(
        model.entity(entity).unwrap(),
        ObjectQuery::filtered(predicate),
    )
    .unwrap();
    let (sql, binds) = rendered(&model, &plan);
    let (_, from) = sql.split_once(" from ").unwrap();
    (from.to_owned(), binds)
}

#[test]
fn a_relationship_reaching_a_dormant_position_keeps_its_absent_candidate_answers() {
    let bird_id = |subject| Predicate::Compare {
        operator: Comparison::Eq,
        subject: path(subject),
        operand: ScalarInput::Value(Value::Int64(1)),
    };
    let cases = [
        (quantified(Quantifier::Any, "Owner.birds", None), "1 = 0"),
        (
            quantified(Quantifier::All, "Owner.birds", Some(bird_id("id"))),
            "1 = 1",
        ),
        (quantified(Quantifier::None, "Owner.birds", None), "1 = 1"),
        (presence("Owner.favoriteBird", None, true), "1 = 1"),
        (presence("Owner.favoriteBird", None, false), "1 = 0"),
    ];
    for (predicate, answer) in cases {
        assert_eq!(
            kennel_condition(&OWNER, predicate.clone()),
            (format!("px.owner t0 where {answer}"), Vec::new()),
            "{predicate:?}"
        );
    }
    assert_eq!(
        kennel_condition(&OWNER, bird_id("Owner.favoriteBird.id")),
        (
            "px.owner t0 where cast(null as bigint) = ?".to_owned(),
            vec![Bind::Scalar(Value::Int64(1))]
        )
    );
    assert_eq!(
        kennel_condition(&OWNER, bird_id("Owner.firstAnimal.companion.id")),
        (
            "px.owner t0 where (select cast(null as bigint) from px.animal t1 where t1.owner_id \
             = t0.id) = ?"
                .to_owned(),
            vec![Bind::Scalar(Value::Int64(1))]
        ),
        "the navigation before one without candidates selects a null of the field's type"
    );
    let owner_id = |value| Predicate::Compare {
        operator: Comparison::Eq,
        subject: path("Owner.id"),
        operand: ScalarInput::Value(Value::Int64(value)),
    };
    for skipped in [
        quantified(
            Quantifier::Any,
            "Owner.favoriteBird.young",
            Some(bird_id("id")),
        ),
        presence("Owner.favoriteBird", Some(bird_id("id")), false),
        Predicate::Narrow {
            path: Some(path("Owner.favoriteBird.keeper")),
            selection: selecting(&["kennel.Trainer"]),
            operand: Box::new(bird_id("id")),
        },
    ] {
        let (text_of, bound) =
            kennel_condition(&OWNER, Predicate::Or(vec![skipped.clone(), owner_id(20)]));
        assert_eq!(
            bound,
            vec![Bind::Scalar(Value::Int64(20))],
            "a condition past a navigation without candidates binds none of its operands, \
             and the next operation binds its own: {skipped:?} {text_of}"
        );
    }
}

#[test]
fn a_value_object_a_dormant_position_declares_resolves_without_a_mapping() {
    let mut declarations = kennel_declarations();
    let plumage = ValueObjectDeclaration::new(
        [ValueObjectAttributeDeclaration::new(
            "color",
            NeutralType::String,
            true,
            Multiplicity::One,
        )],
        [],
    );
    let bird = declarations
        .pop()
        .unwrap()
        .value_objects([ValueObjectOccurrence::new(
            "plumage",
            None,
            Multiplicity::One,
            true,
            ValueObjectSource::Inline(Box::new(plumage)),
        )]);
    declarations.push(bird);
    let model = form_model(declarations).unwrap();
    let color = |subject| Predicate::Compare {
        operator: Comparison::Eq,
        subject: path(subject),
        operand: ScalarInput::Value(Value::String("red".to_owned())),
    };
    let dormant = ReadPlan::new(
        model.entity(&BIRD).unwrap(),
        ObjectQuery::filtered(color("Bird.plumage.color")),
    )
    .unwrap();
    assert!(!dormant.reads_roots());
    let through = ReadPlan::new(
        model.entity(&OWNER).unwrap(),
        ObjectQuery::filtered(color("Owner.favoriteBird.plumage.color")),
    )
    .unwrap();
    let (sql, binds) = rendered(&model, &through);
    assert_eq!(
        sql.split_once(" from ").unwrap().1,
        "px.owner t0 where cast(null as text) = ?",
    );
    assert_eq!(binds, vec![text("red")]);
}

#[test]
fn a_narrowed_to_one_target_is_tested_at_its_join_or_inside_its_scalar_subquery() {
    let target = |relationship, to: &[&str], operand| Predicate::Narrow {
        path: Some(path(relationship)),
        selection: selecting(to),
        operand: Box::new(operand),
    };
    let bark = || Predicate::Compare {
        operator: Comparison::GreaterThan,
        subject: FieldPath::field("bark"),
        operand: ScalarInput::Value(Value::Int32(3)),
    };
    assert_eq!(
        kennel_condition(
            &DOG,
            target("Dog.trainer", &["Trainer"], Predicate::Constant(true))
        ),
        (
            "px.animal t0 left join px.trainer t1 on t1.id = t0.trainer_id where (not t1.id is \
             null) and t0.kind = ?"
                .to_owned(),
            vec![text("dog")]
        ),
        "a target of no family is selected wherever it is present"
    );
    assert_eq!(
        kennel_condition(&OWNER, target("Owner.firstAnimal", &["Dog"], bark())),
        (
            "px.owner t0 where (coalesce((select array [ case when t1.kind = ? then t1.bark > \
             ? else false end ] from px.animal t1 where t1.owner_id = t0.id), array [ false ])) \
             [ 1 ]"
                .to_owned(),
            vec![text("dog"), Bind::Scalar(Value::Int32(3))]
        ),
        "a condition's unknown answer is kept apart from an absent target"
    );
    assert_eq!(
        kennel_condition(
            &OWNER,
            target("Owner.firstAnimal", &["Dog"], Predicate::Constant(true))
        ),
        (
            "px.owner t0 where coalesce((select t1.kind = ? from px.animal t1 where t1.owner_id \
             = t0.id), false)"
                .to_owned(),
            vec![text("dog")]
        )
    );
    assert_eq!(
        kennel_condition(
            &OWNER,
            presence("Owner.firstAnimal", Some(narrowed(&["Dog"], bark())), false)
        ),
        (
            "px.owner t0 where exists (select 1 from px.animal t1 where t1.owner_id = t0.id and \
             t1.bark > ? and t1.kind = ?)"
                .to_owned(),
            vec![Bind::Scalar(Value::Int32(3)), text("dog")]
        ),
        "a narrowing that is a presence's whole condition needs no parentheses"
    );
    assert_eq!(
        kennel_condition(&TRAINER, bark_of("Trainer.star.bark")),
        (
            "px.trainer t0 left join px.animal t1 on t1.id = t0.star_id and t1.kind = ? where \
             t1.bark > ?"
                .to_owned(),
            vec![text("dog"), Bind::Scalar(Value::Int32(3))]
        ),
        "a join to a subtype of a shared table guards its rows"
    );
}

#[test]
fn a_presence_whose_condition_only_narrows_reads_the_related_row_s_tag() {
    assert_eq!(
        kennel_condition(
            &OWNER,
            presence(
                "Owner.favorite",
                Some(narrowed(&["Dog"], Predicate::Constant(true))),
                false
            )
        ),
        (
            "px.owner t0 where exists (select 1 from px.animal t1 where t1.id = t0.favorite_id \
             and t1.kind = ?)"
                .to_owned(),
            vec![text("dog")]
        ),
        "a presence whose condition only narrows tests the related row's tag"
    );
    let favorite_id = Predicate::Compare {
        operator: Comparison::Eq,
        subject: path("Owner.favorite.id"),
        operand: ScalarInput::Value(Value::Int64(1)),
    };
    assert_eq!(
        kennel_condition(
            &OWNER,
            Predicate::And(vec![
                favorite_id,
                presence(
                    "Owner.favorite",
                    Some(narrowed(&["Dog"], Predicate::Constant(true))),
                    false
                ),
            ])
        ),
        (
            "px.owner t0 left join px.animal t1 on t1.id = t0.favorite_id where t1.id = ? and \
             case when t1.id is null then false else (t1.kind = ?) is true end"
                .to_owned(),
            vec![Bind::Scalar(Value::Int64(1)), text("dog")]
        ),
        "a narrowing reading only the related row shares the join another operation opened"
    );
}

fn bark_of(subject: &str) -> Predicate {
    Predicate::Compare {
        operator: Comparison::GreaterThan,
        subject: path(subject),
        operand: ScalarInput::Value(Value::Int32(3)),
    }
}
