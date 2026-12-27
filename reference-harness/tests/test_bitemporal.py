"""Unit tests for full-bitemporal machinery (no database).

These pin the DB-free invariants of the bitemporal slice: the bitemporal
DDL (a two-axis temporal entity's physical primary key spans BOTH as-of
start columns so the milestone rectangles are admissible), and the
write-step-count consistency of the `*Until` rectangle-split write sequences (the
sum of per-step counts == goldenSql DML count == databaseCalls). The full
apply-DML-and-assert-rectangle-state behavior and the both-axis as-of reads are
exercised end-to-end against real Postgres by the compatibility suite.
"""

from __future__ import annotations

import copy
import re
from collections.abc import Sequence
from dataclasses import replace
from pathlib import Path
from typing import Any, cast

import pytest

from reference_harness.case import Case, Model, discover_cases, load_model
from reference_harness.case_assertions import CaseFailure
from reference_harness.case_runner import run_case
from reference_harness.database_binding import LOCATION_KEYS, PhysicalTable, resolve_binding
from reference_harness.ddl_builder import ddl_for, declared_contributors
from reference_harness.object_query_oracle import assert_case_read
from reference_harness.storage_layout import derived_primary_key_index
from reference_harness.table_state import read_table
from reference_harness.write_plan import has_temporal_gate, insert_value_rows, write_column_order
from scripted_provider import (
    Affected,
    Ddl,
    Executed,
    Queried,
    Reset,
    Rows,
    ScriptedProvider,
    assert_write_judged,
)

_REPO_ROOT = Path(__file__).resolve().parents[2]
COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"


def px_ddl(model: Model, dialect: str) -> list[str]:
    """*model*'s DDL under the corpus default binding, every table in ``px``."""
    return ddl_for(
        model, resolve_binding(model, {"default": {LOCATION_KEYS[dialect]: "px"}}, dialect)
    )


def _position_model():
    return load_model(COMPATIBILITY_ROOT, "models/position.yaml")


_PHASE8_MODULES = ("m-temporal-read", "m-temporal-write")


def _phase8_cases():
    """The full-bitemporal single-entity cases (formerly the 08xx
    range): reads/writes on the bitemporal models, excluding the audit-only
    reads and the relationship-propagation deep-fetch cases (which also carry a
    temporal flavor but file under `m-navigate`)."""
    return [
        c
        for c in discover_cases(COMPATIBILITY_ROOT)
        if any(c.path.stem.startswith(f"{module}-") for module in _PHASE8_MODULES)
        and "bitemporal" in c.tags
    ]


def test_position_is_bitemporal_with_both_axes() -> None:
    entity = _position_model().root_entity
    assert entity.is_temporal
    axes = {dim["dimension"] for dim in entity.temporal_runtime_axes}
    assert axes == {"valid-time", "transaction-time"}


def test_bitemporal_ddl_primary_key_spans_both_as_of_to_columns() -> None:
    _prerequisite, create, _index = px_ddl(_position_model(), "postgres")
    # The business key alone (pos_id) is not unique across rectangles; the
    # physical primary key MUST include BOTH axes' end columns (out_z, thru_z) so a
    # valid-time-bounded rectangle and its inactivated original coexist. The ends
    # are also what every close-update and Latest predicate pins.
    assert "primary key (pos_id, out_z, thru_z)" in create
    for column in ("from_z", "thru_z", "in_z", "out_z"):
        assert f"{column} timestamptz not null" in create


def test_bitemporal_ddl_key_is_the_layout_selection_transaction_time_end_first() -> None:
    # The DDL key is not re-derived: it is the layout's ordered slot selection —
    # every model primary-key slot, then the Transaction-Time end slot, then the
    # Valid-Time end slot. Both end slots keep their single Temporal-tier position
    # in the complete sequence.
    layout = _position_model().storage_layout.table("parallax.compatibility.Position")
    assert layout is not None
    assert [slot.column for slot in layout.physical_primary_key] == ["pos_id", "out_z", "thru_z"]
    assert [slot.tier.value for slot in layout.physical_primary_key] == [
        "identity",
        "temporal",
        "temporal",
    ]
    assert [layout.columns.index(slot) for slot in layout.physical_primary_key] == [0, 6, 4]
    _prerequisite, create, _index = px_ddl(_position_model(), "postgres")
    assert (
        f"primary key ({', '.join(slot.column for slot in layout.physical_primary_key)})" in create
    )


def test_bitemporal_derived_index_is_the_physical_primary_key() -> None:
    entity = _position_model().root_entity
    assert derived_primary_key_index(entity.definition) == {
        "name": "position_pk",
        "attributes": ["id", "txEnd", "validEnd"],
        "unique": True,
    }
    assert not any(index["name"] == "position_pk" for index in entity.definition.get("indices", []))


def test_bitemporal_history_case_suppresses_both_axes() -> None:
    history_case = next(
        c for c in _phase8_cases() if c.path.stem == "m-temporal-read-016-bitemporal-history"
    )
    assert history_case.object_query["temporal"] == {
        "transaction-time": {"history": {}},
        "valid-time": {"history": {}},
    }


def test_until_trio_write_step_counts_are_consistent() -> None:
    write_cases = [c for c in _phase8_cases() if c.is_write_sequence]
    assert write_cases, "no Phase 8 write-sequence cases discovered"
    for case in write_cases:
        # Must not raise: per-step counts sum to the DML count and databaseCalls,
        # including the 4-statement updateUntil and 3-statement terminateUntil.
        assert_write_judged(case, "postgres")


def _selection_body(tag: str, fields: dict[str, str]) -> Any:
    """One Temporal Selection's body: a coordinate for ``asOf``, the window object
    for ``asOfRange``, and the empty object a scan carries."""
    return fields.get("coordinate", fields) if tag == "asOf" else fields


def _temporal_write_input_cases():
    """Audit-only write-sequence cases carrying a temporal neutral write input (①)."""
    return [
        case
        for case in discover_cases(COMPATIBILITY_ROOT)
        if case.is_write_sequence
        and "postgres" in case.golden_sql
        and any(
            step.get("rows") and case.model.entity(step["entity"]).is_temporal
            for step in case.write_sequence
        )
    ]


