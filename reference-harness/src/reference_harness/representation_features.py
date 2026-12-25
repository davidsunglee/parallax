"""Read the representation features a compatibility case carries.

A representation feature is one thing a developer writes or receives in a form
(`m-api-conformance` *Representation features*, which owns the key grammar). Each is
read from the case document and its accepted model alone, never from an oracle
or a binding, so two bindings that claim one case are asked for the same proof.
"""

from __future__ import annotations

from collections.abc import Generator, Iterable, Iterator, Mapping, Sequence
from dataclasses import replace
from pathlib import Path
from typing import Any

import yaml

from .case import (
    load_model_metadata,
    named_submission,
    names_earlier_step,
    states_revision,
    write_entry_rows,
)
from .inheritance import (
    Family,
    ancestry_attributes,
    ancestry_value_objects,
    reference_entity,
    resolve_query_result,
    role_of,
)
from .object_query_validate import include_hops
from .predicate_paths import (
    ElementScope,
    EntityScope,
    FieldTerminal,
    RelationshipTerminal,
    ScalarScope,
    Scope,
    Terminal,
    ValueObjectTerminal,
    bound_scope,
    navigate,
    resolve_member,
    walk_path,
)
from .predicate_validate import SCALAR_OPERATION_TAGS, narrowed_scope, narrowed_target
from .schema_validate import edit_occurrence, edit_root_name, settled_write_problems
from .temporal_selection_validate import validate_temporal_selections
from .temporality import declared_axes
from .value_object_resolve import RejectionError
from .write_plan import OPENING_MUTATIONS
from .write_validate import ROW_CONTROL_KEYS

__all__ = ["CaseFeatures", "UnresolvedFeatureError"]

type _Document = dict[str, Any]
type _Position = tuple[str, ...]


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
            except (
                RejectionError,
                AttributeError,
                LookupError,
                OSError,
                TypeError,
                ValueError,
                yaml.YAMLError,
            ) as exc:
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
    yield from _scenario(family, when.get("scenario", []))
    if "edit" in when:
        yield from _edit_case(family, when["edit"])


def _entity_scope(family: Family, spelling: str, *, bound: bool) -> EntityScope:
    key = reference_entity(family, spelling, spelling)
    return EntityScope(key, tuple(family.effective_concrete_set(key)), bound=bound)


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


def _query(
    family: Family, query: _Document, delivery: _Document
) -> Generator[str, None, _Position]:
    """The features of *query*, returning the concrete Entities its result holds."""
    key = reference_entity(family, query["target"], query["target"])
    result = resolve_query_result(family, query)
    scope = EntityScope(key, tuple(result), bound=False)
    yield f"query.target.{role_of(family.defs[key]) or 'standalone'}"
    yield f"query.delivery.{next((way for way in ('page', 'stream') if way in delivery), 'list')}"
    if "narrowTo" in query:
        yield "query.narrowTo"
    if "limit" in query:
        yield "query.limit"
    yield from _predicate(family, scope, query["predicate"])
    yield from _temporal(family, key, query)
    yield from _ordering(family, scope, query.get("orderBy", []))
    yield from _published(family, result)
    for path in query.get("includes", []):
        yield from _include(family, key, result, path)
    return scope.position


def _temporal(family: Family, key: str, query: _Document) -> Iterator[str]:
    problems = validate_temporal_selections(query, family)
    if problems:
        raise UnresolvedFeatureError("; ".join(problems))
    temporality = _temporality(family, key)
    for dimension, selection in query.get("temporal", {}).items():
        ((form, value),) = selection.items()
        if form == "asOf":
            form = "asOf.latest" if value == "latest" else "asOf.instant"
        yield f"query.temporal.{temporality}.{dimension}.{form}"


def _temporality(family: Family, name: str) -> str:
    root = family.ancestry(name)[0]
    return family.defs[root].get("temporality", "nontemporal")


def _ordering(family: Family, scope: Scope, keys: Sequence[_Document]) -> Iterator[str]:
    if len(keys) > 1:
        yield "query.order.multiple-keys"
    for key in keys:
        terminal = resolve_member(family, scope, key["attr"])
        if not isinstance(terminal, FieldTerminal):
            raise UnresolvedFeatureError(f"Sort Key {key['attr']!r} names {terminal.kind}")
        yield f"query.order.direction.{key.get('direction', 'asc')}"
        if "nulls" in key:
            yield f"query.order.nulls.{key['nulls']}"


