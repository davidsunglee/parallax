from __future__ import annotations

import datetime as dt
import decimal
from collections.abc import Callable, Mapping, Sequence
from typing import Any, cast

import pytest

from parallax.conformance import _case_ingress, models
from parallax.conformance._mechanism.envelope import UnclassifiedEngineError
from parallax.conformance._mechanism.transaction_control import transact
from parallax.conformance._simulated_write_steps import SimulatedWriteSteps
from parallax.conformance._wire_submission import (
    Buffered,
    Executed,
    Refused,
    Submission,
    WireSubmitter,
    read_submissions,
)
from parallax.conformance.scripted_clock import FixedClock
from parallax.core.internal.base import INFINITY, UsageError
from parallax.core.internal.db_port import ArrayBind, MappingRow
from parallax.core.internal.execution import RetryPolicy, ServingModel, prepare_model
from parallax.core.internal.metamodel import Metamodel as AcceptedMetamodel
from parallax.core.internal.unit_work import (
    WRITE_INSTRUCTION_INVALID,
    WRITE_PRECONDITION_FAILED,
    KeyedWriteInstruction,
    WritePreconditionError,
)
from parallax.snapshot import Database, TxnContext
from tests._support.bindings import TEST_BINDING
from tests._support.errors import raises_code
from tests._support.retry import fast_retry
from tests.unit.conformance._lanes._scripted_port import ScriptedPort
from tests.unit.conformance._recording_ports import FakeWritePort

_NOW = dt.datetime(2026, 6, 1, tzinfo=dt.UTC)
_ACCOUNT: MappingRow = {"id": 1, "owner": "Ada", "balance": decimal.Decimal("100.00"), "version": 1}


_NO_RETRY = RetryPolicy(max_retries=0)


def _run[T](
    name: str,
    port: FakeWritePort | ScriptedPort,
    body: Callable[[WireSubmitter, TxnContext, AcceptedMetamodel], T],
    *,
    retry: RetryPolicy = _NO_RETRY,
    concurrency: str = "optimistic",
) -> T:
    domain = models.load_domain_model(models.default_models_dir() / f"{name}.yaml")
    model = models.accepted_model_of(domain)
    serving = ServingModel(prepare_model(domain, edition=name, binding=TEST_BINDING))
    with Database.connect(port, serving, clock=FixedClock(_NOW)) as root:

        def attempt(tx: TxnContext) -> T:
            return body(WireSubmitter(tx, model), tx, model)

        return transact(
            root.using_database_login(),
            attempt,
            retry=retry,
            concurrency=cast("Any", concurrency),
        )


def _bound(binds: Sequence[object]) -> list[object]:
    """Every value ``binds`` carry, each column array's elements in place."""
    return [
        value
        for bind in binds
        for value in (bind.values if isinstance(bind, ArrayBind) else (bind,))
    ]


def _entry(
    mutation: str, row: Mapping[str, object], *, entity: str = "Account", **controls: object
) -> dict[str, object]:
    """A keyed scenario submission, or the one-row writeSequence entry a row
    declaring an observed version belongs to."""
    carrier = {"rows": [row]} if "observedVersion" in row else {"row": row}
    return {"mutation": mutation, "entity": entity, **carrier, **controls}


def _one(model: AcceptedMetamodel, entry: Mapping[str, object], *, step: int = 1) -> Submission:
    (submission,) = read_submissions(model, [entry], step=step)
    return submission


