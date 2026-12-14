"""What a Scenario's own document must say, and what it costs to say it wrong.

Every refusal here is asserted against a provider that raises on any call at all,
so each test proves two things at once: the case is refused, and the refusal cost
zero database access. Those are the two claims a document-settled rule makes, and
there is nothing else to inspect — a rule the row observation oracle owns is refused during
execution instead, and is graded there, while a rule about what the document says
of itself is asked of the whole corpus before any executor runs, and is graded in
`tests/test_scenario_document.py`.
"""

from __future__ import annotations

import pytest

from reference_harness.case_assertions import CaseFailure
from reference_harness.unit_work_scenario import assert_unit_work_scenario
from scripted_provider import DatabaseRefused, RefusingProvider

from .conftest import assert_judged


# The api-conformance lane is schema-validated but never executed by the wire
# harness, so `run_case` returns before it would reach this package at all; a
# corpus sweep that included those cases would be asserting about a call the
# runner never makes.
def _executed(cases):
    return [case for case in cases if case.lane != "api-conformance"]


# --- what the corpus authors ------------------------------------------------


def test_scenario_cases_are_discovered_and_self_describe(scenario_cases) -> None:
    assert scenario_cases, "no scenario cases discovered"
    for case in scenario_cases:
        # Each carries a scenario (ordered steps) and no top-level query.
        assert case.scenario
        assert "objectQuery" not in case.when
        for step in case.scenario:
            # A step is EXACTLY ONE of a read step (carries `objectQuery`), a write
            # step (carries `write`), or a lifecycle-action step (carries `action`,
            # m-case-format).
            kinds = ("objectQuery" in step) + ("write" in step) + ("action" in step)
            assert kinds == 1, "a scenario step is exactly one of objectQuery / write / action"
            if case.state_graded:
                # A state-graded step states its effect in the table state, never as
                # golden SQL.
                assert not step.get("statements")
                continue
            assert "databaseCalls" in step
            if "write" in step:
                # A committed / rolled-back write lists golden DML; a NO-OP write
                # (a versioned UPDATE that changes no attribute, m-concurrency) issues no DML,
                # so it declares databaseCalls 0 and lists none — like a cache hit.
                if step["databaseCalls"] == 0:
                    assert not step.get("statements"), "a no-op write step lists no golden DML"
                else:
                    assert step.get("statements"), (
                        "a write step with Database Calls must list golden DML"
                    )


def test_every_authored_scenario_is_judged_clean_before_any_database(scenario_cases) -> None:
    # The whole executed corpus, graded against its own document on both dialects
    # without a container: normalization, Database Call accounting, settled-write
    # cross-checks, and `on` references.
    for case in _executed(scenario_cases):
        for dialect in ("postgres", "mariadb"):
            try:
                assert_unit_work_scenario(case, RefusingProvider(dialect))
            except DatabaseRefused:
                pass  # judged clean, then asked for a database


def test_rollback_scenario_force_flushes_inside_its_group_and_aborts_unsent(corpus_case) -> None:
    case = corpus_case("m-unit-work-002-rollback-discards-writes.yaml")
    abandoned = {
        label for label, fate in case.then["units"].items() if fate["outcome"] == "rolledBack"
    }
    group = [step for step in case.scenario if step.get("uow") in abandoned]
    writes = [step for step in group if "write" in step]
    assert writes, "no rollback scenario write step discovered"
    for step in writes:
        # A grouped keyed write's call queues its writes, so it lists no golden DML
        # and costs no Database Call of its own.
        assert not step.get("statements")
        assert step["databaseCalls"] == 0
    # The find re-issued inside the doomed group presents the forced flush its
    # abort then erases.
    assert "objectQuery" in group[-1] and group[-1].get("flush")
    assert_judged(case)


def test_no_op_write_scenario_step_is_discovered_and_self_describes(corpus_case) -> None:
    case = corpus_case("m-concurrency-001-no-op-update-no-dml.yaml")
    no_ops = [step for step in case.scenario if "write" in step and step["databaseCalls"] == 0]
    assert no_ops, "no no-op-write scenario step discovered"
    for step in no_ops:
        # A NO-OP write (a versioned UPDATE that changes no attribute, m-concurrency) issues
        # NO DML: it lists no golden SQL and costs zero Database Calls, mirroring a
        # cache-hit read step.
        assert not step.get("statements"), "a no-op write step must list no golden DML"
    # The zero-Database-Call write step keeps the count-consistency check green.
    assert_judged(case)


