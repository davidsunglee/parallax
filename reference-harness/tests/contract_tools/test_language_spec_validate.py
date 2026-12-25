"""Docker-free tests for the completed language-spec validator."""

from __future__ import annotations

import json
import shutil
from pathlib import Path
from typing import Any

import pytest
import yaml

from reference_harness.dep_graph_check import parse_profile_envelopes
from reference_harness.language_spec_validate import main, validate_language_spec
from reference_harness.schemas import registry_for

_TESTS_ROOT = Path(__file__).resolve().parents[1]
_REPO_ROOT = _TESTS_ROOT.parents[1]
_SPEC_DIR = _REPO_ROOT / "core" / "spec"
_FIXTURES = _TESTS_ROOT / "fixtures" / "language-specs"
_VALID_MANIFEST = '{"slice":"slice-snapshot-1"}'


def _spec_with_manifest(tmp_path: Path, manifest: str, *, old: str = "", new: str = "") -> Path:
    spec = (_FIXTURES / "valid-snapshot.md").read_text(encoding="utf-8")
    assert spec.count(_VALID_MANIFEST) == 1
    spec = spec.replace(_VALID_MANIFEST, manifest)
    if old:
        assert spec.count(old) == 1
        spec = spec.replace(old, new)
    path = tmp_path / "binding.md"
    path.write_text(spec, encoding="utf-8")
    return path


def _canonical_capabilities() -> dict[str, Any]:
    envelope = parse_profile_envelopes((_SPEC_DIR / "slices.md").read_text())["slice-snapshot-1"]
    return envelope["capabilities"]


def _contracts_with_focused_corpus(tmp_path: Path, **capabilities: Any) -> Path:
    """A contract tree over the focused corpus whose claim overrides *capabilities*."""
    envelope = parse_profile_envelopes((_SPEC_DIR / "slices.md").read_text())["slice-snapshot-1"]
    envelope["capabilities"].update(capabilities)
    contracts = tmp_path / "contracts"
    spec_dir = contracts / "spec"
    spec_dir.mkdir(parents=True)
    (spec_dir / "slices.md").write_text("```json\n" + json.dumps(envelope) + "\n```\n")
    for name in ("modules.md", "language-spec-template.md"):
        (spec_dir / name).symlink_to(_SPEC_DIR / name)
    (contracts / "schemas").symlink_to(_SPEC_DIR.parent / "schemas")
    (contracts / "compatibility").symlink_to(_FIXTURES / "corpus")
    return spec_dir


@pytest.mark.parametrize(
    ("fixture", "slice_tag", "lifecycle"),
    [
        ("valid-snapshot.md", "slice-snapshot-1", "snapshot"),
    ],
)
def test_valid_completed_specs_pass(
    fixture: str,
    slice_tag: str,
    lifecycle: str,
    capsys: pytest.CaptureFixture[str],
) -> None:
    spec_path = _FIXTURES / fixture

    rc = main([str(spec_path), str(_SPEC_DIR)])

    assert rc == 0
    assert capsys.readouterr().out == (
        f"language spec OK: {spec_path} ({slice_tag}, {lifecycle} lifecycle)\n"
    )


