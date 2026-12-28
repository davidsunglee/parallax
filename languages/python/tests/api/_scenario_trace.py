"""The public calls a run of a scenario makes, held to what its case states.

:class:`TracedDatabase` is the shipped handle recording each call and the
Database Calls it cost, and :func:`grade_scenario` walks a case's authored steps
over that record. The other graders each hold one kind of observation, whichever
handle or form produced it.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Literal, cast

from parallax.conformance import case_format, engine
from parallax.conformance._lanes import scenario as scenario_lane
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._lifecycle_recording import RecordedRoot
from parallax.conformance._mechanism.flat_rows import flat_rows
from parallax.conformance._mechanism.given_state import apply_given_apply, apply_given_corrupt
from parallax.conformance.class_models import MODELS
from parallax.core import DomainModel, Entity, ObjectQuery
from parallax.core._execution._options import OMITTED, Omitted
from parallax.core.execution_lifecycle import (
    OuterInvocation,
    OuterInvocationCommitted,
    TransactionInvocationFinished,
    TransactionInvocationStarted,
)
from parallax.core.internal.base import ConflictError, ParallaxError
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import IsolationLevel
from parallax.core.internal.entity._declaration import wire_names_of
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.execution import RetryPolicy
from parallax.snapshot import (
    Database,
    ScopedDatabase,
    SharingScope,
    Snapshot,
    TxnContext,
    WireEntity,
)
from tests._support.bindings import TEST_BINDING, bound_model
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    case_fixtures,
    compare_binds,
    compare_graph,
    compare_rows,
    instance_document,
    instance_row,
)
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root
from tests._support.sweep_goldens import entry_binds
from tests.api._typed_write_runner import member_value, served_class

__all__ = [
    "TracedDatabase",
    "TracedUnit",
    "grade_edited_copy",
    "grade_executions",
    "grade_find",
    "grade_scenario",
    "grade_stored_inserts",
    "grade_table_state",
    "grade_write_binds",
    "reset_for",
    "wire_rows",
]

type _Step = Mapping[str, Any]


@dataclasses.dataclass(slots=True)
class TracedCall:
    """One public verb, the Database Calls it cost, and what it answered or raised."""

    verb: str
    arguments: tuple[object, ...]
    cost: int = 0
    result: object = None
    error: BaseException | None = None

    @property
    def query(self) -> ObjectQuery[Any, Any]:
        return cast("ObjectQuery[Any, Any]", self.arguments[0])

    @property
    def snapshot(self) -> Snapshot[Any]:
        return cast("Snapshot[Any]", self.result)


@dataclasses.dataclass(slots=True)
class TracedUnit:
    """One ``transact`` call: the concurrency it was given, the verbs its callback
    called, and how it ended.

    It is ``rolledBack`` only where the callback's own exception ended it. An
    exception a verb or the commit raised leaves it ``failed``, with that ``error``.
    """

    concurrency: ConcurrencyPreference | Omitted
    calls: list[TracedCall] = dataclasses.field(default_factory=list[TracedCall])
    cost: int = 0
    outcome: Literal["committed", "rolledBack", "failed"] = "failed"
    error: BaseException | None = None


class _TracedTransaction:
    """A ``TxnContext`` façade recording every verb called on it."""

    __slots__ = ("_trace", "_tx")

    def __init__(
        self, tx: TxnContext, trace: Callable[[str, Callable[..., Any]], Callable[..., Any]]
    ) -> None:
        self._tx = tx
        self._trace = trace

    def __getattr__(self, name: str) -> Any:
        member = getattr(self._tx, name)
        return self._trace(name, member) if callable(member) else member


class TracedDatabase(ScopedDatabase):
    """The shipped handle, recording each ``find`` and ``transact`` in call order.

    A result carries no record of the execution that produced it
    (`m-execution-lifecycle`), so what each call cost is read from the installed
    observation while the call runs.
    """

    __slots__ = ("_root", "dialect_name", "entries", "observation")
    _root: Database[Any]
    dialect_name: str
    observation: LifecycleObservation
    entries: list[TracedCall | TracedUnit]

    def __init__(self, adapter: Any, model: Any, clock: Any = None) -> None:
        observation = LifecycleObservation()
        root = own_root(
            Database(
                adapter.open(),
                model,
                clock=clock,
                lifecycle_provider=observation.provider,
                binding=TEST_BINDING,
            )
        )
        scoped = cast("Any", root.using_database_login())
        object.__setattr__(self, "_execution", scoped._execution)
        object.__setattr__(self, "_root", root)
        object.__setattr__(self, "dialect_name", adapter.dialect.name)
        object.__setattr__(self, "observation", observation)
        object.__setattr__(self, "entries", [])

    @property
    def database_calls(self) -> list[int]:
        """What each ``find`` and ``transact`` cost, in call order."""
        return [entry.cost for entry in self.entries]

    def _traced(self, calls: list[Any], verb: str, run: Callable[..., Any]) -> Callable[..., Any]:
        def traced(*arguments: Any, **keywords: Any) -> Any:
            call = TracedCall(verb, arguments)
            calls.append(call)
            mark = self.observation.database_calls
            try:
                call.result = run(*arguments, **keywords)
            except BaseException as error:
                call.error = error
                raise
            finally:
                call.cost = self.observation.database_calls - mark
            return call.result

        return traced

    def find[S](
        self, query: ObjectQuery[Any, S], *, sharing_scope: SharingScope = "root"
    ) -> Snapshot[S]:
        find = self._traced(self.entries, "find", super().find)
        return find(query, sharing_scope=sharing_scope)

    def transact[T](
        self,
        fn: Callable[[TxnContext], T],
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        concurrency: ConcurrencyPreference | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> T:
        unit = TracedUnit(concurrency)
        self.entries.append(unit)
        raised: list[BaseException] = []

        def traced(tx: TxnContext) -> T:
            facade = _TracedTransaction(tx, lambda verb, run: self._traced(unit.calls, verb, run))
            try:
                return fn(cast("TxnContext", facade))
            except BaseException as error:
                raised.append(error)
                raise

        mark = self.observation.database_calls
        try:
            result = super().transact(
                traced, retry=retry, concurrency=concurrency, isolation=isolation
            )
        except BaseException as error:
            if raised == [error] and all(call.error is not error for call in unit.calls):
                unit.outcome = "rolledBack"
            unit.error = error
            raise
        else:
            unit.outcome = "committed"
            return result
        finally:
            unit.cost = self.observation.database_calls - mark


def reset_for(case: case_format.Case, profile_run: Any) -> DomainModel:
    """Provision one case's schema, fixtures and given state, and answer the model to
    connect with.

    The schema comes from the case's own corpus model and the Domain Model from
    the class family mirroring it: the two are structurally identical (the
    descriptor no-drift guard is the proof), and only the class-backed model
    carries the class index a Typed read materializes instances by.
    """
    setup = engine.load_case_setup_metamodel(case)
    profile_run.reset(setup, case_fixtures(case), TEST_BINDING)
    apply_given_apply(case, profile_run.port)
    apply_given_corrupt(case, setup, profile_run.port)
    return MODELS[Path(case.model).stem]


def grade_table_state(case: case_format.Case, served: DomainModel, profile_run: Any) -> None:
    """Hold every table whose end state ``case`` states to the rows it states."""
    stated = cast(
        "dict[str, dict[str, list[dict[str, Any]]]]",
        case_document(case)["then"].get("tableState", {}),
    )
    if not stated:
        return
    stored = engine.read_table_state(profile_run.port, bound_model(model_of(served)))
    for qualifier, tables in stated.items():
        for table, rows in tables.items():
            compare_rows([dict(row) for row in stored[qualifier][table]], rows)


def grade_find(case: case_format.Case, index: int, call: TracedCall) -> None:
    """Hold ``call`` to the case's find step at ``index``: the query it was given,
    and the rows and graph it answered."""
    step = cast("_Step", case_document(case)["when"]["scenario"][index])
    assert call.verb == "find", (case.case_id, index, call.verb)
    assert call.error is None, (case.case_id, index)
    served = MODELS[Path(case.model).stem]
    assert canonical_document(call.query, served) == step["objectQuery"], (case.case_id, index)
    if "expectRows" in step:
        cls = served_class(served, step["objectQuery"]["target"])
        compare_rows(
            [instance_row(node) for node in call.snapshot.results()],
            [_carried_row(cls, row) for row in step["expectRows"]],
        )
    if "expectGraph" in step:
        model = engine.load_case_metamodel(case)
        observed = scenario_lane.read_step_graph(
            case,
            model,
            index,
            step,
            scenario_lane.step_query(step, model),
            call.snapshot.wire(),
        )
        assert observed is not None, (case.case_id, index)
        compare_graph(
            cast("Mapping[str, Any]", observed["graph"]),
            step["expectGraph"],
            CollectionKinds(model),
        )


def _carried_row(cls: type[Entity], row: _Step) -> dict[str, Any]:
    """``row`` with each Value Object it states as the instance a caller reads, whose
    absent members answer ``None``."""
    names = wire_names_of(cls)
    occurrences = {
        column: names.py_to_name[py_name]
        for column, py_name in names.column_to_py.items()
        if py_name in names.vo_classes
    }
    return {
        column: member_value(cls, occurrences[column], stated) if column in occurrences else stated
        for column, stated in row.items()
    }


def _grade_target(case: case_format.Case, authored: _Step, call: TracedCall) -> None:
    """Hold the query a set-based verb was given to the target ``authored`` states."""
    document = canonical_document(call.query, MODELS[Path(case.model).stem])
    assert {"entity": document["target"], "predicate": document["predicate"]} == authored[
        "target"
    ], case.case_id


def grade_scenario(case_id: str, db: TracedDatabase) -> None:
    """Hold everything ``db`` recorded to the case's scenario, step by step.

    A grouped step is the calls it makes inside its group's ``transact``, the
    commit belonging to the group's last step. An ungrouped find is a standalone
    ``find``, and an ungrouped write a ``transact`` of its own, whose finds are the
    resolving reads it owes. An action step reaches no verb here, so its cost is
    whatever the total holds beyond the steps that do. A state-graded case states no
    Database Calls.
    """
    case = corpus_case(case_id)
    document = case_document(case)
    steps = cast("list[_Step]", document["when"]["scenario"])
    counted = document.get("grading") != "state"
    fates = cast("Mapping[str, _Step]", document["then"].get("units", {}))
    entries = iter(db.entries)
    groups: dict[str, tuple[TracedUnit, list[TracedCall]]] = {}

    for index, step in enumerate(steps):
        where = (case_id, index)
        if "action" in step:
            continue
        label = cast("str | None", step.get("uow"))
        if label is None:
            entry = next(entries, None)
            if "objectQuery" in step:
                assert isinstance(entry, TracedCall), where
                grade_find(case, index, entry)
            else:
                assert isinstance(entry, TracedUnit), where
                assert entry.outcome == ("rolledBack" if step.get("rollback") else "committed"), (
                    where
                )
                _grade_writes(
                    case, index, step, [call for call in entry.calls if call.verb != "find"]
                )
            assert not counted or entry.cost == step["databaseCalls"], where
            continue

        if label not in groups:
            entry = next(entries, None)
            assert isinstance(entry, TracedUnit), where
            groups[label] = (entry, list(entry.calls))
        unit, remaining = groups[label]
        taken = 1 if "objectQuery" in step else len(_mutations(step))
        calls, remaining[:] = remaining[:taken], remaining[taken:]
        if "objectQuery" in step:
            assert calls, where
            grade_find(case, index, calls[0])
        else:
            _grade_writes(case, index, step, calls)
        cost = sum(call.cost for call in calls)
        if all(later.get("uow") != label for later in steps[index + 1 :]):
            assert not remaining, (where, remaining)
            _grade_fate(case, unit, fates.get(label, {"outcome": "committed"}))
            cost += unit.cost - sum(call.cost for call in unit.calls)
        assert not counted or cost == step["databaseCalls"], where

    assert next(entries, None) is None, case_id
    if counted:
        assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name), (
            case_id
        )


def _grade_fate(case: case_format.Case, unit: TracedUnit, fate: _Step) -> None:
    """Hold how ``unit`` ended to ``fate``: a flush failure is the conflict its commit
    raised, naming the object the case states."""
    if "flushFailure" not in fate:
        assert unit.outcome == fate["outcome"], case.case_id
        return
    assert unit.outcome == "failed", case.case_id
    assert isinstance(unit.error, ConflictError), (case.case_id, unit.error)
    assert all(call.error is not unit.error for call in unit.calls), case.case_id
    failure = scenario_lane.flush_failure(engine.load_case_metamodel(case), unit.error, at="commit")
    assert failure == fate["flushFailure"], case.case_id


def _mutations(step: _Step) -> list[_Step]:
    write = step["write"]
    return cast("list[_Step]", write if isinstance(write, list) else [write])


def _grade_writes(case: case_format.Case, index: int, step: _Step, calls: list[TracedCall]) -> None:
    mutations = _mutations(step)
    assert [(call.verb, _refusal(call)) for call in calls] == [
        (_verb(mutation), mutation.get("expectError")) for mutation in mutations
    ], (case.case_id, index)
    for mutation, call in zip(mutations, calls, strict=True):
        if "target" in mutation:
            _grade_target(case, mutation, call)
    if "expectAffectedRows" in step:
        (call,) = calls
        assert call.result == step["expectAffectedRows"], (case.case_id, index)


def _verb(mutation: _Step) -> str:
    """The Typed verb a mutation names: a bounded one is its plain verb given
    ``until``, a set-based one its ``_where`` spelling, and one stating the revision
    its caller observed its ``_if`` spelling."""
    verb = cast("str", mutation["mutation"]).removesuffix("Until")
    if "target" in mutation:
        return f"{verb}_where"
    return f"{verb}_if" if {"ifVersion", "ifTxStart"} & mutation.keys() else verb


def _refusal(call: TracedCall) -> str | None:
    if call.error is None:
        return None
    assert isinstance(call.error, ParallaxError), call.error
    return call.error.code


def wire_rows(
    case: case_format.Case, read: _Step, snapshot: Snapshot[WireEntity]
) -> list[dict[str, Any]]:
    """The roots of ``snapshot``, which answered ``read``, flattened to the rows its
    case states."""
    model = engine.load_case_metamodel(case)
    query = scenario_lane.step_query(read, model)
    published = snapshot.checked().results()
    return [dict(row) for row in flat_rows(model, query, published, value_objects=True)]


def grade_edited_copy(source: Entity, copy: Entity, mutate: _Step) -> None:
    """Hold ``copy`` to a distinct value holding what ``mutate`` assigns over what
    ``source`` holds, and to the rows the step states."""
    assert copy is not source
    cls = type(source)
    assigned = {
        name: member_value(cls, name, literal) for name, literal in mutate.get("set", {}).items()
    }
    compare_rows([instance_document(copy)], [instance_document(source) | assigned])
    if "expectRows" in mutate:
        compare_rows([instance_row(copy)], [_carried_row(cls, row) for row in mutate["expectRows"]])


def _ending(root: RecordedRoot) -> str:
    """A transaction by whether it committed, and any other execution by its kind."""
    if root.execution.kind != "transaction_invocation":
        return root.execution.kind
    committed = any(
        isinstance(event, TransactionInvocationFinished)
        and isinstance(event.outcome, OuterInvocationCommitted)
        for event in root.events
    )
    return "committed" if committed else "abandoned"


def grade_executions(case: case_format.Case, observation: LifecycleObservation) -> None:
    """Hold the root executions observed to what an ungrouped scenario asks for: a
    committed transaction for each write, one abandoned transaction for the reads of
    every pinned view a ``mutate`` names, and a read of its own for every other. Each
    transaction runs at the case's concurrency."""
    steps = cast("list[_Step]", case_document(case)["when"]["scenario"])
    assert not any("uow" in step for step in steps), f"{case.case_id}: a step carries a uow"
    pinned = sorted(
        {
            step["on"]
            for step in steps
            if step.get("action") == "mutate"
            and "temporal" in steps[cast("int", step["on"])].get("objectQuery", {})
        }
    )
    assert [_ending(root) for root in observation.roots] == [
        "committed" if "write" in step else "abandoned" if index in pinned else "read"
        for index, step in enumerate(steps)
        if "action" not in step and index not in pinned[1:]
    ], case.case_id
    assert {
        event.invocation.concurrency
        for root in observation.roots
        for event in root.events
        if isinstance(event, TransactionInvocationStarted)
        and isinstance(event.invocation, OuterInvocation)
    } <= {case_format.effective_options(case).concurrency}, case.case_id


