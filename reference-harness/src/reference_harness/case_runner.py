"""Case dispatch and the assertion layers shared across case shapes.

Schema validation runs statically over the corpus. The runner checks the shape
it relies on, canonical SQL, serialization and equivalent encodings. Reads,
Unit Work Scenarios and write sequences own their observations and execution.
"""

from __future__ import annotations

import contextlib
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any, Final

from jsonschema.exceptions import best_match

from . import errors, serde
from ._case_execution import CaseExecution
from .case import Case, Entity, Model, entry_pairs, entry_statements, states_revision
from .case_assertions import CaseFailure, Grading
from .case_preflight import preflight_case_literals
from .database_binding import (
    BINDING_REJECTED_RULES,
    BindingRejection,
    PhysicalTable,
    normalize_binding,
    resolve_binding,
)
from .ddl_builder import ddl_for, quote_identifier
from .evolution_validate import validate_evolution
from .family_shapes import family_shape
from .inheritance import (
    MODEL_REJECTED_RULES,
    PREDICATE_REJECTED_RULES,
    WRITE_REJECTED_RULES,
    Family,
    reads_no_concrete,
    validate_family,
)
from .keyed_write_validate import (
    KEYED_WRITE_REJECTED_RULES,
    KeyedWriteApplicabilityError,
    validate_keyed_assignment_members,
    validate_keyed_identity,
    validate_keyed_write_shape,
)
from .metamodel import (
    MODEL_REJECTED_RULES as METAMODEL_MODEL_REJECTED_RULES,
)
from .metamodel import validate_foundations
from .object_query_oracle import assert_case_read
from .object_query_oracle import row as object_query_row
from .object_query_oracle.includes import refuse_path_past_back_reference
from .object_query_validate import validate_object_query, validate_query_positions
from .pk_gen import MODEL_REJECTED_RULES as PK_GEN_MODEL_REJECTED_RULES
from .pk_gen import native_sequences, validate_shared_allocators
from .predicate_write_validate import PREDICATE_WRITE_REJECTED_RULES, validate_predicate_write
from .providers import Catalog, DatabaseProvider
from .provisioning import apply_given, provision, provision_empty
from .relationship import MODEL_REJECTED_RULES as RELATIONSHIP_MODEL_REJECTED_RULES
from .relationship import validate_relationship_declarations, validate_relationship_types
from .schemas import registry_for, validator_for
from .sql_normalize import normalize
from .statements import dialect_problems
from .storage_layout import (
    MODEL_REJECTED_RULES as STORAGE_LAYOUT_MODEL_REJECTED_RULES,
)
from .storage_layout import validate_storage_layout
from .table_state import assert_table_state
from .temporal_selection_validate import normalize_authored_temporal_selections
from .temporality import derive_temporal_structure
from .unit_work_scenario import assert_unit_work_scenario
from .value_object_resolve import REJECTED_RULES, RejectionError
from .write_plan import (
    assert_write_values,
    classify_write_row,
    golden_set_columns,
    has_version_gate,
    version_column,
    write_column_order,
)
from .write_sequence import assert_write_sequence
from .write_validate import (
    WRITE_PERSISTENCE_REJECTED_RULES,
    target_write_violation,
    undeclared_members,
    validate_keyed_row_values,
    validate_subtype_write,
    validate_write,
    validate_write_persistence,
)

# The full pre-SQL rejection vocabulary spans value objects, queries,
# inheritance, storage layout, relationships, writes, and keyed-instruction shape. The
# compatibility-case schema's `rejectedRule` enum is the source of truth; these
# sets MUST stay in lockstep with it.
ALL_REJECTED_RULES = (
    REJECTED_RULES
    | METAMODEL_MODEL_REJECTED_RULES
    | PK_GEN_MODEL_REJECTED_RULES
    | MODEL_REJECTED_RULES
    | STORAGE_LAYOUT_MODEL_REJECTED_RULES
    | RELATIONSHIP_MODEL_REJECTED_RULES
    | PREDICATE_REJECTED_RULES
    | WRITE_REJECTED_RULES
    | KEYED_WRITE_REJECTED_RULES
    | PREDICATE_WRITE_REJECTED_RULES
    | WRITE_PERSISTENCE_REJECTED_RULES
    | BINDING_REJECTED_RULES
)


def _assert_schema(case: Case) -> None:
    # Layer 1 is enforced statically across the whole tree by schema_validate.
    # Here we assert the minimal structural invariants the runner relies on so a
    # malformed case fails loudly rather than deep in execution.
    shape = case.shape
    assert_shape = _SHAPE_ASSERTIONS.get(shape) if isinstance(shape, str) else None
    if assert_shape is not None:
        assert_shape(case)
    elif "objectQuery" not in case.when:
        raise CaseFailure(f"{case.path.name}: missing objectQuery")
    if not case.model.class_name:
        raise CaseFailure(f"{case.path.name}: model has no class name")


def _assert_write_sequence_shape(case: Case) -> None:
    if not case.expected_table_state:
        raise CaseFailure(f"{case.path.name}: write sequence missing then.tableState")


def _assert_scenario_shape(case: Case) -> None:
    """Nothing: none of a Scenario's shape is this check's to adjudicate.

    The static pass refuses what the document says about itself, and
    :func:`~reference_harness.unit_work_scenario.assert_unit_work_scenario` —
    which :func:`run_case` reaches after :func:`_assert_schema`, on the same
    branch — refuses what grading a run needs. Registering the shape keeps a
    Scenario clear of the read-shape requirement :func:`_assert_schema` ends in.
    """


def _assert_conflict_shape(case: Case) -> None:
    if not case.attempts:
        raise CaseFailure(f"{case.path.name}: conflict case missing attempts")
    # The target is a property of the document, not of a dialect or of an
    # execution path, so it is refused HERE — the one layer every conflict shape
    # reaches. A conflict attempt's `write` names no entity of its own, so its
    # target is the model's first declared entity.
    target = case.model.root_entity
    if target.is_temporal:
        raise CaseFailure(
            f"{case.path.name}: {target.name} is temporal, and a conflict case's write targets "
            f"a non-temporal Entity — a temporal write's race is an interleaved scenario "
            f"(m-case-format 'Conflict cases')."
        )


def _assert_error_shape(case: Case) -> None:
    if not case.error_class:
        raise CaseFailure(f"{case.path.name}: error case missing errorClass")
    if not case.expected_native_code:
        raise CaseFailure(f"{case.path.name}: error case missing then.nativeCode")
    if not (_error_has_golden(case, "postgres") or _error_has_golden(case, "mariadb")):
        raise CaseFailure(
            f"{case.path.name}: error case declares no trigger — needs then.statements "
            f"(single-connection) or a non-empty concurrency choreography"
        )
    _assert_commit_is_a_nodes_last_step(case)
    _assert_blocking_steps_are_released(case)
    _assert_blocking_steps_wait_alone(case)
    _assert_raises_marks(case)


def _assert_concurrency_success_shape(case: Case) -> None:
    if not (_concurrency_has_golden(case, "postgres") or _concurrency_has_golden(case, "mariadb")):
        raise CaseFailure(
            f"{case.path.name}: concurrency-success case has an empty concurrency "
            f"choreography (no round declares a golden statement)"
        )
    # Fail fast (DB-free, timing-independent) if a success step omits its `kind` or a
    # `read` forgot expectRows: the runner branches read-vs-write on the EXPLICIT kind
    # (no SQL-verb sniffing), so a mis-declared step would mis-dispatch. Redundant with
    # the schema (which requires kind + the read/write expectRows rule), as defense.
    _assert_concurrency_success_step_kinds(case)
    _assert_commit_is_a_nodes_last_step(case)
    _assert_blocking_steps_are_released(case)
    _assert_blocking_steps_wait_alone(case)


def _assert_boundary_shape(case: Case) -> None:
    if not case.boundary:
        raise CaseFailure(f"{case.path.name}: boundary case has no actions")
    if not case.outcome:
        raise CaseFailure(f"{case.path.name}: boundary case missing outcome")


def _assert_edit_shape(case: Case) -> None:
    if not case.edit_source:
        raise CaseFailure(f"{case.path.name}: edit case has no source")


def _assert_rejected_shape(case: Case) -> None:
    if case.rejected_rule not in ALL_REJECTED_RULES:
        raise CaseFailure(
            f"{case.path.name}: rejected case then.rejectedRule "
            f"{case.rejected_rule!r} is not a known rule"
        )
    # A rejected case pins a SINGLE invalid input, so its `when` MUST carry
    # EXACTLY ONE of `objectQuery` / `write` / `model` / `binding` (the normative "exactly
    # one invalid input" rule, m-case-format Rejected cases). This guard is a
    # defense-in-depth mirror of the schema's `oneOf`
    # (compatibility-case.schema.json rejected branch): it keeps the constraint
    # enforced even if some future caller reaches the runner without schema
    # validation, and `_assert_rejected` dispatches on the single member
    # present.
    present = [
        member for member in ("objectQuery", "write", "model", "binding") if member in case.when
    ]
    if len(present) != 1:
        raise CaseFailure(
            f"{case.path.name}: a rejected case MUST carry EXACTLY ONE of "
            f"when.objectQuery / when.write / when.model / when.binding (one invalid input); found "
            f"{present or 'none'}."
        )