def test_temporal_write_input_at_corruption_is_rejected() -> None:
    case = copy.deepcopy(
        next(
            c
            for c in _temporal_write_input_cases()
            if c.path.stem.startswith("m-temporal-write-001")
        )
    )
    step = next(s for s in case.write_sequence if s.get("rows"))
    # Corrupt the transaction instant: the DERIVED in_z bind no longer matches the
    # golden in_z bind, so the ① ↔ ② temporal gate MUST fail (in_z is derived from
    # `at`, never read from the golden).
    step["at"] = "2024-01-02T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="neutral write input value .* != golden bind"):
        assert_write_judged(case, "postgres")


def test_a_temporal_write_step_of_several_rows_is_not_graded_from_its_first() -> None:
    case = copy.deepcopy(
        next(
            c
            for c in _temporal_write_input_cases()
            if c.path.stem.startswith("m-temporal-write-001")
        )
    )
    step = next(s for s in case.write_sequence if s.get("rows"))
    step["rows"] = [*step["rows"], dict(step["rows"][0])]
    with pytest.raises(CaseFailure, match="author a temporal step per row"):
        assert_write_judged(case, "postgres")


def _setup_document_case(prefix: str = "m-temporal-write-011") -> Case:
    return copy.deepcopy(
        next(case for case in _temporal_write_input_cases() if case.path.stem.startswith(prefix))
    )


@pytest.mark.parametrize("prefix", ["m-temporal-write-011", "m-temporal-write-012"])
@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_setup_insert_independently_establishes_a_temporal_predecessor(
    prefix: str, dialect: str
) -> None:
    assert_write_judged(_setup_document_case(prefix), dialect)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_setup_runs_once_before_the_golden_history_and_table_check(dialect: str) -> None:
    case = _setup_document_case()
    (rows,) = case.expected_table_state.values()
    with ScriptedProvider([Affected(), Affected(), Affected(), Rows(tuple(rows))], dialect) as db:
        run_case(case, db)
    reset, ddl, setup, close, insert, observed = db.chronology
    assert isinstance(reset, Reset)
    assert isinstance(ddl, Ddl)
    assert isinstance(setup, Executed) and setup.sql == case.apply[0]["sql"]
    assert isinstance(close, Executed) and isinstance(insert, Executed)
    assert [close.sql, insert.sql] == case.golden_statements(dialect)
    assert isinstance(observed, Queried)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_setup_predecessor_columns_need_not_follow_layout_order(dialect: str) -> None:
    case = _setup_document_case()
    setup = case.apply[0]
    setup["sql"] = "insert into px.voyage(payload, out_z, id, in_z) values (?, ?, ?, ?)"
    setup["binds"] = [setup["binds"][index] for index in (3, 2, 0, 1)]
    assert_write_judged(case, dialect)


@pytest.mark.parametrize(
    ("index", "value"),
    [
        (0, 99),
        (1, "2025-12-01T00:00:00.000000Z"),
        (2, "2026-05-01T00:00:00.000000Z"),
    ],
)
def test_setup_predecessor_must_match_the_key_start_and_open_end(index: int, value: Any) -> None:
    case = _setup_document_case()
    case.apply[0]["binds"][index] = value
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


def test_setup_predecessor_does_not_trust_the_golden_gate_bind() -> None:
    case = _setup_document_case()
    case.then["statements"][0]["binds"][-1] = "2025-12-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


@pytest.mark.parametrize("setup_kind", ["missing", "wrong-table", "duplicate", "fixture"])
def test_setup_must_leave_exactly_one_predecessor_of_the_entity(setup_kind: str) -> None:
    case = _setup_document_case()
    if setup_kind == "missing":
        case.given["apply"] = []
    elif setup_kind == "wrong-table":
        case.apply[0]["sql"] = case.apply[0]["sql"].replace("voyage", "other_table")
    elif setup_kind == "duplicate":
        case.apply.append(copy.deepcopy(case.apply[0]))
    else:
        case.given["fixtures"] = True
        case.model.fixtures["Voyage"] = [
            {"id": 7, "txStart": "2026-01-01T00:00:00.000000Z", "txEnd": "infinity"}
        ]
    with pytest.raises(CaseFailure, match="leave exactly one milestone"):
        assert_write_judged(case, "postgres")


@pytest.mark.parametrize(
    "sql",
    [
        "update px.voyage set in_z = ? where id = ?",
        "delete from px.voyage where id = ?",
    ],
)
def test_later_setup_mutations_cannot_leave_stale_insert_evidence(sql: str) -> None:
    case = _setup_document_case()
    case.apply.append({"sql": sql, "binds": []})
    with pytest.raises(CaseFailure, match="setup predecessor"):
        assert_write_judged(case, "postgres")


@pytest.mark.parametrize(
    "sql",
    [
        "delete from v using voyage as v where v.id = ?",
        "delete v from px.voyage as v where v.id = ?",
        "delete o, v from other_table as o join px.voyage as v on o.id = v.id where v.id = ?",
        "update other_table as o join px.voyage as v on o.id = v.id set v.in_z = ?",
    ],
)
def test_aliased_setup_mutations_cannot_leave_stale_insert_evidence(sql: str) -> None:
    case = _setup_document_case()
    value = "2026-01-01T00:00:00.000000Z" if sql.startswith("update") else 7
    case.apply.append({"sql": sql, "binds": [value]})
    with pytest.raises(CaseFailure, match="setup predecessor"):
        assert_write_judged(case, "mariadb")


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    "sql",
    [
        "insert into other_table(id) values (?)",
        "update other_table set id = ?",
        "delete from other_table where id = ?",
    ],
)
def test_unrelated_single_table_setup_preserves_predecessor_evidence(
    dialect: str, sql: str
) -> None:
    case = _setup_document_case()
    case.apply.append({"sql": sql, "binds": [7]})
    assert_write_judged(case, dialect)


