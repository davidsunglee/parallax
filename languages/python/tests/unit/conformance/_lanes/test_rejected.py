"""The rejected lane, driven database-free over inputs no corpus case authors:
the three-way ``when`` dispatch and the four-form ``when.write`` inside it, and
every refusal the lane translates into an ``UnclassifiedEngineError`` naming the
case — an input the validators accept, a malformed input, and a ``when``
carrying none or several of the three inputs. The rule each corpus case
classifies to is graded by the rejected-case sweep.
"""

from __future__ import annotations

from pathlib import Path
from typing import cast

import pytest

from parallax.conformance import case_format
from parallax.conformance._lanes import rejected
from parallax.conformance._mechanism.envelope import UnclassifiedEngineError
from parallax.core.internal.base import UsageError


def _synthetic_rejected(when: dict[str, object]) -> case_format.Case:
    return case_format.Case(
        path=Path("m-predicate-998-synthetic-rejected.yaml"),
        case_id="m-predicate-998",
        shape="rejected",
        tags=("m-predicate", "rejected", "slice-snapshot-1"),
        model="models/animal.yaml",
        document={"model": "models/animal.yaml", "when": when, "then": {"rejectedRule": "x"}},
    )


@pytest.mark.parametrize(
    "code",
    [
        "query-clause-invalid",
        "temporal-read-dimension-selection-cardinality",
        "write-instruction-invalid",
        "predicate-document-invalid",
    ],
)
def test_a_refusal_whose_code_names_no_schema_rule_fails_the_case(code: str) -> None:
    refusal = UsageError(code, "refused")
    with pytest.raises(UnclassifiedEngineError, match=rf"m-predicate-998.*{code}") as caught:
        rejected.rejected_rule(refusal, _synthetic_rejected({}))
    assert caught.value.__cause__ is refusal


def test_run_rejected_case_refuses_a_bare_row_naming_an_undeclared_member() -> None:
    # An undeclared name resolves to no declared position, so no rule of the closed
    # vocabulary is about it. Grading the row anyway reports whichever rule some OTHER
    # member violates — here the missing required `owner` — and the case passes while
    # testing a member it never named. The keyed instruction form refuses the same
    # way, so one neutral write row is judged one way whichever form carries it.
    graded: dict[str, object] = {"id": 1, "balance": "10.00"}
    assert (
        rejected.run_rejected_case(_synthetic_bare_row(graded, "models/account.yaml"))
        == "write-required-attribute-missing"
    )
    with pytest.raises(UnclassifiedEngineError, match=r"names undeclared member\(s\) \['bogus'\]"):
        rejected.run_rejected_case(
            _synthetic_bare_row({**graded, "bogus": 1}, "models/account.yaml")
        )


def test_a_bare_row_carries_the_shared_observation_control_key() -> None:
    # `observedVersion` is flush-time context the shared row vocabulary admits at
    # every row position, so it is not a member name to refuse; the row is graded on
    # its declared members alone.
    row: dict[str, object] = {"id": 1, "balance": "10.00", "observedVersion": 3}
    assert (
        rejected.run_rejected_case(_synthetic_bare_row(row, "models/account.yaml"))
        == "write-required-attribute-missing"
    )


def _synthetic_bare_row(row: dict[str, object], model: str) -> case_format.Case:
    return case_format.Case(
        path=Path("m-value-object-996-synthetic-rejected.yaml"),
        case_id="m-value-object-996",
        shape="rejected",
        tags=("m-value-object", "rejected", "slice-snapshot-1"),
        model=model,
        document={"model": model, "when": {"write": row}, "then": {"rejectedRule": "x"}},
    )


def _synthetic_keyed_rejected(write: dict[str, object], model: str) -> case_format.Case:
    return case_format.Case(
        path=Path("m-unit-work-997-synthetic-rejected.yaml"),
        case_id="m-unit-work-997",
        shape="rejected",
        tags=("m-unit-work", "rejected", "slice-snapshot-1"),
        model=model,
        document={"model": model, "when": {"write": write}, "then": {"rejectedRule": "x"}},
    )


