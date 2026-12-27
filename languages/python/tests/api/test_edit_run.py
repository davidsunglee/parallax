"""Case-driven API-suite grading for native edited-value derivation."""

from __future__ import annotations

from copy import deepcopy
from dataclasses import replace
from typing import Any, cast

import pytest

from parallax.conformance import case_format, edit_runner, engine
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.edit_models import LEDGER, NOTE_MODEL, Note, NoteMark
from parallax.core import ObjectQuery
from parallax.core.internal.base import UsageError
from parallax.core.internal.db_port import DatabaseAdapter
from parallax.core.internal.dialect import POSTGRES
from parallax.snapshot import ScopedDatabase, TxnContext, connect, pin_of
from tests._support.api_trials import trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_fixtures
from tests._support.db_port import Read, ScriptedAdapter, Transact
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root


def _recorded(adapter: DatabaseAdapter) -> tuple[ScopedDatabase, LifecycleObservation]:
    """A root over ``adapter``, beside the lifecycle that records its Database Calls."""
    observed = LifecycleObservation()
    db = own_root(
        connect(adapter, NOTE_MODEL, lifecycle_provider=observed.provider, binding=TEST_BINDING)
    ).using_database_login()
    return db, observed


def _run(
    case: case_format.Case, adapter: DatabaseAdapter, *beside: ObjectQuery[Note, Note]
) -> edit_runner.Observation:
    """Perform a constructed edit, and each query ``beside`` it, within a transaction."""
    db, observed = _recorded(adapter)

    def edited(tx: TxnContext) -> edit_runner.Observation:
        LEDGER.reset()
        source = edit_runner.constructed_source(case)
        before = edit_runner.probe(source)
        result = source.target.edit(**edit_runner.changes(case))
        for query in beside:
            tx.find(query)
        return edit_runner.observe(source, result, before, observed)

    return db.transact(edited)


def _scripted_run(case: case_format.Case) -> edit_runner.Observation:
    return _run(case, ScriptedAdapter(Transact()))


def _grade(case: case_format.Case, observation: edit_runner.Observation) -> tuple[str, ...]:
    return edit_runner.grade(case, observation, POSTGRES.name)


