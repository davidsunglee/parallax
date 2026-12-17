"""Cross-shape typed-literal preflight before compatibility provisioning.

The traversal resolves literals against raw descriptor dictionaries and delegates
every scalar decision to :mod:`.portable_literal`. Authored ingress uses admitted
decoding; fixtures and expected observations require canonical Wire. It is
intentionally independent of production Metadata and m-wire. Null remains an
enclosing presence state and is never handed to the typed codec.
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from typing import Any

from . import portable_literal
from ._sql_placeholders import array_bind_indices
from ._statement_bind_inference import (
    CanonicalBindTarget,
    ColumnArrayShapeError,
    ContainmentBindTarget,
    DocumentArrayBindTarget,
    DocumentBindTarget,
    DocumentRemovalBindTarget,
    LiteralBindTarget,
    array_cast_mismatches,
    column_array_rows,
    infer_statement_bind_targets,
)
from .case import Case, Entity, Model
from .case_assertions import CaseFailure
from .database_binding import PhysicalTable
from .inheritance import TYPE_KEY, Family
from .predicate_paths import (
    ElementScope,
    EntityScope,
    FieldTerminal,
    RelationshipTerminal,
    ScalarScope,
    Scope,
    Terminal,
    ValueObjectTerminal,
    resolve_path,
)
from .predicate_validate import SCALAR_OPERATION_TAGS
from .providers import DIALECT_CATALOG
from .references import split_reference
from .statements import statement_groups
from .storage_layout import (
    AttributeContributor,
    ColumnContributor,
    DocumentMember,
    RelationalDocument,
    TableLayout,
    ValueObjectContributor,
)
from .value_object_resolve import RejectionError

__all__ = ["preflight_case_literals"]


def preflight_case_literals(case: Case) -> None:
    """Validate every model-resolved ingress and oracle literal before database setup.

    Fixture rows are judged by the model that provisions them, and every other
    literal by the model the case reads through.
    """
    for entity in case.setup_model.entities:
        for index, row in enumerate(entity.rows):
            preflight_fixture_row(case, entity, row, index)

    when = case.when
    query = when.get("objectQuery")
    if isinstance(query, Mapping):
        _query(case, query, "when.objectQuery")
    for where, step in _steps(case):
        nested = step.get("objectQuery")
        if isinstance(nested, Mapping):
            _query(case, nested, f"{where}.objectQuery")
        _write_carrier(case, step.get("write"), f"{where}.write")
    _write_carrier(case, when.get("write"), "when.write", fallback=case.model.root_entity)
    _write_carrier(case, when.get("writeSequence"), "when.writeSequence")
    attempts = when.get("attempts")
    if isinstance(attempts, Sequence) and not isinstance(attempts, (str, bytes)):
        for index, attempt in enumerate(attempts):
            if isinstance(attempt, Mapping):
                _write_carrier(
                    case,
                    attempt.get("write"),
                    f"when.attempts[{index}].write",
                    fallback=case.model.root_entity,
                )
    _preflight_expected(case)
    _preflight_statement_binds(case)


def _steps(case: Case) -> Iterator[tuple[str, Mapping[str, object]]]:
    """Each scenario step with its document path."""
    for sequence_name in ("scenario",):
        steps = case.when.get(sequence_name)
        if not isinstance(steps, Sequence) or isinstance(steps, (str, bytes)):
            continue
        for index, step in enumerate(steps):
            if isinstance(step, Mapping):
                yield f"when.{sequence_name}[{index}]", step


def _query(case: Case, query: Mapping[str, object], where: str) -> None:
    target = query.get("target")
    if not isinstance(target, str):
        return
    entity = case.model.entity(target)
    predicate = query.get("predicate")
    if isinstance(predicate, Mapping):
        _predicate(case, _root_scope(case, entity), predicate, f"{where}.predicate")
    temporal = query.get("temporal")
    if isinstance(temporal, Mapping):
        for dimension, selection in temporal.items():
            if not isinstance(selection, Mapping):
                continue
            for operation in selection.values():
                if isinstance(operation, str) and operation != "latest":
                    _literal(
                        case,
                        operation,
                        "timestamp",
                        f"{where}.temporal.{dimension}",
                    )
                elif isinstance(operation, Mapping):
                    for name, value in operation.items():
                        _literal(
                            case,
                            value,
                            "timestamp",
                            f"{where}.temporal.{dimension}.{name}",
                        )


def _predicate(
    case: Case,
    scope: Scope,
    node: Mapping[str, object],
    where: str,
) -> None:
    """Preflight each typed literal ``node`` carries against the member its scope
    and path reach; a path that does not resolve is a rejected case's to judge."""
    for operation, payload in node.items():
        if not isinstance(payload, Mapping):
            continue
        at = f"{where}.{operation}"
        if operation in ("and", "or"):
            operands = payload.get("operands")
            for index, child in enumerate(operands if isinstance(operands, Sequence) else ()):
                if isinstance(child, Mapping):
                    _predicate(case, scope, child, f"{at}.operands[{index}]")
        elif operation in ("not", "group"):
            _operand(case, scope, payload.get("operand"), f"{at}.operand")
        elif operation == "narrow":
            _operand(case, _narrowed(case, scope, payload), payload.get("operand"), f"{at}.operand")
        elif operation in ("any", "all", "none"):
            _operand(
                case, _bound(case, scope, payload.get("path")), payload.get("where"), f"{at}.where"
            )
        elif operation in SCALAR_OPERATION_TAGS:
            _predicate_comparison(case, scope, operation, payload, where)