def test_run_rejected_case_keyed_write_names_its_own_entity_not_the_default_target() -> None:
    # A keyed instruction brings its own handle, so its row is judged against the
    # entity it names rather than the model's default write root — which here is
    # `Tenant`, neither of the two entities written below. The same row is refused
    # as a framework-owned assignment on the temporal entity, whose axis declares
    # `txStart`, and as an undeclared member on the non-temporal one.
    row = {"id": 2, "txStart": "2024-03-01T00:00:00.000000Z"}
    temporal: dict[str, object] = {"mutation": "amend", "entity": "Lease", "row": row}
    non_temporal: dict[str, object] = {"mutation": "amend", "entity": "LeaseNote", "row": row}
    model = "models/lease.yaml"
    assert (
        rejected.run_rejected_case(_synthetic_keyed_rejected(temporal, model))
        == "framework-owned-member-assigned"
    )
    with pytest.raises(UnclassifiedEngineError, match="txStart"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(non_temporal, model))


def test_run_rejected_case_reads_a_row_without_a_revision_as_a_keyed_instruction() -> None:
    # The serde's own discriminator: with no revision, a `row` document is keyed,
    # so a keyed-only verb is admitted to its target's judgment.
    write: dict[str, object] = {
        "mutation": "amend",
        "entity": "Lease",
        "row": {"id": 1, "term": "annual"},
    }
    with pytest.raises(UnclassifiedEngineError, match="accepted a write"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/lease.yaml"))


def test_run_rejected_case_reads_a_retired_plural_keyed_form_as_a_bare_row() -> None:
    write: dict[str, object] = {"mutation": "amend", "entity": "Lease", "rows": [{"id": 1}]}
    with pytest.raises(UnclassifiedEngineError, match="rows"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/lease.yaml"))


def test_run_rejected_case_raises_for_a_malformed_keyed_instruction() -> None:
    malformed: dict[str, object] = {"mutation": "amend", "row": {"id": 1}}
    with pytest.raises(UnclassifiedEngineError, match="missing required key"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(malformed, "models/position.yaml"))


@pytest.mark.parametrize(
    "write",
    [[{"id": 1, "value": 150.00}], [{"id": 1, "value": 150.00}, {"id": 2, "value": 250.00}]],
)
def test_run_rejected_case_refuses_an_array(
    write: list[dict[str, object]],
) -> None:
    # An array carries no member for this dispatch to read. Asking it for one
    # instead reaches the bare-row case with a list, which decodes as a mapping of
    # pairs and fails on the row's own data rather than on the form — a raw
    # carrier error where the case's defect is that no rejected lane defines this
    # input at all.
    case = _synthetic_keyed_rejected(cast("dict[str, object]", write), "models/position.yaml")
    with pytest.raises(UnclassifiedEngineError, match="carries none"):
        rejected.run_rejected_case(case)


def test_a_default_target_over_a_multi_family_model_is_refused() -> None:
    # The default-target convention names "the family root", singular, so a
    # model carrying several families has no default to resolve and the case
    # must name its target explicitly — never an arbitrary one of them.
    case = case_format.Case(
        path=Path("m-inheritance-997-synthetic-rejected.yaml"),
        case_id="m-inheritance-997",
        shape="rejected",
        tags=("m-inheritance", "rejected", "slice-snapshot-1"),
        model="models/workshop.yaml",
        document={
            "model": "models/workshop.yaml",
            "when": {"write": {"id": 1}},
            "then": {"rejectedRule": "x"},
        },
    )
    with pytest.raises(UnclassifiedEngineError, match="no single inheritance family root"):
        rejected.run_rejected_case(case)


def test_run_rejected_case_raises_when_the_query_is_unexpectedly_accepted() -> None:
    valid: dict[str, object] = {"objectQuery": {"target": "Animal", "predicate": {"true": {}}}}
    with pytest.raises(UnclassifiedEngineError, match="accepted an Object Query"):
        rejected.run_rejected_case(_synthetic_rejected(valid))


def test_run_rejected_case_raises_when_model_unexpectedly_accepted() -> None:
    valid_model: dict[str, object] = {
        "model": {
            "entities": [
                {
                    "name": "Widget",
                    "table": "widget",
                    "attributes": [
                        {"name": "id", "type": "int64", "column": "id", "primaryKey": True}
                    ],
                }
            ]
        }
    }
    with pytest.raises(UnclassifiedEngineError, match="accepted an inline model"):
        rejected.run_rejected_case(_synthetic_rejected(valid_model))


def _bare_account_insert(row: dict[str, object]) -> case_format.Case:
    document: dict[str, object] = {
        "model": "models/account.yaml",
        "when": {"write": row},
        "then": {"rejectedRule": "x"},
    }
    return case_format.Case(
        path=Path("m-unit-work-998-synthetic-rejected.yaml"),
        case_id="m-unit-work-998",
        shape="rejected",
        tags=("m-unit-work", "rejected", "slice-snapshot-1"),
        model="models/account.yaml",
        document=document,
    )


def test_run_rejected_case_raises_when_write_unexpectedly_accepted() -> None:
    case = _bare_account_insert({"id": 1, "owner": "Ada", "balance": "100.00"})
    with pytest.raises(UnclassifiedEngineError, match="accepted a write"):
        rejected.run_rejected_case(case)


def test_a_bare_insert_row_stating_the_version_is_refused_as_authoring_it() -> None:
    case = _bare_account_insert({"id": 1, "owner": "Ada", "balance": "100.00", "version": 1})
    assert rejected.run_rejected_case(case) == "framework-owned-member-assigned"


def test_run_rejected_case_raises_for_a_malformed_query() -> None:
    malformed_query: dict[str, object] = {
        "objectQuery": {"target": "Animal", "predicate": {"eq": {}}}
    }
    with pytest.raises(UnclassifiedEngineError, match="missing required key"):
        rejected.run_rejected_case(_synthetic_rejected(malformed_query))


def test_run_rejected_case_raises_for_a_malformed_inline_model() -> None:
    # The schema answers first, so a document that is not a descriptor at all is
    # ITS refusal — reported against the case rather than graded as a rule.
    malformed_model: dict[str, object] = {"model": {"entities": [{"attributes": []}]}}
    with pytest.raises(UnclassifiedEngineError, match="descriptor-schema-invalid"):
        rejected.run_rejected_case(_synthetic_rejected(malformed_model))


def test_an_admitted_family_shape_beside_a_second_schema_violation_is_the_schemas() -> None:
    # A subtype that declares the strategy is admitted alone; a misspelled type
    # elsewhere is a second violation, which leaves the schema's refusal standing.
    model: dict[str, object] = {
        "entities": [
            {
                "name": "Animal",
                "table": "animal",
                "inheritance": {
                    "role": "root",
                    "strategy": "table-per-hierarchy",
                    "tag": {"column": "kind"},
                },
                "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            },
            {
                "name": "Dog",
                "inheritance": {
                    "role": "concrete-subtype",
                    "strategy": "table-per-hierarchy",
                    "parent": "Animal",
                    "tagValue": "dog",
                },
                "attributes": [{"name": "bark", "type": "int32", "nullable": "yes"}],
            },
        ]
    }
    with pytest.raises(UnclassifiedEngineError, match="descriptor-schema-invalid"):
        rejected.run_rejected_case(_synthetic_rejected({"model": model}))


def test_run_rejected_case_raises_for_an_inline_model_the_schema_refuses() -> None:
    # A schema refusal no admitted family shape answers stays
    # `descriptor-schema-invalid`: an engine report, never a graded rule, since a
    # rejected case names a model rule.
    schema_invalid: dict[str, object] = {
        "model": {
            "entities": [
                {
                    "name": "Widget",
                    "table": "widget",
                    "attributes": [
                        {"name": "id", "type": "int64", "primaryKey": True},
                        {"name": "x", "type": "notatype"},
                    ],
                }
            ]
        }
    }
    with pytest.raises(UnclassifiedEngineError, match="schema violation"):
        rejected.run_rejected_case(_synthetic_rejected(schema_invalid))


def test_run_rejected_case_raises_for_an_inline_model_with_several_formation_issues() -> None:
    # A rejected case names one rule, and formation reports every defect it
    # finds, so an inline model with two defects reaches the formation door and
    # is an authoring failure rather than a graded rule: no one code is the
    # case's. Two concrete parents in one chain are two issues of the same code,
    # which the guard counts as issues, never collapses into one rule.
    def concrete(name: str, parent: str, column: str) -> dict[str, object]:
        return {
            "name": name,
            "inheritance": {"role": "concrete-subtype", "parent": parent, "tagValue": name.lower()},
            "attributes": [{"name": column, "type": "int32", "column": column, "nullable": True}],
        }

    two_concrete_parents: dict[str, object] = {
        "model": {
            "entities": [
                {
                    "name": "Vessel",
                    "table": "vessel",
                    "inheritance": {
                        "strategy": "table-per-hierarchy",
                        "role": "root",
                        "tag": {"column": "kind"},
                    },
                    "attributes": [
                        {"name": "id", "type": "int64", "column": "id", "primaryKey": True}
                    ],
                },
                concrete("Tug", "Vessel", "pull"),
                concrete("Barge", "Tug", "deck"),
                concrete("Skiff", "Barge", "oars"),
            ]
        }
    }
    with pytest.raises(UnclassifiedEngineError, match="produced 2 formation issues"):
        rejected.run_rejected_case(_synthetic_rejected(two_concrete_parents))


def test_run_rejected_case_raises_when_when_carries_none_of_the_three_inputs() -> None:
    with pytest.raises(UnclassifiedEngineError, match="EXACTLY ONE"):
        rejected.run_rejected_case(_synthetic_rejected({}))


def test_run_rejected_case_raises_when_when_carries_a_query_and_a_model() -> None:
    # The schema `oneOf` cannot protect a caller that reaches the engine without
    # schema validation (a hand-built synthetic case, here) — the engine's own
    # mirror guard must still refuse a multi-input `when`.
    when: dict[str, object] = {"objectQuery": {}, "model": {"entities": []}}
    with pytest.raises(UnclassifiedEngineError, match="EXACTLY ONE"):
        rejected.run_rejected_case(_synthetic_rejected(when))


def test_run_rejected_case_raises_when_when_carries_a_query_and_a_write() -> None:
    when: dict[str, object] = {"objectQuery": {}, "write": {}}
    with pytest.raises(UnclassifiedEngineError, match="EXACTLY ONE"):
        rejected.run_rejected_case(_synthetic_rejected(when))


def test_run_rejected_case_raises_when_when_carries_model_and_write() -> None:
    when: dict[str, object] = {"model": {"entities": []}, "write": {}}
    with pytest.raises(UnclassifiedEngineError, match="EXACTLY ONE"):
        rejected.run_rejected_case(_synthetic_rejected(when))


_SCALAR_THING = "parallax.compatibility.ScalarThing"


@pytest.mark.parametrize(
    "write",
    [
        {"mutation": "amend", "entity": _SCALAR_THING, "rows": [{"id": 1}], "row": {"id": 1}},
        {
            "mutation": "amend",
            "entity": _SCALAR_THING,
            "row": {"id": 1},
            "target": {"entity": _SCALAR_THING, "predicate": {"true": {}}},
        },
        {
            "mutation": "amend",
            "entity": _SCALAR_THING,
            "row": {"id": 1},
            "at": "2024-03-01T00:00:00.000000Z",
        },
    ],
    ids=["rows-and-row", "row-and-target", "case-clock-context"],
)
def test_a_mixture_of_instruction_carriers_is_malformed_rather_than_graded(
    write: dict[str, object],
) -> None:
    # Each would be a persistence refusal if the extra member were discarded, so
    # the document fails the case as no write-instruction form.
    with pytest.raises(UnclassifiedEngineError, match="unexpected key"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/scalars.yaml"))


def test_an_unclassified_instruction_refusal_fails_the_case() -> None:
    # An undeclared member is a plain refusal carrying no rule, so no rejected case
    # can grade it, whichever form carries it.
    write: dict[str, object] = {
        "mutation": "amend",
        "entity": "Lease",
        "row": {"id": 1, "notAMember": 1},
    }
    with pytest.raises(UnclassifiedEngineError, match="notAMember"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/lease.yaml"))


def test_a_bare_row_naming_an_observed_milestone_coordinate_is_malformed() -> None:
    # The schema refuses the coordinate on every row; a caller reaching the lane
    # without it still hears an authoring failure rather than a graded rule.
    row: dict[str, object] = {"id": 1, "balance": "10.00", "observedTxStart": "x"}
    with pytest.raises(UnclassifiedEngineError, match="observedTxStart"):
        rejected.run_rejected_case(_synthetic_bare_row(row, "models/account.yaml"))


_READ_ONLY_FAMILY = "models/read-only-inheritance.yaml"


@pytest.mark.parametrize(
    "write",
    [
        {
            "mutation": "amend",
            "entity": "parallax.compatibility.Magazine",
            "row": {"id": 1},
            "ifVersion": 1,
        },
        # Unclassified target defects — a destructive verb naming more than the
        # key, a misstated revision — none weighed for a read-only family.
        {
            "mutation": "delete",
            "entity": "parallax.compatibility.Periodical",
            "row": {"id": 1, "title": "t"},
            "ifVersion": 1,
        },
        {
            "mutation": "replace",
            "entity": "parallax.compatibility.Publication",
            "row": {"id": 1},
            "ifTxStart": "2024-01-01T00:00:00.000000Z",
        },
    ],
    ids=["concrete-subtype", "abstract-subtype", "abstract-root"],
)
def test_a_target_instruction_to_a_read_only_family_is_refused_first(
    write: dict[str, object],
) -> None:
    assert (
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, _READ_ONLY_FAMILY))
        == "read-only-write-target"
    )


def test_a_predicate_replacement_carrying_a_row_stays_predicate_selected() -> None:
    # The replacement's `row` is its payload beside the `target`, never a target
    # instruction's carrier: dispatched as one, it would be malformed.
    write: dict[str, object] = {
        "mutation": "replace",
        "target": {
            "entity": "parallax.compatibility.Magazine",
            "predicate": {"eq": {"path": "parallax.compatibility.Magazine.id", "value": 1}},
        },
        "row": {"title": "t"},
    }
    assert (
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, _READ_ONLY_FAMILY))
        == "read-only-write-target"
    )


def test_a_read_write_target_instruction_accepted_by_preparation_fails_the_case() -> None:
    write: dict[str, object] = {
        "mutation": "amend",
        "entity": "parallax.compatibility.Car",
        "row": {"id": 1, "doors": 4},
        "ifVersion": 1,
    }
    with pytest.raises(UnclassifiedEngineError, match="accepted a write"):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/vehicle.yaml"))


@pytest.mark.parametrize(
    ("write", "detail"),
    [
        (
            {
                "mutation": "amend",
                "entity": "parallax.compatibility.Car",
                "row": {"id": 1},
                "ifTxStart": "2024-01-01T00:00:00.000000Z",
            },
            "takes version",
        ),
        (
            {
                "mutation": "amend",
                "entity": "parallax.compatibility.Car",
                "row": {"id": 1},
                "ifVersion": 1,
                "at": "2024-01-01T00:00:00.000000Z",
            },
            "unexpected",
        ),
        (
            {"mutation": "amend", "entity": "parallax.compatibility.Car", "row": 1, "ifVersion": 1},
            "row",
        ),
    ],
    ids=["misstated-revision", "case-context-member", "non-object-row"],
)
def test_an_unclassified_or_malformed_target_instruction_fails_the_case(
    write: dict[str, object], detail: str
) -> None:
    # A target instruction carries no case-only member to set aside, so it is
    # validated whole; its own refusals carry no rule a rejected case could grade.
    with pytest.raises(UnclassifiedEngineError, match=detail):
        rejected.run_rejected_case(_synthetic_keyed_rejected(write, "models/vehicle.yaml"))