def test_read_your_own_writes_update_scenario_flushes_before_dependent_find(corpus_case) -> None:
    # m-unit-work-005: an OBSERVING find, then a committed UPDATE that advances from
    # that observation, then a dependent find that MUST observe the new value
    # (read-your-own-writes for UPDATE; `m-concurrency`'s prior-observation rule).
    case = corpus_case("m-unit-work-005-ryow-update.yaml")
    observe, write, find = case.scenario
    assert observe["expectRows"] == [{"id": 1, "owner": "Ada", "balance": "100.00", "version": 1}]
    # The write step carries the structured keyed buffer: a single keyed UPDATE of
    # account 1 (no row-carried version — the advance derives from the observing
    # find). Its call presents nothing; the dependent find's Flush presents it.
    (instruction,) = write["write"]
    assert instruction["mutation"] == "amend"
    assert instruction["entity"] == "parallax.compatibility.Account"
    assert instruction["row"] == {"id": 1, "balance": "175.00"}
    assert "statements" not in write and write["databaseCalls"] == 0
    assert find["flush"][0]["sql"]["postgres"].startswith("update px.account set")
    assert "objectQuery" in find
    # The dependent find asserts the flushed new balance/version (the RYOW observable).
    assert find["expectRows"] == [{"id": 1, "owner": "Ada", "balance": "175.00", "version": 2}]
    assert_judged(case)


def test_read_your_own_writes_delete_scenario_observes_absence(corpus_case) -> None:
    # m-unit-work-006: an OBSERVING find, then a committed DELETE of that observed
    # row, then a dependent find that MUST observe the row's ABSENCE
    # (read-your-own-writes for DELETE; `m-concurrency`'s prior-observation rule).
    case = corpus_case("m-unit-work-006-ryow-delete.yaml")
    observe, write, find = case.scenario
    assert observe["expectRows"] == [{"id": 3, "owner": "Grace", "balance": "10.00", "version": 1}]
    # The keyed DELETE of account 3 is gated on the observed version under the
    # case's default preference (the observation licenses the write; the gate
    # follows the target's own Effective Concurrency Strategy).
    (instruction,) = write["write"]
    assert instruction["mutation"] == "delete"
    assert instruction["entity"] == "parallax.compatibility.Account"
    assert instruction["row"] == {"id": 3}
    assert "statements" not in write and write["databaseCalls"] == 0
    assert (
        find["flush"][0]["sql"]["postgres"] == "delete from px.account where id = ? and version = ?"
    )
    # The dependent find returns ZERO rows — the deletion is visible.
    assert find["expectRows"] == []
    assert_judged(case)


def test_insert_update_combining_scenario_emits_exactly_one_insert(corpus_case) -> None:
    # m-unit-work-008: a buffered insert + a buffered update of the same new object
    # COMBINE into exactly ONE INSERT with the final values — no intervening UPDATE.
    case = corpus_case("m-unit-work-008-insert-update-combining.yaml")
    write = case.scenario[0]
    assert "write" in write
    (statement,) = write["statements"]
    sql = statement["sql"]["postgres"]
    assert sql.startswith("insert into px.account") and "amend" not in sql
    # The single INSERT carries the FINAL (post-combine) balance, not the initial one.
    assert statement["binds"] == [8, "Turing", "99.00", 1]
    assert_judged(case)


# --- refusals, every one of them before a database exists -------------------


