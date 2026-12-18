from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final, cast

from parallax.conformance import case_format, engine
from parallax.conformance._database_control import CaseDatabase
from parallax.conformance._lifecycle_observation import (
    LifecycleRun,
    StatementIndexError,
    execution_lifecycle_observation,
)
from parallax.conformance.claim import (
    ADAPTER,
    ORDERED_WRITE_TRANSPORT_TAG,
    SNAPSHOT_CLAIM,
    Adapter,
    Claim,
)
from parallax.conformance.profile import PROFILES, ProfileRun

__all__ = [
    "SCHEMA_VERSION",
    "Diagnostic",
    "Envelope",
    "classify",
    "compile_case",
    "describe",
    "error",
    "load_case",
    "run_case",
    "unsupported",
]

SCHEMA_VERSION: Final[str] = "1"

Envelope = dict[str, Any]


@dataclass(frozen=True, slots=True)
class Diagnostic:
    """One envelope diagnostic naming the failed filter (or the failure)."""

    code: str
    message: str

    def to_json(self) -> dict[str, str]:
        return {"code": self.code, "message": self.message}


def _common(command: str, status: str, adapter: Adapter) -> Envelope:
    return {
        "schemaVersion": SCHEMA_VERSION,
        "command": command,
        "status": status,
        "adapter": adapter.to_json(),
    }


def _non_ok(command: str, status: str, diagnostic: Diagnostic, adapter: Adapter) -> Envelope:
    envelope = _common(command, status, adapter)
    envelope["diagnostics"] = [diagnostic.to_json()]
    return envelope


def describe(claim: Claim = SNAPSHOT_CLAIM, adapter: Adapter = ADAPTER) -> Envelope:
    """The ``describe`` envelope: the adapter's claimed capability set."""
    envelope = _common("describe", "ok", adapter)
    envelope["capabilities"] = claim.capabilities()
    return envelope


def classify(
    command: str,
    dialect: str,
    case: case_format.Case,
    claim: Claim = SNAPSHOT_CLAIM,
) -> Diagnostic | None:
    """Classify a case command against the claim's filters in contract order.

    Returns ``None`` when the case command is within the claim, or the
    diagnostic naming the **first** failed filter otherwise (command → dialect
    → shape → module tags → include → exclude).
    """
    if command not in claim.commands:
        return Diagnostic("unsupported-command", f"command {command!r} is not claimed")
    if dialect not in claim.dialects:
        return Diagnostic("unsupported-dialect", f"dialect {dialect!r} is not claimed")
    if case.shape not in claim.case_shapes:
        return Diagnostic("unsupported-case-shape", f"case shape {case.shape!r} is not claimed")
    unclaimed = sorted(case.module_tags - set(claim.modules))
    if unclaimed:
        return Diagnostic("unsupported-module", f"module tags outside the claim: {unclaimed}")
    include = set(claim.include)
    if include and set(case.tags).isdisjoint(include):
        return Diagnostic("unsupported-case-tag", f"case carries none of {sorted(include)}")
    exclude = set(claim.excluded_tags)
    if exclude and not set(case.tags).isdisjoint(exclude):
        offending = sorted(set(case.tags) & exclude)
        return Diagnostic("unsupported-case-tag", f"case carries excluded tags: {offending}")
    return None


def _transport_diagnostic(case: case_format.Case, port: CaseDatabase) -> Diagnostic | None:
    """The claim filter a ``run`` alone applies: a case tagged
    ``ordered-write-transport`` needs a run connection holding that transport."""
    if ORDERED_WRITE_TRANSPORT_TAG in case.tags and port.ordered_write_transport is None:
        return Diagnostic(
            "unsupported-case-tag",
            f"case carries {ORDERED_WRITE_TRANSPORT_TAG!r} and the run connection holds none",
        )
    return None


def error(command: str, diagnostic: Diagnostic, adapter: Adapter = ADAPTER) -> Envelope:
    """An ``error`` envelope carrying ``diagnostic`` (e.g. an unreadable case)."""
    return _non_ok(command, "error", diagnostic, adapter)


def unsupported(command: str, diagnostic: Diagnostic, adapter: Adapter = ADAPTER) -> Envelope:
    """An ``unsupported`` envelope carrying the first-failed-filter ``diagnostic``."""
    return _non_ok(command, "unsupported", diagnostic, adapter)


