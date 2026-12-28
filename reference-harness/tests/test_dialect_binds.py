"""DB-free tests for per-dialect binds / referenceSql polymorphism.

Value-object cases carry Postgres AND MariaDB golden SQL whose bind holes diverge
(Postgres per-segment JSON keys vs a MariaDB single ``'$.a.b'`` path bind), so
``binds`` — like ``sql`` — may be a dialect-keyed map. These tests pin, without a
database:

* the compatibility-case schema accepts the map form for both ``binds`` and
  ``referenceSql`` (and rejects a non-array / unknown-dialect binds map);
* ``Case.golden_pairs`` resolves the right binds per dialect;
* a step authoring an entry per dialect runs each statement with its own entry's
  binds;
* ``Case.reference_sql_for`` picks the right oracle per dialect, and fails LOUDLY
  (never a silent ``None``) for a dialect a map does not carry;
* every statement pairs binds and references with its declared dialects, and
* the frozen ``m-value-object-*`` corpus authors its binds by whether the golden SQL
  DIVERGES per dialect: a per-dialect binds map exactly when the SQL diverges (the
  nested-extraction reads), and the flat shared-hole form when it is dialect-identical
  (every atomic-document write, the temporal projection reads whose bare-column SQL
  is the same on both dialects, and the enumerated Postgres-only element predicates
  whose single golden shares its holes trivially).
"""

from __future__ import annotations

import copy
import json
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from datetime import UTC, datetime
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator
from psycopg.types.json import Jsonb

from reference_harness._case_execution import CaseExecution
from reference_harness._declared_contributor import TEMPORAL_INFINITY
from reference_harness._sql_placeholders import array_bind_indices
from reference_harness.case import Case, Model, discover_cases, load_case, load_model
from reference_harness.case_assertions import CaseFailure, Grading
from reference_harness.case_runner import run_case
from reference_harness.providers.postgres import _statement_binds as postgres_statement_binds
from reference_harness.schemas import build_registry, load_schemas
from reference_harness.sql_lint import lint_tree
from reference_harness.statements import dialect_problems
from scripted_provider import (
    Affected,
    Call,
    DatabaseRefused,
    Executed,
    Queried,
    RefusingProvider,
    Rows,
    ScriptedProvider,
)

_REPO_ROOT = Path(__file__).resolve().parents[2]
_COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"
_CASE_SCHEMA_PATH = _REPO_ROOT / "core" / "schemas" / "compatibility-case.schema.json"
_REGISTRY = build_registry(load_schemas(_REPO_ROOT / "core"))


_PG_NESTED = "select t0.id from px.customer t0 where t0.address ->> 'city' = ?"
_MDB_NESTED = "select t0.id from px.customer t0 where json_value(t0.address, ?) = ?"


def _case_validator() -> Draft202012Validator:
    return Draft202012Validator(
        json.loads(_CASE_SCHEMA_PATH.read_text(encoding="utf-8")), registry=_REGISTRY
    )


def _make_case(statements: list[dict[str, Any]], reference_sql: Any = None) -> Case:
    then: dict[str, Any] = {"statements": statements, "rows": [], "databaseCalls": 1}
    if reference_sql is not None:
        then["referenceSql"] = reference_sql
    raw = {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "read",
        "when": {"objectQuery": {"target": "Customer", "predicate": {"true": {}}}},
        "then": then,
    }
    model = Model(
        path=Path("models/customer.yaml"),
        descriptor={"entity": {"name": "Customer", "table": "customer", "attributes": []}},
    )
    return Case(path=Path("m-value-object-999-x.yaml"), raw=raw, model=model)


# --- schema fidelity --------------------------------------------------------


def _read_case_doc() -> dict[str, Any]:
    return {
        "model": "models/customer.yaml",
        "tags": ["m-value-object"],
        "shape": "read",
        "when": {"objectQuery": {"target": "Customer", "predicate": {"true": {}}}},
        "then": {
            "statements": [
                {
                    "sql": {"postgres": _PG_NESTED, "mariadb": _MDB_NESTED},
                    "binds": {"postgres": ["Oslo"], "mariadb": ["$.city", "Oslo"]},
                }
            ],
            "referenceSql": {
                "postgres": "select id from px.customer where address ->> 'city' = 'Oslo'",
                "mariadb": (
                    "select id from px.customer where "
                    "nullif(json_unquote(json_extract(address, '$.city')), 'null') = 'Oslo'"
                ),
            },
            "rows": [{"id": 1}],
            "databaseCalls": 1,
        },
    }