def _operand(case: Case, scope: Scope | None, operand: object, where: str) -> None:
    if scope is not None and isinstance(operand, Mapping):
        _predicate(case, scope, operand, where)


def _root_scope(case: Case, entity: Entity) -> EntityScope:
    family = Family(case.model.entity_defs)
    key = family.defs.canonical_key(entity.canonical_name)
    return EntityScope(key, tuple(family.effective_concrete_set(key)), bound=False)


def _reached(case: Case, scope: Scope, path: object) -> Terminal | None:
    if not isinstance(path, str):
        return None
    try:
        return resolve_path(Family(case.model.entity_defs), scope, path)
    except RejectionError:
        return None


def _bound(case: Case, scope: Scope, path: object) -> Scope | None:
    """The scope a quantifier over ``path`` binds, or ``None`` where it does not resolve."""
    terminal = _reached(case, scope, path)
    if isinstance(terminal, FieldTerminal):
        return ScalarScope(terminal.attribute)
    if isinstance(terminal, ValueObjectTerminal):
        return ElementScope(terminal.value_object)
    if isinstance(terminal, RelationshipTerminal):
        family = Family(case.model.entity_defs)
        return EntityScope(
            terminal.target, tuple(family.effective_concrete_set(terminal.target)), bound=True
        )
    return None


def _narrowed(case: Case, scope: Scope, payload: Mapping[str, object]) -> Scope | None:
    """The position a narrow's operand is read at, or ``None`` where it does not resolve."""
    family = Family(case.model.entity_defs)
    to = payload.get("to")
    selection = (
        family.resolve_to_set([name for name in to if isinstance(name, str)])
        if isinstance(to, list)
        else []
    )
    path = payload.get("path")
    if path is None:
        return (
            EntityScope(scope.key, tuple(selection), scope.bound)
            if isinstance(scope, EntityScope)
            else None
        )
    terminal = _reached(case, scope, path)
    if not isinstance(terminal, RelationshipTerminal):
        return None
    return EntityScope(terminal.target, tuple(selection), bound=True)


def _predicate_comparison(
    case: Case,
    scope: Scope,
    operation: str,
    payload: Mapping[str, object],
    where: str,
) -> None:
    if "path" in payload:
        terminal = _reached(case, scope, payload.get("path"))
        member = terminal.attribute if isinstance(terminal, FieldTerminal) else None
    else:
        member = scope.attribute if isinstance(scope, ScalarScope) else None
    if member is None:
        return
    neutral_type = member.get("type")
    if not isinstance(neutral_type, str):
        return
    for name in ("value", "lower", "upper"):
        if name in payload:
            _literal(
                case,
                payload[name],
                neutral_type,
                f"{where}.{operation}.{name}",
            )
    values = payload.get("values")
    if isinstance(values, Sequence) and not isinstance(values, (str, bytes)):
        for index, value in enumerate(values):
            _literal(
                case,
                value,
                neutral_type,
                f"{where}.{operation}.values[{index}]",
            )


