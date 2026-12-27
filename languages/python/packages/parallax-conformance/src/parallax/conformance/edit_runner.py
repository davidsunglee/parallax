from __future__ import annotations

import json
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, cast

from pydantic import BaseModel

from parallax.conformance import case_format
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.edit_models import LEDGER, Note, NoteMark, NoteTag, WitnessReading

__all__ = [
    "AuxiliaryReading",
    "DerivedCacheReading",
    "EditSource",
    "ObjectStateReading",
    "Observation",
    "Probe",
    "changes",
    "constructed_source",
    "follow_path",
    "grade",
    "observe",
    "probe",
    "runs",
    "snippet",
    "source_origin",
    "title",
]

type Editable = Note | NoteTag


def runs(case: case_format.Case) -> bool:
    """Whether this runner performs ``case``: every edit case."""
    return case.shape == "edit"


def _instruction(case: case_format.Case) -> Mapping[str, object]:
    when = cast("Mapping[str, object]", case.document.get("when") or {})
    return cast("Mapping[str, object]", when["edit"])


def _source(case: case_format.Case) -> Mapping[str, object]:
    return cast("Mapping[str, object]", _instruction(case)["source"])


def source_origin(case: case_format.Case) -> str:
    """How the case's source value comes to be: ``constructed`` or ``read``."""
    return cast("str", _source(case)["origin"])


@dataclass(frozen=True, slots=True)
class EditSource:
    """The containing Entity source and the value targeted by one edit case."""

    root: Note
    target: Editable


def constructed_source(case: case_format.Case) -> EditSource:
    """Build a case's application-constructed root and retain its edit target."""
    source = _source(case)
    if source.get("origin") != "constructed":
        raise ValueError(f"{case.case_id}: source is not constructed")
    value = dict(cast("Mapping[str, object]", source["value"]))
    tag = value.get("tag")
    if isinstance(tag, Mapping):
        value["tag"] = NoteTag.model_validate(tag)
    marks = value.get("marks")
    if isinstance(marks, list):
        mark_values = cast("list[object]", marks)
        value["marks"] = tuple(NoteMark.model_validate(mark) for mark in mark_values)
    root = Note.model_validate(value)
    return follow_path(root, case)


def follow_path(root: Note, case: case_format.Case) -> EditSource:
    """Retain *root* beside the Entity or Value Object occurrence the case targets."""
    path = _source(case).get("path")
    if path is None:
        return EditSource(root=root, target=root)
    if not isinstance(path, str):
        raise ValueError(f"{case.case_id}: source path is not a string")
    segments = path.split(".")
    try:
        root_index = segments.index(type(root).__name__)
    except ValueError as exc:
        raise ValueError(
            f"{case.case_id}: source path {path!r} does not name {type(root).__name__}"
        ) from exc
    current: object = root
    for segment in segments[root_index + 1 :]:
        current = getattr(current, segment)
    if not isinstance(current, (Note, NoteTag)):
        raise ValueError(f"{case.case_id}: source path {path!r} does not end at an editable value")
    return EditSource(root=root, target=current)


def changes(case: case_format.Case) -> Mapping[str, object]:
    """The authored assignments, empty for a change-free edit."""
    authored = dict(cast("Mapping[str, object]", _instruction(case).get("set") or {}))
    marks = authored.get("marks")
    if isinstance(marks, list):
        mark_values = cast("list[object]", marks)
        authored["marks"] = tuple(NoteMark.model_validate(mark) for mark in mark_values)
    return authored


def _members(value: BaseModel) -> dict[str, object]:
    return cast("dict[str, object]", value.model_dump(mode="json"))


@dataclass(frozen=True, slots=True)
class ObjectStateReading:
    members: Mapping[str, object]
    memo: list[str]
    memo_contents: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class Probe:
    root: ObjectStateReading
    target: ObjectStateReading
    derived_cache: str
    ledger: WitnessReading


def _read_object_state(value: Editable) -> ObjectStateReading:
    memo = value.memo
    return ObjectStateReading(
        members=_members(value),
        memo=memo,
        memo_contents=tuple(memo),
    )


def probe(source: EditSource) -> Probe:
    """Snapshot the root and target state, warming the target's declared cache."""
    target = source.target
    derived_cache = target.shouted
    return Probe(
        root=_read_object_state(source.root),
        target=_read_object_state(target),
        derived_cache=derived_cache,
        ledger=LEDGER.snapshot(),
    )


@dataclass(frozen=True, slots=True)
class AuxiliaryReading:
    identity: str
    binding: str
    hooks: str


@dataclass(frozen=True, slots=True)
class DerivedCacheReading:
    value: str
    evaluations: int


@dataclass(frozen=True, slots=True)
class Observation:
    result_members: Mapping[str, object]
    auxiliary: AuxiliaryReading
    derived_cache: DerivedCacheReading
    source_unchanged: bool
    distinct: bool
    database_calls: int