def test_schema_accepts_dialect_keyed_binds_and_reference_sql() -> None:
    errors = list(_case_validator().iter_errors(_read_case_doc()))
    assert errors == [], [e.message for e in errors]


def test_schema_still_accepts_flat_binds() -> None:
    doc = _read_case_doc()
    doc["then"]["statements"][0]["binds"] = ["city", "Oslo"]
    doc["then"]["statements"][0]["sql"] = {"postgres": "select t0.id from px.customer t0"}
    doc["then"]["referenceSql"] = "select id from px.customer"
    assert next(_case_validator().iter_errors(doc), None) is None


def test_schema_rejects_binds_map_with_non_array_value() -> None:
    doc = _read_case_doc()
    doc["then"]["statements"][0]["binds"] = {"postgres": "city"}
    assert next(_case_validator().iter_errors(doc), None) is not None


def test_schema_rejects_binds_map_with_unknown_dialect() -> None:
    doc = _read_case_doc()
    doc["then"]["statements"][0]["binds"] = {"snowflake": ["city", "Oslo"]}
    assert next(_case_validator().iter_errors(doc), None) is not None


# --- Case accessors ---------------------------------------------------------


def test_golden_pairs_resolve_flat_and_keyed_binds_for_each_dialect() -> None:
    sql = {"postgres": "select 1", "mariadb": "select 2"}
    case = _make_case(
        [
            {"sql": sql, "binds": [1, 2]},
            {"sql": sql, "binds": {"postgres": ["Oslo"], "mariadb": ["$.city", "Oslo"]}},
            {"sql": sql},
        ]
    )
    assert case.golden_pairs("postgres") == [
        ("select 1", [1, 2]),
        ("select 1", ["Oslo"]),
        ("select 1", []),
    ]
    assert case.golden_pairs("mariadb") == [
        ("select 2", [1, 2]),
        ("select 2", ["$.city", "Oslo"]),
        ("select 2", []),
    ]


# --- a step authoring an entry per dialect ----------------------------------

_DIALECTS = ("postgres", "mariadb")

_ORDERS = [
    pytest.param(dialect, order, id=f"{dialect}-of-{'-then-'.join(order)}")
    for dialect in _DIALECTS
    for order in (_DIALECTS, _DIALECTS[::-1])
]


def _corpus_case(case_id: str) -> Case:
    path = next((_COMPATIBILITY_ROOT / "cases").glob(f"{case_id}-*"))
    return copy.deepcopy(load_case(_COMPATIBILITY_ROOT, path))


def _split_case(case_id: str, step: int, order: tuple[str, ...]) -> Case:
    case = _corpus_case(case_id)
    owner = case.scenario[step]
    owner["statements"] = [
        {
            "sql": {dialect: entry["sql"][dialect]},
            "binds": list(binds[dialect] if isinstance(binds, dict) else binds),
        }
        for entry in owner["statements"]
        for binds in [entry["binds"]]
        for dialect in order
    ]
    assert next(_case_validator().iter_errors(case.raw), None) is None
    return case


def _rebind(case: Case, step: int, dialect: str, binds: list[Any]) -> None:
    (entry,) = (each for each in case.scenario[step]["statements"] if dialect in each["sql"])
    entry["binds"] = binds


def _presented(calls: list[Call]) -> list[tuple[Any, ...]]:
    return [call.binds for call in calls if isinstance(call, (Queried, Executed)) and call.binds]


_NOETHER = {"id": 4, "owner": "Noether", "balance": "5.00", "version": 1}
_ACCOUNTS = (
    {"id": 1, "owner": "Ada", "balance": "100.00", "version": 1},
    {"id": 2, "owner": "Linus", "balance": "250.00", "version": 1},
    {"id": 3, "owner": "Grace", "balance": "10.00", "version": 1},
)


