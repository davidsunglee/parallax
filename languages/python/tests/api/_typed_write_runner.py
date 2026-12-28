from __future__ import annotations

import datetime as dt
import itertools
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, cast

from parallax.conformance import case_format
from parallax.conformance._lanes.scenario import is_flush_failure
from parallax.conformance._mechanism.transaction_control import (
    abandoning,
    absorbing_rollback,
    transact,
)
from parallax.conformance.class_models import MODELS
from parallax.conformance.scripted_clock import ScriptedClock
from parallax.conformance.typed_queries import WRITES
from parallax.core import DomainModel, Entity, ObjectQuery
from parallax.core.internal.base import ConflictError, ParallaxError
from parallax.core.internal.entity._declaration import shape_of, wire_names_of
from parallax.core.internal.entity._model import class_index
from parallax.core.internal.metamodel import EntityIdentity, Multiplicity, OccurrenceMetadata
from parallax.core.internal.wire import WireValue, decode_wire
from parallax.snapshot import ScopedDatabase, TxnContext

__all__ = ["clock_of", "member_value", "perform", "served_class"]

type _Document = Mapping[str, Any]


def served_class(model: DomainModel, entity: str) -> Any:
    """The Entity Class ``model`` serves for the canonical name ``entity``."""
    index = class_index(model)
    assert index is not None, model
    namespace, _, name = entity.rpartition(".")
    served = index.class_of(EntityIdentity(namespace, name))
    assert served is not None, entity
    return served


def member_value(cls: Any, name: str, literal: object) -> object:
    """The Python value a caller states for ``literal`` at the member ``cls`` declares
    as ``name``."""
    names = wire_names_of(cls)
    py_name = names.name_to_py[name]
    return _native(names.members[py_name], names.vo_classes.get(py_name), literal)


def _native(member: Any, value_object: Any, literal: object) -> object:
    """``literal`` as the carrier ``member`` takes: its own type's, or an instance of
    the Value Object Class it occurs as."""
    if literal is None:
        return None

    def one(item: object) -> object:
        if value_object is None:
            return decode_wire(member.type, cast("WireValue", item))
        return _occurrence(member, value_object, cast("_Document", item))

    if member.multiplicity is Multiplicity.MANY:
        return tuple(map(one, cast("list[object]", literal)))
    return one(literal)


def _occurrence(occurrence: OccurrenceMetadata, value_object: Any, document: _Document) -> object:
    shape = shape_of(value_object)
    members: dict[str, object] = {}
    for name, literal in document.items():
        py_name = shape.name_to_py[name]
        member = occurrence.attribute(name) or occurrence.value_object(name)
        members[py_name] = _native(member, shape.nested_classes.get(py_name), literal)
    return value_object(**members)


def _values(cls: Any, row: _Document) -> dict[str, Any]:
    """``row`` as the keywords ``cls`` takes for it."""
    names = wire_names_of(cls).name_to_py
    return {names[name]: member_value(cls, name, literal) for name, literal in row.items()}


def clock_of(case: case_format.Case) -> ScriptedClock | None:
    """The clock ``case``'s transactions commit under: the instant each one states, or
    ``None`` where the case states none."""
    stated = [
        dt.datetime.fromisoformat(next(iter(instants)))
        for unit in _units(case)
        if (instants := _instants_of(unit))
    ]
    return ScriptedClock(stated) if stated else None


type _Unit = Sequence[tuple[int, _Document]]


def _units(case: case_format.Case) -> list[_Unit]:
    """The steps of ``case`` by the transaction they share: those of one ``uow``
    label, or one step alone."""
    when = cast("dict[str, Any]", case.document["when"])
    steps = cast(
        "list[_Document]", when["scenario"] if "scenario" in when else when["writeSequence"]
    )
    grouped = itertools.groupby(enumerate(steps), key=lambda step: step[1].get("uow", step[0]))
    return [list(unit) for _, unit in grouped]


def _instants_of(unit: _Unit) -> list[str]:
    return [mutation["at"] for _, step in unit for mutation in _mutations(step) if "at" in mutation]


def _mutations(step: _Document) -> list[_Document]:
    """The write instructions of ``step``, one for each row it states."""
    if "mutation" in step:
        return [{**step, "row": row} for row in step.get("rows") or [step["row"]]]
    write = step.get("write", [])
    return cast("list[_Document]", write if isinstance(write, list) else [write])


def perform(case: case_format.Case, db: ScopedDatabase) -> Mapping[int, tuple[Entity, Entity]]:
    """Every step of ``case`` in authored order through the public Typed calls, and the
    source and copy of each ``mutate`` step by its index.

    The steps of one ``uow`` label share a transaction, and any other write has one of
    its own. A keyed write is handed the value its ``on`` names, or what a read just
    before it answered; one that states an observed revision goes to the target verb
    instead. A refusal its step states is caught and the unit continues. A unit the
    case abandons raises after its last step, and a flush failure ends one, so ``db``
    is what observes how each unit ended.
    """
    performance = _Performance(case, db)
    for unit in _units(case):
        performance.unit(unit)
    return performance.copies