def _case_ref(path: Path) -> str:
    """The case path relative to the repo root (the `case` envelope field).

    Raises ``ValueError`` for a path no `case` field can name: one outside the
    corpus or without a ``.yaml`` or ``.yml`` suffix.
    """
    root = case_format.find_repo_root()
    resolved = path.resolve()
    if not resolved.is_relative_to(root / "core" / "compatibility" / "cases"):
        raise ValueError(f"it is not beneath core/compatibility/cases of {root}")
    if resolved.suffix not in (".yaml", ".yml"):
        raise ValueError("it is not a `.yaml` or `.yml` file")
    return resolved.relative_to(root).as_posix()


def load_case(case_path: str | Path) -> case_format.Case:
    """The case at ``case_path``, refused with ``ValueError`` when no `case`
    field can name its path."""
    path = Path(case_path)
    _case_ref(path)
    return case_format.load_case(path)


def _echo(
    envelope: Envelope, case: case_format.Case, dialect: str, profile: str | None = None
) -> Envelope:
    """``profile`` is the run lane's alone: a `run` names the adapter configuration
    it executed under, while a `compile` opens nothing and so has none to name."""
    envelope["case"] = _case_ref(case.path)
    if profile is not None:
        envelope["profile"] = profile
    envelope["dialect"] = dialect
    envelope["caseShape"] = case.shape
    return envelope


def _boundary_lane_error(case: case_format.Case) -> engine.UnclassifiedEngineError:
    # `run` classifies a boundary case out with the api-conformance reason
    # (m-case-format: every boundary case is on the api-conformance lane).
    return engine.UnclassifiedEngineError(
        f"{case.path.name}: a boundary case carries no golden SQL; the api-conformance "
        "lane (the API Conformance Suite) verifies it, not compile/run"
    )


def _scenario_lane_error(case: case_format.Case) -> engine.UnclassifiedEngineError:
    # A `scenario`-shape case whose top-level `lane` is `api-conformance` (m-
    # snapshot-read-009, `action: access`'s closed-world absence witness): its
    # observable is a per-language surfacing (the developer-facing surface
    # `parallax.snapshot` builds), not a wire-observable golden this
    # lane can grade — the SAME `_boundary_lane_error` precedent, extended to
    # a second shape. A `mutate`-action-only scenario is the one exception:
    # the engine grades the mutate verb itself, including its `expectError`
    # application-lifecycle-error step through the `errors` observation
    # (`m-conformance-adapter`), so the dispatch below never classifies one
    # out.
    return engine.UnclassifiedEngineError(
        f"{case.path.name}: this scenario's lane is `api-conformance` (m-case-format); "
        "the API Conformance Suite verifies it, not compile/run"
    )


def _is_scenario_lane_dispatched(case: case_format.Case) -> bool:
    if case.shape != "scenario" or case.document.get("lane") != "api-conformance":
        return False
    return not _scenario_actions_all_mutate(case)


def _scenario_actions_all_mutate(case: case_format.Case) -> bool:
    """Whether the scenario carries lifecycle action steps and every one is a
    `mutate`, including a step's declared `expectError` through the `errors`
    observation (`m-conformance-adapter` / `errorObservation.errorClass`). Such
    an api-conformance-lane scenario stays in the compile/run lanes (the
    finite-pin mutation contrast pair).

    Consulted only for an api-conformance-lane scenario, which is authored to
    assert a per-language surfacing. An `access` step there names a
    representation the wire cannot see, so the case dispatches to the API
    Conformance Suite — unlike a harness-lane `access`, which the engine grades
    against `expectGraph`."""
    when = case.document.get("when")
    if not isinstance(when, Mapping):
        return False
    steps = cast("Mapping[str, object]", when).get("scenario")
    if not isinstance(steps, list):
        return False
    actions = [
        cast("Mapping[str, object]", step)["action"]
        for step in cast("list[object]", steps)
        if isinstance(step, Mapping) and "action" in cast("Mapping[str, object]", step)
    ]
    return bool(actions) and all(action == "mutate" for action in actions)