@pytest.mark.parametrize(
    ("sql", "binds"),
    [
        (
            "insert into px.voyage(id, in_z, out_z) values (?, ?, ?)",
            [7, "2026-01-01T00:00:00.000000Z"],
        ),
        (
            "insert into px.voyage(id, in_z, out_z) values (?, ?, ?)",
            [7, "2026-01-01T00:00:00.000000Z", "infinity", 4],
        ),
        ("insert into px.voyage(id, in_z, out_z) values (?, now(), ?)", [7, "infinity"]),
        ("insert into px.voyage(id, id, out_z) values (?, ?, ?)", [7, 7, "infinity"]),
        ("insert into px.voyage select * from other_table", []),
        ("insert into px.voyage(id, in_z, out_z) values (", []),
    ],
)
def test_setup_predecessor_refuses_unaccounted_insert_values(sql: str, binds: list[Any]) -> None:
    case = _setup_document_case()
    case.given["apply"] = [{"sql": sql, "binds": binds}]
    with pytest.raises(CaseFailure, match="setup predecessor"):
        assert_write_judged(case, "postgres")


def test_setup_predecessor_refuses_a_second_statement_in_one_entry() -> None:
    case = _setup_document_case()
    case.apply[0]["sql"] += "; delete from px.voyage"
    with pytest.raises(CaseFailure, match="setup predecessor"):
        assert_write_judged(case, "postgres")


@pytest.mark.parametrize("mutation", ["amend", "terminate"])
def test_prior_temporal_steps_take_precedence_over_setup(mutation: str) -> None:
    case = _setup_document_case()
    prior = case.when["writeSequence"][0]
    current = copy.deepcopy(prior)
    current["at"] = "2026-09-01T00:00:00.000000Z"
    prior["mutation"] = mutation
    case.when["writeSequence"].append(current)
    statements = case.then["statements"]
    close, opening = copy.deepcopy(statements)
    close["binds"][0] = opening["binds"][1] = current["at"]
    close["binds"][-1] = prior["at"]
    if mutation == "terminate":
        prior["statements"] = 1
        prior["rows"] = [{"id": 7}]
        statements.pop()
    statements.extend([close, opening])
    case.then["databaseCalls"] = len(statements) + 2
    if mutation == "terminate":
        with pytest.raises(CaseFailure, match="leave exactly one milestone"):
            assert_write_judged(case, "postgres")
    else:
        assert_write_judged(case, "postgres")
        close["binds"][-1] = case.apply[0]["binds"][1]
        with pytest.raises(CaseFailure, match="golden bind"):
            assert_write_judged(case, "postgres")


def _until_write_cases():
    """Full-bitemporal `*Until` rectangle-split write-sequence cases
    (`m-temporal-write-017`-`m-temporal-write-019`)."""
    return [
        case
        for case in _phase8_cases()
        if case.is_write_sequence
        and any(
            step.get("mutation") in ("insertUntil", "amendUntil", "terminateUntil")
            for step in case.write_sequence
        )
    ]


def test_until_write_input_window_corruption_is_rejected() -> None:
    case = copy.deepcopy(
        next(c for c in _until_write_cases() if c.path.stem.startswith("m-temporal-write-017"))
    )
    step = next(s for s in case.write_sequence if s.get("until"))
    # Corrupt the Valid-Time window end: the derived middle / tail windows no longer
    # match the chained inserts' Valid-Time binds, so the `*Until` ① ↔ ② window gate
    # MUST fail (the windows are DERIVED from `until`, never read from the golden).
    step["until"] = "2024-10-01T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="chained rows' Valid-Time windows"):
        assert_write_judged(case, "postgres")


def _plain_split_write_cases():
    """Plain (UNBOUNDED) bitemporal rectangle-split write-sequence cases: an
    everyday `update` / `terminate` on the two-axis Position (`m-temporal-write-022` /
    `m-temporal-write-023`), the degenerate rectangle split with no `until`."""
    return [
        case
        for case in _phase8_cases()
        if case.is_write_sequence
        and any(step.get("mutation") in ("amend", "terminate") for step in case.write_sequence)
    ]


def test_plain_two_way_split_and_plain_terminate_statement_shapes() -> None:
    # The plain-update split is inactivate + head (old) + new tail (new) — a TWO-way
    # split (no middle, no old-tail) whose two chained rows share one INSERT: the
    # `update` step is 2 statements, 3 with the opening insert.
    split = next(
        c for c in _plain_split_write_cases() if c.path.stem.startswith("m-temporal-write-022")
    )
    update_step = next(s for s in split.write_sequence if s["mutation"] == "amend")
    assert update_step["statements"] == 2
    assert len(split.golden_statements("postgres")) == 3
    chained = split.golden_statements("postgres")[2]
    assert len(insert_value_rows(split, chained, split.golden_pairs("postgres")[2][1])) == 2
    assert_write_judged(split, "postgres")

    # The plain terminate is inactivate + head (old) only — no tail: the `terminate`
    # step is 2 statements, 3 with the opening insert.
    terminate = next(
        c for c in _plain_split_write_cases() if c.path.stem.startswith("m-temporal-write-023")
    )
    terminate_step = next(s for s in terminate.write_sequence if s["mutation"] == "terminate")
    assert terminate_step["statements"] == 2
    assert len(terminate.golden_statements("postgres")) == 3
    assert_write_judged(terminate, "postgres")


def test_ungated_close_with_a_trailing_bind_but_no_gate_predicate_is_rejected() -> None:
    # The gated branch is decided by the SQL SHAPE, not the bind arity: an UNGATED close
    # whose golden binds carry a spurious trailing value — even one that matches the
    # observed rectangle's in_z exactly — is a shape mismatch (4 placeholders, 5 binds),
    # which a branch keyed on bind length would tolerate as "gated". It MUST raise.
    case = copy.deepcopy(
        next(
            c for c in _plain_split_write_cases() if c.path.stem.startswith("m-temporal-write-023")
        )
    )
    # Sanity: as authored the plain split cross-checks cleanly.
    assert_write_judged(case, "postgres")
    observed_in = next(s for s in case.write_sequence if s["mutation"] == "insert")["at"]
    # The close is the second golden statement — confirm it renders the address alone,
    # with no `in_z = ?` gate, before corrupting its binds.
    close = case.then["statements"][1]
    assert "thru_z = ?" in close["sql"]["postgres"]
    assert "in_z = ?" not in close["sql"]["postgres"]
    close["binds"] = [*close["binds"], observed_in]
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


