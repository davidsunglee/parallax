from __future__ import annotations

import json
import os
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
import yaml

import retry_wheel_refresh as retrying

REPO = Path(__file__).resolve().parents[5]
_RUN = "repos/owner/project/actions/runs/42"
type Document = dict[str, Any]


def _workflow(name: str) -> Any:
    return yaml.safe_load((REPO / ".github/workflows" / name).read_text())


_VERDICT = f"wheels / {_workflow('wheels.yml')['jobs']['verdict']['name']}"


def _ran(name: str, conclusion: str) -> Document:
    return {
        "name": name,
        "status": "completed",
        "conclusion": conclusion,
        "steps": [{"name": "Set up job", "status": "completed", "conclusion": "success"}],
        "runner_id": 1000059707,
        "runner_name": "GitHub Actions 1000059707",
    }


def _unserved(name: str) -> Document:
    return {
        "name": name,
        "status": "completed",
        "conclusion": "cancelled",
        "steps": [],
        "runner_id": 0,
        "runner_name": "",
    }


def _skipped(name: str) -> Document:
    return {
        "name": name,
        "status": "completed",
        "conclusion": "skipped",
        "steps": [],
        "runner_id": None,
        "runner_name": None,
    }


def _attempt(conclusion: str, *jobs: Document) -> tuple[str, Document]:
    return conclusion, {"total_count": len(jobs), "jobs": list(jobs)}


def _starved() -> tuple[str, Document]:
    return _attempt(
        "failure",
        _ran("wheels / prepare", "success"),
        _ran("wheels / wheel (windows-amd64, 3.15)", "success"),
        _unserved("wheels / wheel (macos-arm64, 3.14)"),
        _unserved("wheels / wheel (macos-arm64, 3.15)"),
        _ran(_VERDICT, "failure"),
    )


def _failed() -> tuple[str, Document]:
    return _attempt(
        "failure",
        _ran("wheels / prepare", "success"),
        _ran("wheels / wheel (macos-arm64, 3.14)", "failure"),
        _ran(_VERDICT, "failure"),
    )


def _passed() -> tuple[str, Document]:
    return _attempt("success", _ran("wheels / prepare", "success"), _ran(_VERDICT, "success"))


class _GitHub:
    """One run whose attempts end as given.

    A rerun shows late: the run is seen once more as the attempt before it ended, then once
    as the new attempt running.
    """

    def __init__(self, *attempts: tuple[str, Document]) -> None:
        self.attempts = attempts
        self.current = 1
        self.late: list[tuple[int, str]] = []
        self.reruns = 0
        self.waits: list[float] = []

    def __call__(self, path: str, payload: None = None, method: str = "GET") -> Document | None:
        if (method, path) == ("POST", f"{_RUN}/rerun-failed-jobs"):
            self.reruns += 1
            self.late = [(self.current, "completed"), (self.current + 1, "in_progress")]
            self.current += 1
            return None
        assert method == "GET"
        if path == _RUN:
            attempt, status = self.late.pop(0) if self.late else (self.current, "completed")
            conclusion = self.attempts[attempt - 1][0] if status == "completed" else None
            return {"run_attempt": attempt, "status": status, "conclusion": conclusion}
        assert path == f"{_RUN}/attempts/{self.current}/jobs?per_page=100"
        return self.attempts[self.current - 1][1]


@pytest.fixture
def github(monkeypatch: pytest.MonkeyPatch) -> Callable[..., _GitHub]:
    def install(*attempts: tuple[str, Document]) -> _GitHub:
        served = _GitHub(*attempts)
        monkeypatch.setattr(retrying, "gh_api", served)
        monkeypatch.setattr(retrying.time, "sleep", served.waits.append)
        return served

    return install


@pytest.mark.parametrize(
    ("attempts", "reruns", "outcome"),
    [
        ([_starved(), _passed()], 1, "attempt 2 succeeded"),
        ([_starved(), _starved(), _passed()], 2, "attempt 3 succeeded"),
        ([_starved(), _starved(), _starved()], 2, "is the last"),
        ([_starved(), _failed()], 1, "attempt 2 did not fail for want of a runner alone"),
        ([_failed()], 0, "attempt 1 did not fail for want of a runner alone"),
    ],
)
def test_one_tool_run_sees_a_starved_refresh_through_at_most_three_attempts(
    github: Callable[..., _GitHub],
    attempts: list[tuple[str, Document]],
    reruns: int,
    outcome: str,
) -> None:
    served = github(*attempts)
    assert outcome in retrying.retry("owner/project", "42")
    assert served.reruns == reruns
    assert len(served.waits) == 2 * reruns
    assert all(seconds > 0 for seconds in served.waits)


def test_an_attempt_someone_else_started_ends_the_retry(github: Callable[..., _GitHub]) -> None:
    served = github(_starved(), _starved())
    served.current = 2
    assert "replaced" in retrying.retry("owner/project", "42")
    assert served.reruns == 0


def _judge(conclusion: str, listing: Document) -> bool:
    return retrying.starved({"conclusion": conclusion}, listing)