def _reference_entity(case: Case, fallback: Entity, reference: str) -> Entity:
    owner, _members = split_reference(reference)
    if owner is None:
        return fallback
    try:
        return case.model.entity(owner)
    except KeyError:
        return fallback


def _assigned_member(
    case: Case, entity: Entity, assignment: Mapping[str, object]
) -> dict[str, Any] | None:
    reference = assignment.get("attr")
    if not isinstance(reference, str):
        return None
    _owner, members = split_reference(reference)
    try:
        return _reference_entity(case, entity, reference).attribute_by_name(members[-1])
    except KeyError:
        return None


def _write_carrier(
    case: Case,
    carrier: object,
    where: str,
    *,
    fallback: Entity | None = None,
) -> None:
    if isinstance(carrier, Sequence) and not isinstance(carrier, (str, bytes)):
        for index, item in enumerate(carrier):
            _write_carrier(case, item, f"{where}[{index}]", fallback=fallback)
        return
    if not isinstance(carrier, Mapping):
        return
    target = carrier.get("target")
    if isinstance(target, Mapping):
        _write_selection(case, carrier, target, where)
    _carrier_rows(case, carrier, where, fallback=fallback)
    for name in ("at", "validFrom", "until", "ifTxStart"):
        value = carrier.get(name)
        if value is not None and value != "infinity":
            _literal(case, value, "timestamp", f"{where}.{name}")


def _carrier_rows(
    case: Case,
    carrier: Mapping[str, object],
    where: str,
    *,
    fallback: Entity | None,
) -> None:
    """A carrier's ``row`` or a writeSequence step's ``rows``, read as its
    Entity's, or a bare row read as the ``fallback`` Entity's."""
    entity_name = carrier.get("entity")
    rows = carrier.get("rows")
    row = carrier.get("row")
    if isinstance(entity_name, str) and isinstance(row, Mapping):
        _entity_row(case, case.model.entity(entity_name), row, f"{where}.row")
    elif isinstance(entity_name, str) and isinstance(rows, Sequence):
        entity = case.model.entity(entity_name)
        for index, row in enumerate(rows):
            if isinstance(row, Mapping):
                _entity_row(case, entity, row, f"{where}.rows[{index}]")
    elif fallback is not None and "mutation" not in carrier and "target" not in carrier:
        _entity_row(case, fallback, carrier, where)


def _write_selection(
    case: Case,
    carrier: Mapping[str, object],
    target: Mapping[str, object],
    where: str,
) -> None:
    target_name = target.get("entity")
    if not isinstance(target_name, str):
        return
    selection_entity = case.model.entity(target_name)
    predicate = target.get("predicate")
    if isinstance(predicate, Mapping):
        _predicate(
            case, _root_scope(case, selection_entity), predicate, f"{where}.target.predicate"
        )
    row = carrier.get("row")
    if isinstance(row, Mapping):
        _entity_row(case, selection_entity, row, f"{where}.row")
    assignments = carrier.get("assignments")
    if not isinstance(assignments, Sequence) or isinstance(assignments, (str, bytes)):
        return
    for index, assignment in enumerate(assignments):
        if not isinstance(assignment, Mapping):
            continue
        member = _assigned_member(case, selection_entity, assignment)
        if member is not None and "value" in assignment:
            _attribute_literal(
                case,
                _reference_entity(
                    case,
                    selection_entity,
                    str(assignment.get("attr", target_name)),
                ),
                member,
                assignment.get("value"),
                f"{where}.assignments[{index}].value",
            )


def preflight_fixture_row(
    source: Case | Model, entity: Entity, row: Mapping[str, object], index: int
) -> None:
    _entity_row(
        source,
        entity,
        row,
        f"fixtures.{entity.canonical_name}[{index}]",
        canonical=True,
        allow_columns=False,
    )


def _entity_row(
    case: Case | Model,
    entity: Entity,
    row: Mapping[str, object],
    where: str,
    *,
    canonical: bool = False,
    allow_columns: bool = True,
) -> None:
    keys = ("name", "column") if allow_columns else ("name",)
    attributes = {attribute[key]: attribute for attribute in entity.attributes for key in keys}
    value_objects = {
        occurrence[key]: occurrence
        for occurrence in entity.value_objects
        for key in keys
        if occurrence.get(key) is not None
    }
    for name, value in row.items():
        attribute = attributes.get(name)
        if attribute is not None:
            _attribute_literal(
                case, entity, attribute, value, f"{where}.{name}", canonical=canonical
            )
        elif name in value_objects:
            _value_object(case, value_objects[name], value, f"{where}.{name}", canonical=canonical)