def _compile(case: case_format.Case, dialect: str) -> tuple[list[engine.Emission], int]:
    """Compile a claimed case by shape (read / scenario / writeSequence).

    The scenario and writeSequence lanes emit the keyed unit-of-work DML (and, for a
    scenario, the read-lock reads); an error case has no compile artifact (a
    lane-honest ``UnclassifiedEngineError`` names the run lane that grades it); any other
    shape falls through to the read compiler, which raises the loud non-read
    ``UnclassifiedEngineError`` the caller renders as an ``error``.
    """
    if _is_scenario_lane_dispatched(case):
        raise _scenario_lane_error(case)
    if case.shape == "scenario":
        return engine.compile_scenario_case(case, dialect)
    if case.shape == "writeSequence":
        return engine.compile_write_sequence_case(case, dialect)
    if case.shape == "error":
        # Only the single-connection statement-trigger sub-shape reaches here: the
        # two-connection choreography cases are corpus-declared run-only, as is
        # every boundary case, so `compile_case` short-circuits those earlier.
        raise engine.UnclassifiedEngineError(
            f"{case.path.name}: an error case's trigger DML is authored, not compiled "
            "(m-case-format); `run` grades the single-connection trigger"
        )
    return engine.compile_read_case(case, dialect)


def _read_observations(
    case: case_format.Case, port: CaseDatabase, lifecycle: LifecycleRun
) -> dict[str, Any]:
    """A read case's own observation shape (m-case-format "Read result form"):
    ``then.graphs`` (a milestone-set snapshot read) / ``then.graph`` (a deep
    fetch or a plain materialization) / ``then.rows`` (the flat scalar assertion
    over that same read) — a case satisfies its `then` requirement with exactly
    one, so exactly one of these three run lanes ever answers it.

    ``when.stream`` and ``when.page`` select WITHIN each graph lane rather than
    beside them, because they name the DELIVERY and not the result: a streamed or
    paged case reports the same observation its eager peer does — ``graph``, or
    ``graphs`` for a milestone-set read — and running the eager read to produce it
    would match the case's result while producing none of the delivery the case
    states (`m-conformance-adapter` *Streamed reads*, *Paged reads*). Its
    ``emissions`` are the delivery's own, read off the Database Calls it
    published, and a page adds ``page.hasNext`` exactly as production reported it.
    """
    then = case.document.get("then")
    observations: dict[str, Any]
    has_next: bool | None
    if isinstance(then, Mapping) and "graphs" in then:
        emissions, graphs, database_calls, stored_data_issues, has_next = engine.run_graphs_case(
            case, port, lifecycle
        )
        observations = {"graphs": graphs, "databaseCalls": database_calls}
        if stored_data_issues is not None:
            observations["storedDataIssues"] = stored_data_issues
    elif isinstance(then, Mapping) and "graph" in then:
        emissions, graph, database_calls, stored_data_issues, has_next = engine.run_graph_case(
            case, port, lifecycle
        )
        observations = {"graph": graph, "databaseCalls": database_calls}
        if stored_data_issues is not None:
            observations["storedDataIssues"] = stored_data_issues
    else:
        emissions, rows, database_calls, stored_data_issues = engine.run_read_case(
            case, port, lifecycle
        )
        observations = {"rows": rows, "databaseCalls": database_calls}
        if stored_data_issues is not None:
            observations["storedDataIssues"] = stored_data_issues
        return {"emissions": emissions, "observations": observations}
    if has_next is not None:
        observations["page"] = {"hasNext": has_next}
    return {"emissions": emissions, "observations": observations}


def _scenario_observations(run: engine.ScenarioRun) -> dict[str, Any]:
    """A scenario run's contract observations: ``databaseCalls`` always, and each
    per-step channel only where some step filled it."""
    observations: dict[str, Any] = {"databaseCalls": run.database_calls}
    if run.errors:
        observations["errors"] = run.errors
    if run.step_rows:
        observations["stepRows"] = run.step_rows
    if run.step_affected_rows:
        observations["stepAffectedRows"] = run.step_affected_rows
    if run.step_database_calls:
        observations["stepDatabaseCalls"] = run.step_database_calls
    if run.step_graphs:
        observations["stepGraphs"] = run.step_graphs
    if run.units:
        observations["units"] = run.units
    if run.table_state is not None:
        observations["tableState"] = run.table_state
    return observations


