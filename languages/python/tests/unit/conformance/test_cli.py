"""``parallax-conformance`` CLI tests: in-process wire surface + subprocess smoke."""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

from parallax.conformance import adapter, case_format, cli
from tests._support.repo import validate_adapter_envelope

_READ_CASE = str(case_format.default_cases_dir() / "m-predicate-002-eq.yaml")


def _run(capsys: pytest.CaptureFixture[str], argv: list[str]) -> tuple[int, dict[str, Any]]:
    code = cli.main(argv)
    out = capsys.readouterr().out
    return code, json.loads(out)


def test_compile_claimed_case_emits_exit_0(capsys: pytest.CaptureFixture[str]) -> None:
    code, envelope = _run(capsys, ["compile", "--case", _READ_CASE, "--dialect", "postgres"])
    assert code == 0
    assert envelope["status"] == "ok"
    assert envelope["command"] == "compile"


def test_run_unknown_profile_exit_10(capsys: pytest.CaptureFixture[str]) -> None:
    # `run` selects an adapter configuration rather than a dialect, so the filter
    # that used to reject an out-of-claim dialect rejects an undeclared profile —
    # Docker-free, before any container is provisioned and before the case is read.
    code, envelope = _run(capsys, ["run", "--case", _READ_CASE, "--profile", "mariadb-full"])
    assert code == 10
    assert envelope["status"] == "unsupported"
    assert envelope["diagnostics"][0]["code"] == "unsupported-profile"


def test_run_rejected_case_never_provisions_a_container(
    capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    # A `rejected`-shape `run` is provisioning-free by contract
    # (m-conformance-adapter): it must never construct a
    # `Provisioner` (Docker), so the shape's short-circuit is proven
    # structurally here rather than merely by exit code — a construction that
    # raises fails loudly if the CLI's dispatch order regresses back to
    # provisioning-before-shape-check.
    from parallax.conformance import provision

    def _refuse(_self: object) -> None:
        raise AssertionError("a rejected-case run must not construct a Provisioner")

    # Patched on the class the declared profile holds, not on the name the module
    # binds: the profile resolves to the class object itself, so rebinding
    # `provision.Provisioner` would leave the lane reaching the real one.
    monkeypatch.setattr(provision.Provisioner, "__init__", _refuse)
    rejected_case = str(
        case_format.default_cases_dir() / "m-inheritance-040-rejected-narrow-outside-position.yaml"
    )
    code, envelope = _run(capsys, ["run", "--case", rejected_case, "--profile", "pg-full"])
    assert code == 0
    validate_adapter_envelope(envelope)
    assert envelope["status"] == "ok"
    assert envelope["profile"] == "pg-full"
    assert envelope["dialect"] == "postgres"
    assert envelope["emissions"] == []
    assert envelope["observations"]["rejectedRule"] == "narrow-outside-position"
    assert envelope["observations"]["databaseCalls"] == 0


def test_compile_unsupported_dialect_exit_10(capsys: pytest.CaptureFixture[str]) -> None:
    code, envelope = _run(capsys, ["compile", "--case", _READ_CASE, "--dialect", "mariadb"])
    assert code == 10
    assert envelope["status"] == "unsupported"


def test_unreadable_case_exit_2(capsys: pytest.CaptureFixture[str]) -> None:
    code, envelope = _run(
        capsys, ["run", "--case", "/nonexistent/missing.yaml", "--profile", "pg-full"]
    )
    assert code == 2
    validate_adapter_envelope(envelope)
    assert envelope["status"] == "error"
    assert envelope["diagnostics"][0]["code"] == "unreadable-case"


@pytest.mark.parametrize(
    "argv", [["compile", "--dialect", "postgres"], ["run", "--profile", "pg-full"]]
)
def test_a_case_outside_the_corpus_exit_2(
    capsys: pytest.CaptureFixture[str], tmp_path: Path, argv: list[str]
) -> None:
    elsewhere = tmp_path / "m-predicate-002-eq.yaml"
    shutil.copyfile(_READ_CASE, elsewhere)
    beside = case_format.find_repo_root() / "core" / "compatibility" / "models" / "account.yaml"
    for case_path in (elsewhere, beside):
        code, envelope = _run(capsys, [*argv, "--case", str(case_path)])
        assert code == 2
        validate_adapter_envelope(envelope)
        assert envelope["status"] == "error"
        assert envelope["diagnostics"][0]["code"] == "unreadable-case"
        assert "not beneath core/compatibility/cases" in envelope["diagnostics"][0]["message"]


@pytest.mark.parametrize(
    "argv", [["compile", "--dialect", "postgres"], ["run", "--profile", "pg-full"]]
)
def test_a_corpus_file_without_a_yaml_suffix_exit_2(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    argv: list[str],
) -> None:
    corpus = tmp_path / "core" / "compatibility" / "cases"
    corpus.mkdir(parents=True)
    backup = corpus / "m-predicate-002-eq.yaml.bak"
    shutil.copyfile(_READ_CASE, backup)
    monkeypatch.chdir(tmp_path)
    code, envelope = _run(capsys, [*argv, "--case", str(backup)])
    assert code == 2
    validate_adapter_envelope(envelope)
    assert envelope["status"] == "error"
    assert envelope["diagnostics"][0]["code"] == "unreadable-case"
    assert "not a `.yaml` or `.yml` file" in envelope["diagnostics"][0]["message"]


def test_missing_subcommand_is_a_usage_error() -> None:
    with pytest.raises(SystemExit) as excinfo:
        cli.main([])
    assert excinfo.value.code == 2


def test_describe_subprocess_smoke() -> None:
    executable = shutil.which("parallax-conformance")
    assert executable is not None, "the parallax-conformance console script must be installed"
    result = subprocess.run([executable, "describe"], capture_output=True, text=True, check=False)
    assert result.returncode == 0, result.stderr
    envelope = json.loads(result.stdout)
    validate_adapter_envelope(envelope)
    assert envelope == adapter.describe()