def _value_object(
    case: Case | Model,
    occurrence: Mapping[str, object],
    value: object,
    where: str,
    *,
    canonical: bool,
) -> None:
    if value is None:
        return
    if occurrence.get("multiplicity", "one") == "many":
        if isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
            for index, item in enumerate(value):
                _value_object_element(
                    case, occurrence, item, f"{where}[{index}]", canonical=canonical
                )
        return
    _value_object_element(case, occurrence, value, where, canonical=canonical)


def _value_object_element(
    case: Case | Model,
    occurrence: Mapping[str, object],
    value: object,
    where: str,
    *,
    canonical: bool,
) -> None:
    if not isinstance(value, Mapping):
        return
    raw_attributes = occurrence.get("attributes", [])
    raw_nested = occurrence.get("valueObjects", [])
    attribute_items = raw_attributes if isinstance(raw_attributes, Sequence) else ()
    nested_items = raw_nested if isinstance(raw_nested, Sequence) else ()
    attributes = {item["name"]: item for item in attribute_items if isinstance(item, Mapping)}
    nested = {item["name"]: item for item in nested_items if isinstance(item, Mapping)}
    for name, item in value.items():
        if name in attributes:
            _declared_literal(
                case,
                item,
                attributes[name]["type"],
                f"{where}.{name}",
                many=attributes[name].get("multiplicity", "one") == "many",
                canonical=canonical,
            )
        elif name in nested:
            _value_object(case, nested[name], item, f"{where}.{name}", canonical=canonical)
        elif item is not None:
            _literal(case, item, "json", f"{where}.{name}", canonical=canonical)


def _preflight_expected(case: Case) -> None:
    query = case.when.get("objectQuery")
    rows = case.then.get("rows")
    if isinstance(query, Mapping) and isinstance(rows, Sequence):
        target = query.get("target")
        if isinstance(target, str):
            entity = case.model.entity(target)
            _expected_rows(case, entity, rows, "then.rows")
            _classified_rows(case, entity, rows)
    for name in ("graph", "graphs", "stepGraphs"):
        expected = case.then.get(name)
        if expected is not None:
            _expected_graph(case, expected, f"then.{name}")
    _expected_table_state(case)
    for where, step in _steps(case):
        _expected_step(case, step, where)
    _expected_concurrency_rows(case)


def _expected_rows(case: Case, entity: Entity, rows: object, where: str) -> None:
    """Each expected row object of a row list, read as ``entity``'s."""
    if not isinstance(rows, Sequence) or isinstance(rows, (str, bytes)):
        return
    for index, row in enumerate(rows):
        if isinstance(row, Mapping):
            _expected_entity_row(case, entity, row, f"{where}[{index}]")


def _classified_rows(case: Case, entity: Entity, rows: Sequence[object]) -> None:
    """Each key-only row of ``then.rows`` is a position ``then.storedDataIssues``
    names, and each position it names states its Object Key columns alone."""
    classified = case.classified_ordinals
    columns = entity.key_columns
    for ordinal in sorted(classified):
        stated = rows[ordinal] if ordinal < len(rows) else None
        if not isinstance(stated, Mapping) or set(stated) != columns:
            raise CaseFailure(
                f"{case.path.name}: then.storedDataIssues names ordinal {ordinal}, whose "
                f"then.rows row must state the Object Key columns {sorted(columns)} and no "
                f"other; it states {stated!r}"
            )
    for index, stated in enumerate(rows):
        if isinstance(stated, Mapping) and set(stated) == columns and index not in classified:
            raise CaseFailure(
                f"{case.path.name}: then.rows[{index}] states only the Object Key columns "
                f"{sorted(columns)}, but then.storedDataIssues names no ordinal {index}"
            )


def _expected_step(case: Case, step: Mapping[str, object], where: str) -> None:
    query = step.get("objectQuery")
    if isinstance(query, Mapping) and isinstance(query.get("target"), str):
        entity = case.model.entity(query["target"])
        _expected_rows(case, entity, step.get("expectRows"), f"{where}.expectRows")
    expected = step.get("expectGraph")
    if expected is not None:
        _expected_graph(case, expected, f"{where}.expectGraph")


