"""Provider-contract + adapter-smoke suite (m-db-port / m-db-error, real Postgres).

Exercises the reusable provider obligations over the container — reset, applyDdl,
loadFixtures, query, exec, execRolledBack, peer, lockWaits — plus a minimal psycopg adapter
smoke (construction, scalar read, a bytes value written through the dialect bind seam
reading back as its octets, affected-row semantics, and a transaction callback that
commits its value). The
`m-db-error` translation-boundary proof completes the smoke: two crossed-update
px.`peer` connections provoke a genuine `40P01`, and the port boundary re-raises it as
a neutral ``DatabaseError`` -- narrowed to the FULL-shape assertions
(`is_transient`, `violates_unique_index`,
the preserved driver message) the corpus's own case-driven grading of this SAME
choreography (`m-db-error-004`, `parallax.conformance.concurrency_runner`) does not
check; the exact `errorClass`/`nativeCode` pin lives there now. Docker-gated; a
skip is reported, never silent.
"""

from __future__ import annotations

import decimal
import json
import threading
import time
from contextlib import closing, suppress
from dataclasses import dataclass
from typing import Any, cast

import pytest
from psycopg.pq import TransactionStatus

from parallax.conformance import concurrency_runner, engine, models, provision
from parallax.conformance._postgres_control import PostgresControl
from parallax.conformance.case_format import default_cases_dir, load_case
from parallax.conformance.models import default_models_dir
from parallax.core.internal.base import DocumentValue, StructuredDocument, retain_document_value
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import (
    ISOLATION_LEVELS,
    AccessMode,
    BeginFailed,
    CallbackRaised,
    CommitFailed,
    Committed,
    OrderedWriteResultComplete,
    PipelineStatement,
    RollbackFailed,
    RolledBack,
    isolation_level,
)
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.wire import loads
from parallax.core.internal.wire._json import authored_token
from parallax.evolution.internal.model_evolution import ABSENT, evolve_resolved
from parallax.evolution.internal.schema_delta import schema_delta
from parallax.postgres import PoolOptions, isolation_spelling
from tests._support.bindings import TEST_BINDING, TEST_SCHEMA, bound_model


def _grade_case() -> Any:
    return load_case(default_cases_dir() / "m-descriptor-001-quoted-reserved-identifier.yaml")


@dataclass(frozen=True, slots=True)
class _Statement:
    sql: str
    binds: tuple[object, ...]


def test_reset_apply_ddl_load_fixtures_and_query(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)
    rows = profile_run.port.execute('select t0.id, t0."order", t0.label from px.grade t0', [])
    assert len(rows) == 3
    assert {row[2] for row in rows} == {"low", "mid", "high"}


def test_exec_affected_rows_matched_and_unmatched(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)
    matched = profile_run.port.execute_write(
        "update px.grade set label = ? where id = ?", ["top", 3]
    )
    assert matched == 1
    unmatched = profile_run.port.execute_write(
        "update px.grade set label = ? where id = ?", ["x", 99]
    )
    assert unmatched == 0


def test_an_update_leaving_its_row_unchanged_is_counted_as_its_dialect_declares(
    profile_run: Any,
) -> None:
    # The count an unchanged milestone's guard relies on (`m-dialect`
    # "Unchanged-row count"): a row the update matched and left as it was counts.
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)
    assert profile_run.port.dialect.counts_unchanged_rows
    unchanged = profile_run.port.execute_write(
        "update px.grade set label = label where id = ?", [3]
    )
    assert unchanged == 1
    assert profile_run.port.execute_write("update px.grade set id = id where id = ?", [99]) == 0


def test_row_producing_dml_answers_its_rows_beside_a_count_only_write(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)

    def body(port: Any) -> tuple[object, int]:
        allocated = port.execute(
            'insert into px.grade(id, "order", label) '
            "select coalesce(max(t0.id), ?) + ?, ?, ? from px.grade t0 returning id",
            [0, 1, 40, "new"],
        )
        renamed = port.execute_write(
            "update px.grade set label = ? where id = ?", ["renamed", allocated[0][0]]
        )
        return allocated, renamed

    assert profile_run.port.transaction(body) == Committed(([(4,)], 1))
    assert profile_run.port.execute("select t0.label from px.grade t0 where t0.id = ?", [4]) == [
        ("renamed",)
    ]