def _gated_split_case():
    return next(c for c in _until_write_cases() if c.path.stem.startswith("m-temporal-write-024"))


def test_gated_rectangle_split_close_reconstructs_the_observed_rectangle() -> None:
    # The optimistic gated split (`m-temporal-write-024`) ADDRESSES the observed rectangle
    # by its own Valid-Time end then the invariant Transaction-Time infinity, and GATES
    # on its in_z last. Neither the address's thru_z nor the gate's in_z is in the
    # closing step's ① row: both are DERIVED from the OPENING insert step, whose
    # rectangle runs to the open Valid-Time bound and starts at 2024-01-01 — distinct
    # from the `updateUntil` window boundaries and from the close instant.
    case = _gated_split_case()
    opening = next(s for s in case.write_sequence if s["mutation"] == "insert")
    split = next(s for s in case.write_sequence if s["mutation"] == "amendUntil")
    # The golden close is the second statement (after the opening insert): its binds are
    # [at, pk, observedThruZ, infinity, observedTxStart].
    close_binds = case.golden_pairs("postgres")[1][1]
    assert len(close_binds) == 5
    assert str(close_binds[2]) == "infinity"  # the observed rectangle's own Valid-Time end
    assert str(close_binds[2]) not in (str(split["validFrom"]), str(split["until"]))
    assert str(close_binds[3]) == "infinity"  # the invariant Transaction-Time end
    assert str(close_binds[4]) == str(opening["at"])  # the observed in_z, gated LAST
    assert str(close_binds[4]) != str(split["at"])
    # The whole cross-check holds as authored.
    assert_write_judged(case, "postgres")


def test_gated_rectangle_split_gate_bind_corruption_is_rejected() -> None:
    case = copy.deepcopy(_gated_split_case())
    # Corrupt the golden's observed-in_z gate bind so it no longer matches the
    # reconstructed rectangle: the gate is cross-checked against the row it inactivates
    # (drawn from the replayed history), so the ① ↔ ② gate MUST fail.
    case.then["statements"][1]["binds"][4] = "2024-01-02T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="neutral write input value .* != golden bind"):
        assert_write_judged(case, "postgres")


def test_gated_rectangle_split_address_bind_corruption_is_rejected() -> None:
    case = copy.deepcopy(_gated_split_case())
    # Corrupt the golden's addressed Valid-Time end — the coordinate the pre-ADR-0046
    # shape never bound at all. It is reconstructed from the same replayed rectangle as
    # the gate, so an address that names no stored rectangle MUST fail.
    case.then["statements"][1]["binds"][2] = "2024-12-31T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="neutral write input value 'infinity' != golden bind"):
        assert_write_judged(case, "postgres")


def test_has_temporal_gate_requires_the_transaction_start_column_itself() -> None:
    # Direct seam check on the gated-close shape detector. Address and gate are separate
    # (ADR 0046): every close renders `thru_z = ? and out_z = ?`, so ONLY the trailing
    # Transaction-Time start (`in_z = ?`) marks a close gated. The gate names that
    # column itself, so neither the address's own `out_z = ?` nor a Valid-Time
    # `from_z = ?` decoy — the coordinate the retired shape gated on — is ever read as
    # the gate, and a longer column is not a substring match.
    address_only = "update px.position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ?"
    gated = f"{address_only} and in_z = ?"
    valid_start_decoy = f"{address_only} and from_z = ?"
    assert has_temporal_gate(gated, "in_z", "postgres")
    assert not has_temporal_gate(address_only, "in_z", "postgres")
    assert not has_temporal_gate(valid_start_decoy, "in_z", "postgres")
    assert not has_temporal_gate(gated, "min_z", "postgres")


def test_has_temporal_gate_reads_the_close_under_each_dialects_own_quoting() -> None:
    # A reserved or otherwise non-simple interval column is rendered QUOTED, in the
    # quote character its own dialect uses (m-dialect). The gate is the trailing
    # `<in_z> = ?` conjunct whatever spelling carries it, so a close naming its columns
    # the way its dialect must is still read as gated — and a QUOTED name keeps exactly
    # what it spells, so it never answers for a different column.
    postgres = (
        'update px.position set "out_z" = ? '
        'where "pos_id" = ? and "thru_z" = ? and "out_z" = ? and "in_z" = ?'
    )
    mariadb = (
        "update px.position set `out_z` = ? "
        "where `pos_id` = ? and `thru_z` = ? and `out_z` = ? and `in_z` = ?"
    )
    assert has_temporal_gate(postgres, "in_z", "postgres")
    assert has_temporal_gate(mariadb, "in_z", "mariadb")
    assert not has_temporal_gate(postgres, "IN_Z", "postgres")


def test_has_temporal_gate_requires_the_gate_predicate_to_be_TRAILING() -> None:
    # The gate binds LAST, no exception (`m-concurrency`), so a close that renders
    # `in_z = ?` anywhere but at the end is malformed — the observed start woven into
    # the address rather than appended after it. A detector that searched the whole
    # statement would accept that shape as a well-formed gated close and grade its five
    # binds against the five-value gated derivation, silently blessing the wrong
    # predicate order. Anchoring reports it UNGATED instead, whose four-bind derivation
    # its five placeholders cannot satisfy.
    woven = (
        "update px.position set out_z = ? "
        "where pos_id = ? and in_z = ? and thru_z = ? and out_z = ?"
    )
    assert not has_temporal_gate(woven, "in_z", "postgres")
    trailing = (
        "update px.position set out_z = ? "
        "where pos_id = ? and thru_z = ? and out_z = ? and in_z = ?"
    )
    assert has_temporal_gate(trailing, "in_z", "postgres")


def test_close_weaving_the_gate_into_the_address_is_rejected() -> None:
    # The corpus-level consequence of the anchored detector: `m-temporal-write-024`'s
    # gated close, re-spelled with its `and in_z = ?` moved ahead of the address's own
    # upper bounds. Placeholders and binds still both number five, so only the
    # gate-is-trailing rule separates it from the authored shape — it MUST raise.
    case = copy.deepcopy(_gated_split_case())
    assert_write_judged(case, "postgres")  # sanity: valid as authored
    close = case.then["statements"][1]
    for dialect, authored in close["sql"].items():
        woven = authored.replace(
            " and thru_z = ? and out_z = ? and in_z = ?",
            " and in_z = ? and thru_z = ? and out_z = ?",
        )
        assert woven != authored
        assert woven.count("?") == authored.count("?") == 5 == len(close["binds"])
        close["sql"][dialect] = woven
    binds = close["binds"]
    binds.insert(2, binds.pop())
    with pytest.raises(CaseFailure, match="ungated bitemporal close"):
        assert_write_judged(case, "postgres")