def _expected_concurrency_rows(case: Case) -> None:
    concurrency = case.when.get("concurrency")
    if not isinstance(concurrency, Mapping):
        return
    rounds = concurrency.get("rounds")
    if not isinstance(rounds, Sequence) or isinstance(rounds, (str, bytes)):
        return
    for round_index, round_value in enumerate(rounds):
        if not isinstance(round_value, Mapping):
            continue
        for session_name in ("A", "B"):
            session = round_value.get(session_name)
            if isinstance(session, Mapping):
                _expected_rows(
                    case,
                    case.model.root_entity,
                    session.get("expectRows"),
                    f"when.concurrency.rounds[{round_index}].{session_name}.expectRows",
                )


def _expected_table_state(case: Case) -> None:
    state = case.then.get("tableState")
    if not isinstance(state, Mapping):
        return
    for qualifier, tables in state.items():
        if not isinstance(qualifier, str) or not isinstance(tables, Mapping):
            continue
        for table_name, rows in tables.items():
            if not isinstance(table_name, str):
                continue
            layout = case.placed_layout(PhysicalTable((qualifier,), table_name), None)
            if layout is None or not isinstance(rows, Sequence) or isinstance(rows, (str, bytes)):
                continue
            where = f"then.tableState.{qualifier}.{table_name}"
            for index, row in enumerate(rows):
                if isinstance(row, Mapping):
                    _expected_table_row(case, layout, row, f"{where}[{index}]")


def _expected_table_row(
    case: Case,
    layout: TableLayout,
    row: Mapping[str, object],
    where: str,
) -> None:
    entity = _table_row_entity(case, layout, row)
    document = case.model.storage_layout.document(entity.canonical_name)
    for slot in layout.columns:
        if slot.column not in row or row[slot.column] is None:
            continue
        value = row[slot.column]
        column_where = f"{where}.{slot.column}"
        if isinstance(slot.contributor, RelationalDocument):
            _relational_document(case, document.members, value, column_where)
        else:
            _declared_member_literal(case, slot.contributor, value, column_where)


def _declared_member_literal(
    case: Case, contributor: ColumnContributor, value: object, where: str
) -> None:
    """Check ``value`` canonically against a declared Attribute or top-level Value
    Object contributor; any other contributor, or an undeclared name, is not checked."""
    if isinstance(contributor, AttributeContributor):
        owner = case.model.entity(contributor.owner)
        try:
            attribute = owner.attribute_by_name(contributor.name)
        except KeyError:
            return
        _attribute_literal(case, owner, attribute, value, where, canonical=True)
    elif isinstance(contributor, ValueObjectContributor):
        _top_level_value_object(case, contributor.owner, contributor.name, value, where)


def _top_level_value_object(
    case: Case, owner_name: str, name: str, value: object, where: str
) -> None:
    owner = case.model.entity(owner_name)
    try:
        occurrence = owner.value_object_by_name(name)
    except KeyError:
        return
    _value_object(case, occurrence, value, where, canonical=True)


def _table_row_entity(case: Case, layout: TableLayout, row: Mapping[str, object]) -> Entity:
    candidates = tuple(
        entity
        for entity in case.model.entities
        if (view := case.model.storage_layout.entity(entity.canonical_name)) is not None
        and view.layout == layout
    )
    if len(candidates) == 1:
        return candidates[0]
    for entity in candidates:
        view = case.model.storage_layout.entity(entity.canonical_name)
        assert view is not None
        assignment = view.discriminator
        if assignment is not None and row.get(assignment.slot.column) == assignment.value:
            return entity
    raise CaseFailure(
        f"{case.path.name}: then.tableState row for {layout.mapping_owner}'s table does not "
        "identify one of "
        f"{[entity.canonical_name for entity in candidates]}"
    )


def _relational_document(
    case: Case,
    members: Sequence[DocumentMember],
    value: object,
    where: str,
) -> None:
    if not isinstance(value, Mapping):
        return
    for member in members:
        found, item = _path_value(value, member.path)
        if found and item is not None:
            _document_member_value(case, member, item, _path_where(where, member.path))