@pytest.mark.parametrize(
    "case",
    trials(
        "test_edit_run.py::test_constructed_edit_case",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_constructed_edit_case(case: case_format.Case, profile_run: Any) -> None:
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)

    observation = _run(case, profile_run.port)

    assert edit_runner.grade(case, observation, profile_run.port.dialect.name) == ()


def _with_source(case: case_format.Case, **updates: object) -> case_format.Case:
    document = deepcopy(case.document)
    when = cast("dict[str, object]", document["when"])
    edit = cast("dict[str, object]", when["edit"])
    source = cast("dict[str, object]", edit["source"])
    source.update(updates)
    return replace(case, document=document)


def _read_query(case: case_format.Case) -> dict[str, Any]:
    when = cast("dict[str, Any]", case.document["when"])
    return cast("dict[str, Any]", when["edit"]["source"]["objectQuery"])


def _pin_refusal(value: object) -> UsageError:
    with pytest.raises(UsageError) as caught:
        pin_of(value)
    return caught.value


@pytest.mark.parametrize(
    "case",
    trials(
        "test_edit_run.py::test_read_edit_case",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_read_edit_case(case: case_format.Case, profile_run: Any) -> None:
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    db, observed = _recorded(profile_run.port)
    authored = _read_query(case)
    query = Note.where(Note.id == authored["predicate"]["eq"]["value"])
    assert canonical_document(query, NOTE_MODEL) == authored
    root = db.find(query).result()
    source = edit_runner.follow_path(root, case)
    target = source.target
    memo_value = target.title if isinstance(target, Note) else target.label
    LEDGER.reset()
    source.root.remember([source.root.title])
    target.remember([memo_value])
    before = edit_runner.probe(source)

    result = target.edit(**edit_runner.changes(case))
    observation = edit_runner.observe(source, result, before, observed)

    assert edit_runner.grade(case, observation, profile_run.port.dialect.name) == ()
    expected_pin_code = (
        "snapshot-pin-unavailable" if isinstance(target, Note) else "snapshot-node-required"
    )
    source_refusal = _pin_refusal(target)
    result_refusal = _pin_refusal(result)
    assert source_refusal.args == result_refusal.args
    assert result_refusal.code == expected_pin_code


def _with_value(case: case_format.Case, **updates: object) -> case_format.Case:
    document = deepcopy(case.document)
    when = cast("dict[str, object]", document["when"])
    edit = cast("dict[str, object]", when["edit"])
    source = cast("dict[str, object]", edit["source"])
    value = cast("dict[str, object]", source["value"])
    value.update(updates)
    return replace(case, document=document)


def test_constructed_source_rejects_a_read_evidence() -> None:
    case = _with_source(corpus_case("m-edit-001"), origin="read")

    with pytest.raises(ValueError, match="source is not constructed"):
        edit_runner.constructed_source(case)


def test_constructed_source_accepts_native_optional_and_many_occurrences() -> None:
    case = _with_value(corpus_case("m-edit-001"), tag=None, marks=())

    source = cast("Note", edit_runner.constructed_source(case).target)

    assert source.tag is None
    assert source.marks == ()


def test_changes_builds_a_native_many_occurrence_assignment() -> None:
    case = corpus_case("m-edit-009")

    authored = edit_runner.changes(case)
    marks = cast("tuple[NoteMark, ...]", authored["marks"])

    assert tuple(mark.model_dump() for mark in marks) == ({"kind": "x", "weight": 1},)
    assert edit_runner.snippet(case) == 'note.edit(marks=(NoteMark(kind="x", weight=1),))'


@pytest.mark.parametrize(
    ("path", "message"),
    [
        (1, "source path is not a string"),
        ("parallax.compatibility.Other.tag", "does not name Note"),
        ("parallax.compatibility.Note.title", "does not end at an editable value"),
    ],
)
def test_follow_path_rejects_non_editable_targets(path: object, message: str) -> None:
    case = _with_source(corpus_case("m-edit-003"), path=path)

    with pytest.raises(ValueError, match=message):
        edit_runner.constructed_source(case)


def test_grading_rejects_a_constructed_edit_that_reached_the_database() -> None:
    case = corpus_case("m-edit-001")
    adapter = ScriptedAdapter(Transact(Read(rows=[])))

    observation = _run(case, adapter, Note.where(Note.id == 1))

    assert _grade(case, observation) == ("databaseCalls: expected 0, observed 1",)


def test_grading_rejects_a_stale_cache_after_a_change_free_edit() -> None:
    case = corpus_case("m-edit-002")
    observed = _scripted_run(case)
    stale = replace(
        observed,
        derived_cache=replace(observed.derived_cache, evaluations=0),
    )

    assert _grade(case, stale) == ("carry.derivedCache.evaluations: expected 1, observed 0",)


def test_grading_rejects_a_setter_altered_memo_after_a_changed_edit() -> None:
    case = corpus_case("m-edit-001")
    observed = _scripted_run(case)
    intercepted = replace(
        observed,
        auxiliary=replace(observed.auxiliary, identity="distinct", hooks="invoked"),
    )

    assert _grade(case, intercepted) == (
        "carry.auxiliary.identity: expected 'shared', observed 'distinct'",
        "carry.auxiliary.hooks: expected 'none', observed 'invoked'",
    )


def test_grading_rejects_mutation_of_the_containing_entity_source() -> None:
    case = corpus_case("m-edit-003")
    source = edit_runner.constructed_source(case)
    before = edit_runner.probe(source)
    result = source.target.edit(**edit_runner.changes(case))
    cast("dict[str, object]", source.root.__dict__)["body"] = "damaged"

    observation = edit_runner.observe(source, result, before, LifecycleObservation())

    assert _grade(case, observation) == ("source.unchanged: expected True, observed False",)


def test_observe_compares_result_identity_with_the_edit_target() -> None:
    case = corpus_case("m-edit-003")
    source = edit_runner.constructed_source(case)
    before = edit_runner.probe(source)

    observation = edit_runner.observe(source, source.target, before, LifecycleObservation())

    assert observation.distinct is False


def test_grading_reports_every_remaining_observation_mismatch() -> None:
    case = corpus_case("m-edit-001")
    observed = _scripted_run(case)
    mismatched = replace(
        observed,
        result_members={},
        auxiliary=replace(observed.auxiliary, binding="shared"),
        derived_cache=replace(observed.derived_cache, value="stale"),
        source_unchanged=False,
        distinct=False,
        database_calls=1,
    )

    assert _grade(case, mismatched) == (
        "result.members: expected {'id': 1, 'title': 'alpha', 'body': None, "
        "'tag': {'label': 'a', 'weight': 3}, 'marks': []}, observed {}",
        "carry.auxiliary.binding: expected 'independent', observed 'shared'",
        "carry.derivedCache.value: expected 'ALPHA', observed 'stale'",
        "source.unchanged: expected True, observed False",
        "result: edit returned the source object",
        "databaseCalls: expected 0, observed 1",
    )