@pytest.mark.parametrize(("dialect", "order"), _ORDERS)
def test_a_paged_step_binds_each_dialects_own_entry(dialect: str, order: tuple[str, ...]) -> None:
    (other,) = set(_DIALECTS) - {dialect}
    case = _split_case("m-unit-work-100", 1, order)
    _rebind(case, 1, other, [2, 2])
    script = [Affected(), Rows((_NOETHER,)), Rows((*_ACCOUNTS, _NOETHER))]
    with ScriptedProvider(script, dialect) as provider:
        assert run_case(case, provider) is Grading.EXECUTED
    assert _presented(provider.chronology) == [(4, "Noether", Decimal("5.00"), 1), (2, 3)]

    _rebind(case, 1, other, [2, 3])
    _rebind(case, 1, dialect, [2, 2])
    with pytest.raises(CaseFailure, match="binds"):
        run_case(case, ScriptedProvider(script, dialect))


@pytest.mark.parametrize(("dialect", "order"), _ORDERS)
def test_a_streamed_step_binds_each_dialects_own_entries(
    dialect: str, order: tuple[str, ...]
) -> None:
    case = _split_case("m-concurrency-060", 0, order)
    captured = [{**row, "parallax_seek_0": row["id"]} for row in _ACCOUNTS]
    script = [Rows(tuple(captured)), Rows((captured[2],)), Rows(_ACCOUNTS)]
    with ScriptedProvider(script, dialect) as provider:
        assert run_case(case, provider) is Grading.EXECUTED
    continuing = {"postgres": (2, 2, 3, 3, 3), "mariadb": (2, 2, 3)}
    assert _presented(provider.chronology) == [(3,), continuing[dialect]]


_VESSELS = (
    {
        "id": 2,
        "name": "Cleo",
        "harbor_id": 11,
        "cargo_tons": 300,
        "seats": None,
        "family_variant": "Barge",
    },
    {
        "id": 5,
        "name": "Dot",
        "harbor_id": 11,
        "cargo_tons": None,
        "seats": 80,
        "family_variant": "Ferry",
    },
)


@pytest.mark.parametrize(("dialect", "order"), _ORDERS)
def test_an_eager_step_binds_and_grades_each_dialects_own_entry(
    dialect: str, order: tuple[str, ...]
) -> None:
    (other,) = set(_DIALECTS) - {dialect}
    case = _split_case("m-inheritance-184", 0, order)
    del case.then["tableState"]
    _rebind(case, 0, other, [10, 10])
    script = [Rows(_VESSELS), Affected(), Affected()]
    with ScriptedProvider(script, dialect) as provider:
        assert run_case(case, provider) is Grading.EXECUTED
    assert _presented(provider.chronology) == [(11, 11), ("Clara", 2), ("Dora", 5)]

    for entry in case.scenario[0]["statements"]:
        for named, sql in entry["sql"].items():
            entry["sql"][named] = sql.replace("'Ferry' family_variant", "'Barge' family_variant")
    with pytest.raises(CaseFailure, match="family_variant"):
        run_case(case, ScriptedProvider(script, dialect))


@pytest.mark.parametrize(("dialect", "order"), _ORDERS)
def test_an_empty_abstract_find_is_graded_on_each_dialects_own_entry(
    dialect: str, order: tuple[str, ...]
) -> None:
    case = _corpus_case("m-inheritance-130")
    del case.scenario[1:]
    case.then["databaseCalls"] = 1
    (find,) = case.scenario
    find["objectQuery"]["predicate"]["eq"]["value"] = 999
    (authored,) = find["statements"]
    sql = authored["sql"]["postgres"]
    find["statements"] = [{"sql": {named: sql}, "binds": [999]} for named in order]
    find["expectRows"] = []
    with ScriptedProvider([Rows()], dialect) as provider:
        assert run_case(case, provider) is Grading.EXECUTED

    for named, entry in zip(order, find["statements"], strict=True):
        entry["sql"][named] = sql.replace("t0.kind, ", "")
        with pytest.raises(CaseFailure, match=f"{named} golden .* tag column 'kind'"):
            run_case(case, ScriptedProvider([Rows()], dialect))
        entry["sql"][named] = sql