@pytest.mark.parametrize("mutation", ["amend", "replace", "delete"])
@pytest.mark.parametrize("declared", [None, 1, 2])
def test_keyed_verbs_submit_against_the_units_own_read(mutation: str, declared: int | None) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])
    row = {"id": 1} if mutation == "delete" else {"id": 1, "owner": "Grace", "balance": "105.00"}
    if declared is not None:
        row["observedVersion"] = declared

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> object:
        return submitter.submit_unit(read_submissions(model, [_entry(mutation, row)]))

    if declared == 2:
        with pytest.raises(UnclassifiedEngineError, match=r"observedVersion: 2.*source observed 1"):
            _run("account", port, body)
        assert len(port.reads) == 1 and port.writes == []
        return
    outcome = _run("account", port, body)
    assert outcome == (Buffered(),)
    assert len(port.reads) == len(port.writes) == 1
    assert port.writes[0][0].startswith("delete" if mutation == "delete" else "update")
    assert port.writes[0][1][-1] == 1


def test_a_keyed_delete_stating_a_member_beside_its_key_is_refused_before_its_verb() -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> object:
        entry = _entry("delete", {"id": 1, "owner": "Noether"})
        return submitter.submit_unit(read_submissions(model, [entry]))

    with raises_code(UsageError, WRITE_INSTRUCTION_INVALID):
        _run("account", port, body)
    assert port.writes == []


@pytest.mark.parametrize("on,expected", [(None, 2), (0, 1), (1, 2)])
@pytest.mark.parametrize("declared", [None, 1, 2])
def test_named_find_and_latest_read_keep_distinct_generations(
    on: int | None, expected: int, declared: int | None
) -> None:
    port = ScriptedPort(read_rows=[[dict(_ACCOUNT)], [dict(_ACCOUNT) | {"version": 2}]])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submitter.record_find(0, tx.wire.find({"target": "Account", "predicate": {"true": {}}}))
        submitter.record_find(
            1, tx.wire.find({"target": "Account", "predicate": {"true": {}}, "limit": 1})
        )
        assert (
            submitter.submit(
                _one(
                    model,
                    _entry(
                        "amend",
                        {"id": 1, "owner": "Grace"}
                        | ({} if declared is None else {"observedVersion": declared}),
                        on=on,
                    ),
                    step=2,
                )
            )
            == Buffered()
        )

    if declared is not None and declared != expected:
        with pytest.raises(
            UnclassifiedEngineError,
            match=rf"observedVersion: {declared}.*source observed {expected}",
        ):
            _run("account", port, body)
        assert port.writes == []
        return
    _run("account", port, body)
    assert port.writes[0][1][-1] == expected


@pytest.mark.parametrize(
    "on,reason",
    [
        ([0, 1], "ONE find step"),
        (False, "ONE find step"),
        (4, "not an EARLIER find"),
        ("/scenario/4/write/0", "opened no value"),
    ],
)
def test_missing_forward_foreign_or_non_scalar_references_never_fall_back(
    on: object, reason: str
) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submitter.record_find(0, tx.wire.find({"target": "Account", "predicate": {"true": {}}}))
        submitter.submit(_one(model, _entry("amend", {"id": 1, "owner": "Grace"}, on=on)))

    with pytest.raises(UnclassifiedEngineError, match=reason):
        _run("account", port, body)
    assert port.writes == []


def test_a_named_empty_find_refuses_even_with_another_same_key_read() -> None:
    port = FakeWritePort(read_script=[[], [dict(_ACCOUNT)]])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submitter.record_find(0, tx.wire.find({"target": "Account", "predicate": {"true": {}}}))
        submitter.record_find(
            1, tx.wire.find({"target": "Account", "predicate": {"true": {}}, "limit": 1})
        )
        submitter.submit(_one(model, _entry("amend", {"id": 1, "owner": "Grace"}, on=0), step=2))

    with pytest.raises(UnclassifiedEngineError, match="published 0 rows"):
        _run("account", port, body)
    assert port.writes == []


