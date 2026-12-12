"""The corpus cases the compile and run sweeps grade against authored goldens.

Membership of a set here is the claim that the named cases' emitted SQL and binds
equal the case's own ``postgres`` golden byte for byte; the readers below are
how both sweeps read that golden. Both sweeps grade the same claim, so the sets
and the readers are surface-neutral rather than owned by either.
"""

from __future__ import annotations

import re
from typing import Any, Final, cast

from parallax.conformance import case_format
from parallax.core.internal.metamodel import Metamodel
from tests._support.bind_positions import assert_zero_signs, statement_bind_positions
from tests._support.corpus import case_document, wire_value_deep

_SCALAR_READS: Final[frozenset[str]] = frozenset({"m-core-001", "m-core-011", "m-descriptor-001"})
_BINDING_PLACEMENT_READS: Final[frozenset[str]] = frozenset(
    f"m-database-binding-{n:03d}" for n in (11, 12, 13, 14, 18, 22, 23, 24, 28)
)
_VALUE_OBJECT_PREDICATE_READS: Final[frozenset[str]] = frozenset(
    f"m-value-object-{n:03d}" for n in (1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 48, 49, 54, 55)
)
_VALUE_OBJECT_TO_MANY_READS: Final[frozenset[str]] = frozenset(
    f"m-value-object-{n:03d}" for n in (*range(15, 23), *range(50, 54), *range(56, 66), 68)
)
_ORDERS_PREDICATE_READS: Final[frozenset[str]] = frozenset(
    f"m-predicate-{n:03d}" for n in (*range(1, 26), 29, 30, 31, 33, 34)
)
_ORDERS_OBJECT_QUERY_READS: Final[frozenset[str]] = frozenset(
    f"m-object-query-{n:03d}" for n in range(1, 8)
)
_VALUE_OBJECT_MATERIALIZATION_READS: Final[frozenset[str]] = frozenset(
    {"m-value-object-023", "m-value-object-024", "m-value-object-079"}
)
_TEMPORAL_READ_ROW_FORM: Final[frozenset[str]] = frozenset(
    f"m-temporal-read-{n:03d}" for n in (*range(1, 9), 13, 14, 15, 16, 17, 22)
)
_TEMPORAL_VALUE_OBJECT_READS: Final[frozenset[str]] = frozenset(
    f"m-value-object-{n:03d}" for n in (28, 29, 30, 31)
)
_INHERITANCE_READS: Final[frozenset[str]] = frozenset(
    f"m-inheritance-{n:03d}" for n in (*range(1, 7), *range(11, 18), 50, 51, 52, 53, 134, 135)
)
_INHERITANCE_TEMPORAL_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-092", "m-inheritance-093"}
)
_INHERITANCE_CONCRETE_TARGET_TEMPORAL_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-100", "m-inheritance-101"}
)
_NAVIGATE_READS: Final[frozenset[str]] = frozenset(
    {f"m-navigate-{n:03d}" for n in (*range(1, 12), 18, 26, 27, 28, 29)}
)
_NAVIGATE_INHERITANCE_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-060", "m-inheritance-061", "m-inheritance-062", "m-inheritance-063"}
    | {"m-inheritance-070", "m-inheritance-071", "m-inheritance-110"}
)
_SNAPSHOT_READ_MILESTONE_SET_READS: Final[frozenset[str]] = frozenset(
    {"m-snapshot-read-013", "m-snapshot-read-014"}
)
_INHERITANCE_INSTANCE_FORM_GRAPH_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-106", "m-inheritance-107", "m-inheritance-108", "m-inheritance-109"}
    | {"m-inheritance-137"}
)
_READ_LOCK_READS: Final[frozenset[str]] = frozenset(
    {
        "m-concurrency-045",
        "m-concurrency-046",
        "m-concurrency-049",
        "m-concurrency-054",
        "m-concurrency-063",
        "m-concurrency-064",
        "m-concurrency-068",
        "m-concurrency-069",
        "m-concurrency-070",
    }
)
_LOCKING_UNION_READS: Final[frozenset[str]] = frozenset(
    f"m-inheritance-{n:03d}" for n in (180, 181, 182)
)
_DESCRIPTOR_DEFAULT_COLUMN_READS: Final[frozenset[str]] = frozenset({"m-descriptor-002"})
_MATERIALIZATION_KEY_COMPATIBILITY_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-120", "m-inheritance-164", "m-inheritance-170"}
)
_STORAGE_LAYOUT_READS: Final[frozenset[str]] = frozenset(
    {
        "m-storage-layout-009",
        "m-storage-layout-010",
        "m-storage-layout-035",
        "m-storage-layout-036",
        "m-storage-layout-039",
        "m-storage-layout-040",
    }
)
_SCALAR_COLLECTION_INHERITANCE_READS: Final[frozenset[str]] = frozenset(
    f"m-inheritance-{n:03d}" for n in (139, 140, 141, 142, 145, 146)
)
_DOCUMENT_CODEC_READS: Final[frozenset[str]] = frozenset(
    f"m-document-codec-{n:03d}" for n in range(3, 14)
)
_STORAGE_LAYOUT_DOCUMENT_AND_TWIN_READS: Final[frozenset[str]] = frozenset(
    {f"m-storage-layout-{n:03d}" for n in (17, 18, 20, 21, 25, 26)}
    | {
        "m-inheritance-123",
        "m-inheritance-124",
        "m-inheritance-126",
        "m-inheritance-127",
        "m-inheritance-136",
        "m-navigate-025",
    }
)
_PATH_AND_QUANTIFIER_READS: Final[frozenset[str]] = frozenset(
    f"m-predicate-{n:03d}" for n in (*range(59, 107), *range(109, 126))
)
_CANONICAL_ENTITY_SPELLING_READS: Final[frozenset[str]] = frozenset({"m-predicate-051"})
_EXECUTION_LIFECYCLE_READS: Final[frozenset[str]] = frozenset(
    {"m-execution-lifecycle-001", "m-read-delivery-001"}
)
_PAGED_READS: Final[frozenset[str]] = frozenset(
    f"m-read-delivery-{n:03d}" for n in (*range(2, 12), *range(13, 20))
)
_CORRUPT_STORED_STATE_READS: Final[frozenset[str]] = frozenset({"m-snapshot-read-049"})
_PARTIAL_COMPOSITION_READS: Final[frozenset[str]] = frozenset(
    {"m-inheritance-147", "m-inheritance-151", "m-inheritance-152"}
)
_DORMANT_POSITION_READS: Final[frozenset[str]] = frozenset(
    f"m-inheritance-{number}" for number in range(154, 158)
)
COMPILE_EXERCISED: Final[frozenset[str]] = (
    _SCALAR_READS
    | _BINDING_PLACEMENT_READS
    | _DOCUMENT_CODEC_READS
    | _VALUE_OBJECT_PREDICATE_READS
    | _VALUE_OBJECT_TO_MANY_READS
    | _ORDERS_PREDICATE_READS
    | _ORDERS_OBJECT_QUERY_READS
    | _VALUE_OBJECT_MATERIALIZATION_READS
    | _TEMPORAL_READ_ROW_FORM
    | _TEMPORAL_VALUE_OBJECT_READS
    | _INHERITANCE_READS
    | _INHERITANCE_TEMPORAL_READS
    | _INHERITANCE_CONCRETE_TARGET_TEMPORAL_READS
    | _NAVIGATE_READS
    | _NAVIGATE_INHERITANCE_READS
    | _SNAPSHOT_READ_MILESTONE_SET_READS
    | _INHERITANCE_INSTANCE_FORM_GRAPH_READS
    | _READ_LOCK_READS
    | _LOCKING_UNION_READS
    | _DESCRIPTOR_DEFAULT_COLUMN_READS
    | _MATERIALIZATION_KEY_COMPATIBILITY_READS
    | _STORAGE_LAYOUT_READS
    | _SCALAR_COLLECTION_INHERITANCE_READS
    | _STORAGE_LAYOUT_DOCUMENT_AND_TWIN_READS
    | _PATH_AND_QUANTIFIER_READS
    | _CANONICAL_ENTITY_SPELLING_READS
    | _EXECUTION_LIFECYCLE_READS
    | _PAGED_READS
    | _CORRUPT_STORED_STATE_READS
    | _PARTIAL_COMPOSITION_READS
    | _DORMANT_POSITION_READS
)

