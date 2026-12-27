"""The case-driven write-value runner, Docker-free (m-unit-work *Write value
provenance*, m-case-format *Keyed write action steps*).

ONE parametrized test over EVERY keyed-write-value corpus case and form, driven
through the REAL `db.transact` over the recording fake port the transaction
suites share — so each case's stated provenance is arranged by the shipped
runner, graded by the production validator, and refused (or accepted) before any
DML. The fake port is what makes that grading provable with no database at all:
the recorded operations are the proof no case reached one.
"""

from __future__ import annotations

from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest

from parallax.conformance import case_format, engine, models, vo_models, write_value_runner
from parallax.conformance.foreign_lifecycle_source import ForeignLifecycleSource
from parallax.conformance.forms import Form
from parallax.conformance.scripted_clock import FixedClock
from parallax.conformance.story_models import ACCOUNT_MODEL, ORDERS_MODEL, Account, Order
from parallax.core.internal.base import StructuredDocument
from parallax.core.internal.db_port import DatabaseAdapter, MappingRow
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.entity import DomainModel
from parallax.core.internal.execution import prepare_model
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.case_corpus import cases
from tests._support.db_port import (
    Read,
    ReadCall,
    RefusingAdapter,
    ScriptedAdapter,
    Transact,
    WriteCall,
)
from tests._support.root_ownership import own_root
from tests.unit._transact_support import FIXED

_CASES = [case for case in cases() if write_value_runner.runs(case)]
_TRIALS = [
    pytest.param(case, form, id=f"{case.case_id}-{form}")
    for case in _CASES
    for form in write_value_runner.forms(case)
]

_TARGET_ROW: MappingRow = {
    "id": write_value_runner.TARGET_ID,
    "owner": "Linus",
    "balance": Decimal("250.00"),
    "version": 1,
}


def _db(adapter: DatabaseAdapter, domain_model: DomainModel = ACCOUNT_MODEL) -> ScopedDatabase:
    return own_root(
        connect(adapter, domain_model, clock=FixedClock(FIXED), binding=TEST_BINDING)
    ).using_database_login()


# The second source takes a prepared selection, as the source under test does;
# the edition is a literal here because nothing in these suites grades it.
_ACCOUNT = prepare_model(ACCOUNT_MODEL, edition="account", binding=TEST_BINDING)
_ORDERS = prepare_model(ORDERS_MODEL, edition="orders", binding=TEST_BINDING)
_CUSTOMER = prepare_model(vo_models.CUSTOMER_MODEL, edition="customer", binding=TEST_BINDING)


@pytest.mark.parametrize(("case", "form"), _TRIALS)
def test_every_write_value_case_is_graded_through_the_shipped_verbs(
    case: case_format.Case, form: Form
) -> None:
    steps = write_value_runner.write_value_steps(case)
    port = ScriptedAdapter(*_outside_brackets(steps, form), _writing_transaction(steps))
    foreign = ForeignLifecycleSource(
        prepare_model(ACCOUNT_MODEL, edition=engine.case_edition(case), binding=TEST_BINDING), port
    )
    db = _db(port)
    outside = write_value_runner.arrange_outside_the_attempt(db, steps, form)

    def fn(tx: TxnContext) -> list[str | None]:
        return write_value_runner.graded_outcomes(tx, steps, foreign, outside, form)

    outcomes = db.transact(fn)
    assert outcomes == [step.expect_error for step in steps]
    # The case's own Database Call oracle, graded against the DML the enclosing
    # transaction actually flushed: a refusal reaches no statement and an
    # accepted step here materializes nothing (m-case-format *Keyed write action
    # steps*), so the count the case declares is the count the port recorded.
    # The recorded operations are what makes that provable with no database at
    # all.
    flushed = [op for op in port.calls if isinstance(op, WriteCall)]
    assert len(flushed) == case_format.database_calls(case, POSTGRES.name)


def _outside_brackets(
    steps: list[write_value_runner.WriteValueStep], form: Form
) -> list[Read | Transact]:
    """The script of what each step arranges before the writing transaction: a
    ``sourceRead``'s read in the bracket its token names, and the transaction that
    abandons an unmanaged Wire node's insertion."""
    script: list[Read | Transact] = []
    for step in steps:
        if step.source_read == "standalone":
            script.append(Read(rows=[_TARGET_ROW]))
        elif step.source_read is not None:
            script.append(Transact(Read(rows=[_TARGET_ROW])))
        elif form == "wire" and step.provenance == "unmanaged":
            script.append(Transact())
    return script