def test_a_failing_row_producing_statement_leaves_the_connection_usable(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)
    with pytest.raises(DatabaseError) as raised:
        profile_run.port.execute(
            'insert into px.grade(id, "order", label) values (?, ?, ?) returning id',
            [1, 1, "duplicate"],
        )
    assert raised.value.violates_unique_index
    assert profile_run.port.execute("select count(*) from px.grade", []) == [(3,)]


def test_scalar_read_returns_managed_values(profile_run: Any) -> None:
    (row,) = profile_run.port.execute("select 1 as one, 'x'::text as who", [])
    assert row == (1, "x")


def test_a_bytes_value_written_through_the_bind_seam_reads_back_as_its_octets(
    profile_run: Any,
) -> None:
    case = load_case(default_cases_dir() / "m-core-011-bytes-cell-spelling-hex-letters.yaml")
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)
    written = b"\x00\xff\x0a"
    assert (
        profile_run.port.execute_write(
            "update px.bytes_cell set payload = ? where id = ?", [written, 1]
        )
        == 1
    )
    sql = "select t0.payload from px.bytes_cell t0 where t0.id = ?"
    executed = profile_run.port.execute(sql, [1])
    (pipelined,) = profile_run.port.execute_pipeline([PipelineStatement(sql, (1,))])
    for rows in (executed, pipelined):
        assert rows == [(written,)]
        assert type(rows[0][0]) is bytes


def test_live_structured_document_reads_sql_null_and_json_null_alike(profile_run: Any) -> None:
    sql = (
        "select null::jsonb as document union all select 'null'::jsonb "
        "union all select '{\"a\": 1}'::jsonb"
    )
    assert profile_run.port.execute(sql, [], document_reads=(0,)) == [
        (None,),
        (None,),
        (StructuredDocument({"a": 1}),),
    ]


def test_live_document_rows_match_between_execute_and_pipeline(profile_run: Any) -> None:
    sql = (
        "select 7 as id, '{\"a\": 1}'::jsonb as left_document, "
        "'kept' as label, 'null'::jsonb as right_document"
    )
    expected = [(7, StructuredDocument({"a": 1}), "kept", None)]
    for document_reads in ((1, 3), (3, 1)):
        assert profile_run.port.execute(sql, [], document_reads) == expected
        assert profile_run.port.execute_pipeline(
            (
                PipelineStatement(sql, (), document_reads),
                PipelineStatement("select null::jsonb, 'null'::jsonb"),
            )
        ) == [expected, [(None, None)]]


def test_live_malformed_document_ordinals_are_refused_without_losing_the_session(
    profile_run: Any,
) -> None:
    malformed = PipelineStatement("select true, 'null'::jsonb", (), (2,))
    with pytest.raises(ValueError, match="zero-based and within the projection"):
        profile_run.port.execute_pipeline((malformed, PipelineStatement("select 1")))
    with pytest.raises(ValueError, match="zero-based and within the projection"):
        profile_run.port.execute(malformed.sql, [], malformed.document_reads)
    assert profile_run.port.execute_pipeline((PipelineStatement("select 1"),)) == [[(1,)]]


def test_pipeline_preserves_statement_results_and_one_array_bind(profile_run: Any) -> None:
    statements = (
        PipelineStatement("select unnest(?::bigint[])", ([1, 2],)),
        PipelineStatement("select ?::text", ("second",)),
    )
    assert profile_run.port.execute_pipeline(statements) == [
        [(1,), (2,)],
        [("second",)],
    ]

    # Both loader slots, reached through a native cursor of the harness's own
    # session rather than through any pooled application connection: psycopg
    # keeps separate text and binary loaders for one OID, and only a cursor
    # asking for each format proves both were installed.
    session = profile_run.control()
    try:
        for binary in (False, True):
            with cast("PostgresControl", session).native.cursor(binary=binary) as cursor:
                cursor.execute(b"select 'null'::jsonb, '{\"x\": 0.1}'::jsonb")
                row = cast("tuple[object, dict[str, float]]", cursor.fetchone())
                assert row == (None, {"x": 0.1})
                assert authored_token(row[1]["x"]) == "0.1"
    finally:
        session.close()