def _assert_evolution_shape(case: Case) -> None:
    if case.evolve_later is None:
        raise CaseFailure(f"{case.path.name}: evolution case names no later endpoint")
    if not isinstance(case.expected_evolution, dict):
        raise CaseFailure(f"{case.path.name}: evolution case missing then.evolution")


_SHAPE_ASSERTIONS: dict[str, Callable[[Case], None]] = {
    "writeSequence": _assert_write_sequence_shape,
    "scenario": _assert_scenario_shape,
    "conflict": _assert_conflict_shape,
    "error": _assert_error_shape,
    "concurrencySuccess": _assert_concurrency_success_shape,
    "boundary": _assert_boundary_shape,
    "edit": _assert_edit_shape,
    "rejected": _assert_rejected_shape,
    "evolution": _assert_evolution_shape,
}


def _assert_normalization(case: Case, dialect: str) -> None:
    for index, statement in enumerate(case.golden_statements(dialect)):
        canonical = normalize(statement, dialect)
        if canonical != statement:
            where = f"then.statements[{index}].sql.{dialect}"
            raise CaseFailure(
                f"{case.path.name}: {where} is not canonical.\n"
                f"  stored:     {statement!r}\n"
                f"  normalized: {canonical!r}"
            )


def _assert_serde(case: Case) -> None:
    # Layer 4a: Object Query serde. A read case has one top-level query; a
    # scenario case has one per read step; a write-sequence case and a
    # conflict case (m-concurrency) have none. Layer 4b: metamodel (descriptor)
    # serde — always.
    shape = case.shape
    documents = _SERDE_DOCUMENTS.get(shape, _read_query) if isinstance(shape, str) else _read_query
    for document in documents(case):
        serde.assert_roundtrip(document)
    serde.assert_roundtrip(case.model.descriptor)


def _read_query(case: Case) -> list[Any]:
    return [case.object_query]


def _edit_source_query(case: Case) -> list[Any]:
    query = case.edit_source.get("objectQuery")
    return [query] if isinstance(query, dict) else []


def _step_queries(steps: list[dict[str, Any]]) -> list[Any]:
    # Read steps carry an `objectQuery`; write steps carry none.
    return [step["objectQuery"] for step in steps if "objectQuery" in step]


def _rejected_input(case: Case) -> list[Any]:
    # A rejected case carries the invalid input under `when.objectQuery` (a
    # schema-valid m-object-query document — serde it), `when.write` (a neutral
    # write row, which has no query to serde), OR `when.model` (an inline
    # descriptor, which `_validate_rejected_model` round-trips once it knows the
    # descriptor is schema-valid: an admitted family shape is not, m-case-format).
    # The referenced (valid) descriptor still round-trips after it.
    if "objectQuery" in case.when:
        return [case.when["objectQuery"]]
    return []


def _no_query(_case: Case) -> list[Any]:
    return []


# The documents Layer 4a round-trips per shape; any other shape is a read.
_SERDE_DOCUMENTS: dict[str, Callable[[Case], list[Any]]] = {
    "edit": _edit_source_query,
    "scenario": lambda case: _step_queries(case.scenario),
    "rejected": _rejected_input,
    "writeSequence": _no_query,
    "conflict": _no_query,
    "error": _no_query,
    "concurrencySuccess": _no_query,
}


def _assert_equivalent_encodings(case: Case) -> None:
    """Layer 4c: every declared alternate encoding collapses to its canonical read.

    Dialect-agnostic and database-free. A top-level read compares entries under
    ``when.equivalentEncodings`` to ``when.objectQuery``; a scenario read step does
    the same with its own sibling field and its own query. Authoring normalization
    first makes an omitted Transaction-Time selection explicit, then ordinary
    serde canonicalization proves both surface spellings denote one canonical
    query.
    """
    family = Family(case.model.entity_defs)
    if case.is_scenario:
        for step_index, step in enumerate(case.scenario):
            encodings = step.get("equivalentEncodings", [])
            if not encodings:
                continue
            canonical_query = serde.canonical(step["objectQuery"])
            for encoding_index, encoding in enumerate(encodings):
                normalized = normalize_authored_temporal_selections(encoding, family)
                if serde.canonical(normalized) != canonical_query:
                    raise CaseFailure(
                        f"{case.path.name}: scenario[{step_index}].equivalentEncodings"
                        f"[{encoding_index}] does not canonicalize to the step query.\n"
                        f"  encoding (canonical): {serde.canonical(normalized)!r}\n"
                        f"  query (canonical):    {canonical_query!r}"
                    )
        return
    if case.is_write_sequence or case.is_conflict or case.is_error or case.is_concurrency_success:
        return
    canonical_query = serde.canonical(case.object_query)
    for index, encoding in enumerate(case.equivalent_encodings):
        normalized = normalize_authored_temporal_selections(encoding, family)
        if serde.canonical(normalized) != canonical_query:
            raise CaseFailure(
                f"{case.path.name}: equivalentEncodings[{index}] does not "
                f"canonicalize to the case query.\n"
                f"  encoding (canonical): {serde.canonical(normalized)!r}\n"
                f"  query (canonical):    {canonical_query!r}"
            )


def _assert_database_call_count(case: Case, dialect: str) -> None:
    statements = case.golden_statements(dialect)
    if len(statements) != case.database_calls:
        raise CaseFailure(
            f"{case.path.name}: then.statements ({dialect}) has {len(statements)} "
            f"statement(s) but databaseCalls is {case.database_calls}. The statement "
            f"count MUST equal the declared Database Call count."
        )


# --- negative validation (the `rejected` shape) ----------------------------------------


def _assert_rejected(case: Case) -> None:
    """Assert one of the four rejected inputs is refused before SQL.

    A rejected case carries exactly one schema-valid ``when.objectQuery``,
    ``when.write``, inline ``when.model``, or dialect-keyed ``when.binding`` and
    names the violated rule in
    ``then.rejectedRule``.

    A write is dispatched on the members it carries, in order, never on the rule
    the case names (`m-case-format` Rejected cases): a ``target`` is a
    predicate-selected instruction, whose replacement also carries a ``row``;
    otherwise a singular ``row`` stating a revision (``ifVersion`` or
    ``ifTxStart``) is a whole TARGET instruction judged by
    ``target_write_violation``, and one stating none a whole KEYED instruction
    judged by :func:`_validate_rejected_keyed_write` against the entity IT
    names; and anything else is the bare neutral write row, an opening run
    through Inheritance's ``validate_subtype_write``, then its authored
    framework-owned names, then ``validate_write``, against the model's default
    write root. Both discriminators are RESERVED from a bare row at this position
    (`compatibility-case.schema.json` ``$defs/bareWriteRow``), so a domain member
    can never be mistaken for one and this dispatch cannot re-read a row as an
    instruction. :func:`_rejected_write_input` dispatches the form and validates
    each explicit one whole against its own definition before any judgement. Inline
    models run the foundational resolver oracles (``validate_foundations``) before
    the semantic rule sets — Primary-Key Generation's shared-allocator rule,
    Inheritance's ``validate_family``, and Storage Layout’s
    ``validate_storage_layout``, including standalone Table ownership and Column
    claims, then defining-join type equality and each relationship declaration's
    own coherence. An inline model those rules accept is then resolved under the
    case binding, so a binding-resolution refusal such as equal declared names
    in one location is graded there. A ``when.binding`` is read by every dialect
    it names and resolved against the top-level model. The referenced top-level
    model remains valid and loadable.

    The raised rule must match exactly. No rejected variant reaches dialect
    selection, provisioning, SQL emission, or database execution.
    """
    expected = case.rejected_rule
    try:
        if "objectQuery" in case.when:
            query = case.when["objectQuery"]
            # Inheritance selection / subtype-scope validation (m-object-query x
            # m-inheritance) decides the resolved position before typed literals.
            validate_query_positions(Family(case.model.entity_defs), query)
            validate_object_query(case.model.entity_defs, case.model.entity(query["target"]), query)
            refuse_path_past_back_reference(case.model, query)
        elif "write" in case.when:
            form, write = _rejected_write_input(case)
            if form == "predicateWriteInstruction":
                _validate_rejected_predicate_write(case, write)
                raise CaseFailure(
                    f"{case.path.name}: predicate write did not match its pre-SQL refusal"
                )
            if form == "keyedWriteInstruction":
                _validate_rejected_keyed_write(case, write)
                raise CaseFailure(
                    f"{case.path.name}: keyed instruction did not match its pre-SQL refusal"
                )
            if form == "targetWriteInstruction":
                _validate_rejected_target_write(case, write)
                raise CaseFailure(
                    f"{case.path.name}: target instruction did not match its pre-SQL refusal"
                )
            # Persistence admission runs first, as it does for every instruction
            # form (`m-unit-work` "Writes to a ReadOnly family"). The
            # concrete-subtype payload-shape and target-validity rules run next,
            # unconditionally (`m-inheritance` "A validator checks these
            # payload-shape rules... before the target-validity rule"): a malformed
            # inheritance payload has no well-defined target for the declared-member
            # walk to run against. A no-op on a non-inheritance model.
            #
            # The default write root is resolved HERE rather than up front: the
            # three instruction forms above name their own handle, so a model with no
            # default is only a defect for the bare row, which names none.
            entity = _rejected_default_root(case)
            validate_write_persistence(entity)
            validate_subtype_write(entity, case.model.entity_defs, write)
            validate_keyed_assignment_members(entity, "insert", write)
            _assert_bare_row_members_declared(case, entity, write)
            validate_write(entity, write)
        elif "model" in case.when:
            _validate_rejected_model(case)
        elif "binding" in case.when:
            _validate_rejected_binding(case)
        else:  # pragma: no cover - guarded by _assert_schema
            raise CaseFailure(
                f"{case.path.name}: rejected case needs when.objectQuery / when.write / "
                f"when.model / when.binding"
            )
    except RejectionError as exc:
        if exc.rule != expected:
            raise CaseFailure(
                f"{case.path.name}: input was rejected with rule {exc.rule!r} "
                f"({exc.detail}) but the case expects then.rejectedRule {expected!r}."
            ) from exc
        return
    raise CaseFailure(
        f"{case.path.name}: expected a pre-SQL rejection ({expected!r}) but model-aware "
        f"validation ACCEPTED the input."
    )