_WRITE_SCENARIOS: Final[frozenset[str]] = frozenset(f"m-unit-work-{n:03d}" for n in (1, 8, 10, 11))
_READLESS_PREDICATE_WRITE_SCENARIOS: Final[frozenset[str]] = frozenset(
    {
        "m-predicate-write-005",
        "m-predicate-write-006",
        "m-predicate-write-007",
        "m-predicate-write-009",
        "m-predicate-write-010",
        "m-predicate-write-012",
        "m-predicate-write-013",
        "m-predicate-write-015",
        "m-predicate-write-016",
        "m-predicate-write-017",
        "m-predicate-write-018",
        "m-predicate-write-019",
        "m-predicate-write-051",
        "m-predicate-write-052",
        "m-predicate-write-053",
        "m-predicate-write-056",
        "m-predicate-write-057",
        "m-predicate-write-058",
        "m-predicate-write-059",
        "m-predicate-write-060",
        "m-predicate-write-061",
    }
)
_GROUPED_PREDICATE_WRITE_SCENARIOS: Final[frozenset[str]] = frozenset({"m-predicate-write-011"})
_WRITE_GROUP_SCENARIOS: Final[frozenset[str]] = frozenset({"m-unit-work-058"})
_PAGED_READ_STEP_SCENARIOS: Final[frozenset[str]] = frozenset({"m-unit-work-100"})
_LOCKING_FALLBACK_SCENARIOS: Final[frozenset[str]] = frozenset(
    {"m-concurrency-023", "m-inheritance-184"}
)
_NULL_VALUE_OBJECT_SCENARIOS: Final[frozenset[str]] = frozenset(
    f"m-value-object-{n:03d}" for n in (76, 77, 78)
)
_OBJECT_CLAIM_COALESCING_SCENARIOS: Final[frozenset[str]] = frozenset(
    {"m-unit-work-026", "m-unit-work-027"}
)
_OPT_LOCK_AND_INHERITANCE_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {
        "m-concurrency-002",
        "m-concurrency-026",
        "m-concurrency-027",
        "m-concurrency-028",
        "m-concurrency-039",
        "m-inheritance-007",
        "m-inheritance-008",
        "m-inheritance-009",
        "m-inheritance-010",
        "m-inheritance-080",
        "m-inheritance-081",
        "m-inheritance-082",
        "m-inheritance-083",
        "m-inheritance-084",
        "m-inheritance-085",
        "m-inheritance-104",
        "m-inheritance-179",
        "m-unit-work-104",
    }
)
_BATCH_COLLAPSE_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {"m-unit-work-101", "m-unit-work-103", "m-value-object-045"}
)
_DECIMAL_PRECISION_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset({"m-core-007"})
_STORAGE_LAYOUT_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {
        "m-storage-layout-006",
        "m-storage-layout-007",
        "m-storage-layout-008",
    }
)
_DOCUMENT_LAYOUT_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {
        "m-storage-layout-022",
        "m-storage-layout-023",
        "m-value-object-067",
        "m-document-codec-001",
        "m-document-codec-002",
        "m-concurrency-018",
        "m-inheritance-125",
        "m-inheritance-128",
    }
)
_SCALAR_COLLECTION_LIFECYCLE_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {"m-concurrency-032", "m-concurrency-033", "m-concurrency-042", "m-concurrency-043"}
    | {"m-inheritance-143", "m-inheritance-144"}
)
_LAYOUT_TWIN_WRITES: Final[frozenset[str]] = frozenset(
    f"m-storage-layout-{n:03d}" for n in (*range(29, 35), 37, 38)
)
_FLOAT_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {
        "m-document-codec-014",
        "m-document-codec-015",
        "m-document-codec-016",
        "m-document-codec-017",
        "m-core-009",
        "m-core-010",
    }
)
_WRITE_SEQUENCES: Final[frozenset[str]] = (
    frozenset({"m-unit-work-003", "m-unit-work-007", "m-unit-work-102"})
    | _OPT_LOCK_AND_INHERITANCE_WRITE_SEQUENCES
    | _BATCH_COLLAPSE_WRITE_SEQUENCES
    | _DECIMAL_PRECISION_WRITE_SEQUENCES
    | _STORAGE_LAYOUT_WRITE_SEQUENCES
    | _DOCUMENT_LAYOUT_WRITE_SEQUENCES
    | _SCALAR_COLLECTION_LIFECYCLE_WRITE_SEQUENCES
    | _FLOAT_WRITE_SEQUENCES
)
_SNAPSHOT_MUTATE_SCENARIOS: Final[frozenset[str]] = frozenset({"m-snapshot-read-010"})
_TEMPORAL_WRITE_SEQUENCES: Final[frozenset[str]] = frozenset(
    {
        "m-temporal-write-001",
        "m-temporal-write-019",
        "m-temporal-write-025",
        "m-temporal-write-085",
    }
)
_TEMPORAL_COALESCING_SCENARIOS: Final[frozenset[str]] = frozenset(
    {"m-temporal-write-008", "m-temporal-write-030", "m-temporal-write-040", "m-temporal-write-041"}
)
_PIN_CONTRAST_SCENARIOS: Final[frozenset[str]] = frozenset(
    {"m-temporal-write-031", "m-temporal-write-032", "m-temporal-write-092"}
)
_PER_VIEW_PIN_SCENARIOS: Final[frozenset[str]] = frozenset({"m-temporal-write-039"})
_EXECUTION_LIFECYCLE_SCENARIOS: Final[frozenset[str]] = frozenset(
    {"m-execution-lifecycle-002", "m-execution-lifecycle-003", "m-execution-lifecycle-011"}
)