def test_close_gating_on_the_valid_time_start_instead_of_in_z_is_rejected() -> None:
    # The retired shape gated a bitemporal close on the observed Valid-Time START
    # (`from_z = ?`); under ADR 0046 that coordinate is bound nowhere — the address
    # carries the Valid-Time END and the gate carries in_z alone. A close that swaps the
    # gate for a `from_z = ?` decoy still declares five placeholders and lines up with
    # its five authored gated binds, so a detector that accepted any trailing temporal
    # discriminator would treat it as gated and PASS. Requiring in_z specifically instead
    # reports the close ungated, and its five placeholders mismatch the derived four-bind
    # ungated shape, so it MUST raise.
    case = copy.deepcopy(_gated_split_case())
    assert_write_judged(case, "postgres")  # sanity: valid as authored
    close = case.then["statements"][1]
    authored = close["sql"]["postgres"]
    assert has_temporal_gate(authored, "in_z", "postgres")  # authored is the gated shape
    decoy = authored.replace("and in_z = ?", "and from_z = ?")
    assert not has_temporal_gate(decoy, "in_z", "postgres")  # the decoy is NOT gated
    close["sql"]["postgres"] = decoy  # binds unchanged — still the five gated binds
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


def test_gated_close_with_extra_placeholder_arity_mismatch_is_rejected() -> None:
    # A WELL-FORMED gated close (correctly detected as gated) must ALSO carry EXACTLY
    # the derived gated arity — five placeholders paired with the five
    # [at, pk, thru_z, out_z, in_z] binds. Here the close keeps its TRAILING gate but
    # gains a spurious SIXTH `from_z = ?` placeholder ahead of it, while the binds stay
    # at the five-value gated shape. The bind-count backstop (`_assert_write_values`)
    # still sees five == five, so ONLY the placeholder-vs-derived-shape arity check
    # catches the surplus placeholder — which MUST raise rather than tolerate it.
    case = copy.deepcopy(_gated_split_case())
    assert_write_judged(case, "postgres")  # sanity: valid as authored
    close = case.then["statements"][1]
    authored = close["sql"]["postgres"]
    assert has_temporal_gate(authored, "in_z", "postgres")
    assert authored.count("?") == 5 and len(close["binds"]) == 5
    # The surplus predicate rides BEFORE the gate, so the gate still binds last.
    close["sql"]["postgres"] = authored.replace(" and in_z = ?", " and from_z = ? and in_z = ?")
    assert close["sql"]["postgres"].count("?") == 6
    assert has_temporal_gate(close["sql"]["postgres"], "in_z", "postgres")  # still gated-shaped
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


def test_rectangle_split_has_inactivate_plus_one_three_row_insert() -> None:
    update_until = next(
        c for c in _phase8_cases() if "update-until" in c.tags and c.is_write_sequence
    )
    # The updateUntil step is 2 statements: 1 inactivate UPDATE + one INSERT carrying
    # the head / middle / tail rows. With the leading insert that opens the original,
    # 3 statements total.
    step = next(s for s in update_until.write_sequence if s["mutation"] == "amendUntil")
    assert step["statements"] == 2
    assert len(update_until.golden_statements("postgres")) == 3
    chained = update_until.golden_statements("postgres")[2]
    assert (
        len(insert_value_rows(update_until, chained, update_until.golden_pairs("postgres")[2][1]))
        == 3
    )


def test_a_split_rendering_its_chained_rows_as_separate_inserts_is_refused() -> None:
    # The rows a split chains are contiguous openings of one Entity naming the same
    # members, so they share one multi-row INSERT; a golden spelling each as an
    # INSERT of its own carries the same rows and windows and is still refused.
    case = copy.deepcopy(
        next(c for c in _until_write_cases() if c.path.stem.startswith("m-temporal-write-017"))
    )
    statements = case.then["statements"]
    grouped = statements[2]
    rows = insert_value_rows(case, grouped["sql"]["postgres"], case.golden_pairs("postgres")[2][1])
    head = grouped["sql"]["postgres"].split(" select * from unnest(")[0]
    single = {
        "postgres": f"{head} values ({', '.join(['?'] * len(rows[0]))})",
        "mariadb": re.sub(
            r"(\) values \([^()]*\))(, \([^()]*\))+$", r"\1", grouped["sql"]["mariadb"]
        ),
    }
    statements[2:] = [{"sql": dict(single), "binds": row} for row in rows]
    step = next(s for s in case.write_sequence if s["mutation"] == "amendUntil")
    step["statements"] = 4
    case.then["databaseCalls"] = len(statements) + 1
    with pytest.raises(CaseFailure, match="share ONE multi-row INSERT"):
        assert_write_judged(case, "postgres")


_POSITION_COLUMN_ARRAYS = (
    "insert into px.position(pos_id, acct_num, val, from_z, thru_z, in_z, out_z) select * from "
    "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as decimal[]), "
    "cast(? as timestamptz[]), cast(? as timestamptz[]), cast(? as timestamptz[]), "
    "cast(? as timestamptz[]))"
)

# The head / middle / tail successors of `m-temporal-write-017`'s split, one array
# per physical column.
_SPLIT_SUCCESSOR_ARRAYS: list[list[Any]] = [
    [1, 1, 1],
    ["A", "A", "A"],
    ["100.00", "200.00", "100.00"],
    ["2024-01-01T00:00:00.000000Z", "2024-03-01T00:00:00.000000Z", "2024-09-01T00:00:00.000000Z"],
    ["2024-03-01T00:00:00.000000Z", "2024-09-01T00:00:00.000000Z", "infinity"],
    ["2024-02-15T00:00:00.000000Z"] * 3,
    ["infinity"] * 3,
]