@pytest.mark.parametrize("order", [_DIALECTS, _DIALECTS[::-1]], ids="-then-".join)
def test_a_predicate_writes_flush_omits_its_own_statement_in_either_entry_order(
    order: tuple[str, ...],
) -> None:
    case = _corpus_case("m-predicate-write-011")
    case.scenario[1]["write"][0]["on"] = 0
    *flushed, own = case.scenario[2]["statements"]
    (sql,) = own["sql"].values()
    case.scenario[2]["statements"] = [
        *flushed,
        *({"sql": {dialect: sql}, "binds": own["binds"]} for dialect in order),
    ]
    with pytest.raises(DatabaseRefused):
        run_case(case, RefusingProvider("postgres"))


class _RecordingExecutor:
    dialect = "postgres"

    def __init__(self) -> None:
        self.executed: list[tuple[str, tuple[Any, ...]]] = []

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        return []

    def execute(self, sql: str, binds: Sequence[Any] = ()) -> int:
        self.executed.append((sql, tuple(binds)))
        return 1

    @contextmanager
    def open_session(self, isolation: str | None = None) -> Iterator[_RecordingExecutor]:
        yield self


def test_case_execution_converts_each_element_of_an_authored_array_bind() -> None:
    case = next(
        case
        for case in discover_cases(_COMPATIBILITY_ROOT)
        if case.path.name == "m-predicate-018-in.yaml"
    )
    statement = "select t0.id from px.orders t0 where not t0.price = any(cast(? as decimal[]))"

    provider = _RecordingExecutor()
    CaseExecution(case, provider).execute(statement, [["10.50", "99.99"]])

    assert provider.executed == [(statement, ([Decimal("10.50"), Decimal("99.99")],))]


def test_quoted_question_marks_do_not_shift_array_binds() -> None:
    sql = """select "thing?" from item where label = 'it''s any(?)' and x = ? and id = any(?)"""
    assert array_bind_indices(sql) == {1}


def test_setup_lint_counts_only_parameters(tmp_path: Path) -> None:
    cases = tmp_path / "cases"
    cases.mkdir()
    setup = {"sql": "update px.account set owner = 'it''s ?%' where id = ? /* ? */", "binds": [1]}
    path = cases / "setup.yaml"
    path.write_text(json.dumps({"given": {"apply": [setup]}}))
    assert lint_tree(tmp_path) == []
    setup["binds"] = []
    path.write_text(json.dumps({"given": {"apply": [setup]}}))
    (error,) = lint_tree(tmp_path)
    assert "1 ? placeholder(s) but 0 bind(s)" in error


def test_an_array_bind_is_found_bare_or_cast_to_an_array_type() -> None:
    statement = (
        "select t0.id from item t0 where t0.a = ? and t0.b = any(?) "
        "and t0.c = any(cast(? as bigint[])) and t0.d = any(cast(? as double precision[])) "
        "and t0.e in (?, ?)"
    )

    assert array_bind_indices(statement) == {1, 2, 3}


def test_every_column_array_an_insert_reads_apart_is_an_array_bind() -> None:
    statement = (
        "insert into item(a, b, c) select * from "
        "unnest(cast(? as bigint[]), ?, cast(? as double precision[]))"
    )

    assert array_bind_indices(statement) == {0, 1, 2}
    assert array_bind_indices("insert into item(a, b) values (?, ?), (?, ?)") == frozenset()


def test_a_column_array_is_an_array_bind_through_casts_and_parentheses() -> None:
    statement = (
        "insert into item(a, b, c) select * from unnest((cast(? as bigint[])), ?::text[], (?)) u"
    )

    assert array_bind_indices(statement) == {0, 1, 2}


def test_each_key_column_array_of_a_collapsed_key_membership_is_an_array_bind() -> None:
    composite = (
        "delete from px.ledger where (book_id, line_no) in "
        "(select * from unnest(cast(? as bigint[]), cast(? as int[]))) and kind = ?"
    )

    assert array_bind_indices(composite) == {0, 1}
    assert postgres_statement_binds(composite, [[1, 1], [10, 20], "card"]) == (
        [1, 1],
        [10, 20],
        "card",
    )
    assert array_bind_indices(
        "update px.wallet set balance = ? where id = any(cast(? as bigint[]))"
    ) == {1}


