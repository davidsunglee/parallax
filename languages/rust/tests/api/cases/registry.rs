//! The cases the suite answers for, each in each form it states, and the
//! harness that makes one test of each pair it runs. Both API packages compile
//! it, so a call is checked and performed from one registration.

#![allow(
    dead_code,
    reason = "each test binary uses its own share of the registry"
)]

mod calls;
pub mod models;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use libtest_mimic::{Arguments, Failed, Trial};
use parallax::{BuildError, TypedModel};
use parallax_case_runner::api_calls::{ApiCalls, Form, RecordedDifference, TypedCalls};
use parallax_case_runner::case::Case;

use calls::{
    account, animal, balance, buffered_sequence, customer, document_codec, event, identifiers,
    instrument, note, orders, pass, position, predicate_collections, predicate_traversal,
    scalar_collection_lifecycle, scalar_collections, scalars, stream_coordinates,
    temporal_authored_index, unchanged_milestone, writable_scalars,
};

/// The model of the structs that mirror a corpus model.
pub type Mirror = fn() -> Result<TypedModel, BuildError>;

/// What the suite does with a case in one form.
#[derive(Clone, Copy)]
pub enum Placement {
    /// Performed through the Typed `calls`, over the structs of `mirror`.
    Typed {
        mirror: Mirror,
        calls: fn() -> TypedCalls,
    },
    /// Performed through the Wire calls.
    Wire,
    /// Left out in the form, for the difference.
    Unreachable(Form, RecordedDifference),
}

/// One case in one form.
#[derive(Clone, Copy)]
pub struct Pair {
    pub case: &'static str,
    pub placement: Placement,
}

impl Pair {
    pub fn form(&self) -> Form {
        match self.placement {
            Placement::Typed { .. } => Form::Typed,
            Placement::Wire => Form::Wire,
            Placement::Unreachable(form, _) => form,
        }
    }

    pub fn name(&self) -> String {
        name(self.form(), self.case)
    }

    /// What the suite's partition states of the pair.
    fn placed(&self) -> String {
        match self.placement {
            Placement::Typed { .. } | Placement::Wire => "exercised".to_owned(),
            Placement::Unreachable(_, difference) => {
                format!("{{unreachable: {}}}", difference.id())
            }
        }
    }
}

fn name(form: Form, case: &str) -> String {
    format!("{form}::{case}")
}

#[derive(Default)]
pub struct CaseRegistry {
    pairs: Vec<Pair>,
}