def test_all_adapter_submission_paths_accept_canonical_sql_with_literal_placeholders(
    profile_run: Any,
) -> None:
    runtime = profile_run.configured(pool=PoolOptions(min_size=1, max_size=1)).open()
    try:
        with runtime.login_source().new_context("writer_only") as connection:
            connection.execute_write('create temp table "t%s" ("rate%s" integer, "rate%" text)', [])
            connection.execute_write(
                'insert into "t%s" ("rate%s", "rate%") values (?, ?)', [1, "first"]
            )
            read = 'select "rate%", \'? %s %\', 7 % 3 from "t%s" where "rate%s" = ?'
            assert connection.execute(read, [1]) == [("first", "? %s %", 1)]
            assert connection.execute_pipeline((PipelineStatement(read, (1,)),)) == [
                [("first", "? %s %", 1)]
            ]
            assert (
                connection.execute_write(
                    'update "t%s" set "rate%" = ? where "rate%s" = ? and \'? %s %\' = \'? %s %\'',
                    ["second", 1],
                )
                == 1
            )
            ordered = connection.ordered_write_transport
            assert ordered is not None
            assert ordered(
                (_Statement('update "t%s" set "rate%" = ? where "rate%s" = ?', ("third", 1)),)
            ) == OrderedWriteResultComplete((1,))
            assert connection.execute(read, [1]) == [("third", "? %s %", 1)]
    finally:
        runtime.close()


def test_designated_reads_answer_exactly_what_undesignated_ones_do(profile_run: Any) -> None:
    sql = "select unnest(?::bigint[]), '{\"a\": 1}'::jsonb"
    statements = (
        PipelineStatement(sql, ([1, 2],), (1,)),
        PipelineStatement("select ?::text", ("second",)),
    )
    expected_rows = [(1, StructuredDocument({"a": 1})), (2, StructuredDocument({"a": 1}))]

    assert profile_run.port.execute(sql, [[1, 2]], (1,), read_only=True) == expected_rows
    assert profile_run.port.execute(sql, [[1, 2]], (1,)) == expected_rows
    assert profile_run.port.execute_pipeline(statements, read_only=True) == [
        expected_rows,
        [("second",)],
    ]
    assert profile_run.port.execute_pipeline(statements) == [expected_rows, [("second",)]]


def test_a_document_bind_stores_every_number_with_its_exact_meaning(profile_run: Any) -> None:
    # Read the way a stored predecessor is, then bound back: PostgreSQL stores
    # each number with the meaning it was read with, not a binary64 projection.
    stored = retain_document_value(
        loads(
            '{"reading": 0.10000000000000001, "wide": 1e999, "tiny": -1e-400, "ratio": 0.1,'
            ' "count": 1, "whole": 1.0, "flag": true, "items": [0.10000000000000001, 2]}'
        )
    )
    ((text,),) = profile_run.port.execute(
        "select (?::jsonb)::text", [StructuredDocument(cast("DocumentValue", stored))]
    )
    meaning = json.loads(cast("str", text), parse_float=decimal.Decimal, parse_int=decimal.Decimal)

    assert meaning == {
        "reading": decimal.Decimal("0.10000000000000001"),
        "wide": decimal.Decimal("1e999"),
        "tiny": decimal.Decimal("-1e-400"),
        "ratio": decimal.Decimal("0.1"),
        "count": decimal.Decimal(1),
        "whole": decimal.Decimal(1),
        "flag": True,
        "items": [decimal.Decimal("0.10000000000000001"), decimal.Decimal(2)],
    }
    assert type(meaning["flag"]) is bool


