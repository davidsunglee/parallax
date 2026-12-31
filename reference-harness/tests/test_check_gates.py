"""Docker-free tests for the blocking check over the verification-command graph."""

from __future__ import annotations

import shutil
from collections.abc import Mapping
from pathlib import Path
from typing import Any

import pytest
import yaml

from reference_harness.check_gates import (
    AGENT_GUIDANCE,
    CI_WORKFLOW,
    OPERATIONAL_MAP,
    SUPPORT_DIRECTORY,
    SURFACES,
    main,
)
from reference_harness.runner_config import NEXTEST, PYTEST, VITEST, read

_GATE_GRAPHS = Path(__file__).parent / "fixtures" / "gate-graphs"
_INVALID_CASES = _GATE_GRAPHS / "invalid-cases.yaml"

_MIRRORED_PYTHON_MAP = Path("languages") / "python" / OPERATIONAL_MAP
_MIRRORED_PYTHON_SPEC = Path("languages") / "python" / "spec" / "python.md"
_MIRRORED_FILES = (
    "justfile",
    str(CI_WORKFLOW),
    AGENT_GUIDANCE,
    OPERATIONAL_MAP,
    str(_MIRRORED_PYTHON_MAP),
    str(_MIRRORED_PYTHON_SPEC),
    f"languages/rust/{OPERATIONAL_MAP}",
    "languages/rust/spec/rust.md",
    "reference-harness/pyproject.toml",
    "languages/python/pyproject.toml",
    "languages/rust/Cargo.toml",
    f"languages/rust/{NEXTEST.configuration_file}",
    f"infra/{VITEST.configuration_file}",
)
_MIRRORED_TEST_ROOT = Path("languages") / "python" / "tests"
_MIRRORED_RUST_TEST_ROOT = Path("languages") / "rust" / "tests"


@pytest.fixture(scope="session")
def conforming_repository(repo_root: Path, tmp_path_factory: pytest.TempPathFactory) -> Path:
    """A scratch repository holding exactly what the gate check reads.

    The check's subject is the tree it runs in, so a drift case has to mutate a
    tree rather than an input. Mirroring the real files rather than authoring a
    miniature repository is what keeps the mutations honest: each one asserts
    that its target text occurs exactly once, so an edit to the real justfile,
    workflow, or runner configuration that invalidates a case fails loudly
    instead of passing over a fixture nobody maintains.
    """
    root = tmp_path_factory.mktemp("conforming-repository")
    for relative in _MIRRORED_FILES:
        destination = root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(repo_root / relative, destination)
    for tests in (root / _MIRRORED_TEST_ROOT, root / _MIRRORED_RUST_TEST_ROOT):
        for directory in (*SURFACES.values(), SUPPORT_DIRECTORY):
            (tests / directory).mkdir(parents=True)
    for name in PYTEST.root_files:
        (root / _MIRRORED_TEST_ROOT / name).touch()
    return root


def _copy(conforming_repository: Path, destination: Path) -> Path:
    shutil.copytree(conforming_repository, destination)
    return destination


def _mutate(root: Path, scenario: Mapping[str, Any]) -> None:
    target = root / scenario["file"]
    base = target.read_text(encoding="utf-8")
    assert base.count(scenario["old"]) == 1, scenario["name"]
    target.write_text(base.replace(scenario["old"], scenario["new"]), encoding="utf-8")