_BINDING_DIALECTS: Final = ("postgres", "mariadb")


def _validate_rejected_model(case: Case) -> None:
    """Run every formation rule over the inline ``when.model``, then resolve the
    model it describes under the case binding.

    A schema-valid model round-trips through descriptor serde first. A
    schema-invalid one is graded only as one admitted family shape whose
    declarations, formed as written, are refused with a rule the shape admits.
    That the refusal is formation's one issue, at the violating Entity, is
    graded by the bindings that collect every issue with its location: these
    validators stop at the first issue and carry no location.
    """
    document = case.when["model"]
    shape = family_shape(case.path.name, document)
    if shape is None:
        serde.assert_roundtrip(document)
    try:
        _refuse_binding(case, _formed_inline(case, document), _rejected_model_bindings(case))
    except RejectionError as exc:
        if shape is not None and exc.rule not in shape.rules:
            raise CaseFailure(
                f"{case.path.name}: the inline model's family shape admits "
                f"{sorted(shape.rules)!r}, but formation answered {exc.rule!r}"
            ) from exc
        raise


def _rejected_model_bindings(case: Case) -> dict[str, Mapping[str, Any]]:
    return {dialect: case.binding_document(dialect) for dialect in _BINDING_DIALECTS}


def _formed_inline(case: Case, document: Mapping[str, Any]) -> Model:
    """The model the inline *document* describes, raising :class:`RejectionError`
    with the first formation rule it breaks."""
    inline_model = derive_temporal_structure(document)
    inline_entities = inline_model.get("entities")
    if not isinstance(inline_entities, list):
        inline_entity = inline_model.get("entity")
        inline_entities = [inline_entity] if isinstance(inline_entity, dict) else []
    validate_foundations(inline_entities)
    validate_shared_allocators(inline_entities)
    validate_family(inline_model)
    validate_storage_layout(inline_entities)
    validate_relationship_types(inline_entities)
    validate_relationship_declarations(inline_entities)
    return Model(path=case.path, descriptor=inline_model)


def _validate_rejected_binding(case: Case) -> None:
    """Read and resolve every dialect's ``when.binding`` against the case model."""
    bindings = case.when["binding"]
    documents = {dialect: bindings[dialect] for dialect in _BINDING_DIALECTS if dialect in bindings}
    if not documents:
        raise CaseFailure(f"{case.path.name}: when.binding names no dialect's binding")
    _refuse_binding(case, case.model, documents)


def _refuse_binding(case: Case, model: Model, documents: Mapping[str, Any]) -> None:
    """Read each dialect's binding in *documents* and resolve *model* under it,
    raising the one binding issue every dialect refuses it with.

    A dialect accepting the binding, dialects disagreeing, or a refusal of more
    than one issue is a case defect: a rejected case isolates one rule.
    """
    rules: dict[str, str] = {}
    for dialect, document in documents.items():
        try:
            resolve_binding(model, normalize_binding(document, dialect), dialect)
        except BindingRejection as exc:
            codes = sorted({issue.code for issue in exc.issues})
            if len(codes) != 1:
                raise CaseFailure(
                    f"{case.path.name}: the {dialect} binding raised {codes!r}; a rejected "
                    f"case isolates exactly one rule"
                ) from exc
            rules[dialect] = codes[0]
            continue
        raise CaseFailure(
            f"{case.path.name}: the {dialect} binding was read and resolved, but the case "
            f"expects it rejected pre-SQL"
        )
    if len(set(rules.values())) != 1:
        raise CaseFailure(f"{case.path.name}: the dialects refuse the binding differently: {rules}")
    rule = next(iter(rules.values()))
    raise RejectionError(rule, f"every dialect's binding refused with {rule}")


def _rejected_default_root(case: Case) -> Entity:
    """The entity a rejected case's ``when`` is resolved against but never names.

    A bare ``when.write`` row carries no entity handle of its own, so it resolves
    against the model's DEFAULT write root (`m-case-format` Rejected cases): the
    inheritance-family root when the model declares exactly one family, else — when
    the model declares no family at all — its own first entity. A rejected
    ``when.objectQuery`` names its own queried position and reaches none of this.

    A model declaring SEVERAL families names no single root, so it has no default
    and the case must carry its own handle; resolving such a model to whichever
    entity happens to be declared first would grade a rule against an entity the
    case never asked about.
    """
    entities = case.model.entities
    participants = [entity for entity in entities if entity.inheritance is not None]
    if not participants:
        return entities[0]
    roots = [entity for entity in participants if entity.role == "root"]
    if len(roots) != 1:
        raise CaseFailure(
            f"{case.path.name}: the case's model declares {len(roots)} inheritance family "
            f"roots, so a `when` naming no explicit target has no default write root to "
            f"resolve against"
        )
    return roots[0]


def _assert_bare_row_members_declared(case: Case, entity: Entity, row: dict[str, Any]) -> None:
    """Fail the case when the bare row names members *entity* does not declare.

    Member honesty is a case-authoring judgement, not a violated normative MUST: an
    undeclared name resolves to no declared position, so no rule of the closed
    ``then.rejectedRule`` vocabulary is about it, and grading the row anyway would
    report whichever rule some OTHER member happens to violate — a case that passes
    while testing something it never claimed. The keyed instruction lane refuses the
    same way (:func:`_validate_rejected_keyed_write`), so one neutral write row is
    judged one way whichever form carries it.

    Asked AFTER the concrete-subtype protocol, which `m-inheritance` orders first and
    which owns the family-specific names a row may not carry: the tag column and the
    ``tag`` / ``tagValue`` / ``_type`` handles are
    ``subtype-write-metadata-field``, and a sibling branch's attribute is
    ``subtype-write-sibling-attribute``. Those are classified rules, so they must not
    be reported as authoring defects.
    """
    unknown = undeclared_members(entity, row)
    if unknown:
        raise CaseFailure(
            f"{case.path.name}: the bare write row names {unknown}, which are not "
            f"attributes or value objects of {entity.name}"
        )


def _rejected_write_input(case: Case) -> tuple[str | None, dict[str, Any]]:
    """The ONE ``when.write`` document a rejected case puts under test, with the
    ``write-instruction.schema.json`` definition its members dispatch it to —
    ``None`` for the bare neutral write row.

    The members dispatch it in order, as write-instruction serde does: a
    ``target`` names a predicate-selected instruction, otherwise a ``row`` names
    a target instruction when it states a revision and a keyed one when it
    states none. Each explicit form is then validated whole against its own
    definition (`m-case-format` Rejected cases), so a document mixing two forms'
    members, or missing one its form requires, is a case-authoring failure
    rather than graded as whichever form the dispatch reached first. Only an
    object carries members to dispatch on, so anything else is refused by shape.
    """
    write = case.when.get("write")
    if not isinstance(write, dict):
        raise CaseFailure(
            f"{case.path.name}: a rejected `when.write` is a predicate-selected, keyed, or "
            f"target instruction, or a bare neutral write row — all objects, whose members "
            f"decide which; a {type(write).__name__} carries none."
        )
    form = (
        "predicateWriteInstruction"
        if "target" in write
        else ("targetWriteInstruction" if states_revision(write) else "keyedWriteInstruction")
        if "row" in write
        else None
    )
    if form is not None:
        error = best_match(_INSTRUCTION_VALIDATORS[form].iter_errors(write))
        if error is not None:
            location = "/".join(str(part) for part in error.absolute_path) or "<root>"
            raise CaseFailure(
                f"{case.path.name}: a rejected `when.write` dispatched to `{form}` is not a "
                f"whole `{form}` (m-case-format Rejected cases): at {location}: {error.message}"
            )
    return form, write


_SCHEMAS, _SCHEMA_REGISTRY = registry_for(Path(__file__))
_WRITE_INSTRUCTION_ID: Final = _SCHEMAS["write-instruction.schema.json"]["$id"]
_INSTRUCTION_VALIDATORS: Final = {
    definition: validator_for(
        {"$ref": f"{_WRITE_INSTRUCTION_ID}#/$defs/{definition}"}, _SCHEMA_REGISTRY
    )
    for definition in (
        "keyedWriteInstruction",
        "targetWriteInstruction",
        "predicateWriteInstruction",
    )
}


