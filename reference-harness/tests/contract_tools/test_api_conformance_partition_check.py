"""The API conformance partition check, run on fixture repositories."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
import yaml

from reference_harness.api_conformance_partition_check import main
from reference_harness.dep_graph_check import parse_profile_envelopes

_CORE = Path(__file__).resolve().parents[3] / "core"
_SLICE = "slice-snapshot-1"
_COVERED = {"typed": "exercised", "wire": "already-covered"}

_CASES: dict[str, dict[str, Any]] = {
    "m-core-001-read": {"shape": "read", "tags": ["m-core"]},
    "m-core-002-joined": {
        "shape": "boundary",
        "lane": "api-conformance",
        "tags": ["m-core", "m-api-conformance"],
    },
    "m-core-003-one-dialect": {
        "shape": "read",
        "tags": ["m-core"],
        "then": {"statements": [{"sql": {"postgres": "select 1"}}]},
    },
    "m-pk-gen-001-other-module": {"shape": "read", "tags": ["m-pk-gen", "m-core"]},
    "m-core-004-feature": {"shape": "read", "tags": ["m-core", "fixture-feature"]},
}
_CLAIMED = ["m-core-001", "m-core-002", "m-core-003", "m-core-004", "m-pk-gen-001"]


class Repository:
    """A repository holding core's contracts, a small corpus and the bindings a test adds."""

    def __init__(self, root: Path) -> None:
        self.root = root
        core = root / "core"
        (core / "spec").mkdir(parents=True)
        (core / "compatibility" / "cases").mkdir(parents=True)
        (root / "languages").mkdir()
        (core / "schemas").symlink_to(_CORE / "schemas")
        (core / "spec" / "modules.md").symlink_to(_CORE / "spec" / "modules.md")
        self.claim()
        for stem, case in _CASES.items():
            self.case(stem, case)

    def claim(self, **capabilities: Any) -> None:
        envelope = parse_profile_envelopes((_CORE / "spec" / "slices.md").read_text())[_SLICE]
        envelope["capabilities"].update(capabilities)
        (self.root / "core" / "spec" / "slices.md").write_text(
            f"```json\n{json.dumps(envelope)}\n```\n"
        )

    def case(self, stem: str, case: dict[str, Any], *, tags: tuple[str, ...] = (_SLICE,)) -> None:
        path = self.root / "core" / "compatibility" / "cases" / f"{stem}.yaml"
        path.write_text(yaml.safe_dump({**case, "tags": [*case["tags"], *tags]}))

    def binding(self, language: str, partition: object | None, **manifest: Any) -> None:
        """Add a binding, committing *partition* as YAML text or as a document."""
        spec = self.root / "languages" / language / "spec"
        spec.mkdir(parents=True)
        (spec / f"{language}.md").write_text(
            f"## Where {language} differs\n\n"
            f"```language-binding\n{json.dumps({'slice': _SLICE, **manifest})}\n```\n"
        )
        if partition is not None:
            text = partition if isinstance(partition, str) else yaml.safe_dump(partition)
            (spec.parent / "api-conformance-partition.yaml").write_text(text)

    def check(self) -> int:
        return main([str(self.root)])


@pytest.fixture
def repository(tmp_path: Path) -> Repository:
    return Repository(tmp_path)


def _partition(*case_ids: str, **placed: object) -> dict[str, object]:
    """Every id covered in Typed, with *placed* overriding by id spelled with underscores."""
    overrides = {case_id.replace("_", "-"): placement for case_id, placement in placed.items()}
    return {**dict.fromkeys(case_ids, _COVERED), **overrides}