def _split_as_column_arrays(arrays: list[list[Any]]) -> Case:
    case = copy.deepcopy(
        next(c for c in _until_write_cases() if c.path.stem.startswith("m-temporal-write-017"))
    )
    grouped = case.then["statements"][2]
    grouped["sql"]["postgres"] = _POSITION_COLUMN_ARRAYS
    grouped["binds"] = {"postgres": arrays, "mariadb": grouped["binds"]}
    return case


def test_a_split_chaining_its_successors_as_column_arrays_is_graded_row_by_row() -> None:
    assert_write_judged(_split_as_column_arrays(_SPLIT_SUCCESSOR_ARRAYS), "postgres")


@pytest.mark.parametrize(
    ("column", "position", "damaged", "refusal"),
    [
        pytest.param(5, 1, "2024-03-01T00:00:00.000000Z", "!= golden bind", id="successor-in_z"),
        pytest.param(6, 2, "2024-09-01T00:00:00.000000Z", "!= golden bind", id="successor-out_z"),
        pytest.param(4, 1, "2024-10-01T00:00:00.000000Z", "Valid-Time", id="successor-window"),
    ],
)
def test_a_split_successor_damaged_inside_one_column_array_is_refused(
    column: int, position: int, damaged: str, refusal: str
) -> None:
    arrays = copy.deepcopy(_SPLIT_SUCCESSOR_ARRAYS)
    arrays[column][position] = damaged
    with pytest.raises(CaseFailure, match=refusal):
        assert_write_judged(_split_as_column_arrays(arrays), "postgres")


def test_a_split_whose_column_arrays_disagree_in_length_is_refused() -> None:
    # Unequal arrays would make PostgreSQL pad the missing tail with NULL, which
    # would hide a dropped successor rather than grade it.
    arrays = copy.deepcopy(_SPLIT_SUCCESSOR_ARRAYS)
    arrays[4] = arrays[4][:2]
    with pytest.raises(CaseFailure, match="unequal lengths"):
        assert_write_judged(_split_as_column_arrays(arrays), "postgres")


# --- temporal inheritance composition -----------------------------------------
#
# A temporal inheritance participant composes milestone-chaining writes and temporal reads
# with the strategy's routing + tag guard. Under table-per-hierarchy every EXISTING-ROW
# temporal statement (an audit close, a bitemporal inactivation) carries the tag GUARD
# right after the pk; chained inserts set the tag COLUMN. Under table-per-concrete-subtype
# every statement targets the subtype's own table with no tag. The temporal-only TPCS
# abstract `union all` witness carries temporal-selection binds PER BRANCH
# (Valid-Time-first, with no bind for history). Complete predicate, projection, and
# result-directive bind vectors remain owned by canonical goldens and execution checks.
# The temporal families are NEW (instrument / rate / reading / quote); the existing
# families stay non-temporal.


def _inheritance_case(prefix: str):
    return next(c for c in discover_cases(COMPATIBILITY_ROOT) if c.path.stem.startswith(prefix))


def test_temporal_axes_are_inherited_by_concrete_subtypes() -> None:
    # The bitemporal axes declared on the abstract root are inherited by the concrete
    # subtype (the inheritance-aware harness flattens them in), so the concrete is temporal
    # and its shared-table DDL carries the milestone key PLUS the framework-owned tag column.
    model = load_model(COMPATIBILITY_ROOT, "models/instrument.yaml")
    bond = model.entity("Bond")
    assert bond.is_temporal
    assert {dim["dimension"] for dim in bond.temporal_runtime_axes} == {
        "valid-time",
        "transaction-time",
    }
    _prerequisite, create = px_ddl(model, "postgres")  # one shared `instrument` table
    assert "primary key (id, out_z, thru_z)" in create
    assert "kind" in create  # the framework-owned tag column, synthesized for the DDL

    # The table-per-concrete-subtype counterpart: each concrete owns its table, inherits the
    # axes, and carries the milestone key with NO tag column.
    rate = load_model(COMPATIBILITY_ROOT, "models/rate.yaml")
    deposit = rate.entity("DepositRate")
    assert deposit.is_temporal
    deposit_ddl = next(s for s in px_ddl(rate, "postgres") if "deposit_rate" in s)
    assert "primary key (id, out_z, thru_z)" in deposit_ddl
    assert "kind" not in deposit_ddl


def test_tph_txtime_terminate_close_is_tag_guarded() -> None:
    # m-inheritance-090: the audit-only close carries the tag guard among the identity
    # predicates — right after the pk, before the current-row out_z predicate.
    case = _inheritance_case("m-inheritance-090")
    close = case.golden_statements("postgres")[1]
    assert close == "update px.reading set out_z = ? where id = ? and kind = ? and out_z = ?"
    assert case.golden_pairs("postgres")[1][1][1:3] == [1, "meter"]  # pk then the derived tagValue
    assert_write_judged(case, "postgres")


def test_tph_bitemporal_inactivation_is_tag_guarded() -> None:
    # m-inheritance-094: the bitemporal inactivation carries the tag guard right after the
    # pk and BEFORE the per-axis upper bounds that address the rectangle; the chained head
    # insert sets the tag column from the subtype's tagValue.
    case = _inheritance_case("m-inheritance-094")
    inactivate = case.golden_statements("postgres")[1]
    assert inactivate == (
        "update px.instrument set out_z = ? where id = ? and kind = ? and thru_z = ? and out_z = ?"
    )
    assert case.golden_pairs("postgres")[1][1][1:3] == [1, "bond"]
    assert_write_judged(case, "postgres")