def _validate_rejected_keyed_write(case: Case, write: dict[str, Any]) -> None:
    """Run the keyed-instruction rules against the entity the instruction names.

    A keyed instruction brings its own ``entity`` handle, so — unlike the bare
    neutral write row beside it — nothing here falls back to the model's default
    write root; an undeclared handle is a case-authoring failure rather than a
    silent resolution against some other entity.

    Persistence admission precedes all of it (`m-unit-work` "Writes to a ReadOnly
    family"): a read-only family is refused whatever the instruction carries.

    Instruction applicability precedes the payload. Its row then runs
    concrete-subtype shape, framework-owned assignment names, undeclared
    names, and a destructive row's identity, before its values. A sibling
    branch's attribute or hierarchy metadata keeps its specific subtype
    classification rather than becoming a generic assignment refusal.
    """
    entity_name = write.get("entity")
    try:
        entity = case.model.entity(str(entity_name))
    except KeyError as exc:
        raise CaseFailure(
            f"{case.path.name}: keyed instruction names entity {entity_name!r}, which the "
            f"case's model does not declare"
        ) from exc
    validate_write_persistence(entity)
    try:
        validate_keyed_write_shape(entity, write)
    except KeyedWriteApplicabilityError as exc:
        raise CaseFailure(f"{case.path.name}: {exc}") from exc
    row = write["row"]
    validate_subtype_write(entity, case.model.entity_defs, row)
    validate_keyed_assignment_members(entity, write["mutation"], row)
    unknown = undeclared_members(entity, row)
    if unknown:
        raise CaseFailure(
            f"{case.path.name}: keyed instruction's row names {unknown}, which are not "
            f"attributes or value objects of {entity.name}"
        )
    try:
        validate_keyed_identity(entity, write["mutation"], row)
    except KeyedWriteApplicabilityError as exc:
        raise CaseFailure(f"{case.path.name}: {exc}") from exc
    validate_keyed_row_values(entity, write["mutation"], row)


def _validate_rejected_target_write(case: Case, write: dict[str, Any]) -> None:
    """Run the target-instruction judgements against the entity the instruction names.

    Persistence admission precedes them (`m-unit-work` "Writes to a ReadOnly
    family"). The key, verb, window, revision, and row are then judged by the
    one :func:`~reference_harness.write_validate.target_write_violation` static
    case validation also asks. A null key, the row's concrete-subtype shape,
    and a key literal its type does not decode are the judgements raising a
    rule of the closed vocabulary; every other one carries none, so its detail
    is a case-authoring failure, never a graded refusal.
    """
    entity_name = write.get("entity")
    try:
        entity = case.model.entity(str(entity_name))
    except KeyError as exc:
        raise CaseFailure(
            f"{case.path.name}: target instruction names entity {entity_name!r}, which the "
            f"case's model does not declare"
        ) from exc
    validate_write_persistence(entity)
    violation = target_write_violation(entity, case.model.entity_defs, write)
    if violation is not None:
        raise CaseFailure(f"{case.path.name}: {violation}")


def _validate_rejected_predicate_write(case: Case, write: dict[str, Any]) -> None:
    target = write.get("target", {})
    target_name = target.get("entity") if isinstance(target, dict) else None
    entity = case.model.entity(str(target_name))
    if entity is None:
        return
    validate_write_persistence(entity)
    validate_predicate_write(entity, write, case.model.entity_defs)


def _conflict_versioned_entity(case: Case) -> tuple[Entity, str] | None:
    for entity in case.model.entities:
        if (column := version_column(entity)) is not None:
            return entity, column
    return None


def _assert_conflict_input(case: Case, dialect: str) -> None:
    """Cross-check each conflict attempt's neutral input (① ``write``) against its golden.

    A VERSIONED keyed conflict UPDATE is cross-checked attempt by attempt by
    :func:`_assert_versioned_conflict_input`. An UNVERSIONED
    conflict has no derivation to make — its golden carries no gate and no
    version advance — so it is left to the execution assertion alone. Comparing
    against the golden is legitimate — two AUTHORED representations, never
    grading generated output.
    """
    target = _conflict_versioned_entity(case)
    if target is None:
        return
    entity, version_col = target
    for index, attempt in enumerate(case.attempts):
        _assert_versioned_conflict_input(
            case,
            entity,
            version_col,
            attempt.get("write"),
            entry_pairs(attempt.get("statements"), dialect),
            f"attempts[{index}].write",
            dialect,
        )


def _assert_versioned_conflict_input(
    case: Case,
    entity: Entity,
    version_col: str,
    write: dict[str, Any] | None,
    pairs: list[tuple[str, list[Any]]],
    pointer: str,
    dialect: str,
) -> None:
    """Cross-check one versioned keyed conflict attempt's ① against its golden.

    ① MUST carry ``observedVersion`` — a keyed write against a versioned row
    requires a prior observation in EITHER mode — and the CONCURRENCY MODE ALONE
    decides whether the golden appends the ``and <version> = ?`` gate and the
    trailing observed bind behind it (`m-concurrency`). The derived binds are
    therefore ``[…set values…, pk]`` (:func:`_conflict_set_binds`), extended by
    ``observedVersion`` when gated.
    """
    if write is None:
        raise CaseFailure(
            f"{case.path.name}: a versioned conflict ({pointer}) carries no neutral write "
            f"input (① `write`) — required on every conflict attempt."
        )
    if len(pairs) != 1:
        raise CaseFailure(
            f"{case.path.name}: a versioned conflict ({pointer}) has exactly one golden "
            f"statement, but {len(pairs)} were listed."
        )
    statement, binds = pairs[0]
    _, pk, set_cols, observed = classify_write_row(
        case, entity, write, mutation="amend", opening=False
    )
    if observed is None:
        raise CaseFailure(
            f"{case.path.name}: a versioned conflict's neutral write input ({pointer}) MUST "
            f"carry observedVersion — a keyed UPDATE of a versioned row requires "
            f"a prior observation in either mode, and the advance and gate derive from it."
        )
    expected = [
        *_conflict_set_binds(
            case, entity, version_col, statement, set_cols, observed, pointer, dialect
        ),
        pk,
    ]
    gated = case.concurrency_mode == "optimistic"
    gate_rendered = has_version_gate(statement, version_col, dialect)
    if gate_rendered != gated:
        raise CaseFailure(
            f"{case.path.name}: the golden UPDATE ({pointer}) "
            f"{'renders' if gate_rendered else 'omits'} the version gate under "
            f"{case.concurrency_mode!r} mode — optimistic mode gates, locking mode does not."
        )
    if gated:
        expected.append(observed)
    assert_write_values(case, expected, binds, statement)


def _conflict_set_binds(
    case: Case,
    entity: Entity,
    version_col: str,
    statement: str,
    set_cols: dict[str, Any],
    observed: Any,
    pointer: str,
    dialect: str,
) -> list[Any]:
    """The binds a versioned keyed conflict UPDATE's SET clause contributes, in golden order.

    The domain set columns ① resolves to — in Table Layout order, filtered to the
    present attributes — followed by the FRAMEWORK-DERIVED version advance
    (``observedVersion + 1``), which advances in BOTH concurrency modes and so is
    never conditional on the gate.
    """
    golden_set = golden_set_columns(case, statement)
    set_present = [c for c in write_column_order(case, entity) if c in set_cols]
    expected_cols = [*set_present, version_col]
    if golden_set != [quote_identifier(c, dialect) for c in expected_cols]:
        raise CaseFailure(
            f"{case.path.name}: the golden conflict SET column list {golden_set} != the "
            f"domain set columns + version {expected_cols} the neutral write input "
            f"({pointer}) resolves to."
        )
    return [*(set_cols[column] for column in set_present), observed + 1]


# --- conflict cases (m-concurrency retry contract) ------------------------------------


def _attempt_statements(attempt: dict[str, Any], dialect: str) -> list[str]:
    """The golden write statement(s) a retry attempt lists for *dialect*."""
    return entry_statements(attempt.get("statements"), dialect)


def _conflict_retry_has_golden(case: Case, dialect: str) -> bool:
    """True if any retry attempt lists golden SQL for *dialect*."""
    return any(_attempt_statements(attempt, dialect) for attempt in case.attempts)


def _assert_conflict_retry_normalization(case: Case, dialect: str) -> None:
    for index, attempt in enumerate(case.attempts):
        for sql in _attempt_statements(attempt, dialect):
            canonical = normalize(sql, dialect)
            if canonical != sql:
                raise CaseFailure(
                    f"{case.path.name}: when.attempts[{index}].statements ({dialect}) is "
                    f"not canonical.\n"
                    f"  stored:     {sql!r}\n"
                    f"  normalized: {canonical!r}"
                )


def _assert_conflict_retry(case: Case, db: DatabaseProvider) -> None:
    """Run the given.apply + ordered retry attempts, asserting each affected count.

    This is the observable form of the m-concurrency RETRY contract. The model's
    fixtures are loaded (the versioned row exists), an OPTIONAL out-of-band
    ``given.apply`` simulates a concurrent writer that advanced the version, then
    each attempt's golden keyed ``UPDATE`` is applied in order. A
    stale attempt gates on the version the caller read before writing, so it
    affects ZERO rows (the ``updatedRows != 1`` conflict signal); a retry re-reads
    the now-fresh version and re-applies, affecting exactly ONE row; a final
    attempt comes up short only under a bound that leaves it unreplayed. The
    harness asserts every attempt's affected-row count and (when authored) the
    committed table state the attempts leave.
    """
    dialect = db.dialect
    execution = CaseExecution(case, db)

    apply_given(case, db)

    for index, attempt in enumerate(case.attempts):
        pairs = entry_pairs(attempt.get("statements"), dialect)
        if len(pairs) != 1:
            raise CaseFailure(
                f"{case.path.name}: attempts[{index}] must list exactly one golden "
                f"write for {dialect}, found {len(pairs)}."
            )
        affected = execution.execute(*pairs[0])
        expected = attempt["affectedRows"]
        if affected != expected:
            raise CaseFailure(
                f"{case.path.name}: attempts[{index}] write affected {affected} "
                f"row(s) but affectedRows is {expected}. A stale version "
                f"MUST affect 0 rows (conflict); a fresh-version retry MUST "
                f"affect 1."
            )

    assert_table_state(case, db, after="the retried attempts")


