//! The cases the suite answers for, each in each form it states, and the
//! harness that makes one test of each pair it runs. Both API packages compile
//! it, so a call is checked and performed from one registration.

#![allow(
    dead_code,
    reason = "each test binary uses its own share of the registry"
)]

mod calls;
pub mod models;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use libtest_mimic::{Arguments, Failed, Trial};
use parallax::{BuildError, TypedModel};
use parallax_case_runner::api_calls::{ApiCalls, Form, TypedCalls};
use parallax_case_runner::case::Case;

use calls::{account, balance, identifiers, note, orders, pass, position, scalars};

/// The model of the structs that mirror a corpus model.
pub type Mirror = fn() -> Result<TypedModel, BuildError>;

/// A difference `spec/rust.md` records, which leaves a case no public call to
/// make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedDifference {
    JoinsPassTheContext,
    InsertsTakeConstructedValues,
    StructUpdateEditsPlainValues,
}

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
        format!("{}::{}", self.form(), self.case)
    }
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
        self.placed(Placement::Unreachable(Form::Typed, difference), cases)
            .placed(Placement::Unreachable(Form::Wire, difference), cases)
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
    boundaries(edits(rejections(write_sequences(scenarios(reads(
        CaseRegistry::default(),
    ))))))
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

fn write_sequences(registry: CaseRegistry) -> CaseRegistry {
    registry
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
/// it for both.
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
                "m-execution-authority-001",
                "m-execution-authority-005",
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
        .unreachable(
            RecordedDifference::JoinsPassTheContext,
            &[
                "m-auto-retry-015",
                "m-auto-retry-016",
                "m-auto-retry-022",
                "m-execution-002",
                "m-execution-003",
                "m-execution-004",
                "m-execution-authority-002",
                "m-execution-authority-003",
                "m-execution-authority-004",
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
