"""Case-driven API-suite write-value runner (m-unit-work *Write value
provenance*, m-api-conformance).

ONE parametrized test over EVERY keyed-write-value corpus case
(m-case-format *Keyed write action steps*) in each form that performs it whole:
drives the REAL developer verbs
inside a real `db.transact` against the provisioned database through the shipped
`parallax-postgres` adapter, and grades each step's `expectError`. These cases
are `lane: api-conformance` because what they observe is a property of a live
client-held value, which no wire harness can construct — this suite is the
adapter that holds the implementation to them.
"""

from __future__ import annotations

from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest

from parallax.conformance import case_format, engine, write_value_runner
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.class_models import MODELS
from parallax.conformance.foreign_lifecycle_source import ForeignLifecycleSource
from parallax.conformance.forms import Form
from parallax.conformance.story_models import Account
from parallax.core.internal.execution import prepare_model
from parallax.snapshot import TxnContext, connect
from tests._support.api_trials import require_complete, trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_fixtures
from tests._support.root_ownership import own_root


@pytest.mark.parametrize(
    ("case", "form"),
    trials(
        "test_write_value_run.py::test_write_value_case_runs_through_the_shipped_verbs",
        lambda exercise: corpus_case(exercise.case_id),
        lambda exercise: exercise.form,
    ),
)
def test_write_value_case_runs_through_the_shipped_verbs(
    case: case_format.Case, form: Form, profile_run: Any
) -> None:
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    model = MODELS[Path(case.model).stem]
    observed = LifecycleObservation()
    db = own_root(
        connect(profile_run.port, model, lifecycle_provider=observed.provider, binding=TEST_BINDING)
    ).using_database_login()
    # A `anotherSource` value is read through this second managed source, which
    # materializes and recognizes its own independently of the Snapshot lifecycle
    # the verbs under test write through.
    foreign = ForeignLifecycleSource(
        prepare_model(model, edition=engine.case_edition(case), binding=TEST_BINDING),
        profile_run.port,
    )
    steps = write_value_runner.write_value_steps(case)
    # A `sourceRead` step's value is read outside the writing transaction, so
    # it is arranged before that transaction opens.
    outside = write_value_runner.read_outside_the_attempt(db, steps, form)

    def fn(tx: TxnContext) -> list[str | None]:
        return write_value_runner.graded_outcomes(tx, steps, foreign, outside)

    outcomes = db.transact(fn)
    require_complete(case.case_id, [step.expect_error for step in steps], outcomes)
    # The case's `then.databaseCalls` graded against what the transaction actually
    # put on the wire, never against a count this suite kept. The count is the
    # steps' own verbs, so the WRITE statements are what it names: a read that
    # arranges a value of the stated provenance is the adapter's own affair and
    # is not the case's cost (:func:`write_value_runner.declared_database_calls`),
    # and which port method ran a statement is what separates the two.
    assert len(observed.writes) == write_value_runner.declared_database_calls(case)
    # The durable end state beside it: a statement that ran would have left an
    # effect on one of the only two rows a keyed write here can address. The
    # fixture row stands exactly as loaded (a flushed `update` would bump
    # `version` even carrying no change), and `UNMANAGED_ID` — outside the
    # fixture range precisely so a value no managed read produced cannot address
    # a row one did — holds no row at all.
    stored, unmanaged = db.transact(
        lambda tx: (
            tx.find(Account.where(Account.id == write_value_runner.TARGET_ID)).result(),
            tx.find(Account.where(Account.id == write_value_runner.UNMANAGED_ID)).results(),
        )
    )
    assert (stored.owner, stored.balance, stored.version) == (
        "Linus",
        Decimal("250.00"),
        1,
    )
    assert unmanaged == []
