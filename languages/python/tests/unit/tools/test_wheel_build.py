from __future__ import annotations

import json
import os
import platform
import shutil
import subprocess
import sys
from io import StringIO
from pathlib import Path
from typing import Any
from urllib.error import URLError

import pytest
import yaml

import wheel_build


def _no_delay(seconds: float) -> None:
    assert seconds >= 0


def test_every_supported_runtime_has_the_complete_native_platform_matrix() -> None:
    cells = wheel_build.matrix()
    expected = {
        "manylinux2014-x86_64",
        "manylinux_2_28-aarch64",
        "macos-arm64",
        "windows-amd64",
    }
    assert len(cells) == 8
    for runtime in ("3.14", "3.15"):
        assert {cell["id"] for cell in cells if cell["python"] == runtime} == expected
    arm_linux = [
        cell for cell in cells if cell["platform"] == "linux" and cell["arch"] == "aarch64"
    ]
    assert all(cell["runner"] == "ubuntu-24.04-arm" for cell in arm_linux)


def _workflow(name: str) -> Any:
    return yaml.safe_load((wheel_build.REPO / ".github/workflows" / name).read_text())


@pytest.mark.parametrize(
    ("caller", "targets"),
    [
        ("ci.yml", {"manylinux2014-x86_64", "manylinux_2_28-aarch64", "windows-amd64"}),
        ("wheel-refresh.yml", {target["id"] for target in wheel_build.targets()}),
        ("release.yml", {target["id"] for target in wheel_build.targets()}),
    ],
)
def test_the_targets_a_caller_builds_are_the_targets_its_verdict_requires(
    tmp_path: Path, caller: str, targets: set[str]
) -> None:
    wheels = _workflow("wheels.yml")
    # PyYAML reads the key `on` as a boolean.
    default = wheels[True]["workflow_call"]["inputs"]["selection"]["default"]
    selection = _workflow(caller)["jobs"]["wheels"].get("with", {}).get("selection", default)
    (tmp_path / "languages/python").mkdir(parents=True)
    (tmp_path / "languages/python/tools").symlink_to(wheel_build.PY_ROOT / "tools")
    run, jobs, outputs = (tmp_path / name for name in ("run.json", "jobs.json", "outputs"))
    run.write_text('{"id": 42, "run_attempt": 1}')
    jobs.write_text('{"jobs": []}')
    python = tmp_path / "python"
    python.write_text(
        "#!/bin/sh\n"
        'case "$*" in\n'
        "  *--newest-postgres*) echo 18.6;;\n"
        f'  *wheel_evidence.py*) exec "{sys.executable}" "$@" --run "{run}" --jobs "{jobs}";;\n'
        f'  *) exec "{sys.executable}" "$@";;\n'
        "esac\n"
    )
    python.chmod(0o755)
    (tmp_path / "git").write_text("#!/bin/sh\necho source\n")
    (tmp_path / "git").chmod(0o755)

    def run_step(job: str, script: str) -> int:
        step = next(step for step in wheels["jobs"][job]["steps"] if script in step.get("run", ""))
        assert step["env"]["SELECTION"] == "${{ inputs.selection }}"
        return subprocess.run(
            ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
            cwd=tmp_path,
            env={
                **os.environ,
                "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
                "GITHUB_OUTPUT": str(outputs),
                "GITHUB_REPOSITORY": "owner/repo",
                "GITHUB_RUN_ID": "42",
                "GITHUB_RUN_ATTEMPT": "1",
                "SELECTION": selection,
                "SOURCE_SHA": "source",
            },
            capture_output=True,
        ).returncode

    assert run_step("prepare", "wheel_build.py --matrix") == 0
    matrix = json.loads(outputs.read_text().splitlines()[0].removeprefix("matrix="))["include"]
    built = {(cell["id"], cell["python"]) for cell in matrix}
    assert {target for target, _ in built} == targets

    assert run_step("verdict", "wheel_evidence.py") == 1
    manifest = tmp_path / "languages/python/reports/wheel-summary/manifest.json"
    assert set(json.loads(manifest.read_text())["findings"]) == {
        f"{target}/{minor}: expected one target record, found 0" for target, minor in built
    }


@pytest.mark.parametrize("version", ["0.1.0", "0.1.9"])
def test_a_release_before_a_retirement_still_covers_the_retired_targets(version: str) -> None:
    current = {cell["id"] for cell in wheel_build.matrix()}
    retired = {"musllinux-x86_64", "musllinux-aarch64", "macos-x86_64"}
    cells = wheel_build.release_matrix(version)
    assert len(cells) == 14
    assert {cell["id"] for cell in cells} == current | retired


@pytest.mark.parametrize("version", ["0.2.0", "0.2.7", "0.10.0"])
def test_a_release_from_the_retiring_minor_onward_covers_only_current_targets(
    version: str,
) -> None:
    assert wheel_build.release_matrix(version) == wheel_build.matrix()