# --- error-code classification cases (m-db-error dialect seam) ----------------------


def _error_statements(case: Case, dialect: str) -> list[str]:
    """Every golden statement an error case lists for *dialect* (for lint/layer 3).

    Single-connection: the ordered top-level ``then.statements``. Two-connection:
    each node's per-round step ``statements``, in round/node order.
    """
    if case.concurrency is None:
        return case.golden_statements(dialect) if dialect in case.golden_dialects else []
    statements: list[str] = []
    for rnd in case.concurrency["rounds"]:
        for node in ("A", "B"):
            step = rnd.get(node)
            if isinstance(step, dict):
                statements.extend(entry_statements(step.get("statements"), dialect))
    return statements


def _error_has_golden(case: Case, dialect: str) -> bool:
    return bool(_error_statements(case, dialect))


def _assert_commit_is_a_nodes_last_step(case: Case) -> None:
    """Guard: a node's ``kind: commit`` step is the LAST step that node declares.

    A held session is opened once, at the case's resolved isolation, and stays one
    transaction for the whole choreography; committing ends it. A step after the
    commit would run in a second transaction the case never described — at a level
    nothing states and with locks the first one released — so which transaction a
    round belongs to would stop being readable off the case. Database-free and
    timing-independent, run pre-flight, naming the offending
    ``/concurrency/rounds/{i}/{node}`` pointer.
    """
    concurrency = case.concurrency or {}
    committed_at: dict[str, int] = {}
    for index, rnd in enumerate(concurrency.get("rounds", [])):
        for node in ("A", "B"):
            step = rnd.get(node)
            if not isinstance(step, dict):
                continue
            if node in committed_at:
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: node {node} "
                    f"already committed at round {committed_at[node]}; a commit ends the "
                    f"transaction the node opened, so it must be that node's last step"
                )
            if step.get("kind") == "commit":
                committed_at[node] = index


def _assert_blocking_steps_are_released(case: Case) -> None:
    """Guard: a peer step comes after each blocking step and before its node's next.

    A blocking step's statement finishes only when its peer releases the lock,
    and its node's next step waits for that. With no peer step in between,
    nothing could release it, so the choreography would hang until the extended
    lock-wait budget expired rather than say anything about the schedule.
    """
    rounds = (case.concurrency or {}).get("rounds", [])
    for index, rnd in enumerate(rounds):
        for node in _CONCURRENCY_NODES:
            step = rnd.get(node)
            if not (isinstance(step, dict) and step.get("blocks")):
                continue
            peer = "B" if node == "A" else "A"
            following = rounds[index + 1 :]
            until = next(
                (offset for offset, later in enumerate(following) if later.get(node) is not None),
                len(following) - 1,
            )
            if not any(later.get(peer) is not None for later in following[: until + 1]):
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: a blocking step "
                    f"needs a later step of node {peer}, no later than node {node}'s next "
                    f"step, to release the lock it waits on"
                )


def _assert_blocking_steps_wait_alone(case: Case) -> None:
    """Guard: nothing else can wait while a blocking step's wait is observed.

    The engine's lock-wait view counts every waiting transaction of the case's
    database, so it proves the blocking step's own statement waits only when no
    peer statement can be waiting beside it: none in the same round, and no
    peer blocking step still outstanding.
    """
    rounds = (case.concurrency or {}).get("rounds", [])
    outstanding: set[str] = set()
    for index, rnd in enumerate(rounds):
        acting = [node for node in _CONCURRENCY_NODES if rnd.get(node) is not None]
        outstanding.difference_update(acting)
        for node in acting:
            step = rnd[node]
            if not (isinstance(step, dict) and step.get("blocks")):
                continue
            peer = "B" if node == "A" else "A"
            if peer in acting or peer in outstanding:
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: a blocking step "
                    f"must wait alone; node {peer} "
                    + ("acts in the same round" if peer in acting else "is still blocked")
                )
            outstanding.add(node)


def _assert_raises_marks(case: Case) -> None:
    """Guard: the choreography's ``raises`` marks (m-case-format *Error cases*)."""
    if case.concurrency is None:
        return
    rounds = case.concurrency.get("rounds", [])
    declared = {dialect for dialect in ("postgres", "mariadb") if _error_has_golden(case, dialect)}
    for index, rnd in enumerate(rounds):
        for node in _CONCURRENCY_NODES:
            step = rnd.get(node)
            raises = step.get("raises") if isinstance(step, Mapping) else None
            if isinstance(raises, Mapping) and set(raises) != declared:
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: raises map keys "
                    f"{sorted(raises)} != golden sql dialects {sorted(declared)}; a "
                    f"dialect-keyed raises map MUST cover exactly the dialects the case declares"
                )
    for dialect in sorted(declared):
        if not any(
            _marked_to_raise(rnd.get(node), dialect)
            for rnd in rounds
            for node in _CONCURRENCY_NODES
        ):
            raise CaseFailure(
                f"{case.path.name}: no step is marked `raises` for {dialect}, so a "
                f"{dialect} run has no step its error may be raised on"
            )


def _marked_to_raise(step: object, dialect: str) -> bool:
    raises = step.get("raises") if isinstance(step, Mapping) else None
    return raises is True or (isinstance(raises, Mapping) and raises.get(dialect) is True)


def _assert_error_normalization(case: Case, dialect: str) -> None:
    for statement in _error_statements(case, dialect):
        canonical = normalize(statement, dialect)
        if canonical != statement:
            raise CaseFailure(
                f"{case.path.name}: error-case statements ({dialect}) is not canonical.\n"
                f"  stored:     {statement!r}\n"
                f"  normalized: {canonical!r}"
            )


def _assert_error_classification(case: Case, db: DatabaseProvider) -> None:
    if case.concurrency is not None:
        _assert_error_concurrency(case, db)  # Task 8
    else:
        _assert_error_single_connection(case, db)


def _assert_error_single_connection(case: Case, db: DatabaseProvider) -> None:
    """Run ordered golden DML; every statement but the last MUST succeed, the
    last MUST raise, and the raised error MUST classify to errorClass."""
    provision(case, db) if case.load_fixtures else provision_empty(case, db)
    statements = case.golden_statements(db.dialect)
    execution = CaseExecution(case, db)
    last = len(statements) - 1
    raised: Exception | None = None
    for index, statement in enumerate(statements):
        binds = case.statement_binds(index, db.dialect)
        try:
            execution.execute(statement, binds)
        except Exception as exc:  # noqa: BLE001 -- any driver error is the signal
            if index != last:
                raise CaseFailure(
                    f"{case.path.name}: setup statement[{index}] raised before the trigger: {exc!r}"
                ) from exc
            raised = exc
    if raised is None:
        raise CaseFailure(
            f"{case.path.name}: expected the final statement to raise "
            f"{case.error_class!r}, but no error was raised"
        )
    _assert_classified(case, db, raised)


def _assert_classified(case: Case, db: DatabaseProvider, exc: Exception) -> None:
    """Assert the raised error's neutral category, native code, and the call-site
    predicate partition (so the harness exercises the interface, not a shortcut)."""
    dialect = db.dialect
    category = db.classify_error(exc)
    if category != case.error_class:
        raise CaseFailure(
            f"{case.path.name}: error classified as {category!r} on {dialect}, "
            f"expected {case.error_class!r} (native code "
            f"{db.native_error_code(exc)!r}; exc {exc!r})"
        )
    expected_code = case.expected_native_code.get(dialect)
    actual_code = db.native_error_code(exc)
    if str(actual_code) != str(expected_code):
        raise CaseFailure(
            f"{case.path.name}: native code on {dialect} was {actual_code!r}, "
            f"expected {expected_code!r}"
        )
    # The call-site predicate interface: exactly the one predicate for this
    # category is true; the others false. Proves the partition language impls rely
    # on, not just the category string.
    truthy = {
        "is_retriable": errors.is_retriable(category),
        "violates_unique_index": errors.violates_unique_index(category),
        "is_timed_out": errors.is_timed_out(category),
    }
    expected_true = errors.predicate_for(category)
    for name, value in truthy.items():
        if value != (name == expected_true):
            raise CaseFailure(
                f"{case.path.name}: predicate {name} was {value} for category "
                f"{category!r}; expected only {expected_true!r} true"
            )


_CONCURRENCY_NODES = ("A", "B")


# InnoDB refreshes its lock-wait view only once nothing read it for 100 ms, so a
# faster poll would keep reading the view as it stood before the wait began.
_LOCK_WAIT_POLL_SECONDS = 0.15
_BLOCKING_STEP_BOUND_SECONDS = 10.0