def test_transaction_commits_and_reports_the_body_value(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)

    def body(port: Any) -> str:
        port.execute_write("update px.grade set label = ? where id = ?", ["committed", 1])
        return "done"

    assert profile_run.port.transaction(body) == Committed("done")
    (row,) = profile_run.port.execute("select t0.label from px.grade t0 where t0.id = ?", [1])
    assert row[0] == "committed"


def test_every_portable_level_opens_the_boundary_at_its_spelling(profile_run: Any) -> None:
    # The mapping proved on the shipped adapter path rather than on a fake
    # connection: for each portable level, the level the database reports for the
    # transaction the callback is running in is this engine's own name for the
    # one that was asked for. A rename is the whole of Postgres' mapping, so a
    # mapping that dropped a level, or crossed two of them, is what this catches;
    # what a level then FORBIDS is graded by the corpus, not here.
    observed: list[str] = []

    def body(port: Any) -> None:
        (row,) = port.execute("show transaction_isolation", [])
        observed.append(str(row[0]))

    for level in sorted(ISOLATION_LEVELS):
        assert profile_run.port.transaction(body, isolation=isolation_level(level)) == Committed(
            None
        )
    # An omitted level asks for nothing, so the boundary after three explicit
    # ones reports the connection's own default rather than the last request:
    # the characteristic is the boundary's and outlives none of them.
    assert profile_run.port.transaction(body) == Committed(None)
    assert observed == [
        *(isolation_spelling(isolation_level(level)) for level in sorted(ISOLATION_LEVELS)),
        "read committed",
    ]


_DRIVER_SPELLING = {"read_only": b"READ ONLY", "read_write": b"READ WRITE"}


@pytest.mark.parametrize("mode", ["read_only", "read_write"])
def test_every_access_mode_opens_the_boundary_at_every_level(
    profile_run: Any, mode: AccessMode
) -> None:
    # The access mode crosses the port independently of the level: under each
    # requested level the transaction the callback runs in reports the mode it
    # was asked for and the level it was asked for, and a boundary asking for
    # neither reports the connection's own defaults afterwards. Both travel in
    # the one opening command the driver composes, which is observed here as
    # the driver generates it; and each boundary leaves the driver's own
    # characteristics cleared behind it.
    observed: list[tuple[str, str]] = []
    generated: list[bytes] = []
    left: list[tuple[object, object]] = []

    def body(port: Any) -> None:
        (read_only,) = port.execute("show transaction_read_only", [])
        (level,) = port.execute("show transaction_isolation", [])
        observed.append((str(read_only[0]), str(level[0])))

    with closing(profile_run.control()) as control, pytest.MonkeyPatch.context() as patch:
        native = cast("PostgresControl", control).native
        compose = native._get_tx_start_command  # pyright: ignore[reportPrivateUsage] - the driver's opening-command seam is this proof's observable

        def recorded() -> bytes:
            command = compose()
            generated.append(command)
            return command

        patch.setattr(native, "_get_tx_start_command", recorded)
        requests: list[dict[str, Any]] = [
            {"isolation": isolation_level(level), "access_mode": mode}
            for level in sorted(ISOLATION_LEVELS)
        ]
        for request in (*requests, {}):
            assert control.transaction(body, **request) == Committed(None)
            left.append((native.isolation_level, native.read_only))
    expected = "on" if mode == "read_only" else "off"
    assert observed == [
        *(
            (expected, isolation_spelling(isolation_level(level)))
            for level in sorted(ISOLATION_LEVELS)
        ),
        ("off", "read committed"),
    ]
    assert generated == [
        *(
            b"BEGIN ISOLATION LEVEL "
            + isolation_spelling(isolation_level(level)).upper().encode()
            + b" "
            + _DRIVER_SPELLING[mode]
            for level in sorted(ISOLATION_LEVELS)
        ),
        b"BEGIN",
    ]
    assert left == [(None, None)] * (len(ISOLATION_LEVELS) + 1)