_POSITION_COLUMN_ARRAYS = (
    "insert into px.position(pos_id, acct_num, val, from_z, thru_z, in_z, out_z) select * from "
    "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as decimal[]), "
    "cast(? as timestamptz[]), cast(? as timestamptz[]), cast(? as timestamptz[]), "
    "cast(? as timestamptz[]))"
)


def test_case_execution_converts_each_element_of_each_column_array_by_its_column() -> None:
    model = load_model(_COMPATIBILITY_ROOT, "models/position.yaml")
    case = Case(Path("synthetic.yaml"), {"shape": "scenario", "then": {}}, model)
    binds = [
        [1, 2],
        ["A", None],
        ["100.00", "2.50"],
        ["2024-01-01T00:00:00.000000Z", "2024-03-01T00:00:00.000000Z"],
        ["infinity", "2024-09-01T00:00:00.000000Z"],
        ["2024-01-01T00:00:00.000000Z", "2024-01-01T00:00:00.000000Z"],
        ["infinity", "infinity"],
    ]

    provider = _RecordingExecutor()
    CaseExecution(case, provider).execute(_POSITION_COLUMN_ARRAYS, binds)

    january = datetime(2024, 1, 1, tzinfo=UTC)
    (_sql, sent), *_ = provider.executed
    assert sent == (
        [1, 2],
        ["A", None],
        [Decimal("100.00"), Decimal("2.50")],
        [january, datetime(2024, 3, 1, tzinfo=UTC)],
        [TEMPORAL_INFINITY, datetime(2024, 9, 1, tzinfo=UTC)],
        [january, january],
        [TEMPORAL_INFINITY, TEMPORAL_INFINITY],
    )


def test_postgres_adapts_each_column_array_element_as_it_would_bind_alone() -> None:
    statement = (
        "insert into t(id, doc, opened) select * from "
        "unnest(cast(? as bigint[]), cast(? as jsonb[]), cast(? as timestamptz[]))"
    )
    instant = datetime(2024, 1, 1, tzinfo=UTC)
    documents = [{"kind": "object", "empty": None}, ["nested", None], [], None]

    ids, sent_documents, opened = postgres_statement_binds(
        statement, [[1, 2, 3, 4], documents, [instant, TEMPORAL_INFINITY, None, instant]]
    )

    # A document element is one `jsonb` value whatever its own JSON shape, and a
    # `None` element is SQL NULL as a lone `None` bind is.
    assert ids == [1, 2, 3, 4]
    assert [type(element) for element in sent_documents] == [Jsonb, Jsonb, Jsonb, type(None)]
    assert [element.obj for element in sent_documents[:3]] == documents[:3]
    # One Python type per array: beside the open bound, every instant is text.
    assert opened == [instant.isoformat(), "infinity", None, instant.isoformat()]
    (_ids, _documents, finite) = postgres_statement_binds(statement, [[1], [{}], [instant]])
    assert finite == [instant]


def test_reference_sql_for_string_is_dialect_neutral() -> None:
    case = _make_case(
        [{"sql": {"postgres": "select 1"}}], reference_sql="select id from px.customer"
    )
    assert case.reference_sql_for("postgres") == "select id from px.customer"
    assert case.reference_sql_for("mariadb") == "select id from px.customer"


def test_reference_sql_for_map_resolves_per_dialect() -> None:
    case = _make_case(
        [{"sql": {"postgres": "select 1"}}],
        reference_sql={"postgres": "pg oracle", "mariadb": "maria oracle"},
    )
    assert case.reference_sql_for("postgres") == "pg oracle"
    assert case.reference_sql_for("mariadb") == "maria oracle"
    # A dialect the map does NOT carry is a LOUD failure, never a silent None: a
    # silently skipped oracle would let that dialect's golden SQL go unchecked.
    with pytest.raises(KeyError):
        case.reference_sql_for("snowflake")


def test_reference_sql_for_absent_is_none() -> None:
    # An entirely unauthored referenceSql (a trivial case, no oracle) still yields
    # None — the callers legitimately run no oracle for it.
    case = _make_case([{"sql": {"postgres": "select 1"}}])
    assert case.reference_sql_for("postgres") is None
    assert case.reference_sql_for("mariadb") is None


# --- keys-match invariant ---------------------------------------------------


