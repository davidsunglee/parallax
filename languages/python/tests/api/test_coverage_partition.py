"""The committed partition file, the drivers it rests on, and Usage Guide drift
(m-api-conformance)."""

from __future__ import annotations

import pytest

from parallax.conformance import api_suite, usage_guide
from tests._support.case_corpus import cases
from tests._support.repo import PY_ROOT

_COMMITTED = PY_ROOT / "api-conformance-partition.yaml"
_REPLACEMENT = PY_ROOT / "target" / _COMMITTED.name


def test_the_committed_partition_is_the_one_the_suite_registers() -> None:
    selected = api_suite.authored_slice(cases=cases())
    rendered = api_suite.render_partition(
        api_suite.partition(
            selected, api_suite.exercises(selected), api_suite.unreachable(selected)
        )
    )
    if _COMMITTED.is_file() and _COMMITTED.read_text(encoding="utf-8") == rendered:
        return
    _REPLACEMENT.parent.mkdir(exist_ok=True)
    _REPLACEMENT.write_text(rendered, encoding="utf-8")
    pytest.fail(
        f"{_COMMITTED.name} is not the partition the suite registers. "
        f"Read the difference, then accept it with: cp {_REPLACEMENT} {_COMMITTED}"
    )


def test_usage_guide_has_no_drift() -> None:
    assert usage_guide.main(["--check"]) == 0