def test_a_level_and_a_mode_open_every_boundary_under_immediate_preparation(
    profile_run: Any,
) -> None:
    # A driver configured to prepare every statement on its first run still
    # opens each boundary at the requested level and mode, boundary after
    # boundary over the one retained connection.
    runtime = profile_run.configured(
        pool=PoolOptions(min_size=1, max_size=1), prepare_threshold=0
    ).open()
    observed: list[str] = []

    def body(port: Any) -> None:
        (row,) = port.execute("show transaction_read_only", [])
        observed.append(str(row[0]))

    try:
        for _ in range(3):
            with runtime.login_source().new_context("writer_only") as connection:
                outcome = connection.transaction(
                    body, isolation="repeatable_read", access_mode="read_only"
                )
            assert outcome == Committed(None)
    finally:
        runtime.close()
    assert observed == ["on", "on", "on"]


@pytest.mark.parametrize(
    ("requested", "composed", "rejected"),
    [
        (
            {"isolation": "serializable"},
            b"BEGIN ISOLATION LEVEL SERIALIZABLE",
            b"BEGIN ISOLATION LEVEL SNAPSHOT",
        ),
        ({"access_mode": "read_only"}, b"BEGIN READ ONLY", b"BEGIN READ_ONLY"),
    ],
    ids=["isolation", "access-mode"],
)
def test_a_refused_begin_runs_no_callback_and_leaves_the_session_idle(
    profile_run: Any, requested: dict[str, str], composed: bytes, rejected: bytes
) -> None:
    # PostgreSQL accepts every request the vocabulary can make, so the refusal
    # is injected at the driver's own command seam, after the command it would
    # have sent is recorded: the server refuses what it is sent, no callback
    # runs, and the session the refusal leaves behind is idle rather than in an
    # aborted transaction. The driver's own bookkeeping for that session is
    # left as the refusal left it, so the session is closed here rather than
    # used again.
    control = profile_run.control()
    native = cast("PostgresControl", control).native
    compose = native._get_tx_start_command  # pyright: ignore[reportPrivateUsage] - the driver's opening-command seam is this proof's fault injection
    generated: list[bytes] = []
    ran: list[str] = []

    def refused() -> bytes:
        generated.append(compose())
        return rejected

    def never_runs(_port: Any) -> None:
        ran.append("body")

    try:
        with pytest.MonkeyPatch.context() as patch:
            patch.setattr(native, "_get_tx_start_command", refused)
            outcome = control.transaction(never_runs, **cast("dict[str, Any]", requested))
        status = native.pgconn.transaction_status
    finally:
        control.close()
    assert isinstance(outcome, BeginFailed)
    assert isinstance(outcome.error, DatabaseError)
    assert outcome.error.native_code == "42601"
    assert ran == []
    assert generated == [composed]
    assert status == TransactionStatus.IDLE


def test_a_read_only_boundary_refuses_a_write_natively(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)

    def body(port: Any) -> None:
        port.execute_write("update px.grade set label = ? where id = ?", ["refused", 1])

    outcome = profile_run.port.transaction(body, access_mode="read_only")
    assert isinstance(outcome, RolledBack)
    error = outcome.trigger.error
    assert isinstance(error, DatabaseError)
    assert error.native_code == "25006"


def test_exec_rolled_back_leaves_no_effect(profile_run: Any) -> None:
    case = _grade_case()
    meta = engine.load_case_metamodel(case)
    profile_run.reset(meta, provision.load_fixtures(str(case.document["model"])), TEST_BINDING)

    class _Rollback(Exception):
        pass

    def body(port: Any) -> None:
        port.execute_write("update px.grade set label = ? where id = ?", ["ghost", 2])
        raise _Rollback

    outcome = profile_run.port.transaction(body)
    assert isinstance(outcome, RolledBack)
    trigger = outcome.trigger
    assert isinstance(trigger, CallbackRaised)
    assert isinstance(trigger.error, _Rollback)
    (row,) = profile_run.port.execute("select t0.label from px.grade t0 where t0.id = ?", [2])
    assert row[0] == "mid"