class _Choreography:
    """Two held sessions walking the rounds together, and their blocking steps.

    A barrier separates rounds, so round k completes for both nodes before round
    k+1 begins; a node absent from a round receives ``None``. A blocking step runs
    on a thread of its own, and its round ends once the engine reports the wait;
    the node's next step, and the end of the choreography, wait for it to finish.
    ``failures`` collects what the choreography itself got wrong: a blocking step
    that never waited or never finished.
    """

    def __init__(
        self,
        db: DatabaseProvider,
        rounds: Sequence[Mapping[str, Any]],
        run_step: Callable[[str, Any, object], None],
    ) -> None:
        self._db = db
        self._rounds = rounds
        self._run_step = run_step
        self._barrier = threading.Barrier(len(_CONCURRENCY_NODES))
        self._polling = threading.Lock()
        self.failures: list[str] = []

    def walk(self, node: str, session: Any) -> None:
        blocked: tuple[threading.Thread, str] | None = None
        for index, rnd in enumerate(self._rounds):
            step = rnd.get(node)
            if step is not None and blocked is not None:
                self._finish(*blocked)
                blocked = None
            where = f"/concurrency/rounds/{index}/{node}"
            if isinstance(step, dict) and step.get("blocks"):
                blocked = (self._start_blocking(node, session, step, where), where)
            else:
                self._run_step(node, session, step)
            try:
                self._barrier.wait(timeout=30)
            except threading.BrokenBarrierError:
                return
        if blocked is not None:
            self._finish(*blocked)

    def _waiting(self) -> bool:
        with self._polling:
            return self._db.lock_waits() > 0

    def _start_blocking(
        self, node: str, session: Any, step: object, where: str
    ) -> threading.Thread:
        session.extend_lock_wait()
        statement = threading.Thread(target=self._run_step, args=(node, session, step), daemon=True)
        statement.start()
        deadline = time.monotonic() + _BLOCKING_STEP_BOUND_SECONDS
        while statement.is_alive() and time.monotonic() < deadline:
            if self._waiting():
                return statement
            time.sleep(_LOCK_WAIT_POLL_SECONDS)
        self.failures.append(f"{where}: the blocking step's statement never waited on a lock")
        return statement

    def _finish(self, statement: threading.Thread, where: str) -> None:
        statement.join(timeout=_BLOCKING_STEP_BOUND_SECONDS)
        if statement.is_alive():
            self.failures.append(f"{where}: the blocking step's statement never finished")


def _run_concurrency_rounds(
    case: Case,
    execution: CaseExecution,
    db: DatabaseProvider,
    rounds: Sequence[Mapping[str, Any]],
    run_step: Callable[[str, Any, object], None],
) -> list[str]:
    """Run each node's step of every round on its own thread and held session.

    *run_step* must not raise. Both sessions are rolled back (releasing any held
    lock or uncommitted write) before they close. Returns the choreography's own
    failures (:class:`_Choreography`).
    """
    choreography = _Choreography(db, rounds, run_step)
    with contextlib.ExitStack() as stack:
        sessions = {
            node: stack.enter_context(execution.open_session(case.isolation))
            for node in _CONCURRENCY_NODES
        }
        threads = [
            threading.Thread(target=choreography.walk, args=(node, sessions[node]), daemon=True)
            for node in _CONCURRENCY_NODES
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=60)
        for session in sessions.values():
            with contextlib.suppress(Exception):
                session.rollback()
    return choreography.failures


def _assert_choreography_ran(case: Case, failures: Sequence[str]) -> None:
    if failures:
        raise CaseFailure(f"{case.path.name}: " + "\n".join(failures))


def _assert_error_concurrency(case: Case, db: DatabaseProvider) -> None:
    """Two-node, barrier-synchronized contention (deadlock / lock timeout / serialization).

    Each node (A, B) runs on its own thread over its own non-autocommit session.
    A threading.Barrier separates rounds so round k completes for both nodes
    before round k+1 begins -- guaranteeing both first locks/reads are established
    before the contention round. In that round both statements block; the DB
    resolves the contention (deadlock victim, or lock-wait timeout) and one
    statement raises. A thread that catches an error ROLLS BACK immediately
    (releasing its locks so the peer can proceed) then meets the barrier.

    A **serialization-failure** case is a different trigger: under a level that
    forbids serialization anomalies both transactions read one row and write
    ANOTHER (a read/write dependency cycle), an outcome no serial order produces
    rather than the authored lock cycle above. HOW the engine reaches the refusal
    -- and whether either node ever waits at all -- is its own business, which this
    runner assumes nothing about: reaching the level optimistically (Postgres SSI)
    blocks nothing mid-round and detects the cycle at COMMIT, while reaching it by
    turning the reads into shared locks (MariaDB Serializable) leaves the crossed
    writes waiting on each other and refuses in that round exactly as ordinary
    contention does. Such a case declares ``when.uow.isolation`` or a root level
    under ``given.databaseOptions`` (the level both sessions open at, applied by
    the provider; ``case.isolation`` resolves the two) and AUTHORS the commits
    as a final round of
    ``kind: commit`` steps, so the moment each transaction ends is part of the
    choreography rather than a mode the runner infers. A commit-time raise is
    that node's contention signal exactly as a mid-round raise is.

    The single raised error must come from a step the case marks ``raises`` for
    the executing dialect (its contention round), and is then classified.
    Sessions are rolled back + closed in a finally.
    """
    dialect = db.dialect
    concurrency = case.concurrency
    if concurrency is None:
        raise CaseFailure(f"{case.path.name}: error case missing concurrency choreography")
    raised: list[tuple[str, object, Exception]] = []
    execution = CaseExecution(case, db)

    provision(case, db)  # given.fixtures seeds the lockable Gauge rows

    def run_step(node: str, session: Any, step: object) -> None:
        if not isinstance(step, dict):
            return
        try:
            if step.get("kind") == "commit":
                session.commit()
            else:
                for sql, binds in entry_pairs(step.get("statements"), dialect):
                    session.execute(sql, binds)
        except Exception as exc:  # noqa: BLE001 -- the contention signal
            raised.append((node, step, exc))
            with contextlib.suppress(Exception):
                session.rollback()  # release locks so the peer unblocks

    _assert_choreography_ran(
        case, _run_concurrency_rounds(case, execution, db, concurrency["rounds"], run_step)
    )
    _assert_classified(case, db, _contention_error(case, dialect, raised))
    assert_table_state(case, db, after="the choreography")


def _contention_error(
    case: Case, dialect: str, raised: Sequence[tuple[str, object, Exception]]
) -> Exception:
    """The choreography's one raised error, which a step the case marks ``raises``
    for *dialect* must have raised (m-case-format *Error cases*).

    *raised* pairs each error with the node and the authored step object that
    raised it, so a blocking step's late error stays that step's own.
    """
    if not raised:
        raise CaseFailure(
            f"{case.path.name}: expected a {case.error_class!r} error from the "
            f"contention round, but none was raised on {dialect}"
        )
    if len(raised) > 1:
        raise CaseFailure(
            f"{case.path.name}: expected exactly one contention error, got "
            f"{len(raised)}: {[(node, exc) for node, _, exc in raised]}"
        )
    ((node, step, exc),) = raised
    if not _marked_to_raise(step, dialect):
        rounds = (case.concurrency or {}).get("rounds", [])
        where = next(
            (
                f"/concurrency/rounds/{index}/{node}"
                for index, rnd in enumerate(rounds)
                if rnd.get(node) is step
            ),
            f"node {node}",
        )
        raise CaseFailure(
            f"{case.path.name}: {where} raised {exc!r} on {dialect}, but the case "
            f"does not mark that step `raises` for {dialect}"
        )
    return exc


# --- concurrency-success cases (m-concurrency behavioral read-lock) ---------------------


def _concurrency_statements(case: Case, dialect: str) -> list[str]:
    """Every golden statement a concurrency case lists for *dialect*, in round/A/B
    order (shared by the error/concurrency and concurrency-success shapes)."""
    statements: list[str] = []
    concurrency = case.concurrency or {}
    for rnd in concurrency.get("rounds", []):
        for node in ("A", "B"):
            step = rnd.get(node)
            if isinstance(step, dict):
                statements.extend(entry_statements(step.get("statements"), dialect))
    return statements


def _concurrency_has_golden(case: Case, dialect: str) -> bool:
    return bool(_concurrency_statements(case, dialect))


def _assert_concurrency_success_step_kinds(case: Case) -> None:
    """Guard: every present step of a concurrency-success case MUST declare a valid
    ``kind`` (``"read"``, ``"write"``, or ``"commit"``), and a ``read`` step MUST carry
    ``expectRows``.

    ``kind`` is the EXPLICIT step discriminator :func:`_assert_concurrency_success`
    branches on -- replacing the brittle SQL-verb sniffing that could misclassify a write
    CTE or a novel read form. Database-free and timing-independent, run pre-flight before
    any round executes: a step missing/with an unknown kind would mis-dispatch (a read
    graded as an execute-only write, its rows never proven), so the runner fails fast,
    naming the offending ``/concurrency/rounds/{i}/{node}`` pointer. The schema enforces
    both rules structurally (the success branch requires ``kind``; the ``kind`` if/then
    requires ``expectRows`` on a read); this re-check is defense-in-depth.
    """
    concurrency = case.concurrency or {}
    for index, rnd in enumerate(concurrency.get("rounds", [])):
        for node in ("A", "B"):
            step = rnd.get(node)
            if step is None:
                continue
            kind = step.get("kind")
            if kind not in ("read", "write", "commit"):
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: a concurrency-"
                    f"success step must declare kind: 'read' | 'write' | 'commit' (the "
                    f"explicit step discriminator); got {kind!r}"
                )
            if kind == "read" and step.get("expectRows") is None:
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: a kind: read "
                    f"step must declare expectRows (its rows are graded on the held session)"
                )
            counts = step.get("affectedRows")
            if counts is not None and len(counts) != len(step.get("statements", [])):
                raise CaseFailure(
                    f"{case.path.name}: /concurrency/rounds/{index}/{node}: affectedRows "
                    f"states {len(counts)} counts for {len(step.get('statements', []))} "
                    f"statements; it states one count per statement"
                )