def grade_write_binds(case_id: str, observation: LifecycleObservation) -> None:
    """Hold the binds of every write that reached the database to the ones the case's
    own writes declare, statement for statement: a write sequence's statements, or
    each write step's statements and each find's ``flush``.

    The corpus owns the SQL text and the wire executors grade it; what a run of the
    public API owes is that it writes the case's values in the case's order. A
    read-back cannot always see that: a member the case never assigns, a different
    inserted value, or a close at another instant can leave every row it re-reads
    unchanged.
    """
    expected = [entry_binds(statement) for statement in _write_statements(case_id)]
    observed = [statement.binds for statement in observation.writes]
    assert len(observed) == len(expected), (case_id, observed)
    for emitted, golden in zip(observed, expected, strict=True):
        compare_binds(emitted, golden)


def _write_statements(case_id: str) -> list[dict[str, Any]]:
    document = case_document(corpus_case(case_id))
    if "writeSequence" in document["when"]:
        return cast("list[dict[str, Any]]", document["then"]["statements"])
    return [
        statement
        for step in cast("list[_Step]", document["when"]["scenario"])
        for statement in cast(
            "list[dict[str, Any]]",
            step.get("flush", []) + (step.get("statements", []) if "write" in step else []),
        )
    ]


def grade_stored_inserts(case: case_format.Case, db: ScopedDatabase) -> None:
    """Read back every row the case's writes insert: what they state, and no other
    value."""
    for step in cast("list[_Step]", case_document(case)["when"]["scenario"]):
        for mutation in step.get("write", []):
            row = mutation["row"]
            key = {"path": f"{mutation['entity']}.id", "value": row["id"]}
            stored = db.wire.find({"target": mutation["entity"], "predicate": {"eq": key}}).result()
            assert {name: stored[name] for name in stored if stored[name] is not None} == row