class _Performance:
    """What the steps performed so far left for a later one to name."""

    def __init__(self, case: case_format.Case, db: ScopedDatabase) -> None:
        self._case = case
        self._db = db
        self._model = MODELS[Path(case.model).stem]
        self._queries: Iterator[ObjectQuery[Any, Any]] = iter(WRITES[case.case_id])
        self._sources: dict[int | str, Entity] = {}
        self.copies: dict[int, tuple[Entity, Entity]] = {}

    def unit(self, unit: _Unit) -> None:
        index, first = unit[0]
        if "uow" not in first and not _mutations(first):
            self._step(self._db, index, first)
            return

        def body(tx: TxnContext) -> None:
            for index, step in unit:
                self._step(tx, index, step)

        try:
            with absorbing_rollback():
                transact(
                    self._db,
                    abandoning(body, rollback=self._abandons(first)),
                    **case_format.transaction_keywords(self._case),
                )
        except ConflictError as failure:
            if not is_flush_failure(failure):
                raise

    def _abandons(self, step: _Document) -> bool:
        fates = cast("dict[str, Any]", self._case.document["then"]).get("units", {})
        fate = fates.get(step.get("uow"), {"outcome": "committed"})
        return fate["outcome"] == "rolledBack" and "flushFailure" not in fate

    def _step(self, surface: ScopedDatabase | TxnContext, index: int, step: _Document) -> None:
        if "objectQuery" in step:
            found = surface.find(next(self._queries)).results()
            if len(found) == 1:
                (self._sources[index],) = found
        elif step.get("action") == "mutate":
            source = self._sources[step["on"]]
            copy = source.edit(**_values(type(source), step.get("set", {})))
            self._sources[index] = copy
            self.copies[index] = (source, copy)
        else:
            for position, mutation in enumerate(_mutations(step)):
                try:
                    left = self._write(cast("TxnContext", surface), mutation)
                except ParallaxError as refusal:
                    if refusal.code != mutation.get("expectError"):
                        raise
                else:
                    if left is not None:
                        self._sources[f"/scenario/{index}/write/{position}"] = left

    def _write(self, tx: TxnContext, mutation: _Document) -> Entity | None:
        """Make the one call ``mutation`` states, and answer what an insertion left."""
        if "target" in mutation:
            self._write_where(tx, mutation)
            return None
        cls = served_class(self._model, mutation["entity"])
        values = _values(cls, mutation["row"])
        window = _instants(mutation, valid_from="validFrom", until="until")
        if _verb(mutation) == "insert":
            return cast("Entity", tx.insert(cls(**values), **window))
        (key_name,) = wire_names_of(cls).pk_py
        key = values.pop(key_name)
        if "ifVersion" in mutation:
            _write_target(tx, cls, mutation, key, values, version=mutation["ifVersion"])
        elif "ifTxStart" in mutation:
            revision = _instants(mutation, tx_start="ifTxStart")
            _write_target(tx, cls, mutation, key, values, **revision, **window)
        else:
            source = (
                self._sources[mutation["on"]]
                if "on" in mutation
                else tx.find(cls.where(getattr(cls, key_name) == key)).result()
            )
            _write_source(tx, source, mutation, values)
        return None

    def _write_where(self, tx: TxnContext, mutation: _Document) -> None:
        query = next(self._queries)
        cls = served_class(self._model, mutation["target"]["entity"])
        match _verb(mutation):
            case "amend":
                stated = {
                    assigned["attr"].rpartition(".")[2]: assigned["value"]
                    for assigned in mutation["assignments"]
                }
                tx.amend_where(query, *_assignments(cls, _values(cls, stated)))
            case "replace":
                # An instance states its key whether or not the row does, and a
                # replacement by Predicate neither addresses nor writes it.
                (key_name,) = wire_names_of(cls).pk_py
                stated = {key_name: 0} | _values(cls, mutation["row"])
                tx.replace_where(query, cls(**stated))
            case verb:
                raise ValueError(f"no case this runner performs states a {verb} by Predicate")


def _verb(mutation: _Document) -> str:
    """The verb ``mutation`` names, a bounded one being its plain verb given ``until``."""
    return cast("str", mutation["mutation"]).removesuffix("Until")


def _write_target(
    tx: TxnContext,
    cls: Any,
    mutation: _Document,
    key: object,
    values: Mapping[str, object],
    **revision: Any,
) -> None:
    match _verb(mutation):
        case "amend":
            tx.amend_if(cls, *_assignments(cls, values), key=key, **revision)
        case "replace":
            (key_name,) = wire_names_of(cls).pk_py
            tx.replace_if(cls(**{key_name: key}, **values), **revision)
        case "terminate":
            tx.terminate_if(cls, key=key, **revision)
        case verb:
            raise ValueError(f"no case this runner performs states a {verb} by its key")


def _write_source(
    tx: TxnContext, source: Entity, mutation: _Document, values: Mapping[str, object]
) -> None:
    window = _instants(mutation, until="until")
    match _verb(mutation):
        case "amend":
            tx.amend(source, *_assignments(type(source), values), **window)
        case "replace":
            tx.replace(source.edit(**values), **window)
        case "delete":
            tx.delete(source)
        case "terminate":
            tx.terminate(source, **window)
        case verb:
            raise ValueError(f"{verb} names no write verb")


def _assignments(cls: Any, values: Mapping[str, object]) -> list[Any]:
    return [getattr(cls, name).set(value) for name, value in values.items()]


def _instants(mutation: _Document, **keywords: str) -> dict[str, Any]:
    """The instants ``mutation`` states under the names ``keywords`` map from."""
    return {
        keyword: dt.datetime.fromisoformat(mutation[name])
        for keyword, name in keywords.items()
        if name in mutation
    }