def _include(family: Family, key: str, result: list[str], path: _Document) -> Iterator[str]:
    if "appliesTo" in path:
        yield "query.include.appliesTo"
    if len(path["segments"]) > 1:
        yield "query.include.nested"
    if any("narrowTo" in segment for segment in path["segments"]):
        yield "query.include.narrowTo"
    for terminal, reached in include_hops(family, key, result, path):
        yield f"query.include.{_operand(terminal)}"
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
                *crossed, terminal = walk_path(family, scope, body["path"])
                yield from _crossings(crossed)
                scope = narrowed_target(family, terminal, body)
            else:
                scope = narrowed_scope(family, scope, body)
            yield from _predicate(family, scope, body["operand"])
        case "any" | "all" | "none" | "exists" | "notExists":
            *crossed, terminal = walk_path(family, scope, body["path"])
            yield from _crossings(crossed)
            yield f"predicate.{kind}.{_operand(terminal)}.{'where' if 'where' in body else 'bare'}"
            if "where" in body:
                yield from _predicate(family, bound_scope(family, terminal), body["where"])
        case _ if kind in SCALAR_OPERATION_TAGS:
            yield from _operation(family, scope, kind, body)
        case _:
            raise UnresolvedFeatureError(f"no feature is read from the predicate {kind!r}")


def _operation(family: Family, scope: Scope, kind: str, body: _Document) -> Iterator[str]:
    if "path" in body:
        *crossed, terminal = walk_path(family, scope, body["path"])
        yield from _crossings(crossed)
        operand = _operand(terminal)
    elif isinstance(scope, ScalarScope):
        yield "predicate.element"
        operand = _type({**scope.attribute, "multiplicity": "one"})
    else:
        raise UnresolvedFeatureError(f"{kind!r} names no path outside a scalar collection")
    yield f"predicate.{kind}.{operand}{'.caseInsensitive' if body.get('caseInsensitive') else ''}"


def _crossings(crossed: Iterable[Terminal]) -> Iterator[str]:
    for terminal in crossed:
        yield f"predicate.through.{_operand(terminal)}"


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
    targets = states_revision(entry)
    call = f"write.target.{entry['mutation']}" if targets else f"write.{entry['mutation']}"
    yield call
    yield f"write.temporality.{_temporality(family, scope.key)}"
    yield f"write.entity.{role_of(family.defs[scope.key]) or 'standalone'}"
    if "ifVersion" in entry:
        yield "write.target.ifVersion"
    if "ifTxStart" in entry:
        yield "write.target.ifTxStart"
    if "validFrom" in entry:
        yield f"write.window.{'bounded' if 'until' in entry else 'open'}"
    inserts = entry["mutation"] in OPENING_MUTATIONS
    keys = {
        attribute["name"]: attribute
        for attribute in ancestry_attributes(family, scope.key)
        if attribute.get("primaryKey")
    }
    for row in write_entry_rows(entry):
        for name, attribute in keys.items():
            if inserts:
                strategy = attribute.get("pkGeneration", "application-assigned")
                strategy = strategy["strategy"] if isinstance(strategy, dict) else strategy
                yield f"write.key.{strategy}.{'stated' if name in row else 'omitted'}"
            elif targets:
                yield f"write.target.key.{_type(attribute)}"
        for name, value in row.items():
            if name not in ROW_CONTROL_KEYS and (inserts or name not in keys):
                yield from _assignment(family, resolve_member(family, scope, name), call, value)


def _predicate_write(family: Family, entry: _Document) -> Iterator[str]:
    """What a predicate-selected write states. The predicate addresses its rows, so a
    key its replacement row states is a member like any other."""
    target = entry["target"]
    scope = _entity_scope(family, target["entity"], bound=False)
    call = f"write.where.{entry['mutation']}"
    yield call
    yield from _predicate(family, scope, target["predicate"])
    for item in entry.get("assignments", []):
        member = resolve_member(family, scope, item["attr"])
        yield from _assignment(family, member, call, item["value"])
    row_scope = replace(scope, bound=True)
    for name, value in entry.get("row", {}).items():
        yield from _assignment(family, resolve_member(family, row_scope, name), call, value)


def _scenario(family: Family, steps: list[_Document]) -> Iterator[str]:
    positions: list[_Position] = []
    for index in range(len(steps)):
        positions.append((yield from _step(family, steps, index, positions)))