# --------------------------------------------------------------------------- #
# The two obligations only a real catalog and a real violation can discharge    #
# (`database-provider-test-contract.md` §2): a derived Physical Index Name at   #
# exactly this engine's identifier limit, kept byte for byte; and a duplicate   #
# whose neutral error names the index it violated by that same name.            #
# --------------------------------------------------------------------------- #
def _provision(profile_run: Any, model_file: str) -> Any:
    """Provision ``model_file``'s schema through the shipped generator, returning
    the Unilateral Evolution the statements came from."""
    model = models.load_model(default_models_dir() / model_file)
    for statement in provision.reset_statements(frozenset({TEST_SCHEMA})):
        profile_run.port.execute_write(statement, [])
    for statement in provision.schema_statements(bound_model(model)):
        profile_run.port.execute_write(statement, [])
    return evolve_resolved(ABSENT, bound_model(model))


def test_a_name_at_the_identifier_limit_is_stored_exactly_as_generated(
    profile_run: Any,
) -> None:
    """The one proof a pure test cannot make: a name the generator shortened to
    fit is what the server actually holds.

    The readable half of this model's name runs far past the budget, so the
    generator cut it to exactly 63 bytes — Postgres' own limit. A server that
    truncated further, or normalized the name at all, would report something else
    from its catalog, and the fingerprint the name is unique by would be the half
    that lost characters.
    """
    delta = schema_delta(_provision(profile_run, "evolution-long-names-v1.yaml"))
    (created,) = delta.created_indices
    assert len(created.physical_index_name.value.encode()) == POSTGRES.max_identifier_bytes

    (row,) = profile_run.port.execute(
        "select t0.indexname from pg_indexes t0 where t0.tablename = ? and t0.indexname = ?",
        [created.physical_table.name, created.physical_index_name.value],
    )
    assert row[0] == created.physical_index_name.value
    # The fingerprint is the half truncation never touches, so it survives whole.
    assert cast("str", row[0]).endswith(created.physical_index_name.value[-32:])


def test_a_duplicate_names_the_index_it_violated_by_its_created_name(
    profile_run: Any,
) -> None:
    """A unique violation reaches the caller carrying the Physical Index Name the
    rollout that created the index already recorded.

    This is the whole correlation contract: the host holds `createdIndices` from
    its own Schema Delta, catches a neutral ``DatabaseError``, and matches the two
    without parsing a driver message or knowing a dialect.
    """
    delta = schema_delta(_provision(profile_run, "error-cases.yaml"))
    (created,) = [entry for entry in delta.created_indices if entry.unique]

    profile_run.port.execute_write("insert into px.tag (id, name) values (?, ?)", [1, "first"])
    with pytest.raises(DatabaseError) as raised:
        profile_run.port.execute_write("insert into px.tag (id, name) values (?, ?)", [2, "first"])

    assert raised.value.violates_unique_index
    assert raised.value.violated_index == created.physical_index_name


# --------------------------------------------------------------------------- #
# The boundary outcomes the adapter smoke contract names                       #
# (`database-provider-test-contract.md` §2): a committed value above, a        #
# callback-triggered rollback above, and the three below — a boundary that     #
# never began, a commit-triggered rollback, and each of the two rollbacks that #
# could not complete. Only a real database produces them: a commit failure     #
# needs a constraint that fires at COMMIT, and a rollback failure needs a      #
# session that is gone by the time the undo is sent.                           #
# --------------------------------------------------------------------------- #
def _terminate(executioner: Any, victim: Any) -> None:
    """End ``victim``'s own database session from a second one.

    The only way to make a genuine ROLLBACK fail: the session it would run in no
    longer exists, so the undo cannot be sent and what the transaction left
    behind is unknown. The control lane owns the statements that do it, so this
    proof states the choreography and not the SQL.
    """
    executioner.terminate_session(victim)


@pytest.mark.adapter_smoke
def test_transaction_reports_a_boundary_that_never_began(profile_run: Any) -> None:
    # A closed connection is the reachable begin failure. What makes it distinct
    # from every other unhappy outcome is that the callback never runs, so there
    # is nothing to undo and nothing to re-execute.
    port = profile_run.control()
    port.close()
    ran: list[str] = []

    def never_runs(_conn: Any) -> None:
        ran.append("body")

    outcome = port.transaction(never_runs)
    assert isinstance(outcome, BeginFailed)
    assert isinstance(outcome.error, DatabaseError)
    assert ran == []