@pytest.mark.parametrize("key", [90, 91])
@pytest.mark.parametrize("named", [False, True])
def test_own_insertion_and_its_pointer_need_no_read(key: int, named: bool) -> None:
    port = FakeWritePort(affected_script=[2])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        insertions = read_submissions(
            model,
            [
                _entry("insert", {"id": value, "owner": "Ada", "balance": "10.00"})
                for value in (90, 91)
            ],
            step=0,
        )
        for insertion in insertions:
            assert submitter.submit(insertion) == Buffered()
        controls = {"on": f"/scenario/0/write/{key - 90}"} if named else {}
        assert (
            submitter.submit(
                _one(model, _entry("amend", {"id": key, "owner": "Grace"}, **controls))
            )
            == Buffered()
        )

    _run("account", port, body)
    assert port.reads == [] and len(port.writes) == 1
    assert "Grace" in _bound(port.writes[0][1])


@pytest.mark.parametrize("declared", [None, 1, 2])
def test_a_write_before_its_units_insert_of_the_row_settles_against_the_units_read(
    declared: int | None,
) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])
    removal = {"id": 1} | ({} if declared is None else {"observedVersion": declared})

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> object:
        return submitter.submit_unit(
            read_submissions(
                model,
                [
                    _entry("delete", removal),
                    _entry("insert", {"id": 1, "owner": "Grace", "balance": "10.00"}),
                ],
            )
        )

    if declared == 2:
        with pytest.raises(UnclassifiedEngineError, match=r"observedVersion: 2.*source observed 1"):
            _run("account", port, body)
        assert len(port.reads) == 1 and port.writes == []
        return
    assert _run("account", port, body) == (Buffered(), Buffered())
    assert len(port.reads) == 1
    assert [sql.split()[0] for sql, _ in port.writes] == ["delete", "insert"]


def test_a_refused_insert_opens_no_pointer_to_an_earlier_insertion() -> None:
    port = FakeWritePort()

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        insert = _entry("insert", {"id": 90, "owner": "Ada", "balance": "10.00"})
        submitter.submit(_one(model, insert, step=0))
        with pytest.raises(UsageError, match="write-value-already-stored"):
            submitter.submit(_one(model, insert, step=1))
        submitter.submit(
            _one(
                model,
                _entry("amend", {"id": 90, "owner": "Grace"}, on="/scenario/1/write/0"),
                step=2,
            )
        )

    with pytest.raises(UnclassifiedEngineError, match="opened no value"):
        _run("account", port, body)
    assert port.writes == [] and port.reads == []


@pytest.mark.parametrize("expected", ["write-evidence-unavailable", "some-other-refusal", None])
def test_only_the_declared_evidence_error_is_a_refused_outcome(
    expected: str | None, monkeypatch: pytest.MonkeyPatch
) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])

    def refuse(*args: object, **kwargs: object) -> Any:
        raise UsageError("write-evidence-unavailable", "test refusal")

    from parallax.snapshot import WireTransactionView

    monkeypatch.setattr(WireTransactionView, "amend", refuse)

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> object:
        return submitter.submit_unit(
            read_submissions(
                model, [_entry("amend", {"id": 1, "owner": "Grace"}, expectError=expected)], step=1
            )
        )

    if expected == "write-evidence-unavailable":
        assert _run("account", port, body) == (Refused("/scenario/1/write/0", expected),)
    else:
        with pytest.raises(UsageError):
            _run("account", port, body)
    assert port.writes == []


@pytest.mark.parametrize(
    "expected", [WRITE_PRECONDITION_FAILED, "write-evidence-already-claimed", None]
)
def test_a_declared_refusal_is_matched_by_its_code_whatever_its_error_class(
    expected: str | None,
) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])
    stale: dict[str, object] = {
        "mutation": "amend",
        "entity": "Account",
        "row": {"id": 1, "owner": "Grace"},
        "ifVersion": 2,
    }
    if expected is not None:
        stale["expectError"] = expected
    held = {"mutation": "amend", "entity": "Account", "row": {"id": 1, "balance": "90.00"}}

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> object:
        refused = submitter.submit(_one(model, stale))
        return refused, submitter.submit(_one(model, held | {"ifVersion": 1}, step=2))

    if expected == WRITE_PRECONDITION_FAILED:
        assert _run("account", port, body, concurrency="locking") == (
            Refused("/scenario/1/write/0", WRITE_PRECONDITION_FAILED),
            Buffered(),
        )
        ((sql, binds),) = port.writes
        assert sql.startswith("update") and "Grace" not in binds
    else:
        with raises_code(WritePreconditionError, WRITE_PRECONDITION_FAILED):
            _run("account", port, body, concurrency="locking")
        assert port.writes == []