_BINDING_PLACEMENT_WRITES: Final[frozenset[str]] = frozenset(
    f"m-database-binding-{n:03d}" for n in (10, 17, 20, 21, 25, 26, 29)
)

WRITE_EXERCISED: Final[frozenset[str]] = (
    _WRITE_SCENARIOS
    | _BINDING_PLACEMENT_WRITES
    | _EXECUTION_LIFECYCLE_SCENARIOS
    | _LAYOUT_TWIN_WRITES
    | _WRITE_SEQUENCES
    | _SNAPSHOT_MUTATE_SCENARIOS
    | _TEMPORAL_WRITE_SEQUENCES
    | _TEMPORAL_COALESCING_SCENARIOS
    | _READLESS_PREDICATE_WRITE_SCENARIOS
    | _GROUPED_PREDICATE_WRITE_SCENARIOS
    | _WRITE_GROUP_SCENARIOS
    | _PAGED_READ_STEP_SCENARIOS
    | _LOCKING_FALLBACK_SCENARIOS
    | _NULL_VALUE_OBJECT_SCENARIOS
    | _OBJECT_CLAIM_COALESCING_SCENARIOS
    | _PIN_CONTRAST_SCENARIOS
    | _PER_VIEW_PIN_SCENARIOS
)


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
    """Each reported write emission states its golden's SQL, canonical binds, and
    purpose, at the ``casePointer`` of the step whose golden it is — a find's
    `flush`, its `objectQuery`, or a write step's `write` (m-conformance-adapter)
    — or, for a writeSequence, whose flat goldens name no entry, at a
    well-formed entry pointer."""
    assert len(emissions) == len(golden_statements), (case.case_id, emissions, golden_statements)
    goldens = _write_golden_entries(case)
    assert [emission.get("purpose") for emission in emissions] == [
        entry.get("purpose") for _pointer, entry in goldens
    ], (case.case_id, emissions)
    for emission, (golden_sql, golden_binds), (pointer, _entry) in zip(
        emissions, golden_statements, goldens, strict=True
    ):
        assert emission["sql"] == golden_sql, (case.case_id, emission)
        assert_wire_binds(model, golden_sql, golden_binds, emission["binds"])
        if pointer is None:
            assert re.fullmatch(r"/writeSequence/\d+", emission["casePointer"]), (
                case.case_id,
                emission,
            )
        else:
            assert emission["casePointer"] == pointer, (case.case_id, pointer, emission)