impl CaseRegistry {
    /// Runs `cases` through the Typed `calls` alone.
    pub fn typed(self, mirror: Mirror, calls: fn() -> TypedCalls, cases: &[&'static str]) -> Self {
        self.placed(Placement::Typed { mirror, calls }, cases)
    }

    /// Runs `cases` through the Typed `calls`, and through the Wire ones.
    pub fn typed_and_wire(
        self,
        mirror: Mirror,
        calls: fn() -> TypedCalls,
        cases: &[&'static str],
    ) -> Self {
        self.typed(mirror, calls, cases)
            .placed(Placement::Wire, cases)
    }

    /// Leaves `cases` out in both forms, for `difference`.
    pub fn unreachable(self, difference: RecordedDifference, cases: &[&'static str]) -> Self {
        self.unreachable_typed(difference, cases)
            .unreachable_wire(difference, cases)
    }

    /// Leaves `cases` out in the Typed form alone, for `difference`.
    pub fn unreachable_typed(self, difference: RecordedDifference, cases: &[&'static str]) -> Self {
        self.placed(Placement::Unreachable(Form::Typed, difference), cases)
    }

    /// Leaves `cases` out in the Wire form alone, for `difference`.
    pub fn unreachable_wire(self, difference: RecordedDifference, cases: &[&'static str]) -> Self {
        self.placed(Placement::Unreachable(Form::Wire, difference), cases)
    }

    fn placed(mut self, placement: Placement, cases: &[&'static str]) -> Self {
        self.pairs
            .extend(cases.iter().map(|case| Pair { case, placement }));
        self
    }

    /// Each pair registered, run or left out.
    ///
    /// # Errors
    ///
    /// A pair is registered twice.
    pub fn pairs(&self) -> Result<impl Iterator<Item = &Pair>, String> {
        let mut names = BTreeSet::new();
        match self.pairs.iter().find(|pair| !names.insert(pair.name())) {
            Some(repeated) => Err(format!("{} is registered twice", repeated.name())),
            None => Ok(self.pairs.iter()),
        }
    }

    /// The suite's partition of the cases `claimed`: a line for each, in the
    /// order of their IDs, stating where each form of it is placed. A form the
    /// registry does not place is covered without a run of its own.
    ///
    /// # Errors
    ///
    /// As [`pairs`](Self::pairs), or a pair is of no claimed case.
    pub fn partition(&self, claimed: &[Case]) -> Result<String, String> {
        let claimed = claimed.iter().map(|case| {
            let id = case.id();
            id.ok_or_else(|| format!("{} has no case ID", case.reference))
        });
        let claimed = claimed.collect::<Result<BTreeSet<_>, _>>()?;
        let mut placed = BTreeMap::new();
        for pair in self.pairs()? {
            if !claimed.contains(pair.case) {
                return Err(format!(
                    "{} is registered, and its case unclaimed",
                    pair.name()
                ));
            }
            placed.insert(pair.name(), pair.placed());
        }
        let lines = claimed.into_iter().map(|id| {
            let [typed, wire] = [Form::Typed, Form::Wire].map(|form| {
                let placed = placed.get(&name(form, id));
                let placed = placed.map_or("already-covered", String::as_str);
                format!("{form}: {placed}")
            });
            [id, ": {", &typed, ", ", &wire, "}\n"].concat()
        });
        Ok(lines.collect())
    }

    /// One test for each pair the registry runs, which hands `check` the case
    /// and the calls to perform it through. Nothing is read or built before
    /// the test runs.
    ///
    /// # Errors
    ///
    /// As [`pairs`](Self::pairs).
    pub fn trials(&self, check: Check) -> Result<Vec<Trial>, String> {
        Ok(self
            .pairs()?
            .filter_map(|pair| {
                let case = pair.case;
                match pair.placement {
                    Placement::Typed { mirror, calls } => {
                        Some(Trial::test(pair.name(), move || {
                            let case = registered(case)?.mirrored_by(mirror()?)?;
                            check(&case, &calls().into())
                        }))
                    }
                    Placement::Wire => Some(Trial::test(pair.name(), move || {
                        check(&registered(case)?, &ApiCalls::wire())
                    })),
                    Placement::Unreachable(..) => None,
                }
            })
            .collect())
    }
}

/// What a harness asks of a case and the calls that perform it.
pub type Check = fn(&Case, &ApiCalls) -> Result<(), Failed>;

fn registered(id: &str) -> Result<Case, Failed> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()?;
    Ok(Case::identified(&root, id)?)
}

/// Runs the tests of the suite's registry that the command line selects.
pub fn run(check: Check) -> ExitCode {
    match case_registry().trials(check) {
        Ok(trials) => libtest_mimic::run(&Arguments::from_args(), trials).exit_code(),
        Err(refusal) => {
            eprintln!("{refusal}");
            ExitCode::FAILURE
        }
    }
}

pub fn case_registry() -> CaseRegistry {
    let groups = [
        reads,
        order_queries,
        collection_queries,
        value_object_queries,
        family_queries,
        milestone_and_stream_queries,
        scenarios,
        write_scenarios,
        milestone_write_scenarios,
        write_sequences,
        rejections,
        edits,
        boundaries,
        queries_no_typed_call_states,
        writes_no_typed_call_states,
    ];
    groups
        .into_iter()
        .fold(CaseRegistry::default(), |registry, group| group(registry))
}

fn reads(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed_and_wire(
            models::account::model,
            account::second_account,
            &["m-concurrency-046", "m-concurrency-049"],
        )
        .typed_and_wire(
            models::identifier_types::model,
            identifiers::int32_parents,
            &["m-relationship-001"],
        )
        .typed_and_wire(
            models::identifier_types::model,
            identifiers::int64_parents,
            &["m-relationship-002"],
        )
        .typed_and_wire(
            models::identifier_types::model,
            identifiers::string_parents,
            &["m-relationship-003"],
        )
        .typed_and_wire(
            models::identifier_types::model,
            identifiers::uuid_parents,
            &["m-relationship-004"],
        )
        .typed_and_wire(
            models::identifier_tph_document::model,
            identifiers::inherited_string_parents,
            &["m-relationship-008"],
        )
        .typed_and_wire(
            models::identifier_tpcs_document::model,
            identifiers::inherited_uuid_parents,
            &["m-relationship-009"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::order_whose_items_return_to_it,
            &["m-snapshot-read-011"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::items_sharing_an_order,
            &["m-snapshot-read-056"],
        )
}

fn order_queries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::orders::model,
            orders::orders_with_a_large_item,
            &["m-navigate-004"],
        )
        .typed(
            models::orders::model,
            orders::active_orders_without_an_item,
            &["m-navigate-006"],
        )
        .typed(
            models::orders::model,
            orders::orders_without_a_tracked_item,
            &["m-navigate-010"],
        )
        .typed(
            models::orders::model,
            orders::two_orders_by_sku,
            &["m-object-query-005"],
        )
        .typed(
            models::orders::model,
            orders::orders_of_another_quantity,
            &["m-predicate-003"],
        )
        .typed(
            models::orders::model,
            orders::orders_in_a_price_range,
            &["m-predicate-008"],
        )
        .typed(
            models::orders::model,
            orders::orders_with_a_sku,
            &["m-predicate-010"],
        )
        .typed(
            models::orders::model,
            orders::orders_like_a_sku,
            &["m-predicate-011"],
        )
        .typed(
            models::orders::model,
            orders::orders_unlike_a_sku,
            &["m-predicate-012"],
        )
        .typed(
            models::orders::model,
            orders::orders_whose_sku_contains_a_wildcard,
            &["m-predicate-015"],
        )
        .typed(
            models::orders::model,
            orders::orders_named_ada_in_any_case,
            &["m-predicate-016"],
        )
        .typed(
            models::orders::model,
            orders::orders_beside_three_keys,
            &["m-predicate-019"],
        )
        .typed(
            models::orders::model,
            orders::orders_of_an_extreme_quantity,
            &["m-predicate-021"],
        )
        .typed(
            models::orders::model,
            orders::no_orders,
            &["m-predicate-023"],
        )
        .typed(
            models::orders::model,
            orders::large_orders_and_small_active_ones,
            &["m-predicate-025"],
        )
        .typed(
            models::orders::model,
            orders::orders_beside_two_skus,
            &["m-predicate-030"],
        )
        .typed(
            models::orders::model,
            orders::orders_not_among_no_skus,
            &["m-predicate-130"],
        )
        .typed(
            models::orders::model,
            orders::orders_active_first_then_by_sku,
            &["m-read-delivery-009"],
        )
}

fn collection_queries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::predicate_collections::model,
            predicate_collections::a_score_strictly_inside,
            &["m-predicate-063"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::a_score_between,
            &["m-predicate-064"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::every_score_over_ten,
            &["m-predicate-065"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::no_score_over_ten,
            &["m-predicate-066"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::a_parcel_noting_nothing_urgent,
            &["m-predicate-069"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::a_price_and_a_flag,
            &["m-predicate-072"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::every_parcel_filled,
            &["m-predicate-073"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::ownerless,
            &["m-predicate-079"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::an_untagged_owner,
            &["m-predicate-081"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::an_owner_managed_by_bob_or_an_undecided_one,
            &["m-predicate-110"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::an_inactive_owner_other_than_cy,
            &["m-predicate-111"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::an_owner_tagged_with_v_alone,
            &["m-predicate-121"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::an_owner_whose_baskets_all_end_in_e,
            &["m-predicate-122"],
        )
        .typed(
            models::predicate_collections::model,
            predicate_collections::a_tagged_owner,
            &["m-predicate-123"],
        )
        .typed(
            models::scalar_collections::model,
            scalar_collections::an_element_of_each_type,
            &["m-predicate-096"],
        )
}

fn value_object_queries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::customer::model,
            customer::placed,
            &["m-predicate-098"],
        )
        .typed(
            models::customer::model,
            customer::unplaced,
            &["m-predicate-099"],
        )
        .typed(
            models::customer::model,
            customer::higher_than_eight,
            &["m-value-object-009"],
        )
        .typed(
            models::customer::model,
            customer::lower_than_eight,
            &["m-value-object-010"],
        )
        .typed(
            models::customer::model,
            customer::from_the_north,
            &["m-value-object-011"],
        )
        .typed(
            models::customer::model,
            customer::up_to_the_fiftieth_parallel,
            &["m-value-object-012"],
        )
        .typed(
            models::customer::model,
            customer::with_a_phone,
            &["m-value-object-015"],
        )
        .typed(
            models::customer::model,
            customer::without_the_number,
            &["m-value-object-022"],
        )
        .typed(
            models::customer::model,
            customer::between_five_and_twelve_high,
            &["m-value-object-048"],
        )
        .typed(
            models::customer::model,
            customer::with_a_number_in_a_range,
            &["m-value-object-050"],
        )
        .typed(
            models::customer::model,
            customer::without_a_country_or_a_phone,
            &["m-value-object-079"],
        )
        .typed(
            models::document_codec::model,
            document_codec::over_a_ratio,
            &["m-document-codec-005"],
        )
        .typed(
            models::document_codec::model,
            document_codec::over_an_amount,
            &["m-document-codec-006"],
        )
        .typed(
            models::document_codec::model,
            document_codec::after_a_day,
            &["m-document-codec-008"],
        )
}

fn family_queries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::predicate_traversal::model,
            predicate_traversal::holding_a_car,
            &["m-database-binding-014"],
        )
        .typed(
            models::predicate_traversal::model,
            predicate_traversal::holding_a_car_of_more_than_two_seats,
            &["m-predicate-105"],
        )
        .typed(models::animal::model, animal::pets, &["m-inheritance-011"])
        .typed(
            models::animal::model,
            animal::animals_and_the_dogs_of_each_pet_s_owner,
            &["m-inheritance-076"],
        )
}

fn milestone_and_stream_queries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::position::model,
            position::history_of_the_first,
            &["m-snapshot-read-037"],
        )
        .typed(
            models::position::model,
            position::first_over_a_range_of_each_dimension,
            &["m-temporal-read-023"],
        )
        .typed(
            models::balance::model,
            balance::history_of_the_first,
            &["m-temporal-read-004"],
        )
        .typed(
            models::balance::model,
            balance::known_in_late_june,
            &["m-temporal-read-006"],
        )
        .typed(
            models::stream_coordinates::model,
            stream_coordinates::of_one_day,
            &["m-snapshot-read-038"],
        )
}

/// Each step's identity and refusals are observed on the live objects of its
/// form, so a scenario the corpus adapter runs too is performed here in both.
fn scenarios(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed_and_wire(
            models::orders::model,
            orders::first_order,
            &[
                "m-snapshot-read-009",
                "m-snapshot-read-010",
                "m-snapshot-read-015",
            ],
        )
        .typed_and_wire(
            models::orders::model,
            orders::third_order,
            &["m-snapshot-read-019"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::first_order_with_its_items,
            &["m-snapshot-read-016", "m-snapshot-read-022"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::first_order_then_the_items_left,
            &["m-snapshot-read-020"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::third_order_with_its_items,
            &["m-snapshot-read-018"],
        )
        .typed_and_wire(
            models::orders::model,
            orders::first_item_with_its_order,
            &["m-snapshot-read-017"],
        )
        .typed_and_wire(
            models::note::model,
            note::first_note,
            &["m-edit-010", "m-edit-011"],
        )
        .typed_and_wire(
            models::position::model,
            position::first_valid_in_march,
            &["m-temporal-write-031"],
        )
        .typed_and_wire(
            models::position::model,
            position::first_known_in_february,
            &["m-temporal-write-032"],
        )
        .typed_and_wire(
            models::position::model,
            position::first_at_each_pin,
            &["m-temporal-write-039"],
        )
        .typed_and_wire(
            models::balance::model,
            balance::first_as_of_march,
            &["m-temporal-write-092"],
        )
        .typed_and_wire(
            models::account::model,
            account::writes,
            &["m-unit-work-017"],
        )
        .typed_and_wire(
            models::account::model,
            account::first_account,
            &[
                "m-unit-work-020",
                "m-unit-work-055",
                "m-unit-work-056",
                "m-unit-work-057",
            ],
        )
        .unreachable(
            RecordedDifference::InsertsTakeConstructedValues,
            &["m-unit-work-018", "m-unit-work-019"],
        )
        .typed(
            models::account::model,
            account::first_and_second_account,
            &["m-unit-work-121"],
        )
}

fn write_scenarios(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::orders::model,
            orders::orders_containing_a_name_in_any_case,
            &["m-predicate-126"],
        )
        .typed(models::orders::model, orders::an_item, &["m-unit-work-026"])
        .typed(
            models::customer::model,
            customer::customers_with_and_without_an_address,
            &["m-value-object-077"],
        )
        .typed(
            models::scalar_collections::model,
            scalar_collections::writes,
            &["m-storage-layout-037"],
        )
        .typed(
            models::buffered_sequence::model,
            buffered_sequence::account_writes,
            &["m-unit-work-071"],
        )
        .typed(
            models::account::model,
            account::two_accounts_then_the_small_ones,
            &["m-unit-work-009"],
        )
        .typed(
            models::account::model,
            account::fifth_account,
            &["m-unit-work-110"],
        )
}

fn milestone_write_scenarios(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::scalar_collection_lifecycle::model,
            scalar_collection_lifecycle::milestone_writes,
            &["m-temporal-write-059"],
        )
        .typed(
            models::buffered_sequence::model,
            buffered_sequence::ninth_span_valid_in_march,
            &["m-temporal-write-053"],
        )
        .typed(
            models::buffered_sequence::model,
            buffered_sequence::span_writes,
            &["m-temporal-write-070", "m-temporal-write-093"],
        )
        .typed(
            models::buffered_sequence::model,
            buffered_sequence::spans_read_between_tags,
            &["m-temporal-write-074"],
        )
        .typed(
            models::buffered_sequence::model,
            buffered_sequence::each_span_before_its_writes,
            &["m-unit-work-045"],
        )
        .typed(
            models::unchanged_milestone::model,
            unchanged_milestone::each_milestone_before_its_amendment,
            &["m-concurrency-065"],
        )
        .typed(
            models::unchanged_milestone::model,
            unchanged_milestone::writes,
            &["m-unit-work-078"],
        )
        .typed(
            models::temporal_authored_index::model,
            temporal_authored_index::writes,
            &["m-unit-work-152"],
        )
        .typed(
            models::temporal_authored_index::model,
            temporal_authored_index::first_valid_in_march,
            &["m-unit-work-161"],
        )
        .typed(
            models::instrument::model,
            instrument::writes,
            &["m-unit-work-129"],
        )
}

fn write_sequences(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::scalar_collection_lifecycle::model,
            scalar_collection_lifecycle::inherited_writes,
            &["m-inheritance-143"],
        )
        .typed(
            models::account::model,
            account::writes,
            &[
                "m-concurrency-002",
                "m-concurrency-027",
                "m-concurrency-028",
                "m-concurrency-039",
                "m-unit-work-104",
            ],
        )
        .typed(
            models::balance::model,
            balance::writes,
            &[
                "m-temporal-write-002",
                "m-temporal-write-003",
                "m-temporal-write-016",
                "m-temporal-write-069",
            ],
        )
        .typed(
            models::position::model,
            position::writes,
            &[
                "m-temporal-write-017",
                "m-temporal-write-018",
                "m-temporal-write-019",
                "m-temporal-write-022",
                "m-temporal-write-023",
                "m-temporal-write-042",
                "m-temporal-write-043",
            ],
        )
        .typed(
            models::customer::model,
            customer::writes,
            &["m-value-object-027"],
        )
        .typed(
            models::document_codec::model,
            document_codec::writes,
            &["m-document-codec-001"],
        )
        .typed(models::event::model, event::writes, &["m-core-002"])
        .typed(
            models::writable_scalars::model,
            writable_scalars::writes,
            &["m-core-006"],
        )
}

/// An amendment assigning nothing is refused as an insertion is, so it does not
/// pass as work there is none of.
fn rejections(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::orders::model,
            orders::orders_in_an_inverted_price_range,
            &["m-predicate-039"],
        )
        .typed(
            models::scalars::model,
            scalars::writes,
            &["m-unit-work-066", "m-unit-work-067"],
        )
        .typed(
            models::orders::model,
            orders::orders_sorted_twice_by_quantity,
            &["m-object-query-011"],
        )
        .typed(
            models::orders::model,
            orders::orders_whose_items_return_past_them,
            &["m-read-planning-032"],
        )
}

fn edits(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed_and_wire(
            models::note::model,
            note::first_note,
            &["m-edit-005", "m-edit-006", "m-edit-009"],
        )
        .unreachable(
            RecordedDifference::StructUpdateEditsPlainValues,
            &[
                "m-edit-001",
                "m-edit-002",
                "m-edit-003",
                "m-edit-004",
                "m-edit-007",
                "m-edit-008",
                "m-edit-012",
            ],
        )
}

/// A boundary states no query or row the forms differ in, so one form performs
/// it for both, less a step only one of them has a call for.
fn boundaries(registry: CaseRegistry) -> CaseRegistry {
    registry
        .typed(
            models::account::model,
            account::boundary,
            &[
                "m-auto-retry-001",
                "m-auto-retry-004",
                "m-auto-retry-005",
                "m-auto-retry-006",
                "m-auto-retry-007",
                "m-auto-retry-008",
                "m-auto-retry-009",
                "m-auto-retry-010",
                "m-auto-retry-011",
                "m-auto-retry-012",
                "m-auto-retry-013",
                "m-auto-retry-014",
                "m-auto-retry-020",
                "m-auto-retry-021",
                "m-concurrency-010",
                "m-concurrency-011",
                "m-concurrency-024",
                "m-concurrency-025",
                "m-execution-001",
                "m-execution-005",
                "m-execution-lifecycle-004",
                "m-execution-lifecycle-005",
                "m-execution-lifecycle-008",
                "m-execution-lifecycle-009",
                "m-execution-lifecycle-010",
                "m-execution-lifecycle-016",
                "m-unit-work-004",
                "m-unit-work-036",
            ],
        )
        .typed(
            models::balance::model,
            balance::boundary,
            &["m-temporal-read-011"],
        )
        .typed(models::pass::model, pass::writes, &["m-pk-gen-025"])
        .unreachable_wire(
            RecordedDifference::WireAllocatesKeysOnInsert,
            &["m-pk-gen-025"],
        )
        .unreachable(
            RecordedDifference::JoinsPassTheContext,
            &[
                "m-auto-retry-015",
                "m-auto-retry-016",
                "m-auto-retry-022",
                "m-execution-002",
                "m-execution-003",
                "m-execution-004",
                "m-execution-authority-001",
                "m-execution-authority-002",
                "m-execution-authority-003",
                "m-execution-authority-004",
                "m-execution-authority-005",
                "m-execution-authority-006",
                "m-execution-authority-007",
                "m-execution-lifecycle-006",
                "m-unit-work-035",
                "m-unit-work-037",
                "m-unit-work-038",
                "m-unit-work-040",
                "m-unit-work-041",
            ],
        )
}

/// Queries a developer states in the Wire form alone. A feature only these cases
/// carry is one no Typed query has.
fn queries_no_typed_call_states(registry: CaseRegistry) -> CaseRegistry {
    registry
        .unreachable_typed(
            RecordedDifference::QueriesNarrowByNamingTheSubtype,
            &[
                "m-inheritance-012",
                "m-inheritance-013",
                "m-inheritance-014",
                "m-inheritance-016",
                "m-inheritance-040",
                "m-inheritance-042",
                "m-inheritance-052",
                "m-inheritance-053",
                "m-inheritance-066",
                "m-inheritance-073",
                "m-inheritance-077",
                "m-inheritance-107",
                "m-inheritance-109",
                "m-inheritance-132",
                "m-inheritance-133",
                "m-inheritance-178",
                "m-inheritance-185",
                "m-inheritance-186",
                "m-inheritance-187",
                "m-inheritance-188",
                "m-object-query-009",
                "m-read-planning-033",
                "m-read-planning-034",
                "m-read-planning-035",
                "m-read-planning-036",
                "m-snapshot-read-034",
            ],
        )
        .unreachable_typed(
            RecordedDifference::SortKeysStateTheirDirection,
            &[
                "m-inheritance-191",
                "m-snapshot-read-032",
                "m-snapshot-read-039",
                "m-snapshot-read-040",
                "m-snapshot-read-041",
                "m-snapshot-read-042",
                "m-snapshot-read-043",
                "m-snapshot-read-044",
                "m-snapshot-read-045",
                "m-snapshot-read-047",
                "m-snapshot-read-048",
                "m-snapshot-read-049",
            ],
        )
        .unreachable_typed(
            RecordedDifference::TokensNameTheirEntity,
            &["m-predicate-048"],
        )
        .unreachable_typed(
            RecordedDifference::CallsAreCheckedByTheCompiler,
            &[
                "m-inheritance-041",
                "m-inheritance-064",
                "m-object-query-008",
                "m-object-query-010",
                "m-predicate-042",
                "m-predicate-043",
                "m-predicate-044",
                "m-predicate-045",
                "m-predicate-047",
                "m-predicate-049",
                "m-predicate-050",
                "m-predicate-052",
                "m-predicate-053",
                "m-predicate-054",
                "m-predicate-055",
                "m-predicate-056",
                "m-predicate-057",
                "m-predicate-058",
                "m-predicate-107",
                "m-predicate-108",
                "m-temporal-read-024",
                "m-value-object-034",
                "m-value-object-035",
                "m-value-object-036",
            ],
        )
        .unreachable_typed(
            RecordedDifference::FieldsHoldNativeValues,
            &["m-predicate-041", "m-value-object-038"],
        )
}

/// Writes a developer states in the Wire form alone. A feature only these cases
/// carry is one no Typed write has.
fn writes_no_typed_call_states(registry: CaseRegistry) -> CaseRegistry {
    registry
        .unreachable_typed(
            RecordedDifference::CallsAreCheckedByTheCompiler,
            &["m-inheritance-088", "m-unit-work-070"],
        )
        .unreachable_typed(
            RecordedDifference::FieldsHoldNativeValues,
            &[
                "m-pk-gen-024",
                "m-unit-work-098",
                "m-value-object-043",
                "m-value-object-070",
                "m-value-object-074",
                "m-value-object-075",
            ],
        )
        .unreachable_typed(
            RecordedDifference::StructsAlwaysHoldTheirKey,
            &[
                "m-inheritance-089",
                "m-pk-gen-004",
                "m-pk-gen-005",
                "m-pk-gen-006",
                "m-pk-gen-007",
                "m-pk-gen-008",
                "m-pk-gen-009",
                "m-pk-gen-010",
                "m-pk-gen-011",
                "m-pk-gen-012",
                "m-pk-gen-014",
                "m-pk-gen-020",
                "m-pk-gen-021",
                "m-pk-gen-022",
                "m-pk-gen-023",
                "m-pk-gen-026",
                "m-unit-work-090",
                "m-unit-work-091",
                "m-unit-work-092",
                "m-unit-work-093",
                "m-unit-work-094",
                "m-unit-work-095",
                "m-unit-work-096",
                "m-unit-work-097",
                "m-unit-work-120",
            ],
        )
        .unreachable_typed(
            RecordedDifference::StructsHoldTheirDeclaredMembers,
            &[
                "m-concurrency-044",
                "m-inheritance-086",
                "m-inheritance-087",
                "m-inheritance-131",
                "m-inheritance-169",
                "m-inheritance-189",
                "m-inheritance-190",
                "m-temporal-write-086",
                "m-temporal-write-087",
                "m-temporal-write-088",
                "m-temporal-write-089",
                "m-unit-work-099",
                "m-value-object-039",
                "m-value-object-040",
                "m-value-object-041",
                "m-value-object-042",
                "m-value-object-044",
                "m-value-object-069",
                "m-value-object-071",
                "m-value-object-072",
                "m-value-object-073",
            ],
        )
}
