"""Running a compiled Scenario's steps against a provisioned database, in order.

The loop owns the Scenario, not its row observations. Each step executes on the reader or
connection its own lifecycle selected — a grouped step on its group's held
session, an ungrouped one on the provider's autocommit connection — and a group
closes at its own declared last step. What a row-publishing step then observes is
:mod:`.observations`'.

Every session a step holds opens at the case's resolved Isolation Level — its
declared `when.uow.isolation`, else its root's `given.databaseOptions.isolation`,
else the Database Root's built-in Read Committed — the provider mapping that
portable level to its own engine; an ungrouped step on the autocommit connection
is one statement and takes the server's own default.

A step carrying the OPTIONAL `uow` grouping key (`m-case-format`) executes on a
HELD session shared with every other step of the SAME label: a grouped write
applies through the session (never committed per-step) and a grouped find reads
THROUGH the session (read-your-own-writes, mid-transaction), after first
presenting the Flush its ``flush`` lists. Two groups MAY
interleave (non-contiguous in authored order): each group's own session, once
opened, stays open across the OTHER group's steps in between, closing only at ITS
OWN last step, as its fate states (:mod:`.settlement`). An UNGROUPED step keeps
exactly a single-step boundary — a committed write applies on the provider's
autocommit connection, a rolled-back write opens its OWN single-step session, and
a find reads on the autocommit connection.

Once every step has run, the tables ``then.tableState`` states are read back and
graded against it.
"""

from __future__ import annotations

import contextlib
from collections import Counter
from typing import Any

from .._case_execution import CaseExecution
from .._grouped_effects import ungrouped_effect
from ..case_assertions import CaseFailure
from ..providers import DatabaseProvider
from ..table_state import assert_table_state
from .compile import (
    CompiledScenario,
    _BoundaryAction,
    _Golden,
    _GroupedWrite,
    _RowPublishingStep,
    _UngroupedWrite,
)
from .observations import ScenarioRowObservations
from .report import reported_against
from .settlement import GroupSession, finish_group, group_sessions

__all__ = ["execute_scenario"]


def execute_scenario(scenario: CompiledScenario, db: DatabaseProvider) -> None:
    """Execute *scenario*'s steps and assert what each of them observes."""
    case = scenario.case
    execution = CaseExecution(case, db)
    dialect = execution.dialect
    states = group_sessions(scenario)
    row_observations = ScenarioRowObservations(case)

    # One stack for the whole Scenario, so every session opened during it is
    # CLOSED on return or on raise. Whether each one committed or rolled back was
    # decided earlier and per group, at that group's own last step.
    with contextlib.ExitStack() as stack:
        for step in scenario.steps:
            state = states.get(step.group) if step.group is not None else None
            session: Any = None
            if state is not None:
                if state.session is None:
                    state.session = stack.enter_context(execution.open_session(case.isolation))
                session = state.session

            with reported_against(case, step.index):
                match step:
                    case _GroupedWrite():
                        assert state is not None  # a grouped step always has a state
                        _apply_grouped_write(step, state, session, dialect)
                    case _UngroupedWrite():
                        _apply_ungrouped_write(scenario, step, execution, dialect)
                    case _BoundaryAction():
                        _apply_boundary_action(step, execution, dialect)
                    case _RowPublishingStep():
                        if state is not None:
                            _present(step.index, step.flush, state, session, dialect)
                        row_observations.assert_step(
                            step.index, session if session is not None else execution
                        )
                finish_group(case, step.index, step.group, states, dialect)
    assert_table_state(case, db, after="the scenario")


def _apply_grouped_write(
    step: _GroupedWrite,
    state: GroupSession,
    session: CaseExecution,
    dialect: str,
) -> None:
    """Apply a grouped write on the group's own held session.

    The GROUP commits or rolls back as ONE unit at its last step
    (:func:`.settlement.finish_group`), never this step alone, so what the step
    contributes is the executed statements the group's fate is graded on.
    """
    _assert_affected_rows(step, _present(step.index, step.statements, state, session, dialect))


def _present(
    index: int, golden: _Golden, state: GroupSession, session: CaseExecution, dialect: str
) -> list[int]:
    """Execute the statements step *index* presents on its group's held session,
    record each against that step, and return each one's affected-row count.

    A grouped find's ``flush`` runs here, before its read: the read is the
    observation oracle's, the Flush its group's. A grouped effect contributes
    the lone statement each of its source rows stands for
    (:func:`ungrouped_effect`), each affecting the rows the effect returned its
    ordinal for, so a shortfall is graded on the row it struck.
    """
    counts: list[int] = []
    for statement, binds in golden.pairs(dialect):
        lone = ungrouped_effect(statement, binds) if dialect == "postgres" else None
        if lone is None:
            counts.append(session.execute(statement, binds))
            state.executed.append((index, statement, binds, counts[-1]))
            continue
        returned = Counter(row["ord"] for row in session.query(statement, binds))
        counts.append(returned.total())
        for ordinal, (each, each_binds) in enumerate(lone, start=1):
            state.executed.append((index, each, each_binds, returned[ordinal]))
    return counts


def _apply_ungrouped_write(
    scenario: CompiledScenario,
    step: _UngroupedWrite,
    execution: CaseExecution,
    dialect: str,
) -> None:
    """Apply a write that is its own unit of work.

    A ROLLED-BACK one applies what its call presented inside a manual-commit
    session and then discards it — the keyed writes it left buffered list
    nothing, the abort having discarded them unsent — so a later find MUST
    re-resolve and observe the ORIGINAL rows, never the aborted write. A
    COMMITTED one applies on the provider's autocommit connection
    (read-your-own-writes / cache invalidation) and captures no rows; a later
    find observes the committed state.
    """
    pairs = step.statements.pairs(dialect)
    if not step.rolls_back:
        _assert_affected_rows(
            step, [execution.execute(statement, binds) for statement, binds in pairs]
        )
        return
    with execution.open_session(scenario.case.isolation) as session:
        counts = [session.execute(statement, binds) for statement, binds in pairs]
        session.rollback()
    _assert_affected_rows(step, counts)


def _assert_affected_rows(step: _GroupedWrite | _UngroupedWrite, counts: list[int]) -> None:
    """Grade a direct predicate write's stated count against what its own
    statement — the step's last — reported, or zero where the step runs none
    (`m-predicate-write` *Predicate-selected readless forms*)."""
    expected = step.affected_rows
    if expected is None:
        return
    observed = counts[-1] if counts else 0
    if observed != expected:
        raise CaseFailure(
            f"scenario[{step.index}] states its predicate write returns {expected}, and its "
            f"statement reported {observed} affected row(s)"
        )


def _apply_boundary_action(step: _BoundaryAction, execution: CaseExecution, dialect: str) -> None:
    """Execute a non-read-verb action step's golden DML.

    A non-row-observing action commits whatever golden DML it authors on the unit
    of work's connection. It observes no rows, and the observables it may declare
    are adapter-delegated — validated by the schema, graded by each language's API
    Conformance Suite —
    so the wire harness runs the DML and nothing else.

    Always the provider's autocommit connection: the schema forbids `uow` on an
    action step, because it routes through the lifecycle-object engine path, which
    never observes grouping. Whether its `on` names real earlier steps, and that it
    claims no row observable, were both decided at compile time.
    """
    for statement, binds in step.statements.pairs(dialect):
        execution.execute(statement, binds)