def test_an_emulated_linux_arm_build_is_refused_before_building(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    monkeypatch.setattr(platform, "system", lambda: "Linux")
    monkeypatch.setattr(platform, "machine", lambda: "x86_64")
    target = next(
        target for target in wheel_build.targets() if target["id"] == "manylinux_2_28-aarch64"
    )
    with pytest.raises(ValueError, match="native aarch64 runner required"):
        wheel_build.build(target["id"], "3.15", tmp_path / "cell", "18.6")


def test_a_transient_release_feed_failure_retries_without_changing_the_selected_version(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    attempts: list[str] = []

    def response(url: str, *, timeout: int) -> StringIO:
        attempts.append(url)
        assert timeout > 0
        if len(attempts) == 1:
            raise URLError("temporary TLS timeout")
        return StringIO('[{"major": "18", "latestMinor": "6"}]')

    monkeypatch.setattr(wheel_build.urllib.request, "urlopen", response)
    monkeypatch.setattr(wheel_build.time, "sleep", _no_delay)
    assert wheel_build.newest_postgres() == "18.6"
    assert len(attempts) == 2


def test_a_persistent_release_feed_failure_never_supplies_a_fallback_version(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    attempts: list[str] = []

    def unavailable(url: str, *, timeout: int) -> StringIO:
        attempts.append(url)
        assert timeout > 0
        raise URLError("unavailable release feed")

    monkeypatch.setattr(wheel_build.urllib.request, "urlopen", unavailable)
    monkeypatch.setattr(wheel_build.time, "sleep", _no_delay)
    with pytest.raises(URLError, match="unavailable release feed"):
        wheel_build.newest_postgres()
    assert len(attempts) == 3


def test_workflow_preparation_stops_before_publishing_an_empty_postgres_version(
    tmp_path: Path,
) -> None:
    workflow = yaml.safe_load((wheel_build.REPO / ".github/workflows/wheels.yml").read_text())
    step = next(step for step in workflow["jobs"]["prepare"]["steps"] if step.get("id") == "matrix")
    python = tmp_path / "python"
    python.write_text(
        "#!/bin/sh\n"
        'case "$*" in\n'
        "  *--newest-postgres*) exit 23;;\n"
        "  *--matrix*) echo '{\"include\":[]}';;\n"
        "  *) exit 24;;\n"
        "esac\n"
    )
    python.chmod(0o755)
    output = tmp_path / "outputs"
    result = subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
        cwd=wheel_build.REPO,
        env={
            **os.environ,
            "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
            "GITHUB_OUTPUT": str(output),
        },
        capture_output=True,
    )
    assert result.returncode == 23
    assert not output.exists()


def test_shared_preparation_builds_six_production_sdists_and_keeps_conformance_wheel_only(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    commands: list[list[str]] = []

    def record(command: list[str], log: Path, env: dict[str, str]) -> None:
        commands.append(command)

    monkeypatch.setattr(wheel_build, "_run", record)
    monkeypatch.setattr(
        sys, "argv", ["wheel_build", "--prepare-companions", str(tmp_path / "prepared")]
    )
    wheel_build.main()
    sources = [
        command[command.index("--package") + 1] for command in commands if "--sdist" in command
    ]
    wheels = [
        command[command.index("--package") + 1] for command in commands if "--wheel" in command
    ]
    assert set(sources) == {
        "parallax-core",
        "parallax-descriptor",
        "parallax-snapshot",
        "parallax-evolution",
        "parallax-postgres",
        "parallax-aws",
    }
    assert "parallax-conformance" in wheels
    assert "parallax-postgres" not in wheels


@pytest.mark.parametrize("manager", ["dnf", "yum"])
@pytest.mark.parametrize("failures", [0, 1, 2, 3])
def test_libpq_dependency_install_retries_with_fresh_metadata_and_preserves_failure(
    tmp_path: Path, manager: str, failures: int
) -> None:
    executable = tmp_path / manager
    executable.write_text(
        "#!/bin/sh\n"
        "set -eu\n"
        'echo "$*" >> "$STATE/commands"\n'
        'if [ "$1" = clean ]; then\n'
        '    rm "$STATE/repomd.xml"\n'
        "    exit 0\n"
        "fi\n"
        'if [ -f "$STATE/repomd.xml" ]; then\n'
        '    echo "reused broken metadata" >&2\n'
        "    exit 42\n"
        "fi\n"
        "attempt=0\n"
        'if [ -f "$STATE/attempt" ]; then read -r attempt < "$STATE/attempt"; fi\n'
        "attempt=$((attempt + 1))\n"
        'echo "$attempt" > "$STATE/attempt"\n'
        'if [ "$attempt" -le "$FAILURES" ]; then\n'
        '    : > "$STATE/repomd.xml"\n'
        '    echo "repomd.xml parser error: Parse error at line: 1 (Document is empty)" >&2\n'
        "    exit 23\n"
        "fi\n"
    )
    executable.chmod(0o755)
    sleep = tmp_path / "sleep"
    sleep.write_text('#!/bin/sh\necho "sleep $*" >> "$STATE/commands"\n')
    sleep.chmod(0o755)
    for command in ("mktemp", "rm"):
        location = shutil.which(command)
        assert location is not None
        (tmp_path / command).symlink_to(location)
    result = subprocess.run(
        [
            "/bin/sh",
            "-c",
            'script=$1; shift; curl() { echo "downloads reached"; exit 0; }; . "$script"',
            "sh",
            str(wheel_build.PY_ROOT / "tools/build_wheel_libpq.sh"),
            "18.6",
        ],
        env={"PATH": str(tmp_path), "STATE": str(tmp_path), "FAILURES": str(failures)},
        capture_output=True,
        text=True,
        check=False,
    )
    installs = min(failures + 1, 3)
    expected_commands = ["install -y flex bison perl"]
    for _ in range(installs - 1):
        expected_commands.extend(["sleep 5", "clean all", "install -y flex bison perl"])
    assert (tmp_path / "commands").read_text().splitlines() == expected_commands
    assert (tmp_path / "attempt").read_text().strip() == str(installs)
    assert result.returncode == (23 if failures == 3 else 0)
    assert result.stderr.count("Document is empty") == min(failures, 3)
    assert "reused broken metadata" not in result.stderr
    assert ("downloads reached" in result.stdout) == (failures < 3)