def _assert_concurrency_normalization(case: Case, dialect: str) -> None:
    for statement in _concurrency_statements(case, dialect):
        canonical = normalize(statement, dialect)
        if canonical != statement:
            raise CaseFailure(
                f"{case.path.name}: concurrency statements ({dialect}) is not canonical.\n"
                f"  stored:     {statement!r}\n"
                f"  normalized: {canonical!r}"
            )


def _assert_concurrency_success(case: Case, db: DatabaseProvider) -> None:
    """Two-node, barrier-synchronized rounds that assert NO error and each read's rows.

    The non-error counterpart of :func:`_assert_error_concurrency`, reusing the same
    :func:`_run_concurrency_rounds` plumbing: ``m-concurrency-051`` (both readers take
    the shared lock and BOTH succeed -- shared, not exclusive). Each node runs its
    round steps on its own held non-autocommit session; a ``kind: read`` step is
    fetched on that HELD session (``session.query`` -- inside the open transaction, so
    a locking SELECT both takes the lock and returns its rows) and its ``expectRows``
    compared via the order-insensitive :func:`case_assertions.rows_equal`, while a ``kind: write``
    step asserts only that it did not block/raise and a ``kind: commit`` step ends that
    node's held transaction where the choreography says so. Success is exactly "NO node
    raised and every ``expectRows`` matched". Sessions are rolled back + closed in a
    finally (releasing any lock a held read took).
    """
    dialect = db.dialect
    concurrency = case.concurrency
    if concurrency is None:
        raise CaseFailure(f"{case.path.name}: concurrency-success case missing concurrency")
    raised: dict[str, Exception] = {}
    row_failures: list[str] = []
    execution = CaseExecution(case, db)

    provision(case, db)  # given.fixtures seeds the Account rows the reads observe

    def run_step(node: str, session: Any, step: object) -> None:
        if not isinstance(step, dict):
            return
        if step.get("kind") == "commit":
            try:
                session.commit()
            except Exception as exc:  # noqa: BLE001 -- any raise fails the "no error" claim
                raised[node] = exc
            return
        pairs = entry_pairs(step.get("statements"), dialect)
        if not pairs:
            return
        try:
            failure = _concurrency_success_step(case, node, session, step, pairs)
        except Exception as exc:  # noqa: BLE001 -- any raise fails the "no error" claim
            raised[node] = exc
            with contextlib.suppress(Exception):
                session.rollback()  # release any lock so the peer can proceed
        else:
            if failure is not None:
                row_failures.append(failure)

    _assert_choreography_ran(
        case, _run_concurrency_rounds(case, execution, db, concurrency["rounds"], run_step)
    )
    _assert_no_concurrency_failure(case, dialect, raised, row_failures)
    assert_table_state(case, db, after="the choreography")


def _assert_no_concurrency_failure(
    case: Case, dialect: str, raised: Mapping[str, Exception], row_failures: Sequence[str]
) -> None:
    """The success claim: no node raised, and every read saw its ``expectRows``."""
    if raised:
        raise CaseFailure(
            f"{case.path.name}: expected NO error on {dialect} (the lock is shared / "
            f"absent), but node(s) {sorted(raised)} raised: {raised}"
        )
    if row_failures:
        raise CaseFailure(f"{case.path.name}: " + "\n".join(row_failures))


def _concurrency_success_step(
    case: Case,
    node: str,
    session: Any,
    step: dict[str, Any],
    pairs: list[tuple[str, list[Any]]],
) -> str | None:
    """Run one node's read or write round step on its held session.

    Returns the row mismatch a read observed, or ``None``; any raise is the node's error.
    """
    if step.get("kind") != "read":
        # A write step (kind: write) succeeds iff it does not raise; its writes
        # hold until its node commits or the runner rolls them back.
        affected = [session.execute(sql, binds) for sql, binds in pairs]
        expected = step.get("affectedRows")
        if expected is None or affected == expected:
            return None
        return (
            f"node {node} write affected {affected} rows per statement, "
            f"expected affectedRows {expected}"
        )
    # A read step: fetch on the HELD session (a shared-lock SELECT takes its lock
    # here) and compare the observed rows.
    rows: list[dict[str, Any]] = []
    for sql, binds in pairs:
        rows = session.query(sql, binds)
    expect = step.get("expectRows") or []
    if object_query_row.rows_equal(
        rows, expect, case.model, case.model.root_entity, case.tolerance
    ):
        return None
    return f"node {node} observed rows != expectRows.\n  observed: {rows!r}\n  expected: {expect!r}"


# --- entry point ------------------------------------------------------------


def _assert_evolution(case: Case) -> None:
    """Layer 1 for an evolution case: the authored Evolution could be one.

    Closed vocabularies, every identity resolving in the endpoint that must hold
    it, and every ordered sequence actually ordered — canonical operation order,
    fixed field-delta order, closed impact-variant order, and fixed reason order.
    """
    findings = validate_evolution(case)
    if findings:
        raise CaseFailure("\n".join(findings))


def _assert_evolution_schema(case: Case, db: DatabaseProvider) -> bool:
    """The authored ``delta`` cell really carries the earlier database to the later
    model's physical schema.

    A delta cell is a golden, so it is proved the way golden SQL is: by running
    it on a real database and comparing the result against an INDEPENDENT
    oracle — here the harness's own provisioning DDL for the later endpoint,
    derived from the descriptor by a second implementation. What is compared is
    the catalog each left behind rather than the statements either authored, so
    two ways of spelling one schema agree and one schema short of it does not.
    The catalog holds every native sequence either endpoint places as well as
    every later table, so a sequence created twice, never, or with other
    settings is a difference too.

    The earlier database is provisioned from the earlier endpoint, or is empty
    when the case names the fresh-provisioning sentinel.
    """
    cell = case.schema_cell(db.dialect) or {}
    delta = cell.get("delta")
    if not isinstance(delta, dict):
        return False
    applied, provisioned = _applied_and_provisioned(
        case, db, [str(statement) for statement in delta.get("statements") or []]
    )
    if applied != provisioned:
        raise CaseFailure(
            f"{case.path.name}: the {db.dialect} delta leaves a schema the later model's own "
            f"DDL does not.\n  after the delta:    {applied}"
            f"\n  after provisioning: {provisioned}"
        )
    _assert_created_indices(case, delta, applied)
    return True


_UNEXECUTABLE_STEPS: Final = frozenset({"TransformStoredData", "Relocate"})
"""Manual migration steps a provisioned database cannot stand in for: a
statement after one may depend on the data or placement it leaves."""


def _assert_evolution_migration(case: Case, db: DatabaseProvider) -> bool:
    """The authored ``migration`` cell's statements really carry the earlier
    database's sequences, and where nothing else is manual its tables too, to
    the later model's own provisioning.

    A cell whose steps transform stored data or relocate an object is graded
    structurally alone: no provisioned database stands in for what the
    deployment does there. Otherwise every statement runs, in order, on a
    database provisioned at the earlier endpoint. A drain and an authoring
    update change nothing a catalog holds, but an authoring update can leave
    rows — and the wider domain they need — in place, so the tables are
    compared only where every manual step is a drain; the sequences, which no
    authoring step touches, are compared always.
    """
    cell = case.migration_cell(db.dialect) or {}
    steps = [step for step in cell.get("steps") or [] if isinstance(step, dict)]
    manual = {str(step["manual"]) for step in steps if "manual" in step}
    if not steps or manual & _UNEXECUTABLE_STEPS:
        return False
    applied, provisioned = _applied_and_provisioned(
        case, db, [str(step["statement"]) for step in steps if "statement" in step]
    )
    if manual <= {"DrainEarlierRoots"}:
        compared = (applied, provisioned)
    else:
        compared = (applied.sequences, provisioned.sequences)
    if compared[0] != compared[1]:
        raise CaseFailure(
            f"{case.path.name}: the {db.dialect} migration leaves a schema the later model's "
            f"own DDL does not.\n  after the migration: {compared[0]}"
            f"\n  after provisioning:  {compared[1]}"
        )
    return True


def _applied_and_provisioned(
    case: Case, db: DatabaseProvider, statements: Sequence[str]
) -> tuple[Catalog, Catalog]:
    """The catalog *statements* leave on a database at the earlier endpoint,
    beside the one the later model's own provisioning DDL leaves.

    Both read every later table and every native sequence either endpoint
    places, so a sequence one side creates, keeps, or drops and the other does
    not is a difference.
    """
    later = case.placement(db.dialect, case.model, "laterBinding")
    earlier = (
        None
        if case.earlier_model is None
        else case.placement(db.dialect, case.earlier_model, "earlierBinding")
    )
    qualifiers = later.qualifiers | (frozenset() if earlier is None else earlier.qualifiers)
    tables = list(later.tables.values())
    sequences = [
        later.sequences[allocator] for allocator in native_sequences(case.model.entity_defs)
    ]
    if case.earlier_model is not None and earlier is not None:
        sequences += [
            earlier.sequences[allocator]
            for allocator in native_sequences(case.earlier_model.entity_defs)
        ]

    db.reset(qualifiers)
    if case.earlier_model is not None and earlier is not None:
        db.apply_ddl(ddl_for(case.earlier_model, earlier))
    db.apply_ddl(statements)
    applied = db.catalog(tables, sequences)

    db.reset(qualifiers)
    db.apply_ddl(ddl_for(case.model, later))
    return applied, db.catalog(tables, sequences)