def test_a_preparation_that_got_no_runner_is_starved_with_the_wheels_skipped_behind_it() -> None:
    assert _judge(
        *_attempt(
            "failure",
            _unserved("wheels / prepare"),
            _skipped("wheels / wheel"),
            _ran(_VERDICT, "failure"),
        )
    )


@pytest.mark.parametrize(
    "change",
    [
        {"steps": [{"name": "Set up job"}]},
        {"runner_id": 1000059707},
        {"conclusion": "failure"},
        {"conclusion": "timed_out"},
    ],
)
def test_a_job_that_had_a_runner_or_ended_otherwise_is_not_starved(change: Document) -> None:
    conclusion, listing = _starved()
    assert _judge(conclusion, listing)
    listing["jobs"][2].update(change)
    assert not _judge(conclusion, listing)


@pytest.mark.parametrize("job", [1, 2, 4], ids=["passed", "starved", "verdict"])
@pytest.mark.parametrize("field", ["name", "status", "conclusion", "steps", "runner_id"])
def test_a_job_of_any_kind_that_lacks_a_field_allows_no_rerun(job: int, field: str) -> None:
    conclusion, listing = _starved()
    del listing["jobs"][job][field]
    assert not _judge(conclusion, listing)


@pytest.mark.parametrize("job", [1, 2, 4], ids=["passed", "starved", "verdict"])
@pytest.mark.parametrize(
    "change",
    [
        {"status": "in_progress"},
        {"name": None},
        {"conclusion": None},
        {"steps": None},
        {"runner_id": False},
        {"runner_id": "0"},
    ],
    ids=str,
)
def test_a_job_that_misstates_a_field_allows_no_rerun(job: int, change: Document) -> None:
    conclusion, listing = _starved()
    listing["jobs"][job].update(change)
    assert not _judge(conclusion, listing)


@pytest.mark.parametrize("conclusion", ["cancelled", "timed_out", "success", None])
def test_only_a_failed_run_is_starved(conclusion: Any) -> None:
    assert not _judge(conclusion, _starved()[1])


def test_a_failure_beside_a_starved_job_is_not_starved() -> None:
    conclusion, listing = _starved()
    listing["jobs"][1]["conclusion"] = "failure"
    assert not _judge(conclusion, listing)


def test_a_verdict_that_failed_alone_is_not_starved() -> None:
    assert not _judge(
        *_attempt("failure", _ran("wheels / prepare", "success"), _ran(_VERDICT, "failure"))
    )


def test_an_incomplete_job_listing_is_not_starved() -> None:
    conclusion, listing = _starved()
    listing["total_count"] += 1
    assert not _judge(conclusion, listing)


def test_the_workflow_follows_the_refresh_alone_and_may_write_nothing_but_actions() -> None:
    workflow = _workflow("wheel-refresh-retry.yml")
    # PyYAML reads the key `on` as a boolean.
    assert workflow[True] == {
        "workflow_run": {
            "workflows": [_workflow("wheel-refresh.yml")["name"]],
            "types": ["completed"],
        }
    }
    (job,) = workflow["jobs"].values()
    assert workflow["permissions"] == {"contents": "read"}
    assert job["permissions"] == {"contents": "read", "actions": "write"}


def test_the_workflow_step_runs_the_failed_jobs_again_through_gh(tmp_path: Path) -> None:
    (job,) = _workflow("wheel-refresh-retry.yml")["jobs"].values()
    step = next(step for step in job["steps"] if "run" in step)
    supplied = {"${{ github.token }}": "job-token", "${{ github.event.workflow_run.id }}": "42"}
    answers: Document = {}
    for number, (conclusion, listing) in enumerate((_starved(), _passed()), start=1):
        run = {"run_attempt": number, "status": "completed", "conclusion": conclusion}
        answers[str(number)] = {_RUN: run, f"{_RUN}/attempts/{number}/jobs?per_page=100": listing}
    (tmp_path / "answers.json").write_text(json.dumps(answers))
    gh = tmp_path / "gh"
    gh.write_text(
        f"#!{sys.executable}\n"
        "import json, os, sys\n"
        "from pathlib import Path\n"
        "here = Path(__file__).parent\n"
        "reruns = here / 'reruns'\n"
        "command, path, flag, method = sys.argv[1:]\n"
        "assert (command, flag) == ('api', '--method')\n"
        "assert os.environ['GH_TOKEN'] == 'job-token'\n"
        "if method == 'POST':\n"
        "    with reruns.open('a') as log:\n"
        "        log.write(path + '\\n')\n"
        "    print('{}')\n"
        "else:\n"
        "    attempt = 1 + (len(reruns.read_text().splitlines()) if reruns.exists() else 0)\n"
        "    answers = json.loads((here / 'answers.json').read_text())\n"
        "    print(json.dumps(answers[str(attempt)][path]))\n"
    )
    gh.chmod(0o755)
    (tmp_path / "python").symlink_to(sys.executable)
    result = subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
        cwd=REPO,
        env={
            **os.environ,
            "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "owner/project",
            **{name: supplied[expression] for name, expression in step["env"].items()},
        },
        capture_output=True,
        text=True,
        check=True,
    )
    assert "attempt 2 succeeded" in result.stdout
    assert (tmp_path / "reruns").read_text().splitlines() == [f"{_RUN}/rerun-failed-jobs"]