def observe(
    source: EditSource, result: Editable, before: Probe, observed: LifecycleObservation
) -> Observation:
    """Observe carry, cache, and source state, rebinding the result memo as a witness.

    ``observed`` belongs to the root the edit ran under. Its Database Calls are counted
    once the result and the source have been read, so a call that either puts off until
    then is among them.
    """
    target = source.target
    shared = result.memo is target.memo
    result.remember(["result-only"])
    independent = (
        result.memo is not target.memo
        and target.memo is before.target.memo
        and tuple(target.memo) == before.target.memo_contents
    )
    cache_value = result.shouted
    after_result_cache = LEDGER.snapshot()
    source_cache = target.shouted
    after_source_cache = LEDGER.snapshot()
    source_unchanged = (
        _members(source.root) == before.root.members
        and _members(target) == before.target.members
        and source.root.memo is before.root.memo
        and tuple(source.root.memo) == before.root.memo_contents
        and target.memo is before.target.memo
        and tuple(target.memo) == before.target.memo_contents
        and source_cache == before.derived_cache
        and after_source_cache == after_result_cache
    )
    return Observation(
        result_members=_members(result),
        auxiliary=AuxiliaryReading(
            identity="shared" if shared else "distinct",
            binding="independent" if independent else "shared",
            hooks=(
                "none" if after_source_cache.hook_calls == before.ledger.hook_calls else "invoked"
            ),
        ),
        derived_cache=DerivedCacheReading(
            value=cache_value,
            evaluations=after_source_cache.cache_evaluations - before.ledger.cache_evaluations,
        ),
        source_unchanged=source_unchanged,
        distinct=result is not source.target,
        database_calls=observed.database_calls,
    )


def grade(case: case_format.Case, observation: Observation, dialect_name: str) -> tuple[str, ...]:
    """Return every mismatch between a case's ``then`` oracle and one observation of a
    run on ``dialect_name``."""
    then = cast("Mapping[str, Any]", case.document["then"])
    expected_members = cast("Mapping[str, object]", then["result"]["members"])
    expected_auxiliary = cast("Mapping[str, str]", then["carry"]["auxiliary"])
    expected_cache = cast("Mapping[str, object]", then["carry"]["derivedCache"])
    expected_source = cast("Mapping[str, bool]", then["source"])
    mismatches: list[str] = []
    if observation.result_members != expected_members:
        mismatches.append(
            f"result.members: expected {expected_members!r}, "
            f"observed {observation.result_members!r}"
        )
    for name in ("identity", "binding", "hooks"):
        actual = getattr(observation.auxiliary, name)
        if actual != expected_auxiliary[name]:
            mismatches.append(
                f"carry.auxiliary.{name}: expected {expected_auxiliary[name]!r}, "
                f"observed {actual!r}"
            )
    if observation.derived_cache.value != expected_cache["value"]:
        mismatches.append(
            "carry.derivedCache.value: "
            f"expected {expected_cache['value']!r}, observed {observation.derived_cache.value!r}"
        )
    if observation.derived_cache.evaluations != expected_cache["evaluations"]:
        mismatches.append(
            "carry.derivedCache.evaluations: "
            f"expected {expected_cache['evaluations']!r}, "
            f"observed {observation.derived_cache.evaluations!r}"
        )
    if observation.source_unchanged != expected_source["unchanged"]:
        mismatches.append(
            f"source.unchanged: expected {expected_source['unchanged']!r}, "
            f"observed {observation.source_unchanged!r}"
        )
    if not observation.distinct:
        mismatches.append("result: edit returned the source object")
    expected_calls = case_format.database_calls(case, dialect_name)
    if observation.database_calls != expected_calls:
        mismatches.append(
            f"databaseCalls: expected {expected_calls}, observed {observation.database_calls}"
        )
    return tuple(mismatches)


def _target_expression(case: case_format.Case) -> str:
    path = _source(case).get("path")
    if not isinstance(path, str):
        return "note"
    segments = path.split(".")
    return ".".join(["note", *segments[segments.index("Note") + 1 :]])


def snippet(case: case_format.Case) -> str:
    """Render the one-line idiomatic edit expression stated by the case."""
    arguments = ", ".join(_argument(name, value) for name, value in changes(case).items())
    return f"{_target_expression(case)}.edit({arguments})"


def _argument(name: str, value: object) -> str:
    if name == "marks":
        marks = cast("tuple[NoteMark, ...]", value)
        elements = ", ".join(
            f'NoteMark(kind="{mark.kind}", weight={mark.weight!r})' for mark in marks
        )
        return f"marks=({elements},)"
    rendered = json.dumps(value) if isinstance(value, str) else repr(value)
    return f"{name}={rendered}"


def title(case: case_format.Case) -> str:
    """Render a title from target kind, branch, source origin, and presence witness."""
    kind = "Value Object" if _source(case).get("path") else "Entity"
    branch = "changed" if changes(case) else "change-free"
    origin = str(_source(case)["origin"])
    then = cast("Mapping[str, object]", case.document["then"])
    result = cast("Mapping[str, object]", then["result"])
    members = cast("Mapping[str, object]", result["members"])
    presence = (
        " preserving explicit-null weight"
        if "weight" in members and members["weight"] is None
        else ""
    )
    return f"{kind} {branch} edit from a {origin} source{presence}"