def _writing_transaction(steps: list[write_value_runner.WriteValueStep]) -> Transact:
    arranged_reads = sum(
        step.source_read is None and step.provenance in {"thisSource", "anotherSource"}
        for step in steps
    )
    return (
        Transact(Read(rows=[_TARGET_ROW], times=arranged_reads)) if arranged_reads else Transact()
    )


def test_the_corpus_witnesses_every_code_of_the_closed_vocabulary() -> None:
    graded = {
        step.expect_error
        for case in _CASES
        for step in write_value_runner.write_value_steps(case)
        if step.expect_error is not None
    }
    assert graded == {
        "write-value-not-stored",
        "write-value-already-stored",
        "write-value-foreign-lifecycle",
        "write-evidence-unavailable",
    }


def test_the_corpus_reads_a_source_in_every_bracket_outside_the_attempt() -> None:
    assert {
        step.source_read
        for case in _CASES
        for step in write_value_runner.write_value_steps(case)
        if step.source_read is not None
    } == {"standalone", "readOnlyTransaction", "earlierAttempt"}


def test_the_second_source_materializes_from_a_read_and_recognizes_its_own() -> None:
    # The two halves of what `m-unit-work` calls a framework-managed source: it
    # materializes values from reads, and it attaches the state by which it later
    # recognizes its own. A sibling source over the same store claims nothing of
    # this one's, which is what makes recognition per-source rather than a test
    # for managed-ness in general.
    port = ScriptedAdapter(Read(rows=[_TARGET_ROW]))
    foreign = ForeignLifecycleSource(_ACCOUNT, port)

    (value,) = foreign.find(Account.where(Account.id == write_value_runner.TARGET_ID))

    assert [type(op) for op in port.calls] == [ReadCall]
    assert (value.id, value.owner, value.balance) == (
        write_value_runner.TARGET_ID,
        "Linus",
        Decimal("250.00"),
    )
    assert foreign.materialized(value)
    assert not ForeignLifecycleSource(_ACCOUNT, port).materialized(value)
    assert not foreign.materialized(Account(id=1, owner="Unmanaged", balance=Decimal("0.00")))


def test_the_second_source_takes_only_a_class_backed_selection() -> None:
    # It materializes Entity Class instances, which a descriptor-backed model
    # composes none of, so a selection prepared with no graph construction is
    # refused where the source is built rather than at its first read.
    descriptor_backed = models.load_domain_model(models.default_models_dir() / "account.yaml")
    with pytest.raises(ValueError, match="class-backed Domain Model"):
        ForeignLifecycleSource(
            prepare_model(descriptor_backed, edition="account", binding=TEST_BINDING),
            RefusingAdapter(),
        )


def test_the_second_source_refuses_a_deep_fetch_before_reading() -> None:
    # It populates no relationship view, so a query asking for one is refused at
    # the query rather than read and then answered without its levels — and the
    # raising port proves the refusal precedes the read.
    foreign = ForeignLifecycleSource(_ORDERS, RefusingAdapter())

    with pytest.raises(ValueError, match="root-only Pages"):
        foreign.find(Order.where(Order.id == 1).include(Order.items))


def test_a_case_mixing_a_keyed_write_step_with_another_step_is_loud() -> None:
    # The schema admits no such case, so this document is one that never
    # validated; selection is still by containment rather than by uniformity, so
    # the keyed step cannot drop out of the graded set silently on the way to
    # the executor that is the case's only one.
    steps: list[dict[str, Any]] = [
        {"action": "amend", "value": "unmanaged", "databaseCalls": 0},
        {"objectQuery": {"target": "parallax.compatibility.Account"}, "databaseCalls": 1},
    ]
    mixed = case_format.Case(
        path=Path("m-unit-work-999-mixed.yaml"),
        case_id="m-unit-work-999",
        shape="scenario",
        tags=("m-unit-work",),
        model="models/account.yaml",
        document={"when": {"scenario": steps}},
    )

    with pytest.raises(ValueError, match="graded neither whole nor in part"):
        write_value_runner.runs(mixed)


def test_an_unrecognized_provenance_token_is_loud() -> None:
    port = ScriptedAdapter(Transact())
    foreign = ForeignLifecycleSource(_ACCOUNT, port)

    def fn(tx: TxnContext) -> object:
        return write_value_runner.value_of("invented", tx, foreign)

    with pytest.raises(ValueError, match="unrecognized value provenance"):
        _db(port).transact(fn)


