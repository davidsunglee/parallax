"""Selection and comparison of authored goldens for compile and run."""

from __future__ import annotations

from typing import Any, cast

from parallax.conformance import case_format
from parallax.core.internal.metamodel import Metamodel
from tests._support.bind_positions import assert_zero_signs, statement_bind_positions
from tests._support.corpus import case_document, wire_value_deep


def is_adapter_write(case: case_format.Case) -> bool:
    """The adapter can observe an API scenario only when all its actions are mutations."""
    if case.shape != "scenario":
        return case.shape == "writeSequence"
    if case.document.get("lane") != "api-conformance":
        return True
    steps = cast("list[dict[str, Any]]", case_document(case)["when"]["scenario"])
    return {step["action"] for step in steps if "action" in step} == {"mutate"}


def wire_binds(binds: list[object]) -> list[object]:
    """Test-authored bind carriers in Wire-like form, outside production."""
    return [wire_value_deep(bind) for bind in binds]


def _same_wire_value(observed: object, expected: object) -> bool:
    """Wire equality where a boolean matches only a boolean, at any depth."""
    if isinstance(observed, bool) or isinstance(expected, bool):
        return observed is expected
    if isinstance(observed, list) and isinstance(expected, list):
        items, golden = cast("list[object]", observed), cast("list[object]", expected)
        return len(items) == len(golden) and all(map(_same_wire_value, items, golden, strict=True))
    if isinstance(observed, dict) and isinstance(expected, dict):
        fields, golden = cast("dict[str, object]", observed), cast("dict[str, object]", expected)
        return fields.keys() == golden.keys() and all(
            _same_wire_value(value, golden[key]) for key, value in fields.items()
        )
    return observed == expected


def assert_wire_binds(
    model: Metamodel, golden_sql: str, golden_binds: list[object], observed_binds: list[object]
) -> None:
    """Emitted binds equal the golden's in Wire form, and carry its zero sign at
    every declared float position (`m-case-format` *Canonical literal oracles*)."""
    observed, expected = wire_binds(observed_binds), wire_binds(golden_binds)
    assert _same_wire_value(observed, expected), (golden_sql, observed, expected)
    assert_zero_signs(observed, expected, statement_bind_positions(model, golden_sql, golden_binds))


def assert_write_emissions_equal_goldens(
    case: case_format.Case,
    model: Metamodel,
    golden_statements: list[tuple[str, list[object]]],
    emissions: list[dict[str, Any]],
) -> None:
    """Check SQL, binds, purpose and the owning step of each emission."""
    assert len(emissions) == len(golden_statements), (case.case_id, emissions, golden_statements)
    goldens = _write_golden_entries(case)
    for emission, (golden_sql, golden_binds), (pointer, entry) in zip(
        emissions, golden_statements, goldens, strict=True
    ):
        assert emission["casePointer"] == pointer, (case.case_id, pointer, emission)
        assert ("purpose" in emission) == ("purpose" in entry), (case.case_id, emission)
        assert emission.get("purpose") == entry.get("purpose"), (case.case_id, emission)
        assert emission["sql"] == golden_sql, (case.case_id, emission)
        assert_wire_binds(model, golden_sql, golden_binds, emission["binds"])


def read_golden_statements(
    case: case_format.Case, dialect: str = "postgres"
) -> list[tuple[str, list[object]]]:
    statements = cast("list[dict[str, Any]]", case_document(case)["then"]["statements"])
    return [_statement(entry, dialect) for entry in statements]


def _statement(entry: dict[str, Any], dialect: str) -> tuple[str, list[object]]:
    sql = entry["sql"]
    text = cast("dict[str, str]", sql)[dialect] if isinstance(sql, dict) else sql
    return text, entry_binds(entry, dialect)


def write_golden_statements(case: case_format.Case) -> list[tuple[str, list[object]]]:
    """The ordered golden DML for a write case: a writeSequence's flat `then.statements`,
    or a scenario's per-step goldens flattened in step order, a find's `flush`
    ahead of its own `statements` (m-case-format *Which step a statement belongs
    to*).

    A lifecycle **action** step (m-case-format) carries no `statements` key at
    all when it emits no SQL (a snapshot-read `mutate`'s in-memory-only change);
    it contributes an empty group rather than a missing-key error.
    """
    return [_statement(entry, "postgres") for _, entry in _write_golden_entries(case)]


def _write_golden_entries(case: case_format.Case) -> list[tuple[str, dict[str, Any]]]:
    doc = case_document(case)
    if case.shape == "writeSequence":
        sequence = cast("list[dict[str, Any]]", doc["when"]["writeSequence"])
        statements = iter(cast("list[dict[str, Any]]", doc["then"]["statements"]))
        result: list[tuple[str, dict[str, Any]]] = []
        for index, step in enumerate(sequence):
            remaining = step.get("statements", 1)
            while remaining:
                entry = next(statements, None)
                assert entry is not None, (case.case_id, index, remaining)
                result.append((f"/writeSequence/{index}", entry))
                if "purpose" not in entry:
                    remaining -= 1
        assert next(statements, None) is None, case.case_id
        return result
    steps = cast("list[dict[str, Any]]", doc["when"]["scenario"])
    return [
        (_golden_pointer(index, step, member), entry)
        for index, step in enumerate(steps)
        for member in ("flush", "statements")
        for entry in cast("list[dict[str, Any]]", step.get(member, []))
    ]


def _golden_pointer(index: int, step: dict[str, Any], member: str) -> str:
    """The pointer a statement a scenario step authors under ``member`` is
    emitted at (m-conformance-adapter)."""
    if member == "flush":
        return f"/scenario/{index}/flush"
    return f"/scenario/{index}/{'objectQuery' if 'objectQuery' in step else 'write'}"


def entry_binds(entry: dict[str, Any], dialect: str = "postgres") -> list[object]:
    """One statement entry's binds for the selected dialect.

    A bind list follows the same flat-or-dialect-keyed polymorphism ``sql`` does
    (`m-case-format`): flat where the hole structure is shared across dialects, and
    keyed per dialect where it diverges — a document mutation binds one object of
    assigned members on Postgres but a path and value pair per member on MariaDB,
    so those two cannot be one authored list.
    """
    binds: Any = entry.get("binds", [])
    if isinstance(binds, dict):
        binds = cast("dict[str, list[object]]", binds)[dialect]
    return list(cast("list[object]", binds))