def test_tph_bitemporal_milestones_write_the_layout_slot_sequence() -> None:
    # m-inheritance-094: both the opening rectangle and the chained head write Bond's
    # applicable slots of the shared `instrument` table in one canonical sequence —
    # identity, discriminator, the root-owned then subtype-owned domain slots, and
    # finally the four temporal bounds. The sibling Stock's `ticker` slot is not
    # applicable to a Bond row and never enters the write shape, while the
    # inactivating close between them SETS only the Transaction-Time end column and
    # reads both axes' ends to address its rectangle.
    case = _inheritance_case("m-inheritance-094")
    order = write_column_order(case, case.model.entity("Bond"))
    assert order == ("id", "kind", "price", "coupon", "from_z", "thru_z", "in_z", "out_z")
    opening, close, head = case.golden_statements("postgres")
    columns = ", ".join(order)
    assert opening.startswith(f"insert into px.instrument({columns}) values")
    assert head.startswith(f"insert into px.instrument({columns}) values")
    assert close == (
        "update px.instrument set out_z = ? where id = ? and kind = ? and thru_z = ? and out_z = ?"
    )
    # Every chained INSERT opens at the transaction instant with an open upper bound.
    in_z, out_z = order.index("in_z"), order.index("out_z")
    for index in (0, 2):
        binds = case.golden_pairs("postgres")[index][1]
        assert binds[in_z] == case.write_sequence[0 if index == 0 else 1]["at"]
        assert binds[out_z] == "infinity"


class _RecordingReadProvider:
    """A DB-free provider recording each read it is asked to run."""

    dialect = "postgres"

    def __init__(self) -> None:
        self.queries: list[str] = []

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        self.queries.append(sql)
        return []


def test_bitemporal_observation_projects_the_temporal_slots_last() -> None:
    # The committed-rectangle read-back follows the Table Layout's canonical tier
    # order, so both dimensions' bounds trail every domain slot even though the
    # physical primary key selects the two ends from the identity and temporal
    # tiers alike.
    case = _inheritance_case("m-inheritance-094")
    layout = case.model.storage_layout.table("parallax.compatibility.Instrument")
    assert layout is not None
    provider = _RecordingReadProvider()
    read_table(
        cast("Any", provider),
        layout,
        PhysicalTable(("px",), "instrument"),
        declared_contributors(case.model),
    )
    assert provider.queries == [
        "select t0.id, t0.kind, t0.price, t0.coupon, t0.ticker, "
        "t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.instrument t0"
    ]
    assert [slot.column for slot in layout.physical_primary_key] == ["id", "out_z", "thru_z"]


def test_bitemporal_committed_rows_cover_every_shared_table_slot() -> None:
    # The committed rectangles are graded over the shared Table Layout's COMPLETE slot
    # sequence, so a Bond row still records the sibling-only `ticker` column as null
    # rather than omitting it.
    case = _inheritance_case("m-inheritance-094")
    layout = case.model.storage_layout.table("parallax.compatibility.Instrument")
    assert layout is not None
    columns = {slot.column for slot in layout.columns}
    assert "ticker" in columns
    for row in case.expected_table_state[PhysicalTable(("px",), "instrument")]:
        assert set(row) == columns
        assert row["ticker"] is None


def test_tpcs_bitemporal_milestones_write_each_concrete_table_layout() -> None:
    # m-inheritance-095: a table-per-concrete-subtype concrete writes its OWN table's
    # complete ancestry-derived sequence with no discriminator slot, and its committed
    # rows cover exactly that table's slots.
    case = _inheritance_case("m-inheritance-095")
    order = write_column_order(case, case.model.entity("DepositRate"))
    assert order == ("id", "amount", "grade", "from_z", "thru_z", "in_z", "out_z")
    opening = case.golden_statements("postgres")[0]
    assert opening.startswith(f"insert into px.deposit_rate({', '.join(order)}) values")
    for row in case.expected_table_state[PhysicalTable(("px",), "deposit_rate")]:
        assert set(row) == set(order)


def test_tph_temporal_close_missing_tag_guard_is_rejected() -> None:
    # Dropping the `and kind = ?` guard from a table-per-hierarchy temporal close leaves the
    # subtype's milestones indistinguishable in the shared table — it MUST fail.
    case = copy.deepcopy(_inheritance_case("m-inheritance-090"))
    assert_write_judged(case, "postgres")  # sanity: valid as authored
    close = case.then["statements"][1]
    close["sql"]["postgres"] = "update px.reading set out_z = ? where id = ? and out_z = ?"
    del close["binds"][2]
    with pytest.raises(CaseFailure, match="supplies 4 write .*golden binds carry 3"):
        assert_write_judged(case, "postgres")


def test_tph_temporal_close_wrong_tag_bind_is_rejected() -> None:
    # The temporal close's tag bind is pinned to the model's tagValue; a wrong value MUST
    # fail (the tag is framework-derived, never authored).
    case = copy.deepcopy(_inheritance_case("m-inheritance-090"))
    case.then["statements"][1]["binds"][2] = "cash"
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


def test_tpcs_temporal_terminate_routes_to_own_table_no_tag() -> None:
    # m-inheritance-095: the bitemporal inactivation targets the concrete deposit_rate table
    # with NO tag guard (contrast the table-per-hierarchy inactivation above).
    case = _inheritance_case("m-inheritance-095")
    inactivate = case.golden_statements("postgres")[1]
    assert inactivate == (
        "update px.deposit_rate set out_z = ? where id = ? and thru_z = ? and out_z = ?"
    )
    assert "kind" not in inactivate
    assert_write_judged(case, "postgres")


def test_tpcs_temporal_close_routed_to_wrong_table_is_rejected() -> None:
    # A table-per-concrete-subtype temporal close MUST target the subtype's own table;
    # routing it elsewhere MUST fail the routing oracle.
    case = copy.deepcopy(_inheritance_case("m-inheritance-091"))
    assert_write_judged(case, "postgres")  # sanity
    case.then["statements"][1]["sql"]["postgres"] = (
        "update wrong_table set out_z = ? where id = ? and out_z = ?"
    )
    with pytest.raises(CaseFailure):
        assert_write_judged(case, "postgres")


class _RefusedRead(Exception):
    """Raised by a reader that must never be reached."""


class _NoReads:
    """A reader that refuses every statement, so only pre-query grading can pass.

    The temporal-only bind oracle is a pre-query refusal: it grades the binds the
    golden's branches carry before a statement runs. Driving it through
    ``assert_case_read`` with a reader that raises therefore reads either way —
    a ``CaseFailure`` means the binds were refused, and this exception escaping
    unwrapped means they were accepted AND that no database work preceded the
    verdict.
    """

    dialect = "postgres"

    def query(self, sql: str, binds: Sequence[Any] = ()) -> list[dict[str, Any]]:
        raise _RefusedRead