@pytest.mark.parametrize("unit", [False, True])
def test_a_one_key_document_at_a_scalar_is_refused_by_its_public_verb(unit: bool) -> None:
    port = FakeWritePort()

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submissions = read_submissions(
            model, [_entry("insert", {"id": 1, "owner": "Ada", "balance": {"increment": 1}})]
        )
        submitter.submit_unit(submissions) if unit else submitter.submit(submissions[0])

    with pytest.raises(UsageError) as refused:
        _run("account", port, body)
    assert refused.value.code == "neutral-literal-type-mismatch"
    assert port.writes == []


@pytest.mark.parametrize("document", [{"increment": 1}, {"computed": "maxPlusOne"}])
def test_one_key_value_objects_are_literal_submission_values(
    document: dict[str, object],
) -> None:
    model = models.load_models()["customer"]
    (submission,) = read_submissions(
        model, [_entry("insert", {"id": 1, "name": "Ada", "address": document}, entity="Customer")]
    )
    assert isinstance(submission.instruction, KeyedWriteInstruction)
    assert submission.instruction.row["address"] == document


def test_a_later_declared_mismatch_prevents_the_hook_and_every_verb(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from parallax.snapshot import WireTransactionView

    port = FakeWritePort(find_rows=[dict(_ACCOUNT), dict(_ACCOUNT) | {"id": 2, "version": 3}])
    invoked: list[str] = []
    amend = WireTransactionView.amend

    def record_amend(self: WireTransactionView, *args: Any, **kwargs: Any) -> Any:
        invoked.append("amend")
        return amend(self, *args, **kwargs)

    monkeypatch.setattr(WireTransactionView, "amend", record_amend)

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submitter.submit_unit(
            read_submissions(
                model,
                [
                    _entry("amend", {"id": 1, "owner": "Grace", "observedVersion": 1}),
                    _entry("amend", {"id": 2, "owner": "Grace", "observedVersion": 2}),
                ],
            ),
            before_writes=lambda: invoked.append("hook"),
        )

    with pytest.raises(UnclassifiedEngineError, match=r"observedVersion: 2.*source observed 3"):
        _run("account", port, body)
    assert invoked == [] and port.writes == [] and len(port.reads) == 1


@pytest.mark.parametrize("named", [False, True])
@pytest.mark.parametrize("declared", [None, 1])
def test_unit_insertions_publish_in_order_before_a_dependent_submission(
    named: bool, declared: int | None
) -> None:
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])
    hooks: list[int] = []

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        inserts = [
            _entry("insert", {"id": value, "owner": "Ada", "balance": "10.00"})
            for value in (90, 91)
        ]
        dependent = _entry(
            "amend",
            {"id": 91, "owner": "Grace"}
            | ({} if declared is None else {"observedVersion": declared}),
            **({"on": "/scenario/2/write/1"} if named else {}),
        )
        submitter.submit_unit(
            read_submissions(
                model,
                [*inserts, dependent, _entry("amend", {"id": 1, "observedVersion": 1})],
                step=2,
            ),
            before_writes=lambda: hooks.append(len(port.reads)),
        )

    if declared is not None:
        with pytest.raises(
            UnclassifiedEngineError, match=r"observedVersion: 1.*source observed None"
        ):
            _run("account", port, body)
        assert port.writes == []
    else:
        _run("account", port, body)
        assert port.writes and any("Grace" in _bound(binds) for _, binds in port.writes)
    assert len(port.reads) == 1 and hooks == [1]