@pytest.mark.parametrize(
    ("step", "message"),
    [
        (
            write_value_runner.WriteValueStep("amend", "unmanaged", "write-value-already-stored"),
            "but the step declares expectError",
        ),
        (
            write_value_runner.WriteValueStep("amend", "thisSource", "write-value-not-stored"),
            "verb accepted the value",
        ),
    ],
    ids=["wrong-code", "refusal-that-never-came"],
)
def test_a_graded_mismatch_is_loud_in_either_direction(
    step: write_value_runner.WriteValueStep, message: str
) -> None:
    port = ScriptedAdapter(Transact(Read(rows=[_TARGET_ROW])))
    foreign = ForeignLifecycleSource(_ACCOUNT, port)

    def fn(tx: TxnContext) -> str | None:
        return write_value_runner.grade_step(tx, step, foreign)

    with pytest.raises(AssertionError, match=message):
        _db(port).transact(fn)


def test_the_second_source_builds_its_own_value_objects_at_every_depth() -> None:
    # A source that recognizes its own has to BUILD its own, and building one is
    # reading a compact member row: what a merged node holds at a Value Object
    # position is a positional row per occurrence, and this source turns those
    # into the writer's own records itself rather than borrowing the Snapshot
    # materializer's private drive. The recursive composite is what states it —
    # a top-level One, a nested One, and a nested Many, each at a depth the walk
    # has to reach on its own.
    port = ScriptedAdapter(
        Read(
            rows=[
                {
                    "id": 7,
                    "name": "Ada",
                    "address": StructuredDocument(
                        {
                            "street": "1 Park Ave",
                            "city": "Oslo",
                            "geo": {"country": "NO", "elevation": 10.5, "point": None},
                            "phones": [{"type": "home", "number": "555"}],
                        }
                    ),
                }
            ]
        )
    )
    foreign = ForeignLifecycleSource(_CUSTOMER, port)

    (value,) = foreign.find(vo_models.Customer.where(vo_models.Customer.id == 7))

    assert foreign.materialized(value)
    address = value.address
    assert address is not None
    assert (address.street, address.city) == ("1 Park Ave", "Oslo")
    assert address.geo is not None
    assert (address.geo.country, address.geo.elevation, address.geo.point) == ("NO", 10.5, None)
    assert [(phone.type, phone.number) for phone in address.phones] == [("home", "555")]


def test_the_second_source_leaves_an_unstored_occurrence_out_of_what_it_builds() -> None:
    # The complement, and the one the positional row makes worth stating: a
    # column the row holds no document in reads as absence, and absence is an
    # entry the writer never receives rather than a record holding nothing.
    port = ScriptedAdapter(Read(rows=[{"id": 8, "name": "Bo", "address": None}]))
    foreign = ForeignLifecycleSource(_CUSTOMER, port)

    (value,) = foreign.find(vo_models.Customer.where(vo_models.Customer.id == 8))

    assert value.address is None


@pytest.mark.parametrize(
    ("case_id", "forms"),
    [
        ("m-unit-work-017", ("typed", "wire")),
        ("m-unit-work-018", ("typed", "wire")),
        ("m-unit-work-019", ("typed",)),
    ],
    ids=["unmanaged", "this-source", "another-source"],
)
def test_wire_performs_every_case_but_one_handed_another_sources_value(
    case_id: str, forms: tuple[Form, ...]
) -> None:
    assert write_value_runner.forms(corpus_case(case_id)) == forms


def test_an_attempt_arranges_no_wire_value_of_another_source() -> None:
    port = ScriptedAdapter(Transact())
    foreign = ForeignLifecycleSource(_ACCOUNT, port)

    with pytest.raises(ValueError, match="no attempt arranges a Wire value"):
        _db(port).transact(
            lambda tx: write_value_runner.value_of("anotherSource", tx, foreign, "wire")
        )


@pytest.mark.parametrize(("arranged", "form"), [("typed", "wire"), ("wire", "typed")])
def test_a_value_of_the_other_form_is_refused_before_its_verb(arranged: Form, form: Form) -> None:
    (step,) = steps = write_value_runner.write_value_steps(corpus_case("m-unit-work-055"))
    port = ScriptedAdapter(Read(rows=[_TARGET_ROW]), Transact())
    db = _db(port)
    foreign = ForeignLifecycleSource(_ACCOUNT, port)
    outside = write_value_runner.arrange_outside_the_attempt(db, steps, arranged)

    with pytest.raises(ValueError, match=f"a {form} step was handed a"):
        db.transact(lambda tx: write_value_runner.grade_step(tx, step, foreign, outside[0], form))