@pytest.mark.parametrize(
    "manifest",
    [
        '{"slice":"slice-snapshot-1","unclaimed":[]}',
        '{"slice":"slice-snapshot-1","unclaimed":["m-pk-gen","m-schema-delta"]}',
        # Claimed modules depend on m-core; the list follows cases, not the graph.
        '{"slice":"slice-snapshot-1","unclaimed":["m-core"]}',
        json.dumps(
            {"slice": "slice-snapshot-1", "unclaimed": _canonical_capabilities()["modules"]}
        ),
    ],
)
def test_unclaimed_modules_of_the_canonical_claim_are_accepted(
    manifest: str, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    spec_path = _spec_with_manifest(tmp_path, manifest)

    rc = main([str(spec_path), str(_SPEC_DIR)])

    assert rc == 0, capsys.readouterr().err
    assert "(slice-snapshot-1, snapshot lifecycle)" in capsys.readouterr().out


def test_an_unclaimed_module_still_owes_its_topology_row(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    spec_path = _spec_with_manifest(
        tmp_path,
        '{"slice":"slice-snapshot-1","unclaimed":["m-pk-gen"]}',
        old="| `m-pk-gen` | `pk-gen` |\n",
    )

    rc = main([str(spec_path), str(_SPEC_DIR)])

    assert rc == 1
    assert (
        "[missing-source-module] source-enforcement topology has no row for m-pk-gen"
        in capsys.readouterr().err
    )


@pytest.mark.parametrize(
    ("entry", "message"),
    [
        ("m-perf-bench", "unclaimed module 'm-perf-bench' is not in the canonical claim"),
        ("m-db-port", "unclaimed module 'm-db-port' is not in the canonical claim"),
        ("slice-snapshot-1", "unclaimed entry 'slice-snapshot-1' names a slice"),
        ("no-such-tag", "unclaimed feature tag 'no-such-tag' is carried by no member case"),
    ],
)
def test_an_unclaimed_entry_outside_the_canonical_claim_is_refused(
    entry: str, message: str, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    manifest = json.dumps({"slice": "slice-snapshot-1", "unclaimed": [entry]})
    spec_path = _spec_with_manifest(tmp_path, manifest)

    rc = main([str(spec_path), str(_SPEC_DIR)])

    assert rc == 1
    error = capsys.readouterr().err
    assert "[unknown-unclaimed-entry]" in error
    assert message in error


@pytest.mark.parametrize(
    ("entry", "accepted"),
    [
        ("fixture-member-feature", True),
        # The corpus reads YAML 1.2 core, where a bare `on` is a string, not true.
        ("on", True),
        ("fixture-unsliced-feature", False),
        ("fixture-shape-filtered-feature", False),
        ("fixture-module-filtered-feature", False),
    ],
)
def test_an_unclaimed_feature_tag_must_be_carried_by_a_member_case(
    entry: str, accepted: bool, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    shapes = [shape for shape in _canonical_capabilities()["caseShapes"] if shape != "boundary"]
    spec_dir = _contracts_with_focused_corpus(tmp_path, caseShapes=shapes)
    manifest = json.dumps({"slice": "slice-snapshot-1", "unclaimed": ["m-pk-gen", entry]})
    spec_path = _spec_with_manifest(tmp_path, manifest)

    rc = main([str(spec_path), str(spec_dir)])

    error = capsys.readouterr().err
    if accepted:
        assert rc == 0, error
    else:
        assert rc == 1
        assert (
            f"[unknown-unclaimed-entry] unclaimed feature tag {entry!r} is carried by no "
            "member case of 'slice-snapshot-1'"
        ) in error


def test_a_feature_tag_the_canonical_claim_excludes_cannot_be_unclaimed(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    spec_dir = _contracts_with_focused_corpus(
        tmp_path,
        caseTags={"include": ["slice-snapshot-1"], "exclude": ["fixture-member-feature"]},
    )
    manifest = '{"slice":"slice-snapshot-1","unclaimed":["fixture-member-feature"]}'
    spec_path = _spec_with_manifest(tmp_path, manifest)

    rc = main([str(spec_path), str(spec_dir)])

    assert rc == 1
    assert (
        "[unknown-unclaimed-entry] unclaimed feature tag 'fixture-member-feature' is carried by "
        "no member case of 'slice-snapshot-1'"
    ) in capsys.readouterr().err


@pytest.mark.parametrize(
    ("link", "problem"),
    [
        ("#1-scope-and-exact-claim", None),
        ("binding.md#1-scope-and-exact-claim", None),
        ("execution.md#transactions", None),
        ("detail/joins.md#passing-a-context", None),
        ("#transactions", "names no heading"),
        ("execution.md#a-comment-in-an-example", "names no heading"),
        ("execution.md", "names no section"),
        ("execution.md#", "names no section"),
        ("missing.md#transactions", "names no page of the binding"),
        ("../outside.md#transactions", "names no page of the binding"),
        ("{binding}/execution.md#transactions", "names no page of the binding"),
        ("limits.yaml#transactions", "names no page of the binding"),
    ],
)
def test_a_recorded_difference_links_to_a_section_of_the_binding(
    link: str, problem: str | None, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    binding = tmp_path / "spec"
    (binding / "detail").mkdir(parents=True)
    page = "# Execution\n\n## Transactions\n\n```sh\n# A comment in an example\n```\n"
    (binding / "execution.md").write_text(page)
    (binding / "detail" / "joins.md").write_text("## Passing a context\n")
    (binding / "limits.yaml").write_text("# Transactions\n")
    (tmp_path / "outside.md").write_text(page)
    link = link.format(binding=binding)
    manifest = json.dumps({"slice": "slice-snapshot-1", "differences": {"joins": link}})
    spec_path = _spec_with_manifest(binding, manifest)

    rc = main([str(spec_path), str(_SPEC_DIR)])

    error = capsys.readouterr().err
    if problem is None:
        assert rc == 0, error
    else:
        assert rc == 1
        assert f"[unresolved-difference] difference 'joins': {link!r} {problem}" in error


def test_focused_invalid_specs_report_the_precise_decision(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    scenarios = yaml.safe_load((_FIXTURES / "invalid-cases.yaml").read_text(encoding="utf-8"))
    assert isinstance(scenarios, list)

    for scenario in scenarios:
        base = (_FIXTURES / scenario["base"]).read_text(encoding="utf-8")
        assert base.count(scenario["old"]) == 1, scenario["name"]
        invalid = base.replace(scenario["old"], scenario["new"])
        spec_path = tmp_path / f"{scenario['name']}.md"
        spec_path.write_text(invalid, encoding="utf-8")

        rc = main([str(spec_path), str(_SPEC_DIR)])

        assert rc == 1, scenario["name"]
        error = capsys.readouterr().err
        assert f"[{scenario['code']}]" in error, (scenario["name"], error)
        assert scenario["message"] in error, (scenario["name"], error)


def test_discovery_validates_every_completed_spec(capsys: pytest.CaptureFixture[str]) -> None:
    rc = main([str(_REPO_ROOT)])

    assert rc == 0
    out = capsys.readouterr().out
    assert f"language spec OK: {_REPO_ROOT / 'languages' / 'python' / 'spec' / 'python.md'}" in out
    assert "language specs OK:" in out


def test_a_language_target_without_a_spec_is_reported(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    (tmp_path / "languages" / "rust" / "spec").mkdir(parents=True)

    rc = main([str(tmp_path)])

    assert rc == 1
    assert "missing language binding:" in capsys.readouterr().err


def test_missing_input_is_a_usage_error(capsys: pytest.CaptureFixture[str]) -> None:
    missing = _FIXTURES / "does-not-exist.md"

    rc = main([str(missing), str(_SPEC_DIR)])

    assert rc == 2
    assert f"not a file: {missing}" in capsys.readouterr().err


def test_a_focused_spec_validates_against_the_contracts_beside_its_core_spec_dir(
    tmp_path: Path,
) -> None:
    contracts = tmp_path / "contracts"
    shutil.copytree(_SPEC_DIR, contracts / "spec")
    (contracts / "schemas").mkdir()
    shutil.copy(
        _SPEC_DIR.parent / "schemas" / "conformance-adapter.schema.json", contracts / "schemas"
    )
    (contracts / "compatibility").symlink_to(_FIXTURES / "corpus")
    manifest = '{"slice":"slice-snapshot-1","unclaimed":["fixture-member-feature"]}'
    spec_path = _spec_with_manifest(tmp_path, manifest)

    assert main([str(spec_path), str(contracts / "spec")]) == 0


def test_a_focused_spec_without_a_corpus_beside_its_core_spec_dir_is_a_usage_error(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    contracts = tmp_path / "contracts"
    (contracts / "spec").mkdir(parents=True)

    rc = main([str(_FIXTURES / "valid-snapshot.md"), str(contracts / "spec")])

    assert rc == 2
    assert f"not a directory: {contracts / 'compatibility'}" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("manifest", "code"),
    [
        ("", "binding-manifest"),
        ('{"slice":', "binding-manifest"),
        ('{"slice":"slice-snapshot-1","slice":"slice-other-1"}', "binding-manifest"),
        ('{"slice":"slice-snapshot-1","unknown":true}', "binding-manifest"),
        ("[]", "binding-manifest"),
        ("{}", "binding-manifest"),
        ('{"slice":null}', "slice-selection"),
        ('{"slice":42}', "slice-selection"),
        ('{"unclaimed":[]}', "binding-manifest"),
        ('{"slice":"slice-snapshot-1","unclaimed":"m-core"}', "unclaimed-selection"),
        ('{"slice":"slice-snapshot-1","unclaimed":null}', "unclaimed-selection"),
        ('{"slice":"slice-snapshot-1","unclaimed":["m-core",42]}', "unclaimed-selection"),
        ('{"slice":"slice-snapshot-1","unclaimed":["m-core","m-core"]}', "unclaimed-selection"),
        ('{"slice":"slice-snapshot-1","differences":["joins"]}', "difference-record"),
        ('{"slice":"slice-snapshot-1","differences":null}', "difference-record"),
        ('{"slice":"slice-snapshot-1","differences":{"joins":null}}', "difference-record"),
        ('{"slice":"slice-snapshot-1","differences":{"Joins pass":"#joins"}}', "difference-record"),
        (
            '{"slice":"slice-snapshot-1","differences":{"joins":"#a","joins":"#b"}}',
            "binding-manifest",
        ),
    ],
)
def test_invalid_binding_manifest(
    manifest: str, code: str, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    path = tmp_path / "binding.md"
    path.write_text(f"```language-binding\n{manifest}\n```\n", encoding="utf-8")
    assert main([str(path), str(_SPEC_DIR)]) == 1
    assert f"[{code}]" in capsys.readouterr().err


@pytest.mark.parametrize("suffix", ["\n```language-binding\n", "\n```language-binding\n{}\n```"])
def test_duplicate_or_unclosed_binding_fences(
    suffix: str, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    path = tmp_path / "binding.md"
    path.write_text(
        '```language-binding\n{"slice":"slice-snapshot-1"}\n```\n' + suffix,
        encoding="utf-8",
    )
    assert main([str(path), str(_SPEC_DIR)]) == 1
    assert "[binding-manifest]" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("mutation", "code"),
    [
        ("schema", "invalid-describe-envelope"),
        ("neither-lifecycle", "lifecycle-incomplete-slice"),
    ],
)
def test_canonical_claim_schema_and_lifecycle_are_still_enforced(mutation: str, code: str) -> None:
    envelope = parse_profile_envelopes((_SPEC_DIR / "slices.md").read_text())["slice-snapshot-1"]
    if mutation == "schema":
        envelope["capabilities"]["unknownCapability"] = None
    else:
        envelope["capabilities"]["modules"].remove("m-snapshot-read")
    schemas, registry = registry_for(_SPEC_DIR)
    issues, _, _ = validate_language_spec(
        (_FIXTURES / "valid-snapshot.md").read_text(),
        _FIXTURES / "valid-snapshot.md",
        "```json\n" + json.dumps(envelope) + "\n```\n",
        (_SPEC_DIR / "modules.md").read_text(),
        (_SPEC_DIR / "language-spec-template.md").read_text(),
        schemas["conformance-adapter.schema.json"],
        registry,
        _SPEC_DIR.parent / "compatibility",
    )
    assert code in {issue.code for issue in issues}


def test_discovery_ignores_supporting_pages(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    spec_dir = tmp_path / "languages" / "example" / "spec"
    spec_dir.mkdir(parents=True)
    (spec_dir / "example.md").write_text((_FIXTURES / "valid-snapshot.md").read_text())
    (spec_dir / "notes.md").write_text("Supporting prose needs no manifest or repeated topology.")
    for relative in (
        "spec/slices.md",
        "spec/modules.md",
        "spec/language-spec-template.md",
        "schemas/conformance-adapter.schema.json",
    ):
        destination = tmp_path / "core" / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_text((_SPEC_DIR.parent / relative).read_text())
    (tmp_path / "core" / "compatibility").symlink_to(_FIXTURES / "corpus")
    assert main([str(tmp_path)]) == 0
    output = capsys.readouterr().out
    assert "1 completed spec(s)" in output
    assert "notes.md" not in output