def _report_execution_lifecycle(
    case: case_format.Case,
    observations: dict[str, Any],
    lifecycle: LifecycleRun,
    emissions: list[engine.Emission],
) -> None:
    """Attach the `executionLifecycle` observation for a case authoring the oracle.

    The key is optional and additive (`m-conformance-adapter`) and reported
    exactly where a case asks for it, because a case not authoring it states
    nothing about the stream and the run sweep admits no observed key a case
    left unasserted.
    """
    then = case.document.get("then")
    if not isinstance(then, Mapping) or "executionLifecycle" not in then:
        return
    try:
        observations["executionLifecycle"] = execution_lifecycle_observation(
            lifecycle.roots,
            [emission.sql for emission in emissions],
            lifecycle.resolving_read_calls,
        )
    except StatementIndexError as exc:
        raise engine.UnclassifiedEngineError(f"{case.path.name}: {exc}") from exc


def _run(
    case: case_format.Case, port: CaseDatabase, lifecycle: LifecycleRun
) -> tuple[list[engine.Emission], dict[str, Any]]:
    """Run a claimed case by shape, returning its emissions and observation envelope.

    A read run records its observed ``rows`` / ``graph`` / ``graphs``
    (:func:`_read_observations`); a writeSequence run records the committed
    ``tableState`` read back from the model tables (the `m-conformance-adapter`
    write-sequence observation); a conflict run (m-concurrency) records the FINAL
    ``affectedRows`` (the last of its ``when.attempts`` retry sequence) and,
    when the case authors it, the resulting ``tableState``; an
    error run records the raised failure's classification (``errorClass`` /
    ``nativeCode``). A scenario run reports the contract observations
    (``databaseCalls``, plus one ``errors`` entry per `expectError` step whose
    verb raised its declared application-lifecycle error, one ``stepGraphs``
    entry per step declaring `expectGraph` in either placement — an `access`
    step's retained view, or an include-bearing read step's own materialized
    graph — and one ``stepRows`` entry per read step it drove plus each
    row-observing `mutate`, carrying the values that step published, which is what
    the run sweep grades against each step's ``expectRows``, and one
    ``stepAffectedRows`` entry per direct predicate-write step, carrying the
    count its verb returned, and, for a golden-graded scenario, one
    ``stepDatabaseCalls`` entry per step, carrying the Database Calls its call
    presented). A rejected run
    touches no database and no port: it reports
    the rule or complete issue report with ``databaseCalls: 0`` (m-conformance-
    adapter), and an evolution run reports the complete described ``evolution``
    the same way, for the same reason — describing the difference between two
    accepted models is pure — together with the ``schema`` matrix a unilateral
    description lowers to on every supported Dialect.
    """
    if _is_scenario_lane_dispatched(case):
        raise _scenario_lane_error(case)
    if case.shape == "scenario":
        run = engine.run_scenario_case(case, port, lifecycle)
        return run.emissions, _scenario_observations(run)
    if case.shape == "writeSequence":
        emissions, table_state, database_calls = engine.run_write_sequence_case(
            case, port, lifecycle
        )
        return emissions, {"tableState": table_state, "databaseCalls": database_calls}
    if case.shape == "conflict":
        emissions, affected_rows, table_state, database_calls = engine.run_conflict_case(
            case, port, lifecycle
        )
        observations: dict[str, Any] = {
            "affectedRows": affected_rows,
            "databaseCalls": database_calls,
        }
        if table_state is not None:
            observations["tableState"] = table_state
        return emissions, observations
    if case.shape in ("error", "concurrencySuccess"):
        # A concurrency-success case is always a `when.concurrency`
        # choreography, which the error lane refuses as it refuses an error
        # case's (m-conformance-adapter).
        emissions, error_class, native_code, database_calls = engine.run_error_case(case, port)
        return emissions, {
            "errorClass": error_class,
            "nativeCode": native_code,
            "databaseCalls": database_calls,
        }
    if case.shape == "boundary":
        raise _boundary_lane_error(case)
    if case.shape == "rejected":
        refusal = engine.run_rejected_case(case)
        key = "rejectedRule" if isinstance(refusal, str) else "rejectedIssues"
        return [], {key: refusal, "databaseCalls": 0}
    if case.shape == "evolution":
        return [], {**engine.run_evolution_case(case), "databaseCalls": 0}
    result = _read_observations(case, port, lifecycle)
    return result["emissions"], result["observations"]


# The shapes that carry no golden SQL BY CONSTRUCTION (`then.statements` is
# disallowed, m-case-format), and are therefore implicitly run-graded — a
# shape-intrinsic rule needing no per-case `compileEligibility` authoring
# (m-conformance-adapter), unlike the query-result-dependent run-only cases.
_RUN_GRADED_SHAPES: Final[Mapping[str, str]] = {
    "rejected": "a rejected case carries no golden SQL by construction",
    "evolution": "an evolution case carries no golden SQL by construction",
}