@pytest.mark.parametrize("second", [{"postgres": "p"}, {"mariadb": "m", "postgres": "p"}])
def test_incomplete_top_level_sequences_fail_before_provider_selection(second) -> None:
    case = _make_case([{"sql": {"mariadb": "m"}}, {"sql": second}])
    with pytest.raises(CaseFailure, match=r"then\.statements\[1\].*postgres.*mariadb"):
        run_case(case, None)


@pytest.mark.parametrize("keys", [{"postgres"}, {"postgres", "mariadb"}])
def test_each_statement_owns_its_bind_and_reference_dialects(keys: set[str]) -> None:
    sql = dict.fromkeys(keys, "select 1")
    binds = {dialect: [] for dialect in keys}
    assert not list(dialect_problems(_make_case([{"sql": sql, "binds": binds}], sql).raw))
    other = {"postgres"} if len(keys) == 2 else {"postgres", "mariadb"}
    with pytest.raises(CaseFailure, match="binds map keys"):
        run_case(_make_case([{"sql": sql, "binds": dict.fromkeys(other, [])}]), None)
    with pytest.raises(CaseFailure, match="referenceSql map keys"):
        run_case(_make_case([{"sql": sql}], dict.fromkeys(other, "select 1")), None)


def test_extra_attempt_bind_dialect_fails_before_execution() -> None:
    case = copy.deepcopy(
        next(
            c
            for c in discover_cases(_COMPATIBILITY_ROOT)
            if c.is_conflict and c.path.name.startswith("m-concurrency-009")
        )
    )
    entry = case.attempts[0]["statements"][0]
    entry["binds"] = {"postgres": entry["binds"], "mariadb": []}
    with pytest.raises(CaseFailure, match=r"when.attempts\[0\].statements\[0\].*mariadb"):
        run_case(case, None)


@pytest.mark.parametrize("node", ["A", "B"])
def test_concurrency_statements_require_their_own_bind_keys(node: str) -> None:
    step = {"statements": [{"sql": {"postgres": "select 1"}, "binds": {"mariadb": []}}]}
    case = {"when": {"concurrency": {"rounds": [{node: step}]}}}
    (problem,) = dialect_problems(case)
    assert f"when.concurrency.rounds[0].{node}.statements[0]" in problem


# --- the frozen value-object corpus ----------------------------------------


def _value_object_cases() -> list[Case]:
    # The `rejected`-shape value-object cases (m-value-object negative validation)
    # assert a PRE-SQL refusal and carry NO golden SQL, so the per-dialect-binds
    # invariant (which is about golden extraction / write DML) does not apply to them.
    return [
        c
        for c in discover_cases(_COMPATIBILITY_ROOT)
        if c.path.name.startswith("m-value-object-") and c.shape != "rejected"
    ]


def _golden_entries(case: Case) -> list[dict[str, Any]]:
    """Every golden statement entry, whether TOP-LEVEL (read / write) or PER STEP.

    A scenario-shaped value-object case (the result-form witness) carries its golden
    SQL per scenario step, not at ``then.statements``, so the frozen-corpus invariant
    below reads both locations.
    """
    if case.is_scenario:
        entries: list[dict[str, Any]] = []
        for step in case.scenario:
            statements = step.get("statements")
            if isinstance(statements, list):
                entries.extend(e for e in statements if isinstance(e, dict))
        return entries
    return case.golden_entries()


def _golden_dialects(entries: list[dict[str, Any]]) -> set[str]:
    """The dialects EVERY collected golden entry declares (their intersection)."""
    dialect_sets = [set(e["sql"]) for e in entries if isinstance(e.get("sql"), dict)]
    return set.intersection(*dialect_sets) if dialect_sets else set()


