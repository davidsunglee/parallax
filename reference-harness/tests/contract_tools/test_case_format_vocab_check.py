"""Docker-free tests for the spec-prose <-> schema vocabulary check.

Guards the normative property `case_format_vocab_check` exists to prove: each
closed vocabulary a `core/spec` module specification documents in prose — the
`rejectedRule` rule set, a scenario step's `expectError` code set, and the five
`m-model-evolution.md` vocabularies an `evolution` case spells — is EXACTLY the
`enum` `core/schemas/compatibility-case.schema.json` declares for it, and
neither side may drift from the other. The drift is silent and
safety-critical: a schema `enum` missing a value the prose documents makes a
case pinning that value fail schema validation regardless of whether every
implementation classifies it correctly.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, cast

import pytest

from reference_harness.case_format_vocab_check import (
    EVOLUTION_VOCABULARIES,
    EvolutionVocabulary,
    VocabMismatch,
    check,
    main,
    prose_evolution_vocabulary,
    prose_expect_errors,
    prose_rejected_rules,
    schema_enum,
    schema_expect_errors,
    schema_rejected_rules,
)

_REPO_ROOT = Path(__file__).resolve().parents[3]
_SPEC_DIR = _REPO_ROOT / "core" / "spec"
_SCHEMA_PATH = _REPO_ROOT / "core" / "schemas" / "compatibility-case.schema.json"


def _real_markdown() -> str:
    return (_SPEC_DIR / "m-case-format.md").read_text(encoding="utf-8")


def _real_evolution_markdown() -> str:
    return (_SPEC_DIR / "m-model-evolution.md").read_text(encoding="utf-8")


def _real_schema() -> dict[str, object]:
    return json.loads(_SCHEMA_PATH.read_text(encoding="utf-8"))


def test_real_prose_and_schema_vocabularies_match() -> None:
    assert check(_real_markdown(), _real_evolution_markdown(), _real_schema()) == []


def test_real_prose_vocabulary_is_the_full_rule_set() -> None:
    # A sanity floor: the parser found every bulleted group PLUS the
    # comma-separated Model-rules paragraph, not an accidentally-truncated
    # subset (a parsing-anchor regression would silently shrink this).
    prose = prose_rejected_rules(_real_markdown())
    assert len(prose) == 99
    assert "framework-owned-member-assigned" in prose
    assert "relationship-join-type-mismatch" in prose
    assert {
        "neutral-literal-type-mismatch",
        "neutral-literal-noncanonical",
        "neutral-literal-out-of-space",
    } <= prose
    assert "write-value-type-mismatch" in prose
    assert "nested-literal-type-mismatch" not in prose
    assert "write-value-object-shape-mismatch" not in prose
    assert "metamodel-index-identity-duplicate" in prose  # the foundational resolver rule
    assert "metamodel-temporal-member-reserved" in prose  # the endpoint-name reservation
    assert "inheritance-temporality-not-root-owned" in prose  # a root-owned family rule
    assert "inheritance-optimistic-locking-not-root-owned" in prose  # the D-25 rule
    assert "path-crosses-many" in prose  # a Predicate-rule bullet
    assert "between-bounds-inverted" in prose  # the bound-ordering Predicate rule
    assert "null-check-non-nullable-member" in prose
    assert "scalar-collection-unquantified" in prose
    assert "string-predicate-non-string-member" in prose  # the non-string-member rule
    assert "subtype-write-sibling-attribute" in prose  # a Subtype-write-rule bullet
    assert "temporal-keyed-write-multi-row" not in prose
    assert "set-based-write-target-unsupported" in prose  # the predicate Instruction rule
    assert "inheritance-missing-root" in prose  # a Model-rules paragraph entry
    assert "inheritance-missing-concrete-subtype" in prose  # the family-membership rule
    assert "inheritance-concrete-subtype-with-children" in prose  # the leaves-only rule
    assert "attribute-outside-active-position" in prose  # the non-family positional rule
    assert "reference-ambiguous-entity-name" in prose  # the reference-resolution rule
    assert "subtype-selection-duplicate-alternative" in prose
    assert "subtype-selection-overlapping-alternatives" in prose
    assert "storage-layout-table-mapping-collision" not in prose
    assert "binding-table-collision" in prose
    assert "storage-layout-column-collision" in prose
    assert "storage-layout-table-boundary-collision" not in prose
    assert "inheritance-physical-column-collision" not in prose
    assert "inheritance-materialization-key-collision" in prose
    assert "inheritance-layout-not-root-owned" in prose  # the root-owned Storage Layout rule
    assert "storage-layout-document-member-column-override" in prose
    assert "storage-layout-index-over-document-member" in prose


def test_real_schema_enum_is_the_full_rule_set() -> None:
    rules = schema_rejected_rules(_real_schema())
    assert len(rules) == 99
    assert "framework-owned-member-assigned" in rules
    assert "metamodel-temporal-member-reserved" in rules
    assert "relationship-join-type-mismatch" in rules
    assert {
        "neutral-literal-type-mismatch",
        "neutral-literal-noncanonical",
        "neutral-literal-out-of-space",
    } <= rules
    assert "write-value-type-mismatch" in rules
    assert "nested-literal-type-mismatch" not in rules
    assert "write-value-object-shape-mismatch" not in rules
    assert "metamodel-index-identity-duplicate" in rules
    assert "between-bounds-inverted" in rules
    assert "null-check-non-nullable-member" in rules
    assert "scalar-collection-unquantified" in rules
    assert "string-predicate-non-string-member" in rules
    assert "storage-layout-table-mapping-collision" not in rules
    assert "binding-table-collision" in rules
    assert "storage-layout-column-collision" in rules
    assert "attribute-outside-active-position" in rules
    assert "reference-ambiguous-entity-name" in rules
    assert "subtype-selection-duplicate-alternative" in rules
    assert "subtype-selection-overlapping-alternatives" in rules
    assert "temporal-keyed-write-multi-row" not in rules
    assert "set-based-write-target-unsupported" in rules
    assert "inheritance-missing-concrete-subtype" in rules
    assert "inheritance-concrete-subtype-with-children" in rules
    assert "inheritance-layout-not-root-owned" in rules
    assert "storage-layout-document-member-column-override" in rules
    assert "storage-layout-index-over-document-member" in rules
    assert "storage-layout-table-boundary-collision" not in rules
    assert "inheritance-physical-column-collision" not in rules


_EXPECT_ERRORS = {
    "transaction-time-pin-read-only",
    "write-value-not-stored",
    "write-value-already-stored",
    "write-value-foreign-lifecycle",
    "write-evidence-unavailable",
}

_FOREIGN_LIFECYCLE_BULLET = (
    "  - `write-value-foreign-lifecycle` — a write verb handed a value produced by a\n"
    "    read through some other framework-managed source than the one it writes\n"
    "    through, the same store or not (`m-unit-work`).\n"
)


def _schema_expect_error_enum(schema: dict[str, object]) -> list[str]:
    """The live per-step `expectError` enum list, for in-place mutation."""
    node = cast("dict[str, Any]", schema)
    for key in ("properties", "when", "properties", "scenario", "items", "properties"):
        node = node[key]
    return cast("list[str]", node["expectError"]["enum"])


def test_real_prose_expect_error_vocabulary_is_the_full_five_code_set() -> None:
    # A sanity floor: the parser read the whole nested bullet list under the
    # `expectError` bullet, not a subset a drifted anchor truncated.
    assert prose_expect_errors(_real_markdown()) == _EXPECT_ERRORS


def test_real_schema_expect_error_enum_is_the_full_five_code_set() -> None:
    assert schema_expect_errors(_real_schema()) == _EXPECT_ERRORS


def test_missing_schema_entry_is_reported() -> None:
    # The exact historical regression: the schema `enum` drops a rule the
    # prose still documents.
    schema = _real_schema()
    enum = schema["properties"]["then"]["properties"]["rejectedRule"]["enum"]  # type: ignore[index]
    enum.remove("inheritance-temporality-not-root-owned")
    errors = check(_real_markdown(), _real_evolution_markdown(), schema)
    assert len(errors) == 1
    assert "inheritance-temporality-not-root-owned" in errors[0]
    assert "absent from the schema enum" in errors[0]


def test_missing_schema_expect_error_entry_is_reported() -> None:
    # The same drift on the second vocabulary: the per-step `expectError` enum
    # drops a code the prose still documents.
    schema = _real_schema()
    _schema_expect_error_enum(schema).remove("write-value-foreign-lifecycle")
    errors = check(_real_markdown(), _real_evolution_markdown(), schema)
    assert len(errors) == 1
    assert "expectError" in errors[0]
    assert "write-value-foreign-lifecycle" in errors[0]
    assert "absent from the schema enum" in errors[0]


def test_missing_prose_expect_error_entry_is_reported() -> None:
    # The reverse drift: the schema declares a code the prose no longer names.
    markdown = _real_markdown().replace(_FOREIGN_LIFECYCLE_BULLET, "")
    assert "write-value-foreign-lifecycle" not in prose_expect_errors(markdown)
    errors = check(markdown, _real_evolution_markdown(), _real_schema())
    assert len(errors) == 1
    assert "expectError" in errors[0]
    assert "write-value-foreign-lifecycle" in errors[0]
    assert "undocumented in m-case-format.md" in errors[0]


def test_expect_error_bullet_moved_out_of_its_owning_section_is_rejected() -> None:
    # The whole bullet list relocates under another heading: the extractor must
    # fail loudly rather than silently report an empty vocabulary.
    markdown = _real_markdown().replace("- **`expectError`** —", "- **`expectErrorMoved`** —", 1)
    with pytest.raises(VocabMismatch, match="expectError"):
        prose_expect_errors(markdown)


def test_schema_expect_error_extractor_rejects_a_malformed_step_shape() -> None:
    # An intermediate node of an unexpected type collapses to the missing-enum
    # mismatch instead of escaping as a KeyError or TypeError.
    malformed: tuple[dict[str, object], ...] = (
        {},
        {"properties": {"when": []}},
        {"properties": {"when": {"properties": {"scenario": {"items": {"properties": {}}}}}}},
    )
    for schema in malformed:
        with pytest.raises(VocabMismatch, match="no expectError enum"):
            schema_expect_errors(schema)


def test_missing_prose_entry_is_reported() -> None:
    # The reverse drift: the schema documents a rule the prose no longer names.
    markdown = _real_markdown().replace(
        "- `abstract-write-target` — a create / update / delete / terminate handle aimed at\n"
        "  an **abstract** root or abstract subtype. Writes are concrete-subtype only.\n",
        "",
    )
    assert "abstract-write-target" not in prose_rejected_rules(markdown)
    errors = check(markdown, _real_evolution_markdown(), _real_schema())
    assert len(errors) == 1
    assert "abstract-write-target" in errors[0]
    assert "undocumented in m-case-format.md" in errors[0]


def _evolution_vocabulary(pointer: str) -> EvolutionVocabulary:
    return next(found for found in EVOLUTION_VOCABULARIES if found.schema_pointer == pointer)


def _evolution_errors(markdown: str, schema: dict[str, object] | None = None) -> list[str]:
    return check(_real_markdown(), markdown, _real_schema() if schema is None else schema)


# One name per vocabulary, each named in exactly one table cell or list item.
_SOLE_NAMES = {
    "evolutionOperationKind": ("IndexAltered", "TableRelocated"),
    "declarationCollection": ("entityIndices",),
    "evolutionFieldDeltaKind": ("UniquenessChanged",),
    "coordinationReason": ("DatabaseMigrationRequired",),
    "behavioralImpactKind": ("WriteCapabilityChanged",),
}


@pytest.mark.parametrize(
    "name",
    [name for names in _SOLE_NAMES.values() for name in names],
)
def test_a_name_missing_from_an_evolution_table_is_reported(name: str) -> None:
    markdown = _real_evolution_markdown().replace(f"- `{name}`\n", "").replace(f"`{name}`", "—")
    errors = [error for error in _evolution_errors(markdown) if "undocumented" in error]
    assert len(errors) == 1
    assert name in errors[0]
    assert "undocumented in m-model-evolution.md" in errors[0]


@pytest.mark.parametrize("pointer", list(_SOLE_NAMES))
def test_a_name_missing_from_an_evolution_schema_enum_is_reported(pointer: str) -> None:
    # The table names a value the schema enum lacks: the table's extra name.
    schema = _real_schema()
    name = _SOLE_NAMES[pointer][0]
    cast("list[str]", schema["$defs"][pointer]["enum"]).remove(name)  # type: ignore[index]
    errors = _evolution_errors(_real_evolution_markdown(), schema)
    assert len(errors) == 1
    assert pointer in errors[0]
    assert name in errors[0]
    assert "absent from the schema enum" in errors[0]


def test_an_evolution_name_listed_twice_is_reported() -> None:
    markdown = _real_evolution_markdown().replace(
        "| `IndexAdded` | `IndexRemoved` | `IndexAltered` |",
        "| `IndexAdded` | `IndexRemoved` | `IndexAltered` |\n| Index | `IndexAdded` | — | — |",
    )
    errors = _evolution_errors(markdown)
    assert len(errors) == 1
    assert "evolutionOperationKind" in errors[0]
    assert "more than once: ['IndexAdded']" in errors[0]


def _swap_rows(markdown: str, first: str, second: str) -> str:
    lines = markdown.splitlines(keepends=True)
    one = next(i for i, line in enumerate(lines) if line.startswith(f"| `{first}` |"))
    two = next(i for i, line in enumerate(lines) if line.startswith(f"| `{second}` |"))
    lines[one], lines[two] = lines[two], lines[one]
    return "".join(lines)


@pytest.mark.parametrize(
    ("pointer", "first", "second"),
    [
        ("declarationCollection", "valueObjectAttributes", "nestedValueObjects"),
        ("coordinationReason", "AuthoringSurfaceChangeRequired", "DatabaseMigrationRequired"),
        ("behavioralImpactKind", "UniquenessEnforcementChanged", "ValueAdmissibilityChanged"),
    ],
)
def test_a_reordered_ordered_evolution_table_is_reported(
    pointer: str, first: str, second: str
) -> None:
    # These three tables state ordered contracts: a permutation of the same
    # names states a different contract than the order the oracle grades.
    errors = _evolution_errors(_swap_rows(_real_evolution_markdown(), first, second))
    assert len(errors) == 1
    assert pointer in errors[0]
    assert "the evolution oracle orders" in errors[0]


def test_a_reordered_unordered_evolution_table_is_accepted() -> None:
    markdown = _swap_rows(_real_evolution_markdown(), "EntityAltered", "AttributeAltered")
    assert _evolution_errors(markdown) == []


def test_the_schema_enum_order_is_not_compared() -> None:
    schema = _real_schema()
    for vocabulary in EVOLUTION_VOCABULARIES:
        cast("list[str]", schema["$defs"][vocabulary.schema_pointer]["enum"]).reverse()  # type: ignore[index]
    assert _evolution_errors(_real_evolution_markdown(), schema) == []


def test_an_evolution_vocabulary_moved_out_of_its_heading_is_rejected() -> None:
    # The table relocates under another heading: the extractor fails loudly
    # rather than silently reporting an empty vocabulary.
    markdown = _real_evolution_markdown().replace(
        "### Behavioral Impact vocabulary", "### Behavioral Impact listing", 1
    )
    vocabulary = _evolution_vocabulary("behavioralImpactKind")
    with pytest.raises(VocabMismatch, match="Behavioral Impact vocabulary"):
        prose_evolution_vocabulary(markdown, vocabulary)


def test_an_evolution_heading_without_its_table_is_rejected() -> None:
    markdown = _real_evolution_markdown().replace("| Reason | Meaning |", "| Why | Meaning |", 1)
    with pytest.raises(VocabMismatch, match="no table headed 'Reason | Meaning'"):
        prose_evolution_vocabulary(markdown, _evolution_vocabulary("coordinationReason"))


def test_an_evolution_table_with_an_undeclared_column_is_rejected() -> None:
    markdown = _real_evolution_markdown().replace(
        "| Location | Added | Removed | Altered |\n|---|---|---|---|",
        "| Location | Added | Removed | Altered | Reclassified |\n|---|---|---|---|---|",
        1,
    )
    with pytest.raises(VocabMismatch, match="no table headed 'Location | Added"):
        prose_evolution_vocabulary(markdown, _evolution_vocabulary("evolutionOperationKind"))


def test_a_described_list_item_names_its_opening_operation() -> None:
    described = _real_evolution_markdown().replace(
        "- `TableRelocated`\n", "- `TableRelocated` — moves a mapping owner's table\n", 1
    )
    assert _evolution_errors(described) == []
    added = described.replace(
        "- `TableRelocated`", "- `MappingAltered` — changes a mapping\n- `TableRelocated`", 1
    )
    errors = _evolution_errors(added)
    assert len(errors) == 1
    assert "MappingAltered" in errors[0]
    assert "absent from the schema enum" in errors[0]


def test_an_evolution_list_item_opening_without_a_name_is_rejected() -> None:
    markdown = _real_evolution_markdown().replace(
        "- `TableRelocated`\n", "- `TableRelocated`\n- Mapping changes, `MappingAltered`\n", 1
    )
    with pytest.raises(VocabMismatch, match="opens with no code span"):
        prose_evolution_vocabulary(markdown, _evolution_vocabulary("evolutionOperationKind"))


def test_the_evolution_enum_extractor_rejects_a_missing_pointer() -> None:
    with pytest.raises(VocabMismatch, match="no enum"):
        schema_enum(_real_schema(), "notAVocabulary")


def test_main_reports_success_on_the_real_corpus() -> None:
    assert main([str(_SPEC_DIR)]) == 0


def test_main_rejects_a_missing_spec_dir_argument() -> None:
    assert main([]) == 2
    assert main(["a", "b"]) == 2


def test_main_rejects_a_directory_missing_either_spec(tmp_path: Path) -> None:
    assert main([str(tmp_path)]) == 2
    (tmp_path / "m-case-format.md").write_text("", encoding="utf-8")
    assert main([str(tmp_path)]) == 2
