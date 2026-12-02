"""API Conformance Suite machinery unit tests."""

from __future__ import annotations

import re
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import cast

import psycopg
import pytest

from parallax.conformance import api_suite, boundary_runner, case_format, write_value_runner
from parallax.conformance.api_suite import Example, Skip, SkipFamily
from parallax.conformance.graph_stories import GRAPH_STORIES, graph_story_snippet
from parallax.conformance.read_stories import READ_STORIES, read_story_snippet
from parallax.core._formation_profile import BUILTIN_MANIFEST
from parallax.core.internal.base import UsageError
from parallax.descriptor import validate_inheritance_families
from tests._support.case_corpus import cases

# A leading-underscore identifier (never a legitimate public-API token): the
# Usage Guide's rendered read/graph story snippets must never expose one (the
# m-inheritance-100 story once leaked `_temporal_as_of_axes`, a
# framework-internal, in a comment). Scoped to the read/graph snippets — the
# write stories' own local `_as_rows` helper is a separate cleanup.
_PRIVATE_NAME = re.compile(r"(?<![\w.])_[A-Za-z][A-Za-z0-9_]*")


def _case(case_id: str, module: str, shape: str = "read") -> case_format.Case:
    return case_format.Case(
        path=Path(f"{case_id}.yaml"),
        case_id=case_id,
        shape=shape,
        tags=(module, "slice-snapshot-1"),
        model="",
        document={},
    )


def _derived(case: case_format.Case) -> bool:
    return any(family.selects(case) for family in api_suite.SKIP_FAMILIES)


def test_active_slice_is_non_empty_and_all_snapshot_tagged() -> None:
    active = api_suite.active_slice(cases=cases())
    assert len(active) > 100
    assert all("slice-snapshot-1" in case.tags for case in active)


def test_build_skips_covers_cases_without_examples() -> None:
    # With one synthetic example, the families and registries cover every other
    # active case EXCEPT cases whose module carries no broad bucket entry, whose
    # traits no family derives, and whose own id the case-scoped registry does
    # not name: a bucket-free module's cases are covered only by a real example,
    # a derived reason, or their own case-scoped skip, never a generic module
    # reason.
    active = api_suite.active_slice(cases=cases())
    examples = [Example(active[0].case_id, "t", "snippet")]
    skips = api_suite.build_skips(active, examples)
    skipped_ids = {skip.case_id for skip in skips}
    assert active[0].case_id not in skipped_ids
    assert all(skip.reason for skip in skips)
    uncovered = {
        case.case_id
        for case in active
        if case.case_id != active[0].case_id and case.case_id not in skipped_ids
    }
    assert uncovered == {
        case.case_id
        for case in active
        if case.primary_module not in api_suite.SKIP_REASONS
        and case.case_id not in api_suite.CASE_SKIP_REASONS
        and not _derived(case)
        and case.case_id != active[0].case_id
    }