@pytest.mark.adapter_smoke
def test_transaction_reports_a_commit_failure_as_rolled_back(profile_run: Any) -> None:
    # A DEFERRABLE INITIALLY DEFERRED unique constraint is checked at COMMIT, so
    # the duplicate the body inserts succeeds as a statement and the durability
    # call is what fails — the one failure no `execute_write` can report.
    with closing(profile_run.control()) as port:
        for statement in provision.reset_statements(frozenset({TEST_SCHEMA})):
            port.execute_write(statement, [])
        port.execute_write(
            "create table px.deferred_tag (id integer primary key, tag integer, "
            "constraint deferred_tag_unique unique (tag) deferrable initially deferred)",
            [],
        )
        port.execute_write("insert into px.deferred_tag (id, tag) values (1, 1)", [])

        def duplicate(conn: Any) -> int:
            return conn.execute_write("insert into px.deferred_tag (id, tag) values (2, 1)", [])

        outcome = port.transaction(duplicate)
        assert isinstance(outcome, RolledBack)
        trigger = outcome.trigger
        assert isinstance(trigger, CommitFailed)
        assert isinstance(trigger.error, DatabaseError)
        assert trigger.error.violates_unique_index
        # The rollback completed, so the connection is usable and nothing landed.
        assert port.execute("select count(*) as n from px.deferred_tag", []) == [(1,)]


@pytest.mark.adapter_smoke
def test_transaction_reports_a_rollback_that_could_not_undo_the_callbacks_failure(
    profile_run: Any,
) -> None:
    class _Rollback(Exception):
        pass

    with closing(profile_run.control()) as port, closing(profile_run.control()) as executioner:

        def body(conn: Any) -> None:
            _terminate(executioner, conn)
            raise _Rollback

        outcome = port.transaction(body)
    assert isinstance(outcome, RollbackFailed)
    trigger = outcome.trigger
    assert isinstance(trigger, CallbackRaised)
    # Both live errors survive: the callback's failure ended the transaction, and
    # the rollback failure is why undoing it did not happen.
    assert isinstance(trigger.error, _Rollback)
    assert isinstance(outcome.rollback_error, DatabaseError)


@pytest.mark.adapter_smoke
def test_transaction_reports_a_rollback_that_could_not_undo_a_failed_commit(
    profile_run: Any,
) -> None:
    with closing(profile_run.control()) as port, closing(profile_run.control()) as executioner:

        def body(conn: Any) -> str:
            _terminate(executioner, conn)
            return "unreachable"

        outcome = port.transaction(body)
    assert isinstance(outcome, RollbackFailed)
    trigger = outcome.trigger
    # The commit is what ended the transaction, so it stays the trigger rather
    # than being replaced by the rollback failure that followed it.
    assert isinstance(trigger, CommitFailed)
    assert isinstance(trigger.error, DatabaseError)
    assert isinstance(outcome.rollback_error, DatabaseError)