def _step(
    family: Family, steps: list[_Document], index: int, positions: list[_Position]
) -> Generator[str, None, _Position]:
    """The features of one step, returning the concrete Entities its result holds, given
    the *positions* of the steps before it."""
    step = steps[index]
    if "objectQuery" in step:
        return (yield from _query(family, step["objectQuery"], step))
    if "write" in step:
        write = step["write"]
        if isinstance(write, list):
            yield from _sources(steps, index, write)
        for entry in write if isinstance(write, list) else [write]:
            yield from _write(family, entry)
        return ()
    if "expectError" in step:
        yield f"refused.write.{step['expectError']}"
        return ()
    return (yield from _action(family, steps, index, positions))


def _action(
    family: Family, steps: list[_Document], index: int, positions: list[_Position]
) -> Generator[str, None, _Position]:
    step = steps[index]
    match step["action"]:
        case "insert" | "amend" as verb:
            yield f"write.{verb}"
            return ()
        case "access":
            source = _action_source(step, index, positions)
            followed, reached = navigate(family, source, step["path"])
            for terminal in followed:
                yield f"value.access.{_operand(terminal)}"
            return reached
        case "mutate":
            source = _action_source(step, index, positions)
            yield f"edit.source.{steps[step['on']].get('action', 'read')}"
            yield "edit.of.entity"
            yield from _entity_edit(family, source, step.get("set", {}))
            return source
        case action:
            raise UnresolvedFeatureError(f"no feature is read from the action {action!r}")


def _sources(steps: list[_Document], index: int, entries: list[_Document]) -> Iterator[str]:
    """The source each accepted submission of the write step at *index* names."""
    problems = list(settled_write_problems(steps, index))
    if problems:
        raise UnresolvedFeatureError("; ".join(problems))
    for position, entry in enumerate(entries):
        source = entry.get("on")
        if source is None or "expectError" in entry:
            continue
        if isinstance(source, str):
            named = named_submission(steps, index, position, source)
            if (
                named is None
                or named["mutation"] not in OPENING_MUTATIONS
                or "expectError" in named
            ):
                raise UnresolvedFeatureError(
                    f"write[{position}] writes through {source!r}, which names no accepted "
                    "earlier insert of its own group"
                )
        yield f"write.source.{'insertion' if isinstance(source, str) else 'read'}"


def _action_source(step: _Document, index: int, positions: list[_Position]) -> _Position:
    source = step["on"]
    if not names_earlier_step(source, index) or not positions[source]:
        raise UnresolvedFeatureError(f"no earlier Entity stands at scenario step {source}")
    return positions[source]


def _edit_case(family: Family, edit: _Document) -> Iterator[str]:
    source = edit["source"]
    yield f"edit.source.{source['origin']}"
    root = edit_root_name(source, list(family.defs.values()))
    if root is None:
        raise UnresolvedFeatureError("the edit's source names no one Entity")
    if "objectQuery" in source:
        position = yield from _query(family, source["objectQuery"], {})
    else:
        position = _entity_scope(family, root, bound=False).position
    if not position:
        raise UnresolvedFeatureError(f"the edit's source {root!r} has no concrete subtype")
    assigned = edit.get("set", {})
    if "path" in source:
        occurrence = edit_occurrence(family, root, position, source["path"])
        yield "edit.of.value-object"
        yield from _edit(family, ElementScope(occurrence), assigned)
    else:
        yield "edit.of.entity"
        yield from _entity_edit(family, position, assigned)


def _entity_edit(family: Family, position: _Position, assigned: _Document) -> Iterator[str]:
    """The features of an edit of an Entity that may be any concrete of *position*."""
    for concrete in position:
        yield from _edit(family, _entity_scope(family, concrete, bound=True), assigned)


def _edit(family: Family, scope: Scope, assigned: _Document) -> Iterator[str]:
    if not assigned:
        yield "edit.change-free"
    for name, value in assigned.items():
        yield from _assignment(family, resolve_member(family, scope, name), "edit", value)


def _assignment(family: Family, terminal: Terminal, call: str, value: Any) -> Iterator[str]:
    """What stating *value* for the member *terminal* in *call* carries."""
    if isinstance(terminal, RelationshipTerminal):
        raise UnresolvedFeatureError(f"an input assigns {terminal.kind}, which none can")
    yield f"{call}.{_operand(terminal)}"
    if isinstance(terminal, FieldTerminal):
        if value is None:
            yield f"{call}.null"
    elif value is None:
        yield f"{call}.null-value-object"
    else:
        scope = bound_scope(family, terminal)
        member_of = f"{call.partition('.')[0]}.member"
        for document in value if isinstance(value, list) else [value]:
            for name, item in document.items():
                yield from _assignment(family, resolve_member(family, scope, name), member_of, item)
