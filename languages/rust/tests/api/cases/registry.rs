//! The cases the suite answers for, each in each form it states, and the
//! harness that makes one test of each pair it runs. Both API packages compile
//! it, so a query is checked and performed from one registration.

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

use calls::{account, identifiers, orders};

/// The model of the structs that mirror a corpus model.
pub type Mirror = fn() -> Result<TypedModel, BuildError>;

/// A difference `spec/rust.md` records, which leaves a case no public call to
/// make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedDifference {
    JoinsPassTheContext,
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
    CaseRegistry::default()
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