@pytest.mark.adapter_smoke
def test_deadlock_is_reraised_as_a_retriable_database_error(profile_run: Any) -> None:
    """A genuine two-connection `40P01` surfaces above the port as a neutral
    ``DatabaseError`` — the adapter's own translation-boundary contract.

    Round 1 acquires the crossed row locks (A holds row 1, B holds row 2); Round 2
    crosses them (A waits for row 2, B waits for row 1), forming a cycle Postgres
    breaks by victimizing one transaction, whose UPDATE raises `40P01`. Each worker
    rolls back in its ``finally`` so the victim releases its locks and the survivor
    completes, so exactly one victim is observed. The victim choice is
    non-deterministic; the classification is not.

    NARROWED: the trigger
    choreography here is structurally identical to `m-db-error-004`'s own
    corpus case, which grades case-driven, byte-exact against the golden
    `errorClass`/`nativeCode` through `parallax.conformance.concurrency_runner`
    (`tests/compatibility/test_run_sweep.py::test_concurrency_rounds`) — so the
    `category`/`native_code` exact-value pins retire from here (redundant with
    that grading) and only the assertions the corpus's own `then` block never
    declares survive: the adapter populates the FULL `DatabaseError` shape
    (`is_transient`, `violates_unique_index`, the preserved driver `message`),
    a provider-contract obligation the case format has no vocabulary for.
    """
    port = profile_run.port
    for statement in provision.reset_statements(frozenset({TEST_SCHEMA})):
        port.execute_write(statement, [])
    port.execute_write("create table px.gauge (id integer primary key, v integer)", [])
    port.execute_write("insert into px.gauge (id, v) values (1, 0), (2, 0)", [])

    a = profile_run.control(autocommit=False)
    b = profile_run.control(autocommit=False)
    victims: list[DatabaseError] = []
    record = threading.Lock()

    def cross(peer: Any, value: int, row_id: int) -> None:
        try:
            peer.execute_write("update px.gauge set v = ? where id = ?", [value, row_id])
        except DatabaseError as exc:
            with record:
                victims.append(exc)
        finally:
            # Roll back regardless: a victim releases its locks so the survivor can
            # finish; the survivor discards its speculative update.
            with suppress(Exception):
                peer.rollback()

    try:
        # Round 1: A locks row 1, B locks row 2 (no contention yet).
        a.execute_write("update px.gauge set v = ? where id = ?", [10, 1])
        b.execute_write("update px.gauge set v = ? where id = ?", [20, 2])

        # Round 2: each wants the row the other holds -> a guaranteed cycle.
        worker_a = threading.Thread(target=cross, args=(a, 11, 2))
        worker_b = threading.Thread(target=cross, args=(b, 21, 1))
        worker_a.start()
        worker_b.start()
        worker_a.join(timeout=20)
        worker_b.join(timeout=20)
        assert not worker_a.is_alive() and not worker_b.is_alive(), "deadlock did not resolve"
    finally:
        a.close()
        b.close()

    assert len(victims) == 1, f"expected exactly one deadlock victim, got {len(victims)}"
    victim = victims[0]
    # `category`/`native_code` exact-value pins are not asserted here: graded
    # byte-exact against the corpus golden by `m-db-error-004`'s own
    # case-driven proof now (`test_run_sweep.test_concurrency_rounds`).
    assert victim.is_transient
    assert not victim.violates_unique_index
    assert victim.message  # the preserved driver message crosses the port


def test_lock_waits_counts_a_session_waiting_on_its_peers_row_lock(profile_run: Any) -> None:
    """The provider's lock-wait view is what lets a two-session choreography prove
    that a blocking step's statement waits on its peer rather than merely ran slow
    (`m-case-format` *Error cases*). Read through a separately owned autocommit
    session, it counts the waiting backend while the holder keeps its row lock and
    none once the holder commits."""
    port = profile_run.port
    for statement in provision.reset_statements(frozenset({TEST_SCHEMA})):
        port.execute_write(statement, [])
    port.execute_write("create table px.gauge (id integer primary key, v integer)", [])
    port.execute_write("insert into px.gauge (id, v) values (1, 0)", [])

    holder = profile_run.control(autocommit=False)
    waiter = profile_run.control(autocommit=False)
    observer = profile_run.control(autocommit=True)
    lock_waits = concurrency_runner.lock_waits_on(observer)
    finished: list[int] = []
    try:
        holder.execute_write("update px.gauge set v = ? where id = ?", [1, 1])
        waiter.execute("set lock_timeout = '10s'", [])
        statement = threading.Thread(
            target=lambda: finished.append(
                waiter.execute_write("update px.gauge set v = ? where id = ?", [2, 1])
            )
        )
        statement.start()
        waited = False
        for _ in range(500):
            if lock_waits():
                waited = True
                break
            time.sleep(0.01)
        holder.execute("commit", [])
        statement.join(timeout=10)
        waiter.execute("commit", [])
        assert waited
        assert finished == [1]
        assert lock_waits() == 0
    finally:
        holder.close()
        waiter.close()
        observer.close()
