"""Read the representation features a compatibility case carries.

A representation feature is one thing a developer writes or receives in a form
(`m-api-conformance` *Representation features*, which owns the key grammar). Each is
read from the case document and its accepted model alone, never from an oracle
or a binding, so two bindings that claim one case are asked for the same proof.
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any

from .case import load_model_metadata, states_revision, write_entry_rows
from .inheritance import (
    NARROW_OUTSIDE_RELATIONSHIP_TARGET,
    Family,
    ancestry_attributes,
    ancestry_value_objects,
    resolve_clamped_narrow,
    resolve_query_result,
    resolve_root_source_set,
    role_of,
)
from .predicate_paths import (
    EntityScope,
    FieldTerminal,
    RelationshipTerminal,
    ScalarScope,
    Scope,
    Terminal,
    ValueObjectTerminal,
    bound_scope,
    reference_entity,
    resolve_path,
)
from .predicate_validate import SCALAR_OPERATION_TAGS, narrowed_scope
from .references import split_reference
from .schema_validate import edit_root_name, step_position
from .temporality import TEMPORALITY_PROFILES, declared_axes
from .value_object_resolve import RejectionError
from .write_validate import ROW_CONTROL_KEYS

__all__ = ["CaseFeatures", "UnresolvedFeatureError"]

type _Document = dict[str, Any]


class UnresolvedFeatureError(ValueError):
    """A case states an input whose features cannot all be read."""


class CaseFeatures:
    """The features of each corpus case, reading a case and a model once."""

    def __init__(self, compatibility_root: Path, cases: Mapping[str, _Document]) -> None:
        self._root = compatibility_root
        self._cases = cases
        self._families: dict[str, Family] = {}
        self._features: dict[str, frozenset[str]] = {}

    def of(self, case_id: str) -> frozenset[str]:
        """The features *case_id* carries, empty where it states no query and no write input."""
        if case_id not in self._features:
            try:
                self._features[case_id] = frozenset(self._read(self._cases[case_id]))
            except UnresolvedFeatureError:
                raise
            except (RejectionError, AttributeError, LookupError, TypeError, ValueError) as exc:
                raise UnresolvedFeatureError(f"{type(exc).__name__}: {exc}") from exc
        return self._features[case_id]

    def _family(self, model: str) -> Family:
        if model not in self._families:
            descriptor = load_model_metadata(self._root, model)
            self._families[model] = Family(descriptor.entity_defs)
        return self._families[model]

    def _read(self, case: _Document) -> Iterator[str]:
        when = case.get("when") or {}
        if case["shape"] == "rejected":
            if "objectQuery" in when:
                yield f"refused.query.{case['then']['rejectedRule']}"
            elif "write" in when:
                yield f"refused.write.{case['then']['rejectedRule']}"
        elif when.keys() & {"objectQuery", "writeSequence", "scenario", "edit"}:
            yield from _accepted(self._family(case["model"]), when)


def _accepted(family: Family, when: _Document) -> Iterator[str]:
    if "objectQuery" in when:
        yield from _query(family, when["objectQuery"], when)
    for step in when.get("writeSequence", []):
        yield from _write(family, step)
    steps = when.get("scenario", [])
    for index in range(len(steps)):
        yield from _step(family, steps, index)
    if "edit" in when:
        yield from _edit_case(family, when["edit"])


def _entity_scope(family: Family, spelling: str, *, bound: bool) -> EntityScope:
    key = reference_entity(family, spelling, spelling)
    return EntityScope(key, tuple(family.effective_concrete_set(key)), bound=bound)


def _reference(family: Family, reference: str) -> Terminal:
    """What an Entity-qualified *reference* names, read at the Entity it spells."""
    named, _members = split_reference(reference)
    if named is None:
        raise UnresolvedFeatureError(f"{reference!r} names no Entity")
    return resolve_path(family, _entity_scope(family, named, bound=False), reference)


def _type(member: _Document) -> str:
    """A scalar member's neutral type, without a numeric's precision and scale."""
    neutral = str(member["type"]).partition("(")[0]
    return f"{neutral}[]" if member.get("multiplicity") == "many" else neutral


def _operand(terminal: Terminal) -> str:
    if isinstance(terminal, FieldTerminal):
        return _type(terminal.attribute)
    if isinstance(terminal, ValueObjectTerminal):
        return "value-object[]" if terminal.many else "value-object"
    return "to-many-relationship" if terminal.many else "to-one-relationship"


# --- authoring a query ------------------------------------------------------


def _query(family: Family, query: _Document, delivery: _Document) -> Iterator[str]:
    key = reference_entity(family, query["target"], query["target"])
    result = resolve_query_result(family, query)
    yield f"query.target.{role_of(family.defs[key]) or 'standalone'}"
    yield f"query.delivery.{next((way for way in ('page', 'stream') if way in delivery), 'list')}"
    if "narrowTo" in query:
        yield "query.narrowTo"
    if "limit" in query:
        yield "query.limit"
    yield from _predicate(family, EntityScope(key, tuple(result), bound=False), query["predicate"])
    yield from _temporal(family, key, query.get("temporal", {}))
    yield from _ordering(family, query.get("orderBy", []))
    yield from _published(family, result)
    for path in query.get("includes", []):
        yield from _include(family, result, path)


def _temporal(family: Family, key: str, selections: _Document) -> Iterator[str]:
    temporality = _temporality(family, key)
    for dimension in TEMPORALITY_PROFILES[temporality]:
        ((form, value),) = selections[dimension].items()
        if form == "asOf":
            form = "asOf.latest" if value == "latest" else "asOf.instant"
        yield f"query.temporal.{temporality}.{dimension}.{form}"


def _temporality(family: Family, name: str) -> str:
    root = family.ancestry(name)[0]
    return family.defs[root].get("temporality", "nontemporal")


def _ordering(family: Family, keys: Sequence[_Document]) -> Iterator[str]:
    if len(keys) > 1:
        yield "query.order.multiple-keys"
    for key in keys:
        _reference(family, key["attr"])
        yield f"query.order.direction.{key.get('direction', 'asc')}"
        if "nulls" in key:
            yield f"query.order.nulls.{key['nulls']}"


def _include(family: Family, result: list[str], path: _Document) -> Iterator[str]:
    if "appliesTo" in path:
        resolve_root_source_set(family, result, path)
        yield "query.include.appliesTo"
    if len(path["segments"]) > 1:
        yield "query.include.nested"
    for segment in path["segments"]:
        terminal = _reference(family, segment["rel"])
        if not isinstance(terminal, RelationshipTerminal):
            raise UnresolvedFeatureError(f"{segment['rel']!r} names {terminal.kind}")
        yield f"query.include.{_operand(terminal)}"
        reached = family.effective_concrete_set(terminal.target)
        if "narrowTo" in segment:
            yield "query.include.narrowTo"
            reached = resolve_clamped_narrow(
                family, reached, segment["narrowTo"], NARROW_OUTSIDE_RELATIONSHIP_TARGET
            )
        yield from _published(family, reached)


def _predicate(family: Family, scope: Scope, node: _Document) -> Iterator[str]:
    ((kind, body),) = node.items()
    match kind:
        case "true" | "false":
            yield f"predicate.{kind}"
        case "and" | "or":
            yield f"predicate.{kind}"
            for operand in body["operands"]:
                yield from _predicate(family, scope, operand)
        case "not" | "group":
            yield f"predicate.{kind}"
            yield from _predicate(family, scope, body["operand"])
        case "narrow":
            yield f"predicate.narrow.{'path' if 'path' in body else 'position'}"
            if "path" in body:
                yield from _crossings(family, scope, body["path"])
            yield from _predicate(family, narrowed_scope(family, scope, body), body["operand"])
        case "any" | "all" | "none" | "exists" | "notExists":
            yield from _bound_predicate(family, scope, kind, body)
        case _ if kind in SCALAR_OPERATION_TAGS:
            yield from _operation(family, scope, kind, body)
        case _:
            raise UnresolvedFeatureError(f"no feature is read from the predicate {kind!r}")


def _bound_predicate(family: Family, scope: Scope, kind: str, body: _Document) -> Iterator[str]:
    terminal = resolve_path(family, scope, body["path"])
    yield f"predicate.{kind}.{_operand(terminal)}"
    yield from _crossings(family, scope, body["path"])
    if "where" in body:
        yield from _predicate(family, bound_scope(family, terminal), body["where"])
    else:
        yield f"predicate.{kind}.bare"


def _operation(family: Family, scope: Scope, kind: str, body: _Document) -> Iterator[str]:
    if body.get("caseInsensitive"):
        yield "predicate.caseInsensitive"
    if "path" in body:
        terminal = resolve_path(family, scope, body["path"])
        yield from _crossings(family, scope, body["path"])
        yield f"predicate.{kind}.{_operand(terminal)}"
    elif isinstance(scope, ScalarScope):
        yield "predicate.element"
        yield f"predicate.{kind}.{_type({**scope.attribute, 'multiplicity': 'one'})}"
    else:
        raise UnresolvedFeatureError(f"{kind!r} names no path outside a scalar collection")


def _crossings(family: Family, scope: Scope, path: str) -> Iterator[str]:
    """What *path* passes through ahead of the member it ends on."""
    named, members = split_reference(path)
    for length in range(1, len(members)):
        prefix = ".".join(members[:length] if named is None else (named, *members[:length]))
        yield f"predicate.through.{_operand(resolve_path(family, scope, prefix))}"


# --- receiving a value ------------------------------------------------------


def _published(family: Family, concretes: Sequence[str]) -> Iterator[str]:
    for name in concretes:
        yield f"value.layout.{family.strategy_of(name) or 'standalone'}"
        yield f"value.temporality.{_temporality(family, name)}"
        endpoints = {
            endpoint.name
            for axis in declared_axes(family.defs[family.ancestry(name)[0]])
            for endpoint in (axis.start, axis.end)
        }
        members = ancestry_attributes(family, name)
        yield from _fields("value", [item for item in members if item["name"] not in endpoints])
        if any(member.get("optimisticLocking") for member in members):
            yield "value.version"
        for occurrence in ancestry_value_objects(family, name):
            yield from _occurrence("value", occurrence)


def _fields(place: str, attributes: Sequence[_Document]) -> Iterator[str]:
    for attribute in attributes:
        yield f"{place}.{_type(attribute)}"
        if attribute.get("nullable"):
            yield f"{place}.nullable"


def _occurrence(place: str, occurrence: _Document) -> Iterator[str]:
    yield f"{place}.{_operand(ValueObjectTerminal(occurrence))}"
    if occurrence.get("nullable"):
        yield f"{place}.nullable-value-object"
    yield from _fields("value.member", occurrence.get("attributes", []))
    for nested in occurrence.get("valueObjects", []):
        yield from _occurrence("value.member", nested)


def _access(family: Family, position: Sequence[str], path: str) -> Iterator[str]:
    for hop in path.split("."):
        reached: set[str] = set()
        for name in position:
            terminal = resolve_path(family, _entity_scope(family, name, bound=True), hop)
            if not isinstance(terminal, RelationshipTerminal):
                raise UnresolvedFeatureError(f"access path {path!r} names {terminal.kind}")
            yield f"value.access.{_operand(terminal)}"
            reached.update(family.effective_concrete_set(terminal.target))
        position = sorted(reached)


# --- authoring a write or an edit -------------------------------------------


def _write(family: Family, entry: _Document) -> Iterator[str]:
    if "expectError" in entry:
        yield f"refused.write.{entry['expectError']}"
    elif "target" in entry:
        yield from _predicate_write(family, entry)
    else:
        yield from _stated_write(family, entry)


def _stated_write(family: Family, entry: _Document) -> Iterator[str]:
    scope = _entity_scope(family, entry["entity"], bound=True)
    yield f"write.{entry['mutation']}"
    yield f"write.temporality.{_temporality(family, scope.key)}"
    yield f"write.entity.{role_of(family.defs[scope.key]) or 'standalone'}"
    if "ifVersion" in entry:
        yield "write.target.ifVersion"
    if "ifTxStart" in entry:
        yield "write.target.ifTxStart"
    if "on" in entry:
        yield f"write.source.{'insertion' if isinstance(entry['on'], str) else 'read'}"
    if "validFrom" in entry:
        yield f"write.window.{'bounded' if 'until' in entry else 'open'}"
    for row in write_entry_rows(entry):
        yield from _row(family, scope, entry, row)


def _row(family: Family, scope: Scope, entry: _Document, row: _Document) -> Iterator[str]:
    """What one row states. Its key names an existing object, except in an insert."""
    call = f"write.{entry['mutation']}"
    inserts = entry["mutation"] in ("insert", "insertUntil")
    keys = _keys(family, entry["entity"])
    for name, attribute in keys.items():
        if inserts:
            strategy = attribute.get("pkGeneration", "application-assigned")
            strategy = strategy["strategy"] if isinstance(strategy, dict) else strategy
            yield f"write.key.{strategy}.{'stated' if name in row else 'omitted'}"
        elif states_revision(entry):
            yield f"write.target.key.{_type(attribute)}"
    for name, value in row.items():
        if name not in ROW_CONTROL_KEYS and (inserts or name not in keys):
            yield from _assignment(family, scope, call, name, value)


def _keys(family: Family, entity: str) -> dict[str, _Document]:
    return {
        attribute["name"]: attribute
        for attribute in ancestry_attributes(family, entity)
        if attribute.get("primaryKey")
    }


def _predicate_write(family: Family, entry: _Document) -> Iterator[str]:
    entity = entry["target"]["entity"]
    call = f"write.where.{entry['mutation']}"
    yield call
    yield from _predicate(
        family, _entity_scope(family, entity, bound=False), entry["target"]["predicate"]
    )
    stated = [
        (split_reference(item["attr"])[1][-1], item["value"])
        for item in entry.get("assignments", [])
    ]
    keys = _keys(family, entity)
    stated.extend((name, value) for name, value in entry.get("row", {}).items() if name not in keys)
    for name, value in stated:
        yield from _assignment(family, _entity_scope(family, entity, bound=True), call, name, value)


def _step(family: Family, steps: list[_Document], index: int) -> Iterator[str]:
    step = steps[index]
    if "objectQuery" in step:
        yield from _query(family, step["objectQuery"], step)
    elif "write" in step:
        write = step["write"]
        for entry in write if isinstance(write, list) else [write]:
            yield from _write(family, entry)
    elif "expectError" in step:
        yield f"refused.write.{step['expectError']}"
    else:
        yield from _action(family, steps, index)


def _action(family: Family, steps: list[_Document], index: int) -> Iterator[str]:
    step = steps[index]
    match step["action"]:
        case "insert" | "amend" as verb:
            yield f"write.{verb}"
        case "access":
            yield from _access(family, _position(family, steps, step["on"]), step["path"])
        case "mutate":
            yield f"edit.source.{steps[step['on']].get('action', 'read')}"
            yield "edit.of.entity"
            for name in _position(family, steps, index):
                scope = _entity_scope(family, name, bound=True)
                yield from _edit(family, scope, step.get("set", {}))
        case action:
            raise UnresolvedFeatureError(f"no feature is read from the action {action!r}")


def _position(family: Family, steps: list[_Document], index: int) -> tuple[str, ...]:
    position = step_position(steps, index, family)
    if not position:
        raise UnresolvedFeatureError(f"no Entity stands at scenario step {index}")
    return position


def _edit_case(family: Family, edit: _Document) -> Iterator[str]:
    source = edit["source"]
    yield f"edit.source.{source['origin']}"
    if "objectQuery" in source:
        yield from _query(family, source["objectQuery"], {})
    entity = edit_root_name(source, list(family.defs.values()))
    if entity is None:
        raise UnresolvedFeatureError("the edit's source names no one Entity")
    scope: Scope = _entity_scope(family, entity, bound=True)
    if "path" in source:
        scope = bound_scope(family, _reference(family, source["path"]))
    yield f"edit.of.{'entity' if isinstance(scope, EntityScope) else 'value-object'}"
    yield from _edit(family, scope, edit.get("set", {}))


def _edit(family: Family, scope: Scope, assigned: _Document) -> Iterator[str]:
    if not assigned:
        yield "edit.change-free"
    for name, value in assigned.items():
        yield from _assignment(family, scope, "edit", name, value)


def _assignment(family: Family, scope: Scope, call: str, name: str, value: Any) -> Iterator[str]:
    """What stating *value* for the member *name* in *call* carries."""
    terminal = resolve_path(family, scope, name)
    if isinstance(terminal, RelationshipTerminal):
        raise UnresolvedFeatureError(f"{name!r} names {terminal.kind}, which no input assigns")
    yield f"{call}.{_operand(terminal)}"
    if isinstance(terminal, FieldTerminal):
        if value is None:
            yield f"{call}.null"
    elif value is None:
        yield f"{call}.null-value-object"
    else:
        member_of = f"{call.partition('.')[0]}.member"
        for document in value if isinstance(value, list) else [value]:
            for member, item in document.items():
                yield from _assignment(
                    family, bound_scope(family, terminal), member_of, member, item
                )