@pytest.mark.parametrize("declared", [1, 2])
def test_declared_versions_are_checked_against_each_retried_attempts_source(declared: int) -> None:
    port = FakeWritePort(
        read_script=[[dict(_ACCOUNT)], [dict(_ACCOUNT) | {"version": 2}]], affected_script=[0, 1]
    )
    attempts: list[WireSubmitter] = []
    hooks: list[int] = []

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        attempts.append(submitter)
        submitter.submit_unit(
            read_submissions(
                model,
                [
                    _entry(
                        "amend",
                        {
                            "id": 1,
                            "owner": "Grace",
                            "observedVersion": len(attempts) if declared == 2 else 1,
                        },
                    )
                ],
            ),
            before_writes=lambda: hooks.append(len(attempts)),
        )

    if declared == 1:
        with pytest.raises(UnclassifiedEngineError, match=r"observedVersion: 1.*source observed 2"):
            _run("account", port, body, retry=fast_retry(1))
        assert len(port.writes) == 1 and hooks == [1]
    else:
        _run("account", port, body, retry=fast_retry(1))
        assert [binds[-1] for _, binds in port.writes] == [1, 2] and hooks == [1, 2]
    assert len(attempts) == 2 and attempts[0] is not attempts[1]


@pytest.mark.parametrize("mutation", ["amend", "replace", "delete"])
def test_predicate_verbs_forward_the_canonical_subtype_selection(
    mutation: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    from parallax.snapshot import WireTransactionView

    port = FakeWritePort(affected_script=[3])
    seen: list[Mapping[str, object]] = []
    verb = getattr(WireTransactionView, f"{mutation}_where")

    def record_target(
        self: WireTransactionView, target: Mapping[str, object], *args: Any, **kwargs: Any
    ) -> int:
        seen.append(target)
        return cast("int", verb(self, target, *args, **kwargs))

    monkeypatch.setattr(WireTransactionView, f"{mutation}_where", record_target)
    entry: dict[str, object] = {
        "mutation": mutation,
        "target": {
            "entity": "Person",
            "predicate": {
                "any": {
                    "path": "Person.animals",
                    "where": {"narrow": {"to": ["Dog", "Cat"], "operand": {"true": {}}}},
                }
            },
        },
    }
    if mutation == "amend":
        entry["assignments"] = [{"attr": "Person.name", "value": "Grace"}]
    elif mutation == "replace":
        entry["row"] = {"name": "Grace"}
    outcome = _run(
        "animal",
        port,
        lambda submitter, tx, model: submitter.submit_unit(read_submissions(model, entry)),
    )
    assert outcome == (Executed(3),) and port.reads == []
    assert seen == [
        {
            "entity": "Person",
            "predicate": {
                "any": {
                    "path": "Person.animals",
                    "where": {"narrow": {"to": ["Cat", "Dog"], "operand": {"true": {}}}},
                }
            },
        }
    ]
    assert "exists" in port.writes[0][0]


def test_ordinary_submissions_never_prepare_or_simulate_a_peer_write(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def refuse(*args: object, **kwargs: object) -> Any:
        raise AssertionError("Wire submission entered compile machinery")

    monkeypatch.setattr(SimulatedWriteSteps, "__init__", refuse)
    monkeypatch.setattr(_case_ingress, "prepare_case_write", refuse)
    port = FakeWritePort(find_rows=[dict(_ACCOUNT)])
    assert _run(
        "account",
        port,
        lambda submitter, tx, model: submitter.submit_unit(
            read_submissions(model, [_entry("amend", {"id": 1, "owner": "Grace"})])
        ),
    ) == (Buffered(),)
    assert port.writes


def test_read_submissions_splits_a_multi_row_entry_and_keeps_each_declaration() -> None:
    model = models.load_models()["account"]
    submissions = read_submissions(
        model,
        [
            {
                "mutation": "amend",
                "entity": "Account",
                "rows": [
                    {"id": 1, "owner": "Grace", "observedVersion": 3},
                    {"id": 2, "owner": "Ada", "observedVersion": 7},
                ],
            }
        ],
    )
    assert [
        s.declared_observation.observed_version if s.declared_observation else None
        for s in submissions
    ] == [3, 7]
    assert [s.pointer for s in submissions] == ["/write/0"] * 2
    assert [_sole_row(s) for s in submissions] == [
        {"id": 1, "owner": "Grace"},
        {"id": 2, "owner": "Ada"},
    ]


def test_read_submissions_splits_a_temporal_entry_into_ordered_one_row_writes() -> None:
    model = models.load_models()["balance"]
    submissions = read_submissions(
        model,
        [
            {
                "mutation": "amend",
                "entity": "Balance",
                "rows": [{"id": 2, "value": 1.0}, {"id": 1, "value": 2.0}],
                "at": "2024-09-01T00:00:00+00:00",
            }
        ],
    )
    assert [_sole_row(s) for s in submissions] == [{"id": 2, "value": 1.0}, {"id": 1, "value": 2.0}]
    assert [(s.pointer, s.declared_observation) for s in submissions] == [("/write/0", None)] * 2


@pytest.mark.parametrize(
    "carriers",
    [{"rows": []}, {"rows": [{"id": 2}], "row": {"id": 1}}],
    ids=["empty-rows", "rows-beside-row"],
)
def test_read_submissions_refuses_a_keyed_entry_without_one_rows_carrier(
    carriers: dict[str, object],
) -> None:
    with raises_code(UsageError, WRITE_INSTRUCTION_INVALID):
        read_submissions(
            models.load_models()["account"], [{"mutation": "amend", "entity": "Account"} | carriers]
        )


def _sole_row(submission: Submission) -> dict[str, object]:
    instruction = submission.instruction
    assert isinstance(instruction, KeyedWriteInstruction)
    return dict(instruction.row)


@pytest.mark.parametrize("named", [False, True])
def test_a_pinned_bitemporal_source_is_selected_by_the_writes_start(named: bool) -> None:
    start = dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    row = {
        "pos_id": 1,
        "acct_num": "A",
        "val": decimal.Decimal("100.00"),
        "from_z": start,
        "thru_z": INFINITY,
        "in_z": start,
        "out_z": INFINITY,
    }
    port = FakeWritePort(find_rows=[row])

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        snapshot = tx.wire.find(
            {
                "target": "Position",
                "predicate": {"true": {}},
                "temporal": {
                    "valid-time": {"asOf": "2024-01-01T00:00:00Z"},
                    "transaction-time": {"asOf": "latest"},
                },
            }
        )
        submitter.record_find(0, snapshot)
        entry = _entry(
            "amend",
            {"id": 1, "value": "105.00"},
            entity="Position",
            validFrom="2024-02-01T00:00:00Z",
            **({"on": 0} if named else {}),
        )
        submitter.submit(_one(model, entry))

    with pytest.raises(
        UnclassifiedEngineError,
        match="another Valid-Time instant" if named else "no read of its own",
    ):
        _run("position", port, body)
    assert port.writes == []


def test_a_named_insertion_must_be_the_submissions_own_object() -> None:
    port = FakeWritePort()

    def body(submitter: WireSubmitter, tx: TxnContext, model: AcceptedMetamodel) -> None:
        submitter.submit(
            _one(model, _entry("insert", {"id": 90, "owner": "Ada", "balance": "10.00"}), step=0)
        )
        submitter.submit(
            _one(model, _entry("amend", {"id": 91, "owner": "Grace"}, on="/scenario/0/write/0"))
        )

    with pytest.raises(UnclassifiedEngineError, match="published 0 rows"):
        _run("account", port, body)
    assert port.writes == []