def test_a_partition_of_exactly_the_claimed_cases_passes_without_differences(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", _partition(*_CLAIMED))

    assert repository.check() == 0
    assert capsys.readouterr().out == (
        "API conformance partition OK: example places 5 claimed case(s)\n"
    )


@pytest.mark.parametrize(
    ("unclaimed", "dropped"),
    [
        (["m-pk-gen"], ["m-pk-gen-001"]),
        (["fixture-feature"], ["m-core-004"]),
        (["m-pk-gen", "fixture-feature"], ["m-pk-gen-001", "m-core-004"]),
    ],
)
def test_an_unclaimed_module_or_feature_leaves_the_partition(
    unclaimed: list[str],
    dropped: list[str],
    repository: Repository,
    capsys: pytest.CaptureFixture[str],
) -> None:
    kept = [case_id for case_id in _CLAIMED if case_id not in dropped]
    repository.binding("narrow", _partition(*kept), unclaimed=unclaimed)
    repository.binding("wide", _partition(*_CLAIMED), unclaimed=unclaimed)

    assert repository.check() == 1
    captured = capsys.readouterr()
    assert f"narrow places {len(kept)} claimed case(s)" in captured.out
    assert "wide" not in captured.out
    for case_id in dropped:
        assert f"[stale-case] {case_id} is outside the effective claim" in captured.err


@pytest.mark.parametrize("entry", [_SLICE, "m-db-port", "no-such-tag"])
def test_an_unclaimed_entry_outside_the_canonical_claim_narrows_nothing(
    entry: str, repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", {}, unclaimed=[entry])

    assert repository.check() == 1
    captured = capsys.readouterr()
    assert "[unknown-unclaimed-entry]" in captured.err
    assert repr(entry) in captured.err
    assert "example places" not in captured.out


@pytest.mark.parametrize(
    ("stem", "case", "tags"),
    [
        ("m-core-005-unsliced", {"shape": "read", "tags": ["m-core"]}, ()),
        ("m-core-005-other-shape", {"shape": "evolution", "tags": ["m-core"]}, (_SLICE,)),
        ("m-core-005-other-module", {"shape": "read", "tags": ["m-core", "m-sql"]}, (_SLICE,)),
        ("m-core-005-excluded", {"shape": "read", "tags": ["m-core", "left-out"]}, (_SLICE,)),
        (
            "m-core-005-other-dialect-statement",
            {
                "shape": "scenario",
                "tags": ["m-core"],
                "when": {"scenario": [{"statements": [{"sql": {"mariadb": "select 1"}}]}]},
            },
            (_SLICE,),
        ),
        (
            "m-core-005-other-dialect-outcome",
            {
                "shape": "boundary",
                "tags": ["m-core"],
                "then": {"outcome": {"mariadb": "committed"}},
            },
            (_SLICE,),
        ),
        (
            "m-core-005-other-dialect-binding",
            {"shape": "rejected", "tags": ["m-core"], "when": {"binding": {"mariadb": {}}}},
            (_SLICE,),
        ),
    ],
)
def test_each_filter_of_the_canonical_claim_leaves_cases_out(
    stem: str,
    case: dict[str, Any],
    tags: tuple[str, ...],
    repository: Repository,
    capsys: pytest.CaptureFixture[str],
) -> None:
    repository.claim(
        modules=["m-api-conformance", "m-core", "m-pk-gen"],
        caseShapes=["read", "scenario", "boundary", "rejected"],
        caseTags={"include": [_SLICE], "exclude": ["left-out"]},
    )
    repository.case(stem, case, tags=tags)
    repository.binding("example", _partition(*_CLAIMED))

    assert repository.check() == 0, capsys.readouterr().err


def test_a_binding_that_does_not_claim_the_suite_owes_no_partition(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", None, unclaimed=["m-api-conformance"])

    assert repository.check() == 0
    assert "example does not claim the suite" in capsys.readouterr().out


def test_a_partition_without_a_claim_to_the_suite_is_refused(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    kept = [case_id for case_id in _CLAIMED if case_id != "m-core-002"]
    repository.binding("example", _partition(*kept), unclaimed=["m-api-conformance"])

    assert repository.check() == 1
    assert "[unclaimed-suite]" in capsys.readouterr().err


def test_a_suite_claimant_owes_a_partition(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", None)

    assert repository.check() == 1
    assert "[missing-partition] example claims the suite without" in capsys.readouterr().err


def test_missing_and_stale_cases_are_each_named(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", _partition(*_CLAIMED[1:], "m-core-900"))

    assert repository.check() == 1
    error = capsys.readouterr().err
    assert "[missing-case] claimed case m-core-001 is not placed" in error
    assert "[stale-case] m-core-900 is not in the corpus" in error


@pytest.mark.parametrize(
    ("placement", "message"),
    [
        ({"typed": "exercised"}, "at m-core-001: 'wire' is a required property"),
        ({**_COVERED, "json": "exercised"}, "at m-core-001: Additional properties"),
        ({**_COVERED, "wire": "skipped"}, "at m-core-001/wire: 'skipped' is not one of"),
        ({**_COVERED, "wire": "unreachable"}, "at m-core-001/wire: 'unreachable' is not one of"),
        ({**_COVERED, "wire": {"unreachable": ""}}, "at m-core-001/wire/unreachable: ''"),
        ({**_COVERED, "wire": {"skipped": "joins"}}, "at m-core-001/wire: 'unreachable' is a"),
        ("exercised", "at m-core-001: 'exercised' is not of type 'object'"),
    ],
)
def test_an_invalid_placement_is_located(
    placement: object, message: str, repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", _partition(*_CLAIMED, m_core_001=placement))

    assert repository.check() == 1
    assert f"[invalid-partition] {message}" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("text", "message"),
    [
        ("", "at <root>: None is not of type 'object'"),
        ("m-core-001: {typed: exercised, wire: exercised", "cannot parse the partition"),
        ("m-core-1: {typed: exercised, wire: exercised}", "at <root>: 'm-core-1' does not match"),
        (
            "m-core-001: {typed: exercised, wire: exercised}\n"
            "m-core-001: {typed: already-covered, wire: exercised}\n",
            "duplicate key 'm-core-001'",
        ),
        (
            "m-core-001: {typed: exercised, typed: already-covered, wire: exercised}\n",
            "duplicate key 'typed'",
        ),
        (
            "m-core-001: {typed: exercised, wire: exercised}\n"
            "1: {typed: exercised, wire: exercised}\n",
            "at <root>: 1 is not of type 'string'",
        ),
        ("m-core-001: {typed: !!bool exercised, wire: exercised}", "cannot parse the partition"),
        ("m-core-001: {typed: !!timestamp x, wire: exercised}", "cannot parse the partition"),
    ],
)
def test_a_malformed_partition_file_is_refused(
    text: str, message: str, repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", text)
    repository.binding("later", _partition(*_CLAIMED))

    assert repository.check() == 1
    captured = capsys.readouterr()
    assert "[invalid-partition]" in captured.err
    assert message in captured.err
    assert "later places 5 claimed case(s)" in captured.out


def test_an_unreachable_reason_names_a_recorded_difference(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    joins = {"unreachable": "joins-pass-the-context"}
    partition = _partition(*_CLAIMED, m_core_002={"typed": joins, "wire": joins})
    recorded = {"joins-pass-the-context": "#where-recorded-differs"}
    repository.binding("recorded", partition, differences=recorded)
    repository.binding("silent", partition)

    assert repository.check() == 1
    captured = capsys.readouterr()
    assert "recorded places 5 claimed case(s)" in captured.out
    assert "(2 problem(s))" in captured.err
    for form in ("typed", "wire"):
        assert (
            f"[unrecorded-difference] m-core-002 is unreachable in {form} for "
            "'joins-pass-the-context'"
        ) in captured.err


def test_a_difference_that_links_to_no_section_is_refused(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", _partition(*_CLAIMED), differences={"joins": "#nowhere"})

    assert repository.check() == 1
    assert "[unresolved-difference]" in capsys.readouterr().err


def test_an_undeclared_slice_is_refused(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.binding("example", _partition(*_CLAIMED), slice="slice-other-1")

    assert repository.check() == 1
    assert "[unknown-slice]" in capsys.readouterr().err


def test_a_language_without_a_binding_is_refused(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    (repository.root / "languages" / "example").mkdir()

    assert repository.check() == 1
    assert "[missing-binding]" in capsys.readouterr().err


def test_a_corpus_that_repeats_a_case_id_is_refused(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    repository.case("m-core-001-again", _CASES["m-core-001-read"])
    repository.binding("example", _partition(*_CLAIMED))

    assert repository.check() == 1
    assert "[corpus] duplicate case ID m-core-001" in capsys.readouterr().err


def test_an_unreadable_claim_is_a_failure(
    repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    (repository.root / "core" / "spec" / "slices.md").write_text("no claim\n")
    repository.binding("example", _partition(*_CLAIMED))

    assert repository.check() == 1
    assert "FAILED: no ```json slice claim found" in capsys.readouterr().err


@pytest.mark.parametrize("arguments", [0, 2])
def test_a_wrong_argument_count_is_a_usage_error(
    arguments: int, repository: Repository, capsys: pytest.CaptureFixture[str]
) -> None:
    assert main([str(repository.root)] * arguments) == 2
    assert "usage:" in capsys.readouterr().err


def test_a_root_that_holds_no_repository_is_a_usage_error(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    assert main([str(tmp_path)]) == 2
    assert "not a directory:" in capsys.readouterr().err
