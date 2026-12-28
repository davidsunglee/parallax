"""Run the failed jobs of a wheel refresh again while it fails only for want of a runner."""

from __future__ import annotations

import argparse
import time
from collections.abc import Mapping
from typing import Any

from release_setup import gh_api
from wheel_evidence import got_no_runner

ATTEMPTS = 3
POLL_SECONDS = 60
type Document = dict[str, Any]


def _complete(job: Mapping[str, Any]) -> bool:
    """Whether the job has ended and states every field that its judgement reads."""
    return (
        job.get("status") == "completed"
        and isinstance(job.get("name"), str)
        and isinstance(job.get("conclusion"), str)
        and isinstance(job.get("steps"), list)
        and "runner_id" in job
        and (job["runner_id"] is None or type(job["runner_id"]) is int)
    )


def _excused(job: Mapping[str, Any]) -> bool:
    """Whether the job says nothing against another attempt.

    The verdict fails whenever a wheel job did not succeed, so its failure adds nothing.
    """
    verdict = job["name"].split(" / ")[-1] == "wheel-verdict"
    return job["conclusion"] in ("success", "skipped") or (
        verdict and job["conclusion"] == "failure"
    )


def starved(run: Mapping[str, Any], listing: Mapping[str, Any]) -> bool:
    """Whether the attempt failed for no other reason than jobs that never got a runner."""
    jobs = listing["jobs"]
    if run.get("conclusion") != "failure" or listing["total_count"] != len(jobs):
        return False
    if not all(_complete(job) for job in jobs):
        return False
    unserved = [got_no_runner(job) and not job["steps"] for job in jobs]
    return any(unserved) and all(
        waited or _excused(job) for waited, job in zip(unserved, jobs, strict=True)
    )


def _completed(path: str, attempt: int) -> Document | None:
    """The run once ``attempt`` completed, or ``None`` when a later attempt replaced it."""
    while True:
        run: Document = gh_api(path)
        if run["run_attempt"] > attempt:
            return None
        if run["run_attempt"] == attempt and run["status"] == "completed":
            return run
        time.sleep(POLL_SECONDS)


def retry(repository: str, run_id: str) -> str:
    """See the run through its attempts and say why no further one was started."""
    path = f"repos/{repository}/actions/runs/{run_id}"
    for attempt in range(1, ATTEMPTS + 1):
        run = _completed(path, attempt)
        if run is None:
            return f"attempt {attempt} was replaced by one this tool did not start"
        if run["conclusion"] == "success":
            return f"attempt {attempt} succeeded"
        if not starved(run, gh_api(f"{path}/attempts/{attempt}/jobs?per_page=100")):
            return f"attempt {attempt} did not fail for want of a runner alone"
        if attempt < ATTEMPTS:
            print(f"attempt {attempt} failed for want of a runner alone; running again", flush=True)
            gh_api(f"{path}/rerun-failed-jobs", method="POST")
    return f"attempt {ATTEMPTS} failed for want of a runner alone, and is the last"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--run-id", required=True)
    args = parser.parse_args()
    print(retry(args.repository, args.run_id))


if __name__ == "__main__":
    main()
