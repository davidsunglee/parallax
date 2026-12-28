from __future__ import annotations

import datetime as dt
import itertools
from collections.abc import Iterable, Mapping, Sequence
from pathlib import Path
from typing import Any, Final, cast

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

__all__ = ["clock_of", "perform", "served_class", "units_of", "write_keyed", "write_where"]

type _Document = Mapping[str, Any]


def served_class(model: DomainModel, entity: str) -> Any:
    """The Entity Class ``model`` serves for the canonical name ``entity``."""
    index = class_index(model)
    assert index is not None, model
    namespace, _, name = entity.rpartition(".")
    served = index.class_of(EntityIdentity(namespace, name))
    assert served is not None, entity
    return served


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
    names = wire_names_of(cls)
    return {
        (py_name := names.name_to_py[name]): _native(
            names.members[py_name], names.vo_classes.get(py_name), literal
        )
        for name, literal in row.items()
    }


type Unit = Sequence[tuple[int, _Document]]
"""The steps one transaction performs, each with its index."""


def units_of(case: case_format.Case) -> list[Unit]:
    """The steps of ``case`` by the transaction they share: those of one ``uow``
    label, or one step alone. An entry of a sequence is a step writing each row it
    states."""
    when = cast("dict[str, Any]", case.document["when"])
    steps: list[_Document] = (
        when["scenario"]
        if "scenario" in when
        else [
            {"write": [{**entry, "row": row} for row in entry.get("rows") or [entry["row"]]]}
            for entry in when["writeSequence"]
        ]
    )
    grouped = itertools.groupby(enumerate(steps), key=lambda step: step[1].get("uow", step[0]))
    return [list(unit) for _, unit in grouped]


def _writes(step: _Document) -> list[_Document]:
    write = step.get("write", [])
    return cast("list[_Document]", write if isinstance(write, list) else [write])


def clock_of(units: Iterable[Unit]) -> ScriptedClock | None:
    """The clock ``units`` commit under: the instant each one states, or ``None``
    where none does."""
    instants = [
        [write["at"] for _, step in unit for write in _writes(step) if "at" in write]
        for unit in units
    ]
    stated = [dt.datetime.fromisoformat(at[0]) for at in instants if at]
    return ScriptedClock(stated) if stated else None


type Performed = tuple[Entity, Entity] | None
"""What a performed step leaves to grade: the source and copy of a ``mutate``."""


def perform(case: case_format.Case, units: Iterable[Unit], db: ScopedDatabase) -> list[Performed]:
    """Perform ``units``, the steps of ``case``, through the public Typed calls, and
    answer each step in the order performed.

    The steps of one ``uow`` label share a transaction, and any other write has one of
    its own. A keyed write is handed the value its ``on`` names, or what its unit last
    read for its key, or what a read just before it answered; one that states an observed
    revision goes to the target verb instead. A refusal its step states is caught and the
    unit continues. A unit the case abandons raises after its last step, and a flush
    failure ends one, so ``db`` is what observes how each unit ended.
    """
    performance = _Performance(case, db)
    for unit in units:
        performance.unit(unit)
    return performance.performed


class _Performance:
    """What the steps performed so far left for a later one to name."""

    def __init__(self, case: case_format.Case, db: ScopedDatabase) -> None:
        self._case = case
        self._db = db
        self._model = MODELS[Path(case.model).stem]
        self._queries = iter(WRITES[case.case_id])
        self._sources: dict[int | str, Entity] = {}
        self._read: list[Entity] = []
        self.performed: list[Performed] = []

    def unit(self, unit: Unit) -> None:
        index, first = unit[0]
        if "uow" not in first and "write" not in first:
            self.performed.append(self._step(self._db, index, first))
            return

        def body(tx: TxnContext) -> None:
            self._read.clear()
            for index, step in unit:
                self.performed.append(self._step(tx, index, step))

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

    def _step(self, surface: ScopedDatabase | TxnContext, index: int, step: _Document) -> Performed:
        if "objectQuery" in step:
            found = surface.find(next(self._queries)).results()
            self._read.extend(found)
            if len(found) == 1:
                (self._sources[index],) = found
        elif step.get("action") == "mutate":
            source = self._sources[step["on"]]
            copy = source.edit(**_values(type(source), step.get("set", {})))
            self._sources[index] = copy
            return source, copy
        else:
            for position, mutation in enumerate(_writes(step)):
                try:
                    left = self._write(cast("TxnContext", surface), mutation)
                except ParallaxError as refusal:
                    if refusal.code != mutation.get("expectError"):
                        raise
                else:
                    if left is not None:
                        self._sources[f"/scenario/{index}/write/{position}"] = left
        return None

    def _write(self, tx: TxnContext, mutation: _Document) -> Entity | None:
        if "target" in mutation:
            write_where(tx, self._model, mutation, next(self._queries))
            return None
        source = self._sources[mutation["on"]] if "on" in mutation else self._last_read(mutation)
        return write_keyed(tx, self._model, mutation, source)

    def _last_read(self, mutation: _Document) -> Entity | None:
        """What a find of this unit last answered for the row ``mutation`` writes."""
        cls = served_class(self._model, mutation["entity"])
        (key_name,) = wire_names_of(cls).pk_py
        key = _values(cls, mutation["row"]).get(key_name)
        return next(
            (
                root
                for root in reversed(self._read)
                if type(root) is cls and getattr(root, key_name) == key
            ),
            None,
        )


