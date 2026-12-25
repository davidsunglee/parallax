"""API Conformance Suite registry unit tests."""

from __future__ import annotations

import re
from pathlib import Path

import psycopg
import pytest

from parallax.conformance import api_suite, boundary_runner, case_format
from parallax.conformance.api_suite import Exercise, PartitionError, Unreachable
from parallax.conformance.graph_stories import GRAPH_STORIES, graph_story_snippet
from parallax.conformance.read_stories import READ_STORIES, read_story_snippet
from tests._support.case_corpus import case as corpus_case
from tests._support.case_corpus import cases

# A leading-underscore identifier (never a legitimate public-API token): the
# Usage Guide's rendered read/graph story snippets must never expose one (the
# m-inheritance-100 story once leaked `_temporal_as_of_axes`, a
# framework-internal, in a comment). Scoped to the read/graph snippets — the
# write stories' own local `_as_rows` helper is a separate cleanup.
_PRIVATE_NAME = re.compile(r"(?<![\w.])_[A-Za-z][A-Za-z0-9_]*")


def _case(case_id: str) -> case_format.Case:
    return case_format.Case(
        path=Path(f"{case_id}.yaml"),
        case_id=case_id,
        shape="read",
        tags=("m-predicate", "slice-snapshot-1"),
        model="",
        document={},
    )


def _typed(case_id: str) -> Exercise:
    return Exercise(case_id, "typed", ("test_a.py::test_b",))


def test_active_slice_is_non_empty_and_all_snapshot_tagged() -> None:
    active = api_suite.active_slice(cases=cases())
    assert len(active) > 100
    assert all("slice-snapshot-1" in case.tags for case in active)


def test_a_pair_no_registration_names_is_already_covered() -> None:
    placements = api_suite.partition(
        [_case("m-predicate-902"), _case("m-predicate-901")],
        [_typed("m-predicate-901")],
        [Unreachable("m-predicate-901", "wire", "recorded-difference")],
    )

    assert api_suite.render_partition(placements) == (
        "m-predicate-901: {typed: exercised, wire: {unreachable: recorded-difference}}\n"
        "m-predicate-902: {typed: already-covered, wire: already-covered}\n"
    )


@pytest.mark.parametrize(
    ("exercised", "unreached", "message"),
    [
        (
            [_typed("m-predicate-901"), _typed("m-predicate-901")],
            [],
            "m-predicate-901 typed is registered 2 times",
        ),
        (
            [_typed("m-predicate-901")],
            [Unreachable("m-predicate-901", "typed", "recorded-difference")],
            "m-predicate-901 typed is registered 2 times",
        ),
        (
            [_typed("m-predicate-999")],
            [],
            "m-predicate-999 is registered but the claim selects no such case",
        ),
        (
            [Exercise("m-predicate-901", "typed", ())],
            [],
            "m-predicate-901 typed is exercised by no driver",
        ),
        (
            [],
            [Unreachable("m-predicate-999", "wire", "recorded-difference")],
            "m-predicate-999 is registered but the claim selects no such case",
        ),
    ],
    ids=[
        "exercised-twice",
        "exercised-and-unreachable",
        "stale-exercise",
        "driverless-exercise",
        "stale-difference",
    ],
)
def test_a_registration_no_partition_can_place_is_refused(
    exercised: list[Exercise], unreached: list[Unreachable], message: str
) -> None:
    with pytest.raises(PartitionError, match=f"^{re.escape(message)}$"):
        api_suite.partition([_case("m-predicate-901")], exercised, unreached)


def _rendered(corpus: list[case_format.Case]) -> str:
    selected = api_suite.authored_slice(cases=corpus)
    return api_suite.render_partition(
        api_suite.partition(
            selected, api_suite.exercises(selected), api_suite.unreachable(selected)
        )
    )


def test_a_libpq_without_pipelines_renders_the_same_partition(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    corpus = cases()
    monkeypatch.setattr(psycopg.capabilities, "has_pipeline", lambda: True)
    with_pipelines = _rendered(corpus)
    monkeypatch.setattr(psycopg.capabilities, "has_pipeline", lambda: False)

    authored = {case.case_id for case in api_suite.authored_slice(cases=corpus)}
    assert authored - {case.case_id for case in api_suite.active_slice(cases=corpus)}
    assert _rendered(corpus) == with_pipelines


def test_the_partition_does_not_depend_on_corpus_order() -> None:
    corpus = cases()
    assert _rendered(corpus[::-1]) == _rendered(corpus)


def test_a_case_allocating_ahead_of_its_insert_is_unreachable_in_both_forms() -> None:
    ahead = corpus_case("m-pk-gen-025")
    assert boundary_runner.allocates_ahead(ahead)
    assert not any(exercise.case_id == ahead.case_id for exercise in api_suite.exercises([ahead]))
    assert [
        entry.form for entry in api_suite.unreachable([ahead]) if entry.case_id == ahead.case_id
    ] == ["typed", "wire"]


def test_read_and_graph_story_snippets_render_no_private_name() -> None:
    # Regression guard: a read/graph
    # story's rendered Usage Guide source is the SAME public surface the suite
    # executes — it must never leak a framework-internal `_`-prefixed name.
    for story in READ_STORIES:
        assert not _PRIVATE_NAME.search(read_story_snippet(story)), story.case_id
    for story in GRAPH_STORIES:
        assert not _PRIVATE_NAME.search(graph_story_snippet(story)), story.case_id


def test_example_and_recipe_ids_are_unique() -> None:
    ids = [example.case_id for example in api_suite.EXAMPLES]
    ids.extend(recipe.recipe_id for recipe in api_suite.RECIPES)
    assert len(set(ids)) == len(ids)