def test_a_scenario_with_no_steps_is_refused(damaged_case) -> None:
    case = damaged_case("m-unit-work-005-ryow-update.yaml")
    case.when["scenario"] = []
    with pytest.raises(CaseFailure, match="has no steps"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_a_step_database_call_mismatch_is_refused(damaged_case) -> None:
    # Corrupt a step's declared databaseCalls so it no longer matches the golden SQL
    # statement count it lists.
    case = damaged_case("m-unit-work-005-ryow-update.yaml")
    case.when["scenario"][0]["databaseCalls"] += 1
    with pytest.raises(CaseFailure, match="declares databaseCalls"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_a_case_level_database_call_mismatch_is_refused(damaged_case) -> None:
    case = damaged_case("m-unit-work-005-ryow-update.yaml")
    case.then["databaseCalls"] += 1
    with pytest.raises(CaseFailure, match="scenario steps total"):
        assert_unit_work_scenario(case, RefusingProvider())


# --- each statement at the step whose call presented it ---------------------
#
# m-unit-work-005 is observe find, keyed update, dependent find: the update's
# statement belongs to the dependent find's `flush`.

_PRESENTED = "m-unit-work-005-ryow-update.yaml"


def test_a_keyed_write_before_its_groups_last_step_lists_no_statements(damaged_case) -> None:
    case = damaged_case(_PRESENTED)
    _observe, write, find = case.when["scenario"]
    write["statements"] = find.pop("flush")
    write["databaseCalls"], find["databaseCalls"] = 1, 1
    with pytest.raises(CaseFailure, match=r"scenario\[1\] lists 1 golden statement"):
        assert_judged(case)


def test_a_keyed_write_ending_an_abandoned_group_lists_no_statements(damaged_case) -> None:
    case = damaged_case("m-unit-work-002-rollback-discards-writes.yaml")
    _observe, write, find, _after = case.when["scenario"]
    write["statements"] = find.pop("flush")
    write["databaseCalls"], find["databaseCalls"] = 1, 1
    case.when["scenario"].remove(find)
    case.then["databaseCalls"] = 3
    with pytest.raises(CaseFailure, match=r"scenario\[1\] .* which its callback abandons"):
        assert_judged(case)


def test_an_ungrouped_keyed_write_that_rolls_back_lists_no_statements(damaged_case) -> None:
    case = damaged_case("m-unit-work-011-rollback-discards-insert.yaml")
    write = case.when["scenario"][0]
    write["statements"] = [
        {
            "sql": {
                "postgres": "insert into px.account(id, owner, balance, version) "
                "values (?, ?, ?, ?)"
            },
            "binds": [7, "Newton", "5.00", 1],
        }
    ]
    write["databaseCalls"] = 1
    case.then["databaseCalls"] = 2
    with pytest.raises(CaseFailure, match=r"scenario\[0\] .* still buffered"):
        assert_judged(case)


def test_a_find_its_groups_pending_writes_reach_lists_their_flush(damaged_case) -> None:
    case = damaged_case(_PRESENTED)
    find = case.when["scenario"][2]
    del find["flush"]
    find["databaseCalls"] = 1
    case.then["databaseCalls"] = 2
    with pytest.raises(CaseFailure, match=r"scenario\[2\] lists no `flush`"):
        assert_judged(case)


def test_a_find_with_nothing_pending_lists_no_flush(damaged_case) -> None:
    case = damaged_case(_PRESENTED)
    observe, _write, find = case.when["scenario"]
    observe["flush"] = find["flush"]
    observe["databaseCalls"] = 2
    case.then["databaseCalls"] = 4
    with pytest.raises(CaseFailure, match=r"scenario\[0\] lists a `flush`"):
        assert_judged(case)


def test_a_reservation_is_presented_at_its_own_writes_call(damaged_case) -> None:
    # A native key reservation runs at the insert's own call, so placement passes
    # over it on a keyed write step before its group's last.
    reservation = damaged_case("m-pk-gen-004-sequence-single.yaml").then["statements"][0]
    case = damaged_case(_PRESENTED)
    write = case.when["scenario"][1]
    write["statements"] = [{**reservation, "sql": {"postgres": reservation["sql"]["postgres"]}}]
    write["databaseCalls"] = 1
    case.then["databaseCalls"] = 4
    assert_judged(case)


def test_a_step_golden_must_be_canonical(damaged_case) -> None:
    case = damaged_case("m-concurrency-001-no-op-update-no-dml.yaml")
    case.when["scenario"][0]["statements"][0]["sql"]["postgres"] = "SELECT t0.id FROM px.account t0"
    with pytest.raises(CaseFailure, match="not canonical"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_a_step_on_reference_must_name_an_earlier_step(damaged_case) -> None:
    # `on` names EARLIER steps on every kind of step that carries one, so the bound
    # is decided before execution rather than by whichever owner reached the step.
    case = damaged_case("m-snapshot-read-010-mutation-has-no-writeback.yaml")
    mutate = next(step for step in case.scenario if step.get("action") == "mutate")
    mutate["on"] = len(case.scenario)
    with pytest.raises(CaseFailure, match="not a real EARLIER step"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_a_settling_writes_on_reference_is_bounded_by_the_same_rule(damaged_case) -> None:
    # A write's `on` is the find it settles against, which is still an index into
    # the steps before it: the bound is one rule over every kind of step, and
    # compilation must not address a step the case never authored. WHICH find it
    # may name is the document's own rule, asked of the whole corpus elsewhere.
    case = damaged_case(
        "m-unit-work-015-close-settles-against-the-milestone-its-own-find-observed.yaml"
    )
    case.when["scenario"][2]["write"][0]["on"] = len(case.scenario)
    with pytest.raises(CaseFailure, match="not a real EARLIER step"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_an_action_on_requires_one_earlier_source(damaged_case) -> None:
    case = damaged_case("m-snapshot-read-010-mutation-has-no-writeback.yaml")
    mutate = next(step for step in case.scenario if step.get("action") == "mutate")
    mutate["on"] = [0, 0]
    with pytest.raises(CaseFailure, match="not a real EARLIER step"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_an_action_that_publishes_no_rows_cannot_declare_a_row_observable(
    damaged_case,
) -> None:
    """A verb that publishes nothing has nothing to compare, so a claim about its
    rows is refused rather than skipped.

    Grading one would mean reading what an earlier read retained without a verb
    that publishes a derived value. Refusing it keeps that boundary from being
    reintroduced by a future case. A `mutate` is the exception: when it declares
    `expectRows`, the row observation oracle derives and publishes its Wire copy.
    """
    case = damaged_case("m-snapshot-read-010-mutation-has-no-writeback.yaml")
    source = case.scenario[0]
    mutate = next(step for step in case.scenario if step.get("action") == "mutate")
    mutate["action"] = "amend"
    mutate["expectRows"] = list(source["expectRows"])
    with pytest.raises(CaseFailure, match="only the actions that always publish rows"):
        assert_unit_work_scenario(case, RefusingProvider())


def test_an_observable_a_verb_may_not_declare_is_refused_before_its_anchor_is_bounded(
    damaged_case,
) -> None:
    """A step told which observables its verb admits is not also told that one of
    them names the wrong step.

    Whether a key belongs on this kind of step at all precedes whether its value
    is in range: bounding the anchor first would answer a question the step was
    never entitled to ask, and hide the defect that makes the other moot.
    """
    case = damaged_case("m-snapshot-read-010-mutation-has-no-writeback.yaml")
    mutate = next(step for step in case.scenario if step.get("action") == "mutate")
    mutate["sameObjectAs"] = len(case.scenario)
    with pytest.raises(CaseFailure, match="only the actions that always publish rows"):
        assert_unit_work_scenario(case, RefusingProvider())


# --- the coverage reads a settled step's flush owes ---------------------------
#
# The corpus carries no step whose flush reaches the coverage of several objects,
# so these vary m-unit-work-015 over objects of its own model: each finds the
# head rectangle `[January, June)` of one position and amends it from March
# onward, so its write defers and reads one uncovered part, `[June, infinity)`.
# A covered write instead stays inside the head, settles at planning, and ends
# any run of shared reads (`m-case-format` *Resolving reads a write owes*).

_HEAD = ("2024-01-01T00:00:00.000000Z", "2024-06-01T00:00:00.000000Z")
_KNOWN = "2024-04-01T00:00:00.000000Z"
_AT = "2024-10-01T00:00:00.000000Z"
_CLOSE = (
    "update px.position set out_z = ? where pos_id = ? and thru_z = ? and out_z = ? and in_z = ?"
)
_OPEN = "insert into px.position(pos_id, acct_num, val, from_z, thru_z, in_z, out_z) values "
_TUPLE = "(?, ?, ?, ?, ?, ?, ?)"


def _reaching(key: int) -> tuple[dict, list[dict]]:
    """A write past the head, closing it and the tail its flush reads."""
    entry = {
        "mutation": "amend",
        "on": 0,
        "entity": "parallax.compatibility.Position",
        "row": {"id": key, "value": "150.00"},
        "validFrom": "2024-03-01T00:00:00.000000Z",
        "at": _AT,
    }
    statements = [
        {"sql": {"postgres": _CLOSE}, "binds": [_AT, key, _HEAD[1], "infinity", _KNOWN]},
        {"sql": {"postgres": _CLOSE}, "binds": [_AT, key, "infinity", "infinity", _KNOWN]},
        {
            "sql": {"postgres": _OPEN + ", ".join([_TUPLE] * 2)},
            "binds": [
                *(key, "A", "100.00", _HEAD[0], "2024-03-01T00:00:00.000000Z", _AT, "infinity"),
                *(key, "A", "150.00", "2024-03-01T00:00:00.000000Z", "infinity", _AT, "infinity"),
            ],
        },
    ]
    return entry, statements


def _covered(key: int) -> tuple[dict, list[dict]]:
    """A write inside the head, which the find observed whole."""
    entry = {
        "mutation": "amendUntil",
        "on": 0,
        "entity": "parallax.compatibility.Position",
        "row": {"id": key, "value": "150.00"},
        "validFrom": "2024-03-01T00:00:00.000000Z",
        "until": "2024-05-01T00:00:00.000000Z",
        "at": _AT,
    }
    statements = [
        {"sql": {"postgres": _CLOSE}, "binds": [_AT, key, _HEAD[1], "infinity", _KNOWN]},
        {
            "sql": {"postgres": _OPEN + ", ".join([_TUPLE] * 3)},
            "binds": [
                *(key, "A", "100.00", _HEAD[0], "2024-03-01T00:00:00.000000Z", _AT, "infinity"),
                *(
                    key,
                    "A",
                    "150.00",
                    "2024-03-01T00:00:00.000000Z",
                    "2024-05-01T00:00:00.000000Z",
                    _AT,
                    "infinity",
                ),
                *(key, "A", "100.00", "2024-05-01T00:00:00.000000Z", _HEAD[1], _AT, "infinity"),
            ],
        },
    ]
    return entry, statements


def _empty(key: int) -> tuple[dict, list[dict]]:
    """An amendment assigning nothing, which is dropped before it settles."""
    entry = {
        "mutation": "amend",
        "entity": "parallax.compatibility.Position",
        "row": {"id": key},
        "validFrom": "2024-03-01T00:00:00.000000Z",
        "at": _AT,
    }
    return entry, []


def _settled_step_case(damaged_case, writes: list, coverage_reads: int):
    """m-unit-work-015 varied into one find of every written position's head and
    one settled step writing ``writes`` in order, declaring ``coverage_reads``."""
    case = damaged_case(
        "m-unit-work-015-close-settles-against-the-milestone-its-own-find-observed.yaml"
    )
    find, _tail_find, write = case.when["scenario"]
    keys = range(1, len(writes) + 1)
    find["expectRows"] = [
        {
            "pos_id": key,
            "acct_num": "A",
            "val": "100.00",
            "from_z": _HEAD[0],
            "thru_z": _HEAD[1],
            "in_z": _KNOWN,
            "out_z": "infinity",
        }
        for key in keys
    ]
    authored = [shape(key) for shape, key in zip(writes, keys, strict=True)]
    write["write"] = [entry for entry, _ in authored]
    write["statements"] = [statement for _, statements in authored for statement in statements]
    write["databaseCalls"] = len(write["statements"]) + coverage_reads
    case.when["scenario"] = [find, write]
    case.then["databaseCalls"] = find["databaseCalls"] + write["databaseCalls"]
    return case


@pytest.mark.parametrize(
    ("writes", "reads"),
    [
        ([_reaching], 1),
        ([_reaching] * 2, 1),
        ([_reaching] * 32, 1),
        ([_reaching] * 33, 2),
        ([_reaching] * 64, 2),
        ([_reaching] * 65, 3),
        ([_reaching, _reaching, _covered], 1),
        ([_reaching, _covered, _reaching], 2),
        ([_reaching, _empty, _reaching], 1),
        ([_covered, _covered], 0),
    ],
    ids=[
        "alone",
        "two-share",
        "thirty-two-share",
        "thirty-three-start-another",
        "sixty-four-fill-two",
        "sixty-five-start-a-third",
        "covered-after-the-run",
        "covered-between-ends-the-run",
        "an-empty-amendment-between-ends-no-run",
        "all-covered",
    ],
)
def test_a_settled_steps_deferred_writes_owe_the_reads_their_shared_spans_make(
    damaged_case, writes, reads
) -> None:
    assert_judged(_settled_step_case(damaged_case, writes, reads))


@pytest.mark.parametrize(
    ("writes", "reads"),
    [([_reaching] * 2, 2), ([_reaching] * 33, 1), ([_reaching, _covered, _reaching], 1)],
    ids=["one-per-object", "past-the-span-bound", "across-a-planned-write"],
)
def test_a_settled_step_declaring_reads_its_spans_do_not_make_is_refused(
    damaged_case, writes, reads
) -> None:
    with pytest.raises(CaseFailure, match="declares databaseCalls"):
        assert_judged(_settled_step_case(damaged_case, writes, reads))


def test_deferred_writes_one_flush_settles_from_several_steps_are_refused(damaged_case) -> None:
    # Both steps buffer into the group's pre-commit flush, which the later step
    # presents with its one shared read, counted over each step's own buffer.
    case = _settled_step_case(damaged_case, [_reaching] * 2, 1)
    find, write = case.when["scenario"]
    later = {**write, "write": [write["write"][1]]}
    write["write"] = [write["write"][0]]
    del write["statements"]
    write["databaseCalls"] = 0
    case.when["scenario"] = [find, write, later]
    with pytest.raises(CaseFailure, match="into one flush"):
        assert_judged(case)