def write_where(
    tx: TxnContext, model: DomainModel, mutation: _Document, query: ObjectQuery[Any, Any]
) -> None:
    """Make the one call ``mutation`` states over the rows ``query`` selects."""
    cls = served_class(model, mutation["target"]["entity"])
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
            tx.replace_where(query, cls(**({key_name: 0} | _values(cls, mutation["row"]))))
        case "delete":
            tx.delete_where(query)
        case verb:
            raise ValueError(f"no case states a {verb} by Predicate")


def write_keyed(
    tx: TxnContext, model: DomainModel, mutation: _Document, source: Entity | None = None
) -> Entity | None:
    """Make the one call ``mutation`` states for its row, and answer what an insertion
    left. A write of a value is handed ``source``, or without one what a read of the
    row's key answers, at the Valid Time the mutation starts from where it states one."""
    cls = served_class(model, mutation["entity"])
    values = _values(cls, mutation["row"])
    if _verb(mutation) == "insert":
        return cast("Entity", tx.insert(cls(**values), **_instants(mutation, "validFrom", "until")))
    (key_name,) = wire_names_of(cls).pk_py
    key = values.pop(key_name)
    if {"ifVersion", "ifTxStart"} & mutation.keys():
        _write_target(tx, cls, mutation, key, values)
    else:
        if source is None:
            query = cls.where(getattr(cls, key_name) == key)
            if "validFrom" in mutation:
                query = query.as_of(valid_time=dt.datetime.fromisoformat(mutation["validFrom"]))
            source = cast("Entity", tx.find(query).result())
        _write_source(tx, source, mutation, values)
    return None


def _verb(mutation: _Document) -> str:
    """The verb ``mutation`` names, a bounded one being its plain verb given ``until``."""
    return cast("str", mutation["mutation"]).removesuffix("Until")


def _write_target(
    tx: TxnContext, cls: Any, mutation: _Document, key: object, values: Mapping[str, object]
) -> None:
    stated = _instants(mutation, "validFrom", "until", "ifTxStart")
    if "ifVersion" in mutation:
        stated["version"] = mutation["ifVersion"]
    match _verb(mutation):
        case "amend":
            tx.amend_if(cls, *_assignments(cls, values), key=key, **stated)
        case "replace":
            (key_name,) = wire_names_of(cls).pk_py
            tx.replace_if(cls(**{key_name: key}, **values), **stated)
        case "delete":
            tx.delete_if(cls, key=key, **stated)
        case "terminate":
            tx.terminate_if(cls, key=key, **stated)
        case verb:
            raise ValueError(f"no case states a {verb} by its key")


def _write_source(
    tx: TxnContext, source: Entity, mutation: _Document, values: Mapping[str, object]
) -> None:
    window = _instants(mutation, "until")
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


_KEYWORDS: Final[Mapping[str, str]] = {
    "validFrom": "valid_from",
    "until": "until",
    "ifTxStart": "tx_start",
}


def _instants(mutation: _Document, *names: str) -> dict[str, Any]:
    """Those of the instants ``names`` that ``mutation`` states, by their keyword."""
    return {
        _KEYWORDS[name]: dt.datetime.fromisoformat(mutation[name])
        for name in names
        if name in mutation
    }