def read_golden_statements(case: case_format.Case) -> list[tuple[str, list[object]]]:
    """A read case's ordered ``postgres`` golden statements, which a read of a
    position with no concrete subtype authors none of."""
    then = cast("dict[str, Any]", case_document(case).get("then", {}))
    statements = cast("list[dict[str, Any]]", then.get("statements", []))
    out: list[tuple[str, list[object]]] = []
    for entry in statements:
        sql: Any = entry["sql"]
        text = cast("dict[str, str]", sql)["postgres"] if isinstance(sql, dict) else sql
        out.append((cast("str", text), entry_binds(entry)))
    return out


def write_golden_statements(case: case_format.Case) -> list[tuple[str, list[object]]]:
    """The ordered golden DML for a write case: a writeSequence's flat `then.statements`,
    or a scenario's per-step goldens flattened in step order, a find's `flush`
    ahead of its own `statements` (m-case-format *Which step a statement belongs
    to*).

    A lifecycle **action** step (m-case-format) carries no `statements` key at
    all when it emits no SQL (a snapshot-read `mutate`'s in-memory-only change);
    it contributes an empty group rather than a missing-key error.
    """
    out: list[tuple[str, list[object]]] = []
    for _pointer, entry in _write_golden_entries(case):
        sql: Any = entry["sql"]
        text = cast("dict[str, str]", sql)["postgres"] if isinstance(sql, dict) else sql
        out.append((cast("str", text), entry_binds(entry)))
    return out