# The value-object cases whose golden is Postgres ONLY, because their element
# predicate is outside MariaDB's containment scope (m-dialect, "Scope of the
# containment golden"): `json_contains` expresses equality against a fixed candidate,
# so a range, a negated membership, or a string predicate — flat through a `many`
# segment or inside a scoped `where` — has no MariaDB golden until a set-returning
# unnest can be normalized. Enumerated rather than inferred, so a case that loses its
# MariaDB golden by accident still fails; the assertion below is exact in BOTH
# directions. A nested string predicate that does NOT cross a `many` member stays
# dual-dialect, which is why -054 and -055 are absent from this set.
_POSTGRES_ONLY_ELEMENT_PREDICATE_CASES = frozenset(
    {
        "m-value-object-050-nested-any-element-between",
        "m-value-object-051-nested-any-element-not-in",
        "m-value-object-052-nested-exists-scoped-between",
        "m-value-object-053-nested-exists-scoped-not-in",
        "m-value-object-056-nested-any-element-like",
        "m-value-object-057-nested-any-element-not-like",
        "m-value-object-058-nested-any-element-starts-with",
        "m-value-object-059-nested-any-element-ends-with",
        "m-value-object-060-nested-any-element-contains",
        "m-value-object-061-nested-exists-scoped-like",
        "m-value-object-062-nested-exists-scoped-not-like",
        "m-value-object-063-nested-exists-scoped-starts-with",
        "m-value-object-064-nested-exists-scoped-ends-with",
        "m-value-object-065-nested-exists-scoped-contains",
        # A `where` constraining ONE element-relative path twice with DIFFERENT values
        # is outside the scope for a different reason from the fourteen above: the
        # operator IS the equality containment expresses, but a candidate object holds
        # one value per key, so one of the two constraints would have to be dropped
        # silently (m-dialect "Scope of the containment golden", fourth entry).
        "m-value-object-068-nested-exists-scoped-repeated-path",
    }
)


def test_value_object_cases_carry_both_dialects_and_per_dialect_binds() -> None:
    cases = _value_object_cases()
    assert cases, "no m-value-object cases discovered"
    assert _POSTGRES_ONLY_ELEMENT_PREDICATE_CASES <= {c.path.stem for c in cases}, (
        "every enumerated containment-limitation case must still exist in the corpus"
    )
    for case in cases:
        entries = _golden_entries(case)
        expected = (
            {"postgres"}
            if case.path.stem in _POSTGRES_ONLY_ELEMENT_PREDICATE_CASES
            else {"postgres", "mariadb"}
        )
        assert _golden_dialects(entries) == expected, (
            f"{case.path.name}: expected {sorted(expected)} golden, "
            f"got {sorted(_golden_dialects(entries))}"
        )
        assert not list(dialect_problems(case.raw))
        for index, entry in enumerate(entries):
            binds = entry.get("binds")
            sql = entry.get("sql")
            if isinstance(binds, dict):
                assert set(binds) == (set(sql) if isinstance(sql, dict) else set()), (
                    f"{case.path.name}: statement {index} binds map keys must match its "
                    f"sql map keys"
                )
            if binds is None:
                continue
            # The bind HOLES diverge per dialect EXACTLY when the golden SQL text does,
            # so that — not the read/write axis — is what decides flat vs. map binds:
            #
            #  * DIVERGENT golden SQL → a per-dialect binds map. A value-object nested
            #    EXTRACTION read diverges (Postgres literal segments `col ->> 'a'` vs.
            #    a MariaDB single bound `'$.a.b'` path `json_value(col, ?)`), so its
            #    holes — and its binds — are keyed.
            #  * DIALECT-IDENTICAL golden SQL → a flat, shared binds array. A value-object
            #    WRITE binds the whole document as ONE shared hole at its Document-tier slot
            #    (only the provider ADAPTATION differs — Postgres `Jsonb` / MariaDB
            #    `json.dumps`), and a TEMPORAL projection read (`m-value-object-028..031`)
            #    projects the bare document column and filters on the owner's as-of axis
            #    with the SAME SQL on both dialects — so both carry the authored flat
            #    (shared-hole) form (resolved Q12: flat wherever the hole is shared).
            texts = set(sql.values()) if isinstance(sql, dict) else {sql}
            if len(texts) == 1:
                assert isinstance(binds, list), (
                    f"{case.path.name}: statement {index} has dialect-identical golden SQL, "
                    f"so its bind hole is shared and binds MUST be a flat array, not a "
                    f"per-dialect map"
                )
            else:
                assert isinstance(binds, dict), (
                    f"{case.path.name}: statement {index} has per-dialect golden SQL whose "
                    f"bind holes diverge, so binds MUST be a per-dialect map"
                )