def _document_member_value(case: Case, member: DocumentMember, value: object, where: str) -> None:
    if member.type_spelling is not None:
        _declared_literal(
            case, value, member.type_spelling, where, many=member.many, canonical=True
        )
    else:
        _top_level_value_object(case, member.address.owner, member.address.path[0], value, where)


def _path_value(value: Mapping[str, object], path: Sequence[str]) -> tuple[bool, object]:
    current: object = value
    for segment in path:
        if not isinstance(current, Mapping) or segment not in current:
            return False, None
        current = current[segment]
    return True, current


def _path_where(where: str, path: Sequence[str]) -> str:
    return ".".join((where, *path))


def _preflight_statement_binds(case: Case) -> None:
    for group in statement_groups(case.raw):
        _statement_entries(case, group.entries, group.location)


def _statement_entries(case: Case, entries: Sequence[object], where: str) -> None:
    for entry_index, entry in enumerate(entries):
        if not isinstance(entry, Mapping):
            continue
        sql = entry.get("sql")
        binds = entry.get("binds", [])
        if isinstance(sql, str) and not isinstance(binds, list):
            raise CaseFailure(
                f"{case.path.name}: {where}[{entry_index}].binds must be a flat array"
            )
        statements = sql if isinstance(sql, Mapping) else dict.fromkeys(DIALECT_CATALOG, sql)
        for dialect, statement in statements.items():
            if not isinstance(dialect, str) or not isinstance(statement, str):
                continue
            selected = binds.get(dialect) if isinstance(binds, Mapping) else binds
            if not isinstance(selected, Sequence) or isinstance(selected, (str, bytes)):
                continue
            _statement_entry(
                case,
                statement,
                selected,
                dialect,
                f"{where}[{entry_index}].binds"
                + (f".{dialect}" if isinstance(binds, Mapping) else ""),
            )


def _statement_entry(
    case: Case,
    statement: str,
    binds: Sequence[object],
    dialect: str,
    where: str,
) -> None:
    arrays = array_bind_indices(statement) if dialect == "postgres" else frozenset()
    if dialect == "postgres":
        for mismatch in array_cast_mismatches(case, statement, binds):
            operand = (
                f"a {mismatch.expected} operand"
                if mismatch.column is None
                else f"its {mismatch.expected} column {mismatch.column}"
            )
            raise CaseFailure(
                f"{case.path.name}: {where}[{mismatch.index}]: a Postgres array parameter "
                f"{'compared with' if mismatch.column is None else 'inserted into'} {operand} "
                f"is cast to {mismatch.expected}[], not "
                f"{'nothing' if mismatch.cast is None else mismatch.cast + '[]'} "
                f"(m-dialect array parameter cast form)"
            )
        try:
            column_array_rows(statement, binds)
        except ColumnArrayShapeError as exc:
            raise CaseFailure(
                f"{case.path.name}: {where}: the column-array INSERT {statement!r} {exc}."
            ) from exc
    for index, target in infer_statement_bind_targets(case, statement, binds, dialect).items():
        if index >= len(binds):
            continue
        value = binds[index]
        if index in arrays and isinstance(value, list):
            for position, element in enumerate(value):
                element_target = (
                    target.elements[position]
                    if isinstance(target, DocumentArrayBindTarget)
                    else target
                )
                _canonical_target_value(
                    case, element_target, element, f"{where}[{index}][{position}]"
                )
        else:
            _canonical_target_value(case, target, value, f"{where}[{index}]")


def _canonical_target_value(
    case: Case, target: CanonicalBindTarget, value: object, where: str
) -> None:
    if isinstance(target, LiteralBindTarget):
        if value is not None:
            _literal(case, value, target.neutral_type, where, canonical=True)
        return
    if isinstance(target, DocumentMember):
        if value is not None:
            _document_member_value(case, target, value, where)
    elif isinstance(target, DocumentBindTarget):
        _relational_document(case, target.members, value, where)
    elif isinstance(target, DocumentArrayBindTarget):
        return
    elif isinstance(target, DocumentRemovalBindTarget):
        if value not in {member.name for member in target.members}:
            raise CaseFailure(
                f"{case.path.name}: {where}: a removed document key {value!r} names no member "
                "the shared Structured Column holds (m-dialect document mutation form)"
            )
    elif isinstance(target, ContainmentBindTarget):
        _containment_candidate(case, target, value, where)
    else:
        _declared_member_literal(case, target.contributor, value, where)