def write_golden_pointers(case: case_format.Case) -> list[str | None]:
    """The ``casePointer`` each of :func:`write_golden_statements` is emitted at,
    in the same order; a writeSequence's flat goldens name none."""
    return [pointer for pointer, _entry in _write_golden_entries(case)]


def _write_golden_entries(case: case_format.Case) -> list[tuple[str | None, dict[str, Any]]]:
    """Each golden statement entry in flattened order, beside the ``casePointer``
    of the step member it is authored at; a writeSequence's flat goldens name
    none."""
    doc = case_document(case)
    if case.shape == "writeSequence":
        return [(None, entry) for entry in cast("list[dict[str, Any]]", doc["then"]["statements"])]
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


def entry_binds(entry: dict[str, Any]) -> list[object]:
    """One statement entry's Postgres binds.

    A bind list follows the same flat-or-dialect-keyed polymorphism ``sql`` does
    (`m-case-format`): flat where the hole structure is shared across dialects, and
    keyed per dialect where it diverges — a document mutation binds one object of
    assigned members on Postgres but a path and value pair per member on MariaDB,
    so those two cannot be one authored list.
    """
    binds: Any = entry.get("binds", [])
    if isinstance(binds, dict):
        binds = cast("dict[str, list[object]]", binds)["postgres"]
    return list(cast("list[object]", binds))