def _shape_run_only(shape: str, adapter: Adapter) -> Envelope:
    return _non_ok(
        "compile",
        "run-only",
        Diagnostic(
            "compile-run-only",
            f"{_RUN_GRADED_SHAPES[shape]}; it is implicitly run-graded (m-conformance-adapter)",
        ),
        adapter,
    )


def compile_case(
    case_path: str | Path,
    dialect: str,
    claim: Claim = SNAPSHOT_CLAIM,
    adapter: Adapter = ADAPTER,
) -> Envelope:
    """Compile one case: classify, honor compile-eligibility, then emit statements.

    A run-only case (`compileEligibility`, `m-case-format`) returns the defined
    ``run-only`` status with a ``compile-run-only`` diagnostic; a compile-eligible
    claimed read case returns ``ok`` with its ordered ``emissions`` and
    Database Calls. Compilation touches no database. A `rejected` and an `evolution` case
    answer the same ``run-only`` envelope unconditionally — their run-only status
    is shape-intrinsic, not authored per-case (see :data:`_RUN_GRADED_SHAPES`).
    """
    case = load_case(case_path)
    diagnostic = classify("compile", dialect, case, claim)
    if diagnostic is not None:
        return _non_ok("compile", "unsupported", diagnostic, adapter)
    if case.shape in _RUN_GRADED_SHAPES:
        return _echo(_shape_run_only(case.shape, adapter), case, dialect)
    run_only = engine.eligibility(case)
    if run_only is not None:
        envelope = _non_ok(
            "compile",
            "run-only",
            Diagnostic("compile-run-only", run_only.reason),
            adapter,
        )
        return _echo(envelope, case, dialect)
    try:
        emissions, database_calls = _compile(case, dialect)
    except engine.UnclassifiedEngineError as exc:
        return _non_ok("compile", "error", Diagnostic("compile-failed", str(exc)), adapter)
    envelope = _common("compile", "ok", adapter)
    envelope["emissions"] = [e.to_json() for e in emissions]
    envelope["databaseCalls"] = database_calls
    return _echo(envelope, case, dialect)


def run_case(
    case_path: str | Path,
    run: ProfileRun,
    claim: Claim = SNAPSHOT_CLAIM,
    adapter: Adapter = ADAPTER,
) -> Envelope:
    """Run one case (read / scenario / writeSequence) through ``run``'s port and
    report its emissions and observations.

    ``run`` pairs the reporting name of the declared matrix profile with the port
    the case executes through, and it is built from a profile rather than from a
    name, so on the lanes that publish an envelope — where the profile also opens
    the port — the ``profile`` this reports and the database that produced it are
    the same declaration by construction rather than by a check that two
    same-dialect profiles would pass either way. A name ``PROFILES`` does not
    declare is still answered ``unsupported`` before anything is read or executed:
    a profile is constructible without being declared, so the roster is what the
    CLI and the in-process sweeps alike are refused against.

    The declaration itself does not cross, because a declaration answers a dialect
    and a signature holding a port derives the dialect from the port alone. That
    dialect is read off ``run.port``, so the envelope reports the spelling the case
    was actually executed in and the classification grades that same spelling.
    Reading it requires no connection — a port that refuses SQL still answers its
    dialect (`m-db-port`).
    """
    if run.name not in {declared.name for declared in PROFILES}:
        diagnostic = Diagnostic("unsupported-profile", f"unknown profile {run.name!r}")
        return _non_ok("run", "unsupported", diagnostic, adapter)
    case = load_case(case_path)
    dialect = run.port.dialect.name
    diagnostic = classify("run", dialect, case, claim) or _transport_diagnostic(case, run.port)
    if diagnostic is not None:
        return _non_ok("run", "unsupported", diagnostic, adapter)
    lifecycle = LifecycleRun()
    try:
        emissions, observations = _run(case, run.port, lifecycle)
        _report_execution_lifecycle(case, observations, lifecycle, emissions)
    except engine.UnclassifiedEngineError as exc:
        return _non_ok("run", "error", Diagnostic("run-failed", str(exc)), adapter)
    envelope = _common("run", "ok", adapter)
    envelope["emissions"] = [e.to_json() for e in emissions]
    envelope["observations"] = observations
    return _echo(envelope, case, dialect, run.name)