def _containment_candidate(
    case: Case, target: ContainmentBindTarget, value: object, where: str
) -> None:
    """A candidate carries each constrained leaf's document encoding at its declared
    position in one element of the contained array (m-document-codec
    ``encodeCandidate``)."""
    member = target.member
    neutral_type = member.get("type")
    if isinstance(neutral_type, str):
        _declared_literal(case, value, neutral_type, where, many=target.wrapped, canonical=True)
    elif target.wrapped:
        _value_object(case, member, value, where, canonical=True)
    else:
        _value_object_element(case, member, value, where, canonical=True)


def _expected_graph(case: Case, value: object, where: str) -> None:
    if isinstance(value, Mapping):
        pin = value.get("pin")
        if isinstance(pin, Mapping):
            for dimension, coordinate in pin.items():
                _literal(
                    case,
                    coordinate,
                    "timestamp",
                    f"{where}.pin.{dimension}",
                    canonical=True,
                )
        for name, nested in value.items():
            try:
                entity = case.model.entity(name)
            except KeyError:
                _expected_graph(case, nested, f"{where}.{name}")
                continue
            _expected_rows(case, entity, nested, f"{where}.{name}")
    elif isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
        for index, nested in enumerate(value):
            _expected_graph(case, nested, f"{where}[{index}]")


def _expected_entity_row(
    case: Case,
    entity: Entity,
    row: Mapping[str, object],
    where: str,
) -> None:
    node_type = row.get(TYPE_KEY)
    if isinstance(node_type, str):
        try:
            entity = case.model.entity(node_type)
        except KeyError:
            pass
    _entity_row(case, entity, row, where, canonical=True)
    relationships = {
        relationship["name"]: relationship for relationship in entity.relationship_metadata
    }
    for key, value in row.items():
        relationship = relationships.get(key.split("[", 1)[0])
        if relationship is None:
            continue
        target = case.model.entity(relationship["join"]["target"]["entity"])
        if isinstance(value, Mapping):
            _expected_entity_row(case, target, value, f"{where}.{key}")
        else:
            _expected_rows(case, target, value, f"{where}.{key}")


def _nullable_literal(
    case: Case | Model,
    value: object,
    neutral_type: str,
    where: str,
    *,
    canonical: bool = False,
) -> None:
    if value is not None:
        _literal(case, value, neutral_type, where, canonical=canonical)


def _attribute_literal(
    case: Case | Model,
    entity: Entity,
    attribute: Mapping[str, object],
    value: object,
    where: str,
    *,
    canonical: bool = False,
) -> None:
    if (
        not canonical
        and isinstance(value, Mapping)
        and ("computed" in value or "increment" in value)
    ):
        return
    temporal_end_columns = {axis["end_column"] for axis in entity.temporal_runtime_axes}
    if value == "infinity" and attribute.get("column") in temporal_end_columns:
        return
    neutral_type = attribute.get("type")
    if isinstance(neutral_type, str):
        _declared_literal(
            case,
            value,
            neutral_type,
            where,
            many=attribute.get("multiplicity", "one") == "many",
            canonical=canonical,
        )


def _declared_literal(
    case: Case | Model,
    value: object,
    neutral_type: str,
    where: str,
    *,
    many: bool,
    canonical: bool = False,
) -> None:
    """One authored scalar member: a single literal, or a collection's array of them.

    A collection whose authored value is not an array is left to the oracle that
    reads it, exactly as a malformed occurrence is: preflight checks spellings, not
    stored shapes.
    """
    if not many:
        _nullable_literal(case, value, neutral_type, where, canonical=canonical)
        return
    if isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
        for index, element in enumerate(value):
            _literal(case, element, neutral_type, f"{where}[{index}]", canonical=canonical)


def _literal(
    case: Case | Model,
    value: object,
    neutral_type: str,
    where: str,
    *,
    canonical: bool = False,
) -> None:
    try:
        decoder = portable_literal.decode_canonical if canonical else portable_literal.decode
        decoder(value, neutral_type)
    except portable_literal.PortableLiteralError as exc:
        raise CaseFailure(f"{case.path.name}: {where}: {exc}") from exc