def _temporal_selections(case: Case) -> set[str]:
    return set(case.object_query.get("temporal", {}))


def test_tpcs_temporal_union_read_per_branch_temporal_selection_binds() -> None:
    # m-inheritance-093: the temporal abstract `union all` read carries the per-branch
    # selection binds — Valid-Time-first [b, b, infinity], repeated in alphabetical
    # branch order. The oracle derives them from the complete canonical selections.
    case = _inheritance_case("m-inheritance-093")
    assert _temporal_selections(case) == {"valid-time", "transaction-time"}
    for dialect in ("postgres", "mariadb"):  # the shared binds hold per dialect
        reader = _NoReads()
        reader.dialect = dialect
        with pytest.raises(_RefusedRead):
            assert_case_read(case, reader)


@pytest.mark.parametrize(
    ("valid_tag", "valid_fields", "valid_binds"),
    [
        (
            "asOf",
            {"coordinate": "2024-03-01T00:00:00.000000Z"},
            ["2024-03-01T00:00:00.000000Z", "2024-03-01T00:00:00.000000Z"],
        ),
        (
            "asOfRange",
            {
                "start": "2024-03-01T00:00:00.000000Z",
                "end": "2024-04-01T00:00:00.000000Z",
            },
            ["2024-04-01T00:00:00.000000Z", "2024-03-01T00:00:00.000000Z"],
        ),
        ("history", {}, []),
    ],
)
@pytest.mark.parametrize(
    ("tx_tag", "tx_fields", "tx_binds"),
    [
        (
            "asOf",
            {"coordinate": "2024-02-01T00:00:00.000000Z"},
            ["2024-02-01T00:00:00.000000Z", "2024-02-01T00:00:00.000000Z"],
        ),
        (
            "asOfRange",
            {
                "start": "2024-02-01T00:00:00.000000Z",
                "end": "2024-05-01T00:00:00.000000Z",
            },
            ["2024-05-01T00:00:00.000000Z", "2024-02-01T00:00:00.000000Z"],
        ),
        ("history", {}, []),
    ],
)
def test_tpcs_temporal_only_union_variants_compose(
    valid_tag: str,
    valid_fields: dict[str, str],
    valid_binds: list[str],
    tx_tag: str,
    tx_fields: dict[str, str],
    tx_binds: list[str],
) -> None:
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    case.object_query["temporal"] = {
        "transaction-time": {tx_tag: _selection_body(tx_tag, tx_fields)},
        "valid-time": {valid_tag: _selection_body(valid_tag, valid_fields)},
    }
    per_branch = [*valid_binds, *tx_binds]
    case.then["statements"][0]["binds"] = [*per_branch, *per_branch]

    assert _temporal_selections(case) == {"valid-time", "transaction-time"}
    with pytest.raises(_RefusedRead):
        assert_case_read(case, _NoReads())


def test_tpcs_temporal_union_oracle_does_not_derive_user_predicate_binds() -> None:
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    case.object_query["predicate"] = {
        "eq": {"path": "parallax.compatibility.Rate.amount", "value": 2.5}
    }
    case.then["statements"][0]["binds"] = []

    with pytest.raises(_RefusedRead):
        assert_case_read(case, _NoReads())


def test_tpcs_temporal_union_oracle_excludes_projection_binds() -> None:
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    case.model.entity_defs[0]["attributes"].insert(
        2, {"name": "payload", "type": "json", "nullable": True}
    )
    statement = case.then["statements"][0]
    statement["sql"]["postgres"] = statement["sql"]["postgres"].replace(
        "t0.amount,", "t0.amount, t0.payload ->> ? payload_title,"
    )
    statement["sql"]["mariadb"] = statement["sql"]["mariadb"].replace(
        "t0.amount,", "t0.amount, t0.payload,"
    )
    temporal = statement["binds"]
    statement["binds"] = {
        "postgres": ["title", *temporal[:3], "title", *temporal[3:]],
        "mariadb": temporal,
    }
    reader = _NoReads()
    with pytest.raises(_RefusedRead):
        assert_case_read(case, reader)

    reader.dialect = "mariadb"
    temporal[3] = "1999-12-31T00:00:00.000000Z"
    with pytest.raises(CaseFailure, match="temporal contributions"):
        assert_case_read(case, reader)


def test_tpcs_temporal_union_oracle_does_not_derive_result_shaping_binds() -> None:
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    case.object_query["limit"] = 1
    case.then["statements"][0]["binds"] = []

    with pytest.raises(_RefusedRead):
        assert_case_read(case, _NoReads())


def test_tpcs_temporal_union_read_corrupt_temporal_selection_bind_is_rejected() -> None:
    original = _inheritance_case("m-inheritance-093")
    case = replace(copy.deepcopy(original), path=original.path.with_name("renamed.yaml"))
    case.then["statements"][0]["binds"][3] = "1999-12-31T00:00:00+00:00"
    with pytest.raises(CaseFailure, match="temporal contributions"):
        assert_case_read(case, _NoReads())


def test_tpcs_temporal_union_refuses_matching_noncanonical_timestamp_binds() -> None:
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    coordinate = "2024-03-01T00:00:00+00:00"
    case.object_query["temporal"]["valid-time"] = {"asOf": coordinate}
    case.then["statements"][0]["binds"] = [coordinate, coordinate, "infinity"] * 2

    with pytest.raises(CaseFailure, match="temporal contributions"):
        assert_case_read(case, _NoReads())


def test_tpcs_temporal_union_read_dropped_branch_binds_is_rejected() -> None:
    # Dropping the second branch's temporal-selection binds fails the per-branch arity.
    case = copy.deepcopy(_inheritance_case("m-inheritance-093"))
    case.then["statements"][0]["binds"] = case.then["statements"][0]["binds"][:3]
    with pytest.raises(CaseFailure):
        assert_case_read(case, _NoReads())


def test_non_temporal_tpcs_union_read_temporal_bind_oracle_is_noop() -> None:
    # The temporal bind oracle is a no-op on a NON-temporal TPCS abstract union read.
    case = _inheritance_case("m-inheritance-050")
    with pytest.raises(_RefusedRead):  # returns early, so the read is reached
        assert_case_read(case, _NoReads())