def _assert_created_indices(case: Case, delta: dict[str, Any], applied: Catalog) -> None:
    """Every ``createdIndices`` entry names an index the database really holds.

    This is what proves a derived Physical Index Name survives its round trip
    byte for byte: an engine that truncated the name would report a shorter one
    here, and the catalog comparison alone could not tell, because both sides
    would have been truncated the same way.
    """
    held = {
        (PhysicalTable(table.qualifier, table.name), index.name): index
        for table in applied.tables
        for index in table.indices
    }
    for entry in delta.get("createdIndices") or []:
        physical = entry["physicalTable"]
        key = (
            PhysicalTable(tuple(physical["qualifier"]), str(physical["name"])),
            str(entry["physicalIndexName"]),
        )
        index = held.get(key)
        if index is None:
            raise CaseFailure(
                f"{case.path.name}: createdIndices names {key[1]!r} on {key[0]!r}, which the "
                f"database does not hold after the delta; it holds {sorted(n for _, n in held)}"
            )
        if index.unique != bool(entry.get("unique", False)):
            raise CaseFailure(
                f"{case.path.name}: createdIndices reports {key[1]!r} as "
                f"unique={entry.get('unique', False)!r}, and the database holds it as "
                f"unique={index.unique!r}"
            )


def run_case(case: Case, db: DatabaseProvider | None) -> Grading:
    """Run all available assertion layers for *case* against *db*.

    The grading records the work completed after all applicable checks pass.
    A provider-free run can grade an Evolution structurally. With a provider,
    its Schema Delta or Coordinated Migration may also reach the database.
    """
    problem = next(dialect_problems(case.raw), None)
    if problem is not None:
        raise CaseFailure(f"{case.path.name}: {problem}")
    if case.lane == "api-conformance":
        _run_api_conformance(case)
        return Grading.STRUCTURAL
    if case.is_evolution:
        return _run_evolution(case, db)
    if case.is_rejected:
        _run_rejected(case)
        return Grading.STRUCTURAL

    return _run_executed(case, db)


def _run_executed(case: Case, db: DatabaseProvider | None) -> Grading:
    if not case.is_scenario:
        preflight_case_literals(case)
    if db is None:
        raise CaseFailure(
            f"{case.path.name}: a {case.shape} case executes against a database, and this "
            f"runner bound no provider"
        )
    dialect = db.dialect

    if case.is_scenario:
        return _run_scenario(case, db)
    if case.is_conflict:
        return _run_conflict_retry(case, db, dialect)
    if case.is_error:
        return _run_error(case, db, dialect)
    if case.is_concurrency_success:
        return _run_concurrency_success(case, db, dialect)
    if dialect in case.golden_dialects or _issues_no_statement(case):
        # A read of a position with no concrete subtype, and a page at or past its
        # declared limit, author no statement in any dialect, and their empty
        # observation is graded like any other read's.
        _run_statement_golden(case, db, dialect)
        return Grading.EXECUTED
    _assert_dialect_agnostic_layers(case)
    return Grading.INAPPLICABLE


def _issues_no_statement(case: Case) -> bool:
    return case.shape == "read" and (
        reads_no_concrete(case.object_query, case.model.entity_defs) or case.pages_past_its_limit
    )


def _assert_dialect_agnostic_layers(case: Case) -> None:
    _assert_schema(case)
    _assert_serde(case)  # layer 4
    _assert_equivalent_encodings(case)  # layer 4c


def _run_api_conformance(case: Case) -> None:
    # The api-conformance lane is schema-validated by the m-case-format harness but NOT
    # executed here — its observable (an injected transient, a retry-loop
    # branch, the emitted read-lock proof) needs machinery the single-connection
    # harness lacks. Each language's API Conformance Suite satisfies it. Run the
    # dialect-agnostic structural checks so coverage is not silently skipped,
    # then return BEFORE touching the database (no dialect / provisioning /
    # execution — so this lane runs even with no provider bound).
    _assert_schema(case)
    if not case.is_boundary:
        # A read-shape api-conformance case and a read-origin edit case still
        # round-trip their query plus descriptor through the serde seam.
        _assert_serde(case)
        if not case.is_edit:
            _assert_equivalent_encodings(case)


def _run_evolution(case: Case, db: DatabaseProvider | None) -> Grading:
    # A model evolution (m-model-evolution) is a pure description of two accepted
    # models: no dialect, no provisioning, no execution. The
    # authored Evolution is a golden the harness grades STRUCTURALLY — a
    # language implementation grades the value itself through the conformance
    # adapter, exactly as it grades golden SQL against a run.
    _assert_schema(case)
    _assert_evolution(case)
    # The Schema Delta or Coordinated Migration beside it is not pure: an
    # authored cell claims statements that carry a real database from one
    # endpoint to the other, so it is executed and its result compared against
    # the later model's own provisioning. A cell naming an unsupported operation
    # has nothing to execute.
    if db is None:
        return Grading.STRUCTURAL
    schema_executed = _assert_evolution_schema(case, db)
    migration_executed = _assert_evolution_migration(case, db)
    return Grading.EXECUTED if schema_executed or migration_executed else Grading.STRUCTURAL


def _run_rejected(case: Case) -> None:
    # Negative validation (m-value-object / m-predicate, resolved Q7): the input
    # is refused PRE-SQL by model-aware validation — no dialect, no provisioning,
    # no execution. It runs identically on every dialect (idempotent, DB-free), so
    # it is dispatched before the dialect is even read.
    _assert_schema(case)  # layer 1 (structural invariants for the shape)
    _assert_serde(case)  # layer 4 (query, if any, + descriptor)
    _assert_rejected(case)  # the pre-SQL refusal, asserting the named rule


def _run_scenario(case: Case, db: DatabaseProvider) -> Grading:
    # Everything Scenario-specific — normalization, accounting, settlement,
    # provisioning, ordered execution, and the diagnostics that name a step —
    # is one operation. This contributes only the layers every case shape shares.
    _assert_dialect_agnostic_layers(case)
    return assert_unit_work_scenario(case, db)


def _run_conflict_retry(case: Case, db: DatabaseProvider, dialect: str) -> Grading:
    # Retry conflict (m-concurrency): golden SQL lives PER ATTEMPT, so there is no
    # top-level then.statements to key on, mirroring the scenario per-step shape.
    if not _conflict_retry_has_golden(case, dialect):
        _assert_dialect_agnostic_layers(case)
        return Grading.INAPPLICABLE
    _assert_schema(case)
    _assert_conflict_retry_normalization(case, dialect)  # layer 3
    _assert_serde(case)  # layer 4
    _assert_equivalent_encodings(case)  # layer 4c
    _assert_conflict_input(case, dialect)  # layer 5c (① ↔ ② per attempt)
    provision(case, db)  # fixtures loaded: the versioned row exists
    _assert_conflict_retry(case, db)  # given.apply + ordered attempts
    return Grading.EXECUTED


def _run_error(case: Case, db: DatabaseProvider, dialect: str) -> Grading:
    # A two-connection (concurrency) error case has no top-level then.statements,
    # like the per-step shapes.
    _assert_schema(case)
    _assert_serde(case)  # descriptor serde only (error cases carry no query)
    _assert_equivalent_encodings(case)
    if not _error_has_golden(case, dialect):
        return Grading.INAPPLICABLE
    _assert_error_normalization(case, dialect)  # layer 3
    _assert_error_classification(case, db)
    return Grading.EXECUTED


def _run_concurrency_success(case: Case, db: DatabaseProvider, dialect: str) -> Grading:
    # A concurrency-success case (m-concurrency behavioral read-lock:
    # m-concurrency-051) also carries its golden per round inside
    # `concurrency.rounds` (no top-level then.statements), as a sibling of the
    # error shape.
    _assert_schema(case)
    _assert_serde(case)  # descriptor serde only (no query)
    _assert_equivalent_encodings(case)
    if not _concurrency_has_golden(case, dialect):
        return Grading.INAPPLICABLE
    _assert_concurrency_normalization(case, dialect)  # layer 3
    _assert_concurrency_success(case, db)  # layer 2 (two held sessions, no error)
    return Grading.EXECUTED


def _run_statement_golden(case: Case, db: DatabaseProvider, dialect: str) -> None:
    _assert_schema(case)
    _assert_normalization(case, dialect)  # layer 3
    _assert_serde(case)  # layer 4
    _assert_equivalent_encodings(case)  # layer 4c

    if case.is_write_sequence:
        assert_write_sequence(case, db)
        return

    # Every remaining shape is a read, and every read's narrow / attribute positions are
    # validated once here rather than per result form (the read-side counterpart of the
    # write-derivation oracle). It runs before provisioning because the rule it enforces
    # is a pre-SQL refusal: a read whose reference escapes its active position must fail
    # the case, not reach a database.
    validate_query_positions(Family(case.model.entity_defs), case.object_query)
    _assert_database_call_count(case, dialect)  # layer 5 (count)
    provision(case, db)
    assert_case_read(
        case, CaseExecution(case, db)
    )  # layer 2 + 5 (every accepted Object Query observation)