def test_a_libpq_without_pipelines_partitions_the_narrowed_slice_cleanly(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(psycopg.capabilities, "has_pipeline", lambda: False)
    corpus = cases()
    report = api_suite.partition_report(cases=corpus)
    assert report.ok, report.errors
    narrowed = {case.case_id for case in api_suite.authored_slice(cases=corpus)} - report.active
    assert narrowed
    assert narrowed <= api_suite.CASE_SKIP_REASONS.keys()


def test_build_skips_uses_the_reviewed_registry_reason() -> None:
    active = [_case("m-predicate-900", "m-predicate")]
    skips = api_suite.build_skips(active, [], {"m-predicate": "reviewed reason"})
    assert skips == [Skip("m-predicate-900", "reviewed reason")]


def test_unclassified_active_case_is_not_silently_skipped() -> None:
    # A case whose module is absent from the registry gets no skip, so the
    # partition flags it as covered-by-neither — forcing a human to classify it
    # rather than minting a generic reason.
    active = [_case("m-ghost-900", "m-ghost")]
    skips = api_suite.build_skips(active, [], {"m-predicate": "r"})
    assert skips == []
    report = api_suite.compute_partition(frozenset({"m-ghost-900"}), [], skips)
    assert not report.ok
    assert any("covered by neither" in error for error in report.errors)


def test_stale_registry_entry_absent_from_slice_is_flagged() -> None:
    active = [_case("m-predicate-900", "m-predicate")]
    stale = api_suite.stale_skip_reasons(active, [], {"m-predicate": "r", "m-gone": "r2"})
    assert any("m-gone" in error for error in stale)
    assert not any("m-predicate" in error for error in stale)


def test_fully_exercised_module_makes_its_registry_entry_stale() -> None:
    active = [_case("m-predicate-900", "m-predicate")]
    examples = [Example("m-predicate-900", "t", "s")]
    stale = api_suite.stale_skip_reasons(active, examples, {"m-predicate": "r"})
    assert any("m-predicate" in error for error in stale)


# Modules with NO broad SKIP_REASONS bucket: each of their active cases is
# covered by a real example, a derived family reason, or its own case-scoped
# entry, never by a module-wide reason. A case that loses its example falls to
# the family that derives it, if one does, and otherwise fails the partition.
_BUCKET_FREE_MODULES: frozenset[str] = frozenset(
    {
        "m-auto-retry",
        "m-relationship",
        "m-execution-lifecycle",
        "m-execution-authority",
        "m-read-delivery",
        "m-execution",
        "m-edit",
        "m-unit-work",
        "m-navigate",
        "m-read-planning",
        "m-snapshot-read",
        "m-value-object",
        "m-inheritance",
        "m-metamodel",
        "m-pk-gen",
    }
)


def test_registry_classifies_every_active_module_without_stale_entries() -> None:
    # The committed registries are reconciled against the live corpus: every
    # active module is covered by the module registry except the bucket-free
    # modules above, and no entry or family names nothing.
    active = api_suite.authored_slice(cases=cases())
    modules = {case.primary_module for case in active}
    assert modules - set(api_suite.SKIP_REASONS) == _BUCKET_FREE_MODULES
    exercised = {example.case_id for example in api_suite.EXAMPLES}
    for case in active:
        if case.primary_module in _BUCKET_FREE_MODULES:
            assert (
                case.case_id in exercised
                or case.case_id in api_suite.CASE_SKIP_REASONS
                or _derived(case)
            ), case.case_id
    assert api_suite.stale_skip_reasons(active, api_suite.EXAMPLES) == []


def test_a_derived_reason_precedes_both_registries_and_yields_to_an_example() -> None:
    derived = [_case("m-predicate-900", "m-predicate"), _case("m-predicate-901", "m-predicate")]
    family = SkipFamily("every case", lambda case: True, "derived reason")
    skips = api_suite.build_skips(
        derived,
        [Example("m-predicate-901", "t", "s")],
        {"m-predicate": "module reason"},
        {"m-predicate-900": "case reason"},
        (family,),
    )
    assert skips == [Skip("m-predicate-900", "derived reason")]


def test_a_family_deriving_no_unexercised_case_is_stale() -> None:
    selected = [_case("m-predicate-900", "m-predicate", shape="boundary")]
    boundary = SkipFamily("boundary", lambda case: case.shape == "boundary", "r")
    empty = SkipFamily("rejected", lambda case: case.shape == "rejected", "r")
    stale = api_suite.stale_skip_reasons(selected, [], {}, {}, (boundary, empty))
    assert stale == ["stale skip family 'rejected': derives no un-exercised selected case"]
    exercised = api_suite.stale_skip_reasons(
        selected, [Example("m-predicate-900", "t", "s")], {}, {}, (boundary,)
    )
    assert exercised == ["stale skip family 'boundary': derives no un-exercised selected case"]


def test_a_case_entry_a_family_derives_is_stale() -> None:
    selected = [_case("m-predicate-900", "m-predicate", shape="boundary")]
    boundary = SkipFamily("boundary", lambda case: case.shape == "boundary", "r")
    stale = api_suite.stale_skip_reasons(selected, [], {}, {"m-predicate-900": "r"}, (boundary,))
    assert stale == [
        "stale case-skip entry 'm-predicate-900': the 'boundary' family derives its reason"
    ]


def test_a_module_entry_whose_cases_a_family_derives_is_stale() -> None:
    selected = [_case("m-predicate-900", "m-predicate", shape="boundary")]
    boundary = SkipFamily("boundary", lambda case: case.shape == "boundary", "r")
    stale = api_suite.stale_skip_reasons(selected, [], {"m-predicate": "r"}, {}, (boundary,))
    assert stale == ["stale skip-registry entry 'm-predicate': names no un-exercised selected case"]


def _when(case: case_format.Case) -> Mapping[str, object]:
    when = case.document.get("when")
    return cast("Mapping[str, object]", when) if isinstance(when, Mapping) else {}


def _rejected_rule(case: case_format.Case) -> object:
    return cast("Mapping[str, object]", case.document["then"]).get("rejectedRule")


def _descriptor_family_refusal(case: case_format.Case) -> str | None:
    try:
        validate_inheritance_families(cast("Mapping[str, object]", _when(case)["model"]))
    except UsageError as refusal:
        return refusal.code
    return None


def _hands_a_value(case: case_format.Case) -> bool:
    """A scenario with a step carrying the `value` provenance token, which the
    case schema admits on keyed write action steps alone."""
    steps = _when(case).get("scenario")
    return (
        case.shape == "scenario"
        and isinstance(steps, list)
        and any(
            isinstance(step, Mapping) and "value" in step for step in cast("list[object]", steps)
        )
    )


def _ids(selected: list[case_format.Case]) -> set[str]:
    return {case.case_id for case in selected}


def _graded_by_owner(owner: str) -> Callable[[list[case_format.Case]], set[str]]:
    """The `when.model` rejects whose rule ``owner`` owns in the formation
    manifest, plus, for the inheritance owner, those the raw-descriptor family
    check refuses ahead of formation."""
    (entry,) = (entry for entry in BUILTIN_MANIFEST.entries if entry.owner == owner)

    def owned(case: case_format.Case) -> bool:
        if case.shape != "rejected" or "model" not in _when(case):
            return False
        rule = _rejected_rule(case)
        if rule in entry.issue_codes:
            return True
        return owner == "m-inheritance" and _descriptor_family_refusal(case) == rule

    return lambda corpus: {case.case_id for case in corpus if owned(case)}


# What the runner or rule owner each family's reason names grades, restated
# independently of the family's own predicate.
_GRADED_BY: dict[str, Callable[[list[case_format.Case]], set[str]]] = {
    "boundary shape": lambda corpus: _ids(boundary_runner.reachable_boundary_cases(corpus)),
    "when.concurrency": lambda corpus: {
        case.case_id
        for case in corpus
        if case.shape in ("error", "concurrencySuccess") and "concurrency" in _when(case)
    },
    "when.sharingScope": lambda corpus: {
        case.case_id for case in corpus if case.shape == "read" and "sharingScope" in _when(case)
    },
    "when.stream": lambda corpus: {
        case.case_id for case in corpus if case.shape == "read" and "stream" in _when(case)
    },
    "keyed write action steps": lambda corpus: (
        _ids(write_value_runner.reachable_write_value_cases(corpus))
        & _ids([case for case in corpus if _hands_a_value(case)])
    ),
    "m-metamodel model refusal": _graded_by_owner("m-metamodel"),
    "m-inheritance model refusal": _graded_by_owner("m-inheritance"),
    "m-pk-gen model refusal": _graded_by_owner("m-pk-gen"),
    "m-relationship model refusal": _graded_by_owner("m-relationship"),
    "m-storage-layout model refusal": _graded_by_owner("m-storage-layout"),
}


def test_each_skip_family_selects_only_cases_its_named_grader_grades() -> None:
    active = api_suite.active_slice(cases=cases())
    assert [family.trait for family in api_suite.SKIP_FAMILIES] == list(_GRADED_BY)
    for family in api_suite.SKIP_FAMILIES:
        selected = {case.case_id for case in active if family.selects(case)}
        assert selected, family.trait
        assert selected <= _GRADED_BY[family.trait](active), family.trait


@pytest.mark.parametrize(
    ("shape", "when", "rule", "selected"),
    [
        ("rejected", {"model": {}}, "inheritance-cycle", True),
        ("rejected", {"objectQuery": {}}, "inheritance-cycle", False),
        ("read", {"model": {}}, "inheritance-cycle", False),
        ("rejected", {"model": {}}, "metamodel-primary-key-missing", False),
    ],
)
def test_a_model_refusal_family_selects_only_its_owners_refused_model_declaration(
    shape: str, when: dict[str, object], rule: str, selected: bool
) -> None:
    (family,) = (
        family
        for family in api_suite.SKIP_FAMILIES
        if family.trait == "m-inheritance model refusal"
    )
    case = case_format.Case(
        path=Path("m-inheritance-900.yaml"),
        case_id="m-inheritance-900",
        shape=shape,
        tags=("m-inheritance", "slice-snapshot-1"),
        model="",
        document={"when": when, "then": {"rejectedRule": rule}},
    )
    assert family.selects(case) is selected


def test_skip_families_select_disjoint_cases() -> None:
    for case in api_suite.authored_slice(cases=cases()):
        selecting = [family.trait for family in api_suite.SKIP_FAMILIES if family.selects(case)]
        assert len(selecting) <= 1, (case.case_id, selecting)


def test_partition_report_surfaces_stale_registry_entries(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    tampered = {**api_suite.SKIP_REASONS, "m-not-in-slice": "bogus reason"}
    monkeypatch.setattr(api_suite, "SKIP_REASONS", tampered)
    report = api_suite.partition_report(cases=cases())
    assert not report.ok
    assert any("m-not-in-slice" in error for error in report.errors)


def test_compute_partition_happy_path() -> None:
    active = frozenset({"m-a-001", "m-b-002"})
    report = api_suite.compute_partition(
        active,
        [Example("m-a-001", "t", "s")],
        [Skip("m-b-002", "reason")],
    )
    assert report.ok
    assert report.exercised == {"m-a-001"}
    assert report.skipped == {"m-b-002"}


def test_compute_partition_flags_stale_exercised() -> None:
    report = api_suite.compute_partition(
        frozenset({"m-a-001"}), [Example("m-ghost-999", "t", "s")], [Skip("m-a-001", "r")]
    )
    assert any("stale exercised" in error for error in report.errors)


def test_compute_partition_flags_stale_skipped() -> None:
    report = api_suite.compute_partition(
        frozenset({"m-a-001"}),
        [Example("m-a-001", "t", "s")],
        [Skip("m-ghost-999", "r")],
    )
    assert any("stale skipped" in error for error in report.errors)


def test_compute_partition_flags_empty_reason() -> None:
    report = api_suite.compute_partition(frozenset({"m-a-001"}), [], [Skip("m-a-001", "   ")])
    assert any("empty skip reason" in error for error in report.errors)


def test_compute_partition_flags_overlap() -> None:
    report = api_suite.compute_partition(
        frozenset({"m-a-001"}),
        [Example("m-a-001", "t", "s")],
        [Skip("m-a-001", "r")],
    )
    assert any("both exercised and skipped" in error for error in report.errors)


def test_compute_partition_flags_uncovered_case() -> None:
    report = api_suite.compute_partition(frozenset({"m-a-001", "m-b-002"}), [], [])
    assert not report.ok
    assert any("covered by neither" in error for error in report.errors)


def test_read_and_graph_story_snippets_render_no_private_name() -> None:
    # Regression guard: a read/graph
    # story's rendered Usage Guide source is the SAME public surface the suite
    # executes — it must never leak a framework-internal `_`-prefixed name.
    for story in READ_STORIES:
        assert not _PRIVATE_NAME.search(read_story_snippet(story)), story.case_id
    for story in GRAPH_STORIES:
        assert not _PRIVATE_NAME.search(graph_story_snippet(story)), story.case_id


def test_dropping_a_write_example_fails_the_partition() -> None:
    # m-unit-work has no broad module bucket, so a case no skip family derives
    # that loses its example is covered by NEITHER registry and the partition
    # fails — never silently reclassified under a coalescing-witness reason.
    # m-unit-work-001 (unlike -005/-006/-009) carries no CASE_SKIP_REASONS entry
    # of its own, so dropping IT is the honest regression probe.
    slimmed = [example for example in api_suite.EXAMPLES if example.case_id != "m-unit-work-001"]
    report = api_suite.partition_report(cases=cases(), examples=slimmed)
    assert not report.ok
    assert any(
        "covered by neither" in error and "m-unit-work-001" in error for error in report.errors
    )