def test_the_mirrored_repository_conforms(
    conforming_repository: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    rc = main([str(conforming_repository)])

    assert rc == 0
    assert "gate check OK" in capsys.readouterr().out


def test_a_language_dbfree_class_command_may_also_run_documentation_examples(
    conforming_repository: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    justfile = (conforming_repository / "justfile").read_text(encoding="utf-8")
    body = justfile.split("\nrust-test-dbfree:\n", 1)[1].split("\n\n", 1)[0]
    assert "cargo llvm-cov nextest --profile dbfree" in body
    assert "cargo test --doc" in body

    rc = main([str(conforming_repository)])

    assert rc == 0
    assert "gate check OK" in capsys.readouterr().out


def test_uv_options_can_precede_the_graph_check_and_cloud_verdict(
    conforming_repository: Path, tmp_path: Path
) -> None:
    root = _copy(conforming_repository, tmp_path / "uv-options")
    _mutate(
        root,
        {
            "name": "explicit-project",
            "file": "justfile",
            "old": "cd {{harness}} && uv run python -m reference_harness.check_gates ..",
            "new": "uv run --project {{harness}} python -m reference_harness.check_gates .",
        },
    )
    _mutate(
        root,
        {
            "name": "frozen",
            "file": CI_WORKFLOW,
            "old": "run: uv run python -m reference_harness.cloud_verdict",
            "new": "run: uv run --frozen python -m reference_harness.cloud_verdict",
        },
    )

    assert main([str(root)]) == 0


def test_each_drift_reports_its_own_code(
    conforming_repository: Path,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    scenarios = yaml.safe_load(_INVALID_CASES.read_text(encoding="utf-8"))
    assert isinstance(scenarios, list)

    for scenario in scenarios:
        root = _copy(conforming_repository, tmp_path / scenario["name"])
        _mutate(root, scenario)

        rc = main([str(root)])

        assert rc == 1, scenario["name"]
        error = capsys.readouterr().err
        assert f"[{scenario['code']}]" in error, (scenario["name"], error)
        assert scenario["message"] in error, (scenario["name"], error)
        expected = scenario.get("problems")
        if expected is not None:
            assert f"FAILED ({expected} problem(s))" in error, (scenario["name"], error)


@pytest.mark.parametrize(
    ("dependency", "owner"),
    [("check-gates", "check-gates"), ("python-check-coverage", "python-coverage-diff")],
)
def test_only_running_a_blocking_command_in_the_complete_aggregate_is_reported(
    conforming_repository: Path,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    dependency: str,
    owner: str,
) -> None:
    root = _copy(conforming_repository, tmp_path / "incomplete-merge")
    path = root / "justfile"
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    for index, line in enumerate(lines):
        if line.startswith("check: "):
            assert dependency in line.split()
            lines[index] = line.replace(f" {dependency}", "")
        elif line.startswith("check-all: "):
            lines[index] = line.replace("check-all:", f"check-all: {dependency}")
    path.write_text("".join(lines), encoding="utf-8")

    assert main([str(root)]) == 1
    assert f"[incomplete-merge-gate] `check` does not run `{owner}`" in capsys.readouterr().err


@pytest.mark.parametrize("prerequisite", ["", " rust-lint"], ids=["unreached", "prerequisite"])
def test_a_base_the_complete_aggregate_reaches_only_through_variants_is_reported(
    conforming_repository: Path,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    prerequisite: str,
) -> None:
    root = _copy(conforming_repository, tmp_path / "base-behind-variants")
    for old, new in (
        (
            "rust-check-static: rust-format-check rust-lint ",
            "rust-check-static: rust-format-check ",
        ),
        ("\nrust-lint-feature-powerset:\n", f"\nrust-lint-feature-powerset:{prerequisite}\n"),
    ):
        _mutate(root, {"name": new, "file": "justfile", "old": old, "new": new})

    assert main([str(root)]) == 1
    assert (
        "[variant-without-a-base] `rust-lint-feature-powerset` has no base in `rust-lint`"
        in capsys.readouterr().err
    )


def test_a_renamed_surface_directory_is_reported(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "renamed-surface")
    (root / _MIRRORED_TEST_ROOT / "dialect").rename(root / _MIRRORED_TEST_ROOT / "dialects")

    rc = main([str(root)])

    assert rc == 1
    error = capsys.readouterr().err
    assert "[missing-surface-directory] `python` has no `dialect/` under tests/" in error
    assert "[unexpected-test-root-entry] `python` holds `dialects` at the root" in error


def test_a_stray_file_at_the_test_root_is_reported(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "stray-root-file")
    (root / _MIRRORED_TEST_ROOT / "helpers.py").touch()

    rc = main([str(root)])

    assert rc == 1
    assert "[unexpected-test-root-entry] `python` holds `helpers.py` at the root" in (
        capsys.readouterr().err
    )


def test_a_scope_without_an_operational_map_is_reported(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "no-operational-map")
    (root / _MIRRORED_PYTHON_MAP).unlink()

    rc = main([str(root)])

    assert rc == 1
    assert f"[doc-missing-operational-map] `python` has no {_MIRRORED_PYTHON_MAP}" in (
        capsys.readouterr().err
    )


def test_navigation_does_not_have_to_mirror_ci_jobs(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "concise-navigation")
    for path in (root / OPERATIONAL_MAP, root / _MIRRORED_PYTHON_MAP):
        path.write_text("# Testing\n\nInspect `just show-gates`.\n", encoding="utf-8")

    assert main([str(root)]) == 0
    assert "gate check OK" in capsys.readouterr().out


def test_a_scope_without_runner_configuration_is_reported(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "no-runner-configuration")
    (root / "reference-harness" / "pyproject.toml").unlink()

    rc = main([str(root)])

    assert rc == 1
    assert "[missing-runner-configuration] `harness` declares a scheduling partition" in (
        capsys.readouterr().err
    )


@pytest.mark.parametrize("content", [None, "not json", '{"name": "dbfree"}'])
def test_an_unreadable_vitest_catalog_is_reported(
    conforming_repository: Path,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    content: str | None,
) -> None:
    root = _copy(conforming_repository, tmp_path / "unreadable-vitest-catalog")
    catalog = root / "infra" / VITEST.configuration_file
    if content is None:
        catalog.unlink()
    else:
        catalog.write_text(content, encoding="utf-8")

    rc = main([str(root)])

    assert rc == 1
    assert "[missing-runner-configuration] `infra` declares a scheduling partition" in (
        capsys.readouterr().err
    )


def test_a_vitest_catalog_names_each_project_and_needs_no_strictness_flag(tmp_path: Path) -> None:
    (tmp_path / VITEST.configuration_file).write_text(
        '[{"name": "dbfree", "include": ["test/**"]}, {"include": ["x"]}, "stray"]',
        encoding="utf-8",
    )

    config = read(tmp_path)

    assert config is not None
    assert config.profile is VITEST
    assert config.catalog == frozenset({"dbfree"})
    assert config.rejects_unknown_classes
    assert config.test_paths == ()


def test_a_pytest_configuration_is_read_before_a_vitest_one(tmp_path: Path) -> None:
    (tmp_path / "pyproject.toml").write_text(
        '[tool.pytest.ini_options]\nmarkers = ["dbfree: x"]\naddopts = "-ra"\n', encoding="utf-8"
    )
    (tmp_path / VITEST.configuration_file).write_text('[{"name": "db"}]', encoding="utf-8")

    config = read(tmp_path)

    assert config is not None
    assert config.profile is PYTEST
    assert config.catalog == frozenset({"dbfree"})
    assert not config.rejects_unknown_classes


@pytest.mark.parametrize("content", [None, "not toml [", "profile = 1\n"])
def test_an_unreadable_nextest_catalog_is_reported(
    conforming_repository: Path,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
    content: str | None,
) -> None:
    root = _copy(conforming_repository, tmp_path / "unreadable-nextest-catalog")
    catalog = root / "languages" / "rust" / NEXTEST.configuration_file
    if content is None:
        catalog.unlink()
    else:
        catalog.write_text(content, encoding="utf-8")

    rc = main([str(root)])

    assert rc == 1
    assert (
        "[missing-runner-configuration] `rust` declares a scheduling partition but rust holds "
        "no readable configuration for any runner this check reads (pytest, vitest, nextest)"
    ) in capsys.readouterr().err


def test_a_nextest_catalog_names_each_profile_and_reads_the_test_root_from_cargo(
    tmp_path: Path,
) -> None:
    (tmp_path / ".config").mkdir()
    (tmp_path / NEXTEST.configuration_file).write_text(
        '[profile.dbfree]\ndefault-filter = "all()"\n[profile.db.junit]\npath = "x.xml"\n',
        encoding="utf-8",
    )
    (tmp_path / "Cargo.toml").write_text(
        '[workspace]\n[workspace.metadata.parallax]\ntest-root = "tests"\n', encoding="utf-8"
    )

    config = read(tmp_path)

    assert config is not None
    assert config.profile is NEXTEST
    assert config.catalog == frozenset({"dbfree", "db"})
    assert config.rejects_unknown_classes
    assert config.test_paths == ("tests",)


@pytest.mark.parametrize(
    "manifest",
    [None, "[workspace]\n", '[workspace.metadata.parallax]\ntest-root = ["tests"]\n'],
    ids=["no-manifest", "no-metadata", "not-a-path"],
)
def test_a_nextest_scope_without_a_declared_test_root_reads_none(
    tmp_path: Path, manifest: str | None
) -> None:
    (tmp_path / ".config").mkdir()
    (tmp_path / NEXTEST.configuration_file).write_text("[profile.dbfree]\n", encoding="utf-8")
    if manifest is not None:
        (tmp_path / "Cargo.toml").write_text(manifest, encoding="utf-8")

    config = read(tmp_path)

    assert config is not None
    assert config.test_paths == ()


def test_a_repository_without_a_ci_workflow_is_reported(
    conforming_repository: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _copy(conforming_repository, tmp_path / "no-workflow")
    (root / CI_WORKFLOW).unlink()

    rc = main([str(root)])

    assert rc == 1
    assert f"[missing-ci-workflow] {CI_WORKFLOW} does not exist" in capsys.readouterr().err


def test_an_unresolvable_graph_is_a_failure_not_a_crash(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    rc = main([str(tmp_path)])

    assert rc == 1
    assert "gate check FAILED" in capsys.readouterr().err


@pytest.mark.parametrize("argv", [[], ["one", "two"]])
def test_a_wrong_argument_count_is_a_usage_error(
    argv: list[str], capsys: pytest.CaptureFixture[str]
) -> None:
    rc = main(argv)

    assert rc == 2
    assert "usage: python -m reference_harness.check_gates" in capsys.readouterr().err


def test_a_missing_root_is_a_usage_error(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    missing = tmp_path / "does-not-exist"

    rc = main([str(missing)])

    assert rc == 2
    assert f"not a directory: {missing}" in capsys.readouterr().err
