"""In-memory representations of a model descriptor and a compatibility case.

A :class:`Case` binds together everything the runner needs: the parsed case
envelope, the model descriptor it references, and the fixture rows for that
model. The model descriptor is a pure metamodel document (an instance of
``metamodel.schema.json``); fixture rows live in a sibling
``fixtures/<model-stem>.yaml`` file, keyed by class name.

A descriptor declares either a single ``entity`` or an ``entities`` list. The
:class:`Model` normalizes both into a uniform list of :class:`Entity` views; the
single-entity convenience properties (``class_name``/``table``/``attributes``/
``rows``) resolve to the model's *root* entity (the first declared entity, which
the single-entity cases always query).
"""

from __future__ import annotations

import copy
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from decimal import Decimal
from functools import cached_property
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final, NoReturn, cast

from .corpus_yaml import read_corpus_yaml
from .database_binding import PhysicalTable, Placement, normalize_binding, resolve_binding
from .naming import default_column_name
from .paths import find_core_root
from .references import entity_identity as _entity_identity
from .references import resolve_definition as _resolve_definition
from .statements import statement_groups
from .temporality import derive_temporal_structure, temporal_axes

if TYPE_CHECKING:
    from .storage_layout import StorageLayout, TableLayout

_DEFAULT_BINDINGS: Final = Path("bindings") / "default.yaml"
_STATE_DIALECTS: Final = ("postgres", "mariadb")


def _compile_attribute(attribute: dict[str, Any]) -> dict[str, Any]:
    """Compile one authored Attribute while preserving canonical metadata facts."""
    compiled = copy.deepcopy(attribute)
    compiled.setdefault("column", default_column_name(compiled["name"]))
    return compiled


def _compile_value_object(value_object: dict[str, Any], *, top_level: bool) -> dict[str, Any]:
    """Compile conventional storage defaults without changing the Value Object algebra."""
    compiled = copy.deepcopy(value_object)
    if top_level:
        compiled.setdefault("column", default_column_name(compiled["name"]))
    compiled.setdefault("multiplicity", "one")
    compiled["attributes"] = [copy.deepcopy(item) for item in compiled.get("attributes", [])]
    compiled["valueObjects"] = [
        _compile_value_object(item, top_level=False) for item in compiled.get("valueObjects", [])
    ]
    return compiled


def _defining_relationships(
    entity_defs: list[dict[str, Any]],
) -> dict[tuple[str, str], tuple[dict[str, Any], dict[str, Any]]]:
    defining: dict[tuple[str, str], tuple[dict[str, Any], dict[str, Any]]] = {}
    for owner in entity_defs:
        for relationship in owner.get("relationships", []):
            if "join" in relationship:
                defining[(_entity_identity(owner), relationship["name"])] = (owner, relationship)
    return defining


def _compile_relationships(
    entity_defs: list[dict[str, Any]], owner: dict[str, Any]
) -> list[dict[str, Any]]:
    """Compile canonical declarations into directional Relationship Facet values."""
    owner_identity = _entity_identity(owner)
    defining = _defining_relationships(entity_defs)

    reverse_names: dict[tuple[str, str], str] = {}
    for reverse_owner in entity_defs:
        for relationship in reverse_owner.get("relationships", []):
            reverse_of = relationship.get("reverseOf")
            if isinstance(reverse_of, str):
                target_ref, target_relationship = reverse_of.rsplit(".", 1)
                defining_owner = _resolve_definition(entity_defs, reverse_owner, target_ref)
                reverse_names[(_entity_identity(defining_owner), target_relationship)] = (
                    relationship["name"]
                )

    adapted: list[dict[str, Any]] = []
    inverse = {
        "one-to-one": "one-to-one",
        "many-to-one": "one-to-many",
        "one-to-many": "many-to-one",
    }
    for relationship in owner.get("relationships", []):
        order_by = copy.deepcopy(relationship.get("orderBy", []))
        if "join" in relationship:
            join = relationship["join"]
            target = join["target"]
            target_definition = _resolve_definition(entity_defs, owner, target["entity"])
            target_identity = _entity_identity(target_definition)
            adapted.append(
                {
                    "name": relationship["name"],
                    "cardinality": relationship["cardinality"],
                    "join": {
                        "source": {"entity": owner_identity, "attribute": join["source"]},
                        "target": {
                            "entity": target_identity,
                            "attribute": target["attribute"],
                        },
                    },
                    "reverse": reverse_names.get((owner_identity, relationship["name"])),
                    "dependent": relationship.get("dependent", False),
                    "orderBy": order_by,
                }
            )
            continue

        reverse_of = relationship["reverseOf"]
        target_ref, target_relationship = reverse_of.rsplit(".", 1)
        defining_owner = _resolve_definition(entity_defs, owner, target_ref)
        defining_owner_identity = _entity_identity(defining_owner)
        _defining_owner, defining_relationship = defining[
            (defining_owner_identity, target_relationship)
        ]
        defining_join = defining_relationship["join"]
        adapted.append(
            {
                "name": relationship["name"],
                "cardinality": inverse[defining_relationship["cardinality"]],
                "join": {
                    "source": {
                        "entity": owner_identity,
                        "attribute": defining_join["target"]["attribute"],
                    },
                    "target": {
                        "entity": defining_owner_identity,
                        "attribute": defining_join["source"],
                    },
                },
                "reverse": target_relationship,
                "dependent": False,
                "orderBy": order_by,
            }
        )
    return adapted


def _compile_definition(definition: dict[str, Any]) -> dict[str, Any]:
    """Compile one Entity into the harness's sole accepted metadata graph."""
    compiled = copy.deepcopy(definition)
    compiled["attributes"] = [
        _compile_attribute(attribute) for attribute in definition.get("attributes", [])
    ]
    compiled["valueObjects"] = [
        _compile_value_object(value_object, top_level=True)
        for value_object in definition.get("valueObjects", [])
    ]
    return compiled


def _frozen(self: Any, *_args: Any, **_kwargs: Any) -> NoReturn:  # noqa: ARG001
    """Reject every in-place mutation of a parsed-corpus container.

    The first parameter must be named ``self``: these are bound as methods on
    :class:`FrozenDict`/:class:`FrozenList`, and the type checker matches the
    overridden signatures by parameter name.
    """
    raise TypeError(
        "the parsed compatibility corpus is immutable and shared between callers; "
        "take a copy.deepcopy() of the case (or of the sub-structure being damaged) "
        "before mutating it"
    )


class FrozenDict(dict[str, Any]):
    """A read-only ``dict`` — every mutator raises :class:`TypeError`.

    A *subclass* of ``dict`` rather than a ``MappingProxyType`` on purpose. The
    harness runs ~140 ``isinstance(x, dict)`` / ``isinstance(x, list)`` shape
    tests over parsed corpus documents (``schema_validate``, ``object_query_validate``,
    ``sql_lint``, ``inheritance``, ``case_runner``, …); a proxy would fail every
    one of them *silently*, turning a freeze into a behavior change. A subclass
    keeps ``isinstance``, equality against plain ``dict`` literals, and C-speed
    reads, while making a write a loud error.

    ``copy.deepcopy`` deliberately yields a plain, fully-mutable ``dict`` — that
    is the sanctioned escape hatch for a negative test that needs to build
    malformed input (see :func:`discover_cases`).
    """

    __slots__ = ()

    __setitem__ = _frozen
    __delitem__ = _frozen
    __ior__ = _frozen
    clear = _frozen
    pop = _frozen
    popitem = _frozen
    setdefault = _frozen
    update = _frozen

    def __copy__(self) -> dict[str, Any]:
        return dict(self)

    def __deepcopy__(self, memo: dict[int, Any]) -> dict[str, Any]:
        thawed: dict[str, Any] = {}
        memo[id(self)] = thawed
        for key, value in self.items():
            thawed[key] = copy.deepcopy(value, memo)
        return thawed


class FrozenList(list[Any]):
    """A read-only ``list`` — every mutator raises :class:`TypeError`.

    Companion to :class:`FrozenDict`; see that docstring for why this subclasses
    ``list`` instead of freezing to a ``tuple``. ``copy.deepcopy`` yields a
    plain, fully-mutable ``list``.
    """

    __slots__ = ()

    __setitem__ = _frozen
    __delitem__ = _frozen
    __iadd__ = _frozen
    __imul__ = _frozen
    append = _frozen
    clear = _frozen
    extend = _frozen
    insert = _frozen
    pop = _frozen
    remove = _frozen
    reverse = _frozen
    sort = _frozen

    def __copy__(self) -> list[Any]:
        return list(self)

    def __deepcopy__(self, memo: dict[int, Any]) -> list[Any]:
        thawed: list[Any] = []
        memo[id(self)] = thawed
        thawed.extend(copy.deepcopy(item, memo) for item in self)
        return thawed


def frozen_view(value: Any) -> Any:
    """Recursively wrap *value*'s ``dict``/``list`` nodes in read-only views.

    Applied once, at parse time, to a whole document, and again by whoever
    assembles a document of its own for a :class:`Case` to carry — what a
    :class:`Case` holds is deeply immutable however it was built, so nothing
    downstream can tell a synthesized one apart by mutability.

    The recursion is what makes the freeze load-bearing:
    ``inheritance.ancestry_attributes`` splices the *original* ancestor
    attribute dicts into the list it returns, and ``resolve_effective_definition``
    returns a non-inheritance entity's definition unchanged — so an aliased inner
    node left mutable would keep the whole graph writable through a side door.
    Scalars (including ``str``) are returned as-is.
    """
    if isinstance(value, (FrozenDict, FrozenList)):
        return value
    if isinstance(value, dict):
        return FrozenDict({key: frozen_view(item) for key, item in value.items()})
    if isinstance(value, list):
        return FrozenList(frozen_view(item) for item in value)
    return value


@dataclass(frozen=True)
class Entity:
    """A single entity within a model descriptor, plus its fixture rows."""

    definition: dict[str, Any]
    effective_definition: dict[str, Any] | None = field(default=None, repr=False)
    relationship_facet: tuple[dict[str, Any], ...] = field(default=(), repr=False)
    rows: list[dict[str, Any]] = field(default_factory=list)

    @property
    def runtime_facts(self) -> dict[str, Any]:
        """The ancestry-flattened declarations behind this entity's semantics.

        These answer which members, temporal axes, tag, and Persistence Mode an
        inheritance participant behaves as if it declared locally. They are not a
        physical table: column sequence, effective nullability, physical keys, and
        table membership come from :attr:`Model.storage_layout` alone.
        """
        return self.definition if self.effective_definition is None else self.effective_definition

    @property
    def effective_persistence(self) -> str:
        """The family-wide Persistence Mode writes to this entity are judged by."""
        return self.runtime_facts.get("persistence", "read-write")

    @property
    def name(self) -> str:
        return self.definition["name"]

    @property
    def canonical_name(self) -> str:
        return _entity_identity(self.definition)

    @property
    def table(self) -> str:
        """The physical table, or ``""`` for a tableless abstract inheritance node.

        An abstract root / abstract-subtype (m-inheritance) declares no table (its
        rows live in a concrete descendant's table), so this returns the empty
        string rather than raising — callers that provision or read physical rows
        filter abstract entities out (:attr:`is_abstract`).
        """
        return self.runtime_facts.get("table", "")

    @property
    def inheritance(self) -> dict[str, Any] | None:
        block = self.definition.get("inheritance")
        return block if isinstance(block, dict) else None

    @property
    def role(self) -> str | None:
        """This entity's inheritance role (``root`` / ``abstract-subtype`` /
        ``concrete-subtype``), or ``None`` for a non-inheritance entity."""
        block = self.inheritance
        return block.get("role") if block else None

    @property
    def is_abstract(self) -> bool:
        """True for a tableless, rowless abstract node (root / abstract-subtype)."""
        return self.role in ("root", "abstract-subtype")

    @property
    def attributes(self) -> list[dict[str, Any]]:
        return [_compile_attribute(attribute) for attribute in self.runtime_facts["attributes"]]

    @property
    def identity_column(self) -> str:
        """The physical Column an object of this entity is identified by.

        The declared primary key, falling back to the first Attribute for a
        descriptor that marks none. Every place identity is compared asks here —
        a read step's preserved identity and the key a settled write's golden addresses — so a
        family's key has one spelling across the harness rather than one per
        lane.
        """
        for attribute in self.attributes:
            if attribute.get("primaryKey"):
                return attribute["column"]
        return self.attributes[0]["column"]

    @property
    def key_columns(self) -> frozenset[str]:
        """The physical Columns of this entity's declared primary key."""
        return frozenset(
            attribute["column"] for attribute in self.attributes if attribute.get("primaryKey")
        )

    @property
    def relationships(self) -> list[dict[str, Any]]:
        """Canonical accepted local defining/reverse Relationship Declarations."""
        return self.definition.get("relationships", [])

    @property
    def relationship_metadata(self) -> list[dict[str, Any]]:
        """Directional values supplied by the compiled Relationship Facet."""
        return list(self.relationship_facet)

    @property
    def value_objects(self) -> list[dict[str, Any]]:
        """Embedded composites mapped to dialect-native document columns."""
        return [
            _compile_value_object(value_object, top_level=True)
            for value_object in self.runtime_facts.get("valueObjects", [])
        ]

    @property
    def temporal_runtime_axes(self) -> list[dict[str, Any]]:
        """Physical runtime projection of the As-Of Axes the profile derives."""
        return [
            {
                "dimension": axis.dimension,
                "start_column": axis.start.column,
                "end_column": axis.end.column,
                "infinity": "infinity",
            }
            for axis in temporal_axes(self.runtime_facts)
        ]

    @property
    def is_temporal(self) -> bool:
        return bool(self.temporal_runtime_axes)

    def attribute_by_name(self, name: str) -> dict[str, Any]:
        for attribute in self.attributes:
            if attribute["name"] == name:
                return attribute
        raise KeyError(f"{self.name} has no attribute {name!r}")

    def relationship_by_name(self, name: str) -> dict[str, Any]:
        """Return one canonical accepted local Relationship Declaration."""
        for relationship in self.relationships:
            if relationship["name"] == name:
                return relationship
        raise KeyError(f"{self.name} has no relationship {name!r}")

    def relationship_metadata_by_name(self, name: str) -> dict[str, Any]:
        """Return one directional value from the compiled Relationship Facet."""
        for relationship in self.relationship_metadata:
            if relationship["name"] == name:
                return relationship
        raise KeyError(f"{self.name} has no relationship metadata {name!r}")

    def value_object_by_name(self, name: str) -> dict[str, Any]:
        """The top-level value object named *name* (m-value-object), else KeyError.

        A neutral write input (①) names a value object like a scalar attribute; it
        resolves to the single Document-tier slot the whole composite binds into,
        never to its inner members.
        """
        for value_object in self.value_objects:
            if value_object["name"] == name:
                return value_object
        raise KeyError(f"{self.name} has no value object {name!r}")


class _EntityIndex:
    def __init__(self, entities: list[Entity]) -> None:
        self.ordered = tuple(entities)
        self.by_name: dict[str, Entity] = {}
        local: dict[str, Entity | None] = {}
        for entity in entities:
            self.by_name.setdefault(entity.canonical_name, entity)
            local[entity.name] = None if entity.name in local else entity
        for name, entity in local.items():
            if entity is not None:
                self.by_name.setdefault(name, entity)


@dataclass(frozen=True)
class Model:
    """A parsed model descriptor plus its fixture rows.

    Supports both the single-``entity`` and the multi-``entities`` descriptor
    shapes. The convenience single-entity properties resolve to the root entity
    (the first declared one).
    """

    path: Path
    descriptor: dict[str, Any]
    fixtures: dict[str, list[dict[str, Any]]] = field(default_factory=dict)

    @property
    def entity_defs(self) -> list[dict[str, Any]]:
        if "entities" in self.descriptor:
            return self.descriptor["entities"]
        return [self.descriptor["entity"]]

    @cached_property
    def storage_layout(self) -> StorageLayout:
        """The independently compiled immutable physical layout graph."""
        from .storage_layout import compile_storage_layout

        return compile_storage_layout(self.entity_defs)

    def __deepcopy__(self, memo: dict[int, Any]) -> Model:
        """A copy with a thawed descriptor and no layout carried over from the source.

        Copying a model is how a caller obtains a *mutable* descriptor, so the copy
        may describe a different model than the one it was copied from. The layout
        is derived state and is re-compiled on demand from the copy's own
        descriptor; carrying the memoized graph across would silently answer for
        the source descriptor instead.
        """
        copied = Model(
            path=self.path,
            descriptor=copy.deepcopy(self.descriptor, memo),
            fixtures=copy.deepcopy(self.fixtures, memo),
        )
        memo[id(self)] = copied
        return copied

    @property
    def _index(self) -> _EntityIndex:
        # A thawed model can change between any two lookups.
        if isinstance(self.descriptor, FrozenDict) and isinstance(self.fixtures, FrozenDict):
            return self._shared_index
        return self._compile_index(shared=False)

    @cached_property
    def _shared_index(self) -> _EntityIndex:
        return self._compile_index(shared=True)

    def _compile_index(self, *, shared: bool) -> _EntityIndex:
        from .inheritance import resolve_effective_definition

        defs = self.entity_defs
        entities: list[Entity] = []
        for definition in defs:
            name = _entity_identity(definition)
            effective = (
                resolve_effective_definition(defs, name)
                if isinstance(definition.get("inheritance"), dict)
                else definition
            )
            declared = _compile_definition(definition)
            facts = declared if effective is definition else _compile_definition(effective)
            relationships = _compile_relationships(defs, effective)
            rows = self.fixtures.get(name, self.fixtures.get(definition["name"], []))
            if shared:
                declared = frozen_view(declared)
                facts = declared if effective is definition else frozen_view(facts)
                relationships = frozen_view(relationships)
                rows = frozen_view(rows)
            entities.append(Entity(declared, facts, tuple(relationships), rows))
        return _EntityIndex(entities)

    @property
    def entities(self) -> list[Entity]:
        return list(self._index.ordered)

    def entity(self, name: str) -> Entity:
        index = self._index
        try:
            return index.by_name[name]
        except KeyError:
            raise KeyError(f"model {self.path.name} has no entity {name!r}") from None

    @property
    def root_entity(self) -> Entity:
        """The first declared entity — the one single-entity cases query."""
        return self._index.ordered[0]

    # --- single-entity convenience (root entity) ---------------------------

    @property
    def entity_def(self) -> dict[str, Any]:
        return self.root_entity.definition

    @property
    def class_name(self) -> str:
        return self.root_entity.name

    @property
    def table(self) -> str:
        return self.root_entity.table

    @property
    def attributes(self) -> list[dict[str, Any]]:
        return self.root_entity.attributes

    @property
    def rows(self) -> list[dict[str, Any]]:
        """Fixture rows for this model's root class (empty if none authored)."""
        return self.root_entity.rows


@dataclass(frozen=True, slots=True)
class SubjectSelection:
    """One case-authored subject and its provider-owned authorization fixture."""

    subject: str
    database_authorization: str


@dataclass(frozen=True, slots=True)
class DatabaseLoginSelection:
    """The explicit database-login mode, with identity supplied by the runtime."""


type ActorSelection = SubjectSelection | DatabaseLoginSelection


def _authors_actor_selection(container: Mapping[str, object]) -> bool:
    return "actorIdentity" in container or "databaseAuthorization" in container


def _actor_selection(container: Mapping[str, object], *, where: str) -> ActorSelection | None:
    if "actorIdentity" not in container:
        if "databaseAuthorization" in container:
            raise ValueError(f"{where}.databaseAuthorization requires {where}.actorIdentity")
        return None
    actor = container["actorIdentity"]
    authorization = container.get("databaseAuthorization")
    if not isinstance(actor, Mapping):
        raise ValueError(f"{where}.actorIdentity must be a mapping, got {actor!r}")
    unknown = sorted(set(actor) - {"kind", "value"})
    if unknown:
        raise ValueError(f"{where}.actorIdentity names unknown keys {unknown}")
    kind = actor.get("kind")
    if kind == "subject":
        return _subject_selection(actor, authorization, where=where)
    if kind == "database-login":
        return _database_login_selection(actor, container, where=where)
    raise ValueError(
        f"{where}.actorIdentity.kind must be one of ['database-login', 'subject'], got {kind!r}"
    )


def _subject_selection(
    actor: Mapping[object, object], authorization: object, *, where: str
) -> SubjectSelection:
    if set(actor) != {"kind", "value"}:
        raise ValueError(f"{where}.actorIdentity subject selection requires exactly kind and value")
    subject = actor["value"]
    if not isinstance(subject, str) or not subject or subject.startswith("db-login:"):
        raise ValueError(
            f"{where}.actorIdentity.value must be a nonempty, nonreserved subject string"
        )
    if not isinstance(authorization, str) or not authorization:
        raise ValueError(
            f"{where}.databaseAuthorization must be a nonempty fixture selector for a subject"
        )
    return SubjectSelection(subject, authorization)


def _database_login_selection(
    actor: Mapping[object, object], container: Mapping[str, object], *, where: str
) -> DatabaseLoginSelection:
    if set(actor) != {"kind"}:
        raise ValueError(f"{where}.actorIdentity database-login selection carries no value")
    if "databaseAuthorization" in container:
        raise ValueError(f"{where}.databaseAuthorization is forbidden for database-login selection")
    return DatabaseLoginSelection()


def states_revision(entry: Mapping[str, Any]) -> bool:
    """Whether a write entry naming its Entity is a target write: it states a
    revision (``ifVersion`` or ``ifTxStart``), exactly as write-instruction serde
    tells a target document from a keyed one."""
    return "ifVersion" in entry or "ifTxStart" in entry


def write_entry_rows(entry: Mapping[str, Any]) -> list[Any]:
    """The neutral write rows a keyed or target entry carries: a writeSequence
    step's ordered ``rows``, or a scenario submission's one ``row``."""
    rows = entry.get("rows")
    if isinstance(rows, list):
        return rows
    return [entry["row"]] if "row" in entry else []


def entry_bind_values(entry: Mapping[str, Any], dialect: str) -> list[Any]:
    """One golden statement entry's binds for *dialect* (default ``[]``).

    A flat array is dialect-agnostic and answers for every dialect; a map is keyed
    by dialect, covering exactly the dialects its own ``sql`` map declares. Both
    forms are authorable wherever a golden statement is, because a document
    mutation binds one object of assigned members on Postgres but a path and
    value pair per member on MariaDB (m-dialect).
    """
    binds = entry.get("binds", [])
    return list(binds[dialect]) if isinstance(binds, dict) else list(binds)


def _lowered_entries(entries: Any, dialect: str) -> list[tuple[Mapping[str, Any], str]]:
    """Each ``(entry, sql)`` a ``statements`` entry list lowers for *dialect*.

    An entry whose ``sql`` map does not declare *dialect* contributes nothing: a
    step lists golden SQL per dialect, and a dialect it was never lowered for has
    no statement to run.
    """
    if not isinstance(entries, list):
        return []
    lowered: list[tuple[Mapping[str, Any], str]] = []
    for entry in entries:
        sql = entry.get("sql") if isinstance(entry, dict) else None
        if isinstance(sql, dict) and dialect in sql:
            lowered.append((entry, sql[dialect]))
    return lowered


def entry_pairs(entries: Any, dialect: str) -> list[tuple[str, list[Any]]]:
    """The ``(sql, binds)`` pairs a ``statements`` entry list declares for *dialect*.

    Every per-step SQL location — a Scenario step, a conflict
    attempt, a concurrency round — carries its golden SQL as an ordered list of
    ``{sql, binds}`` entries, mirroring the top-level ``then.statements``. Binds
    ride inline on their own entry, so the two are read together rather than
    paired positionally.
    """
    return [
        (sql, entry_bind_values(entry, dialect))
        for entry, sql in _lowered_entries(entries, dialect)
    ]


def entry_statements(entries: Any, dialect: str) -> list[str]:
    """The per-dialect golden SQL texts of a ``statements`` entry list (empty if none).

    The statement half of :func:`entry_pairs`, for the lanes that grade a step's SQL
    without its binds — normalization, canonicality, and statement counting. Reading
    a statement resolves no binds, so a lane that never asks for them is not held to
    the coverage rule a dialect-keyed ``binds`` map owes its ``sql`` map: those lanes
    include the per-dialect predicates that decide whether a case runs at all, which
    would otherwise refuse the dialect rather than grade it.
    """
    return [sql for _entry, sql in _lowered_entries(entries, dialect)]


@dataclass(frozen=True, slots=True)
class PageWindow:
    """The window a paged read prescribes (``page``): ``size`` roots after ``offset``."""

    size: int
    offset: int

    @classmethod
    def of(cls, owner: Mapping[str, Any]) -> PageWindow | None:
        """The window a read's ``when`` or a scenario read step authors, if any."""
        page = owner.get("page")
        if not isinstance(page, Mapping):
            return None
        return cls(size=int(page["size"]), offset=int(page["offset"]))

    def spends(self, limit: int | None) -> bool:
        """Whether the page starts at or past *limit*, so it issues no statement."""
        return limit is not None and self.offset >= limit

    def requested_rows(self, limit: int | None) -> int:
        """The root rows a page below its *limit* asks for.

        The page's ``size`` plus the one lookahead root that decides whether another root
        follows — or, where the declared limit leaves no more than a page after the
        offset, exactly that remainder, reading nothing the limit excludes.
        """
        lookahead = self.size + 1
        return lookahead if limit is None else min(lookahead, limit - self.offset)


def object_query_limit(query: Mapping[str, Any]) -> int | None:
    """Read a schema-valid limit as a count, including integral JSON numbers like ``2.0``."""
    limit = query.get("limit")
    if type(limit) is int or (isinstance(limit, float) and limit.is_integer()):
        return int(limit)
    return None


def names_earlier_step(source: int, step_index: int) -> bool:
    """Whether a Scenario step's ``on`` index names a real EARLIER step.

    A step's ``on`` reaches a result some earlier step already produced — the
    source an action targets or the find a settling write was handed a value by —
    so the index it names is bounded below by the first step and above by the naming
    step's own position. Every lane
    that REFUSES an out-of-range reference tests it here and reports the violation
    in its own vocabulary; a lane that only follows the reference to resolve what it
    names leaves the refusal to them rather than restating the bound.
    """
    return 0 <= source < step_index


_SUBMISSION_POINTER: Final = re.compile(r"/scenario/(0|[1-9][0-9]*)/write/(0|[1-9][0-9]*)")


def named_submission(
    steps: Sequence[Mapping[str, Any]], index: int, position: int, pointer: str
) -> Mapping[str, Any] | None:
    """The submission *pointer* names, where it is authored before submission
    *position* of step *index* and in the same `uow` group."""
    match = _SUBMISSION_POINTER.fullmatch(pointer)
    if match is None:
        return None
    named, entry = int(match[1]), int(match[2])
    if (named, entry) >= (index, position) or steps[named].get("uow") != steps[index].get("uow"):
        return None
    submissions = steps[named].get("write")
    if not isinstance(submissions, list) or entry >= len(submissions):
        return None
    return submissions[entry]


# The Database Root's built-in transaction option defaults (`m-case-format` *Root
# configuration*, ADR 0065), in the corpus's own spellings: what an option resolves
# to when neither the invocation (`when.uow`) nor the root (`given.databaseOptions`)
# names it. A held session opens at the built-in level rather than at the server's
# own configured default, because the transaction it stands in for requests one.
DEFAULT_CONCURRENCY = "optimistic"
DEFAULT_ISOLATION = "read-committed"
BUILT_IN_DATABASE_OPTIONS: dict[str, Any] = {
    "retry": {
        "retryDeadlocks": True,
        "retryOptimisticConflicts": True,
        "retryTemporalConflicts": True,
        "retryExclusionConflicts": True,
        "maxRetries": 10,
        "backoff": {"baseDelay": 0.008, "maxDelay": 1.0},
    },
    "concurrency": DEFAULT_CONCURRENCY,
    "isolation": DEFAULT_ISOLATION,
}


def complete_retry_policy(authored: dict[str, Any]) -> dict[str, Any]:
    """``authored`` with each omitted field at its built-in value.

    Defaults are local to one policy document: nothing here reaches for a
    policy the document would replace (`m-auto-retry`).
    """
    built_in = BUILT_IN_DATABASE_OPTIONS["retry"]
    return {
        **built_in,
        **authored,
        "backoff": {**built_in["backoff"], **authored.get("backoff", {})},
    }


def _resolved_option(case: dict[str, Any], name: str) -> Any:
    requested = case.get("when", {}).get("uow", {})
    configured = case.get("given", {}).get("databaseOptions", {})
    if name in requested:
        return requested[name]
    if name in configured:
        return configured[name]
    return BUILT_IN_DATABASE_OPTIONS[name]


def resolved_retry_policy(case: dict[str, Any]) -> dict[str, Any]:
    """Resolve the outer invocation's whole policy before filling omitted fields."""
    return complete_retry_policy(_resolved_option(case, "retry"))


def declared_database_calls(case: dict[str, Any]) -> int | dict[str, int]:
    """The Database Calls *case* states it costs, or its shape's default where it
    states none: one count for every dialect, or a boundary's count for each.

    A ``rejected`` case is refused before any statement is composed and an
    ``evolution`` case describes two accepted models, so each costs none.
    """
    default = 0 if case.get("shape") in ("rejected", "evolution") else 1
    return case.get("then", {}).get("databaseCalls", default)


@dataclass(frozen=True)
class Case:
    """A parsed compatibility case bound to its model + fixtures.

    ``model`` is the one model the case is read against — for an evolution case,
    the LATER endpoint, so every check written against it holds without knowing
    the shape. ``earlier_model`` is that case's earlier endpoint, absent both for
    every other shape and for the fresh-provisioning evolution from no model.
    ``provisioning_model`` is a read case's ``given.provisioningModel``, absent
    wherever the case provisions through ``model`` itself.
    """

    path: Path
    raw: dict[str, Any]
    model: Model
    earlier_model: Model | None = None
    provisioning_model: Model | None = None
    default_bindings: Mapping[str, Any] = field(default_factory=lambda: _corpus_default_bindings())
    _placements: dict[tuple[int, str, str], tuple[Model, Placement]] = field(
        default_factory=dict, init=False, repr=False, compare=False
    )

    def __deepcopy__(self, memo: dict[int, Any]) -> Case:
        """Rebuild placements and normalized target steps from the copy's mutable inputs."""
        copied = Case(
            path=self.path,
            raw=copy.deepcopy(self.raw, memo),
            model=copy.deepcopy(self.model, memo),
            earlier_model=copy.deepcopy(self.earlier_model, memo),
            provisioning_model=copy.deepcopy(self.provisioning_model, memo),
            default_bindings=copy.deepcopy(self.default_bindings, memo),
        )
        memo[id(self)] = copied
        return copied

    def binding_document(self, dialect: str, endpoint: str | None = None) -> Mapping[str, Any]:
        """The binding document *dialect* resolves this case under.

        *endpoint* names an evolution endpoint (``earlierBinding`` or
        ``laterBinding``), which inherits the case ``binding``, which inherits
        the corpus default — each per dialect independently.
        """
        evolve = self.when.get("evolve", {}) if endpoint is not None else {}
        for candidate in (evolve.get(endpoint), self.raw.get("binding"), self.default_bindings):
            if isinstance(candidate, Mapping) and dialect in candidate:
                return candidate[dialect]
        raise KeyError(f"{self.path.name}: no {dialect} binding and no corpus default")

    def placement(
        self, dialect: str, model: Model | None = None, endpoint: str | None = None
    ) -> Placement:
        """*model* (else :attr:`model`) resolved under :meth:`binding_document`.

        Every accepted case resolves; a binding refusal here is a corpus defect.
        """
        placed = self.model if model is None else model
        key = (id(placed), dialect, endpoint or "")
        cached = self._placements.get(key)
        if cached is None or cached[0] is not placed:
            document = normalize_binding(self.binding_document(dialect, endpoint), dialect)
            cached = (placed, resolve_binding(placed, document, dialect))
            self._placements[key] = cached
        return cached[1]

    def setup_placement(self, dialect: str) -> Placement:
        """:attr:`setup_model` resolved under the case binding."""
        return self.placement(dialect, self.setup_model)

    def entity_table(self, entity: str, dialect: str | None) -> PhysicalTable:
        """The physical table the case binding places *entity*'s rows in.

        Read through *dialect*'s placement; ``None`` reads :attr:`state_placement`.
        """
        view = self.model.storage_layout.entity(entity)
        if view is None:
            raise KeyError(f"{self.path.name}: {entity} stores no rows")
        placement = self.state_placement if dialect is None else self.placement(dialect)
        return placement.table(view.layout.mapping_owner)

    def placed_layout(self, table: PhysicalTable, dialect: str | None) -> TableLayout | None:
        """The layout of the mapping owner the case binding places at *table*.

        Read through *dialect*'s placement; ``None`` reads the first placement
        that places a table there among the dialects the case's golden SQL names,
        or among every dialect for a case naming none, for an observation checked
        before any dialect executes. A dialect the case is not graded under is
        never resolved, so its corpus default need not place the model.
        """
        from .storage_layout import observed_table

        if dialect is not None:
            dialects: tuple[str, ...] = (dialect,)
        else:
            named = tuple(each for each in _STATE_DIALECTS if each in self.golden_sql)
            dialects = named or _STATE_DIALECTS
        for candidate in dialects:
            layout = observed_table(self.model.storage_layout, self.placement(candidate), table)
            if layout is not None:
                return layout
        return None

    @property
    def state_placement(self) -> Placement:
        """The one placement a state-graded Scenario's observations name.

        Such a Scenario is graded under every dialect against one
        ``then.tableState``, so the case binding must place every table
        identically under each; a binding that does not is a corpus defect.
        """
        placements = [self.placement(dialect) for dialect in _STATE_DIALECTS]
        first = placements[0]
        if any(
            placed.tables != first.tables or placed.sequences != first.sequences
            for placed in placements[1:]
        ):
            raise ValueError(
                f"{self.path.name}: the case binding places tables differently per dialect, "
                "which a state-graded Scenario graded under each cannot name"
            )
        return first

    @property
    def setup_model(self) -> Model:
        """The model whose DDL, fixtures, and corruption addressing provision the case.

        Everything else — the query, its execution, and every expectation — stays
        :attr:`model`'s (`m-case-format` *Provisioning through another model*).
        """
        return self.provisioning_model or self.model

    # --- groups (given / when / then) --------------------------------------

    @property
    def given(self) -> dict[str, Any]:
        """The setup group: ambient world-state established before the action.

        Holds ``fixtures`` (whether to load the model's fixtures), ``apply`` (naive
        statement entries a conflict case runs verbatim before the golden write),
        ``corrupt`` (stored state written over those fixtures), ``fault`` (a
        boundary case's injected fault), and ``databaseOptions`` (the root's
        configured transaction option defaults). Absent for a case that starts
        from the model's default fixtures, injects nothing, and configures no root.
        """
        return self.raw.get("given", {})

    @property
    def when(self) -> dict[str, Any]:
        """The action group: the action under test and how the client performs it.

        Holds exactly one action member per shape (``objectQuery`` | ``writeSequence``
        | ``scenario`` | ``concurrency`` | ``boundary`` | ``edit`` |
        ``attempts`` | ``write``) plus the context members ``uow`` / ``stream`` /
        ``page`` / ``equivalentEncodings``.
        """
        return self.raw.get("when", {})

    @property
    def then(self) -> dict[str, Any]:
        """The assertions group: everything the case asserts after the action runs.

        Holds ``statements`` (the golden SQL entries), ``referenceSql``, the observed
        data (``rows`` / ``graph`` / ``tableState``), a paged read's ``page``, the
        counts/codes (``errorClass`` / ``nativeCode`` / ``databaseCalls``), the
        boundary ``outcome``, and the comparison ``tolerance``.
        """
        return self.raw.get("then", {})

    @property
    def shape(self) -> str | None:
        """The explicit case-shape discriminator (top-level ``shape``).

        Cases are self-describing: the ``is_*`` booleans read this field directly
        rather than sniffing which action keys happen to be present.
        """
        return self.raw.get("shape")

    @property
    def tags(self) -> list[str]:
        return self.raw.get("tags", [])

    @property
    def lane(self) -> str:
        """Which executor satisfies this case (``harness`` default | ``api-conformance``).

        The harness validates but does not execute an ``api-conformance`` case;
        each language's API Conformance Suite supplies its runtime observations.
        """
        return self.raw.get("lane", "harness")

    @property
    def uow(self) -> dict[str, Any]:
        """The transaction options the case's outer invocation explicitly
        requests (m-case-format ``when.uow``), or empty.

        Use the resolved accessors below to account for root configuration
        and built-in defaults.
        """
        return self.when.get("uow", {})

    @property
    def database_options(self) -> dict[str, Any]:
        """The transaction option defaults the case's Database Root is configured
        with (m-case-format ``given.databaseOptions``), or empty.

        Configuration rather than a request: an option the invocation omits
        resolves to the value here, and one omitted here resolves to the root's
        built-in default. Read through :meth:`resolved_option` rather than
        directly, so no consumer flattens the two placements for itself.
        """
        return self.given.get("databaseOptions", {})

    def resolved_option(self, name: str) -> Any:
        """The value the case's outer invocation resolves ``name`` to: the
        explicit ``when.uow`` value, else the root's ``given.databaseOptions``
        value, else the built-in default (`m-case-format` *Root configuration*).

        The harness's one resolution rule, stated once so every seam that needs
        an effective option — the strategy a gate is graded under, the level a
        held session opens at — reads the same answer for the same case.
        """
        return _resolved_option(self.raw, name)

    @property
    def retry_policy(self) -> dict[str, Any]:
        """The complete Retry Policy the case's outer invocation resolves: one
        placement's policy whole (:meth:`resolved_option`), its omitted fields
        at their built-in values rather than another placement's."""
        return resolved_retry_policy(self.raw)

    @property
    def concurrency_mode(self) -> str:
        """The unit-of-work Concurrency Preference the case runs under
        (``locking`` | ``optimistic``): the declared one, else the root's
        configured default, else the Database Root's built-in `m-case-format`
        states for the block (:meth:`resolved_option`).

        A preference is not a strategy: the target Entity's Concurrency Facet
        decides whether it yields Optimistic or the mandatory Locking fallback
        (`m-unit-work` strategy selection). Gate assertions read the resolved
        preference where a versioned or temporal target makes it coincide with the
        strategy. Effective-strategy consumers combine this value with the target
        facet, so the default preference yields Locking for an unversioned,
        non-temporal target.

        Named ``concurrency_mode`` to avoid clashing with :attr:`concurrency`
        (the two-connection choreography of an error case).
        """
        return self.resolved_option("concurrency")

    @property
    def isolation(self) -> str:
        """The portable Isolation Level (`m-db-port`) every transactional session
        the case opens is opened at, in the core serialized spelling the
        provider maps: the declared level, else the root's configured default,
        else the Database Root's built-in ``read-committed``
        (:meth:`resolved_option`).

        Unlike :attr:`concurrency_mode` this is PRESCRIPTIVE. Resolved here
        rather than left to the server, because a transaction a Database opens
        requests a concrete level on every attempt, and the harness's held
        sessions stand in for those transactions; a standalone operation opens
        no held session and is untouched by it.
        """
        return self.resolved_option("isolation")

    @property
    def object_query(self) -> dict[str, Any]:
        """The canonical Object Query a read or rejected case carries."""
        return self.when["objectQuery"]

    @property
    def is_streamed(self) -> bool:
        """True for a read case delivered as a Snapshot Stream (``when.stream``).

        The member is PRESCRIPTIVE (`m-case-format` *Streamed reads*): its
        presence states the read is delivered one root at a time over keyset-paged
        root statements, so the whole `then.statements` list is the pages'
        ``1 + L`` groups concatenated rather than one read's levels.
        """
        return "stream" in self.when

    @property
    def batch_size(self) -> int:
        """The page size a streamed read requests, in ROOT positions.

        Required wherever ``when.stream`` is present, so this raises rather than
        defaulting: a missing page size makes the whole page partition
        underivable, and no default could stand in for one the case never named.
        """
        return int(self.when["stream"]["batchSize"])

    @property
    def page(self) -> PageWindow | None:
        """The window a paged read case delivers (``when.page``), or ``None`` for none.

        The member is PRESCRIPTIVE (`m-case-format` *Paged reads*): its presence states
        the read delivers one atomic page of the Continuation Order, so
        ``then.statements`` is that page's own ``1 + L`` group.
        """
        return PageWindow.of(self.when)

    @property
    def pages_past_its_limit(self) -> bool:
        """Whether a paged read case starts at or past its declared ``limit``.

        Such a page issues no statement (`m-case-format` *Structurally empty reads*).
        """
        page = self.page
        return page is not None and page.spends(object_query_limit(self.object_query))

    @property
    def is_write_sequence(self) -> bool:
        """True for a milestone-chaining write case (m-temporal-write).

        A write-sequence case carries ``when.writeSequence`` (ordered mutations) and
        a ``then.tableState`` instead of an Object Query + ``then.rows``.
        """
        return self.shape == "writeSequence"

    @cached_property
    def write_sequence(self) -> list[dict[str, Any]]:
        """The ``writeSequence`` steps, each target step stated as the
        keyed update its golden grades — built once, so a step keeps its
        identity for every check that locates it among the others.

        A target step's gate binds its caller's revision exactly where a keyed
        write's binds the version its source observed, so it is graded as that
        keyed update, deletion, or termination with ``observedVersion`` set to
        ``ifVersion``; a temporal one keeps its ``ifTxStart`` for the close that
        gates on it. A replacement
        states every writable member: those its ``row`` omits are written empty
        — ``null``, or ``[]`` for a ``many`` value object — while a read-only
        member, immutable after insert, is no part of it. The keyed form keeps
        ``target: true`` beside its members, because a target step resolves no
        source.
        """
        return [self._keyed_step(step) for step in self.when.get("writeSequence", [])]

    def _keyed_step(self, step: dict[str, Any]) -> dict[str, Any]:
        row = step.get("row")
        if not isinstance(row, dict):
            return step
        mutation = step["mutation"]
        stated = dict(cast("dict[str, Any]", row))
        if mutation in ("replace", "replaceUntil"):
            entity = self.model.entity(step["entity"])
            for attribute in entity.attributes:
                if (
                    attribute.get("primaryKey")
                    or attribute.get("optimisticLocking")
                    or attribute.get("readOnly")
                ):
                    continue
                stated.setdefault(attribute["name"], None)
            for value_object in entity.value_objects:
                many = value_object.get("multiplicity") == "many"
                stated.setdefault(value_object["name"], [] if many else None)
        if "ifVersion" in step:
            stated["observedVersion"] = step["ifVersion"]
        keyed = {name: value for name, value in step.items() if name not in ("row", "ifVersion")}
        keyed["mutation"] = _TARGET_STEP_MUTATIONS[mutation]
        keyed["rows"] = [stated]
        keyed["target"] = True
        return keyed

    @property
    def expected_table_state(self) -> dict[PhysicalTable, list[dict[str, Any]]]:
        """``then.tableState``'s rows by the physical table each nested
        ``qualifier -> name`` key names."""
        return {
            PhysicalTable((qualifier,), name): rows
            for qualifier, tables in self.then.get("tableState", {}).items()
            for name, rows in tables.items()
        }

    @property
    def state_graded(self) -> bool:
        """Whether a scenario is graded on the state it states rather than on
        golden SQL per step (top-level ``grading: state``)."""
        return self.raw.get("grading") == "state"

    @property
    def load_fixtures(self) -> bool:
        """Whether the case loads the model's fixtures first (``given.fixtures``).

        Defaults to ``False`` (the m-temporal-write milestone-chaining and m-unit-work
        batched-insert cases build their own state from an empty schema). Cases that
        mutate fixture rows set it ``True`` so those rows exist before the DML runs.
        """
        return bool(self.given.get("fixtures", False))

    @property
    def is_conflict(self) -> bool:
        """True for an m-concurrency optimistic-lock conflict case.

        A conflict case carries an ordered ``when.attempts`` retry sequence (each
        attempt carrying its own golden write + affected-row count) that proves the
        retry contract, and an OPTIONAL out-of-band ``given.apply`` (a
        concurrent mutation, e.g. a version bump) instead of an Object Query +
        ``then.rows``.
        """
        return self.shape == "conflict"

    @property
    def attempts(self) -> list[dict[str, Any]]:
        """The ordered optimistic-lock write attempts of a conflict case.

        Each attempt carries its own golden ``statements`` entry, its ``write``, and
        its ``affectedRows`` count.
        """
        return self.when.get("attempts", [])

    @property
    def apply(self) -> list[dict[str, Any]]:
        """The out-of-band naive statement entries a case applies after its own
        provisioning and before its lane's first golden statement or step
        (``given.apply``).

        Each entry is a ``{sql, binds}`` statement whose ``sql`` is a plain string
        (dialect-agnostic naive SQL, run verbatim on every dialect); ``binds`` is
        authored once and defaults to ``[]``. What the entries stand for is the
        lane's: a concurrent transaction's mutation on a conflict case, and
        otherwise state no authored member of the model could produce.
        """
        return self.given.get("apply", [])

    @property
    def corrupt(self) -> list[dict[str, Any]]:
        """The stored-state corruptions applied over the loaded fixtures
        (``given.corrupt``).

        Each entry addresses one occurrence — ``entity`` + primary ``key`` +
        logical ``member`` path — and states the raw ``value`` written there. The
        addressing is `then.storedDataIssues`' own, so a case's setup and its
        assertion name one location in one vocabulary.
        """
        return self.given.get("corrupt", [])

    @property
    def is_scenario(self) -> bool:
        """True for an ordered unit-of-work scenario case.

        A scenario case carries ``when.scenario`` (an ordered list of
        steps with per-step Database Call counts) instead of a single query;
        golden SQL lives per step (as each step's ``statements``).
        """
        return self.shape == "scenario"

    @property
    def scenario(self) -> list[dict[str, Any]]:
        return self.when.get("scenario", [])

    @property
    def is_boundary(self) -> bool:
        """True for an m-auto-retry/m-concurrency bounded-retry boundary case.

        A boundary case carries ``when.boundary`` (the portable unit-of-work actions)
        and a ``then.outcome`` (the portable outcome) instead of an Object Query /
        writeSequence / etc.; it is always ``lane: api-conformance`` (the m-case-format
        harness cannot provoke its injected-fault / retry-loop observable), so it is
        schema-validated but not executed.
        """
        return self.shape == "boundary"

    @property
    def boundary(self) -> list[dict[str, Any]]:
        return self.when.get("boundary", [])

    @property
    def actor_selection(self) -> ActorSelection | None:
        """The outer boundary's authored authority, or ``None`` for the runner's
        explicit login-scope default."""
        if not self.is_boundary and _authors_actor_selection(self.when):
            raise ValueError(
                f"{self.path.name}: when authority selection is legal only for boundary cases"
            )
        return _actor_selection(self.when, where=f"{self.path.name}: when")

    def boundary_action_actor_selection(self, index: int) -> ActorSelection | None:
        """The authority selected independently by one joining action, or ``None``
        when that action reuses its enclosing scope."""
        action = self.boundary[index]
        if action.get("action") != "join" and _authors_actor_selection(action):
            raise ValueError(
                f"{self.path.name}: when.boundary[{index}] authority selection is legal only "
                "on a join action"
            )
        return _actor_selection(
            action,
            where=f"{self.path.name}: when.boundary[{index}]",
        )

    @property
    def is_edit(self) -> bool:
        """True for an m-edit native edited-value derivation case.

        An edit case carries one ``when.edit`` instruction and native result,
        carry, and source observations. It is always ``lane: api-conformance``:
        the wire harness can validate its source and assignments but cannot
        execute a language's typed edit verb or native state witnesses.
        """
        return self.shape == "edit"

    @property
    def edit_source(self) -> dict[str, Any]:
        """The constructed or read-produced source declaration of an edit case."""
        return self.when.get("edit", {}).get("source", {})

    @property
    def edit_set(self) -> dict[str, Any]:
        """The authored assignments of an edit case, empty for change-free."""
        return self.when.get("edit", {}).get("set", {})

    @property
    def fault(self) -> str | None:
        """The portable fault a boundary case injects at the DB-port seam, or None."""
        return self.given.get("fault")

    @property
    def outcome(self) -> str | None:
        """The portable outcome a boundary case asserts (``committed`` / error kind)."""
        return self.then.get("outcome")

    @property
    def is_error(self) -> bool:
        """True for an m-db-error error-code classification case.

        An error case carries ``then.errorClass`` (the neutral category a triggered
        DB error MUST classify to) plus a ``then.nativeCode`` witness keyed by
        dialect. It triggers a real error EITHER single-connection (ordered
        ``then.statements`` whose last statement raises -- ``uniqueViolation``) OR
        two-connection (a ``when.concurrency`` choreography -- ``deadlock`` /
        ``lockWaitTimeout``).
        """
        return self.shape == "error"

    @property
    def error_class(self) -> str | None:
        return self.then.get("errorClass")

    @property
    def expected_native_code(self) -> dict[str, Any]:
        """Per-dialect native code the trigger MUST raise (SQLSTATE / errno)."""
        return self.then.get("nativeCode", {})

    @property
    def concurrency(self) -> dict[str, Any] | None:
        """The two-connection choreography for deadlock / timeout cases (else None).

        ``{"rounds": [ {"A": step, "B": step}, ... ]}`` where each ``step`` carries
        ``statements`` ({sql, binds} entries), an optional ``kind``, and an optional
        ``expectRows``. Rounds are barrier-separated; a node absent from a round does
        nothing that round. Shared by the error/concurrency shape (``deadlock`` /
        ``lockWaitTimeout``) and the concurrency-success shape
        (:attr:`is_concurrency_success`).
        """
        return self.when.get("concurrency")

    @property
    def is_concurrency_success(self) -> bool:
        """True for an m-concurrency behavioral read-lock concurrency-SUCCESS case.

        A concurrency-success case carries a ``when.concurrency`` choreography with NO
        ``then.errorClass`` (the discriminator that keeps it distinct from an
        error/concurrency case). It runs the barrier-separated rounds on two held
        non-autocommit sessions and asserts that NO error is raised — each read
        step's optional ``expectRows`` observed on its HELD session. Proves the
        shared read lock is COMPATIBLE with a second reader (``m-concurrency-051``),
        the non-error counterpart to the error branch's lock CONTENTION
        (``m-concurrency-050``).
        """
        return self.shape == "concurrencySuccess"

    @property
    def is_rejected(self) -> bool:
        """Whether the runner must establish a pre-SQL refusal without a provider."""
        return self.shape == "rejected"

    @property
    def is_evolution(self) -> bool:
        """True for a model-evolution case (m-model-evolution).

        An ``evolution`` case names its two accepted endpoints under
        ``when.evolve`` instead of one top-level ``model``, and asserts the
        COMPLETE Evolution between them in ``then.evolution``. The Evolution is graded
        dialect-free. The Schema Delta or Coordinated Migration beside it may
        additionally require a database.
        """
        return self.shape == "evolution"

    @property
    def evolve_earlier(self) -> str | None:
        """The earlier endpoint's model path, or ``None`` for fresh provisioning.

        ``None`` is the ABSENT sentinel the case authors explicitly as ``null``,
        never an inference from an empty model.
        """
        earlier = self.when.get("evolve", {}).get("earlier")
        return earlier if isinstance(earlier, str) else None

    @property
    def evolve_later(self) -> str | None:
        """The later endpoint's model path — the model :attr:`model` carries."""
        later = self.when.get("evolve", {}).get("later")
        return later if isinstance(later, str) else None

    @property
    def expected_evolution(self) -> dict[str, Any] | None:
        """The complete Evolution ``then.evolution`` asserts, or ``None``."""
        return self.then.get("evolution")

    def schema_cell(self, dialect: str) -> dict[str, Any] | None:
        """This case's ``then.schema`` expectation for *dialect*, if it carries one."""
        return (self.then.get("schema") or {}).get(dialect)

    def migration_cell(self, dialect: str) -> dict[str, Any] | None:
        """This case's ``then.migration`` expectation for *dialect*, if it carries one."""
        return (self.then.get("migration") or {}).get(dialect)

    @property
    def rejected_rule(self) -> str | None:
        """The expected rule for a single pre-SQL refusal."""
        return self.then.get("rejectedRule")

    @property
    def equivalent_encodings(self) -> list[dict[str, Any]]:
        """Alternate surface encodings that MUST canonicalize to ``objectQuery``.

        Optional. Each entry is a full Object Query document authored in a
        different surface shape (differently-ordered object keys, an unsorted
        include set, an omitted Transaction-Time selection); the runner asserts
        every one collapses to the canonical ``objectQuery`` via the serde seam,
        proving precedence/serialization fidelity without a database.
        """
        return self.when.get("equivalentEncodings", [])

    def golden_entries(self) -> list[dict[str, Any]]:
        """The ordered golden statement entries (``then.statements``).

        Each entry is a ``{sql, binds}`` object whose ``sql`` is a dialect-keyed map
        (``postgres`` / ``mariadb``) and whose ``binds`` are authored once
        (dialect-agnostic), defaulting to ``[]``.
        """
        return self.then.get("statements", [])

    @property
    def golden_sql(self) -> Mapping[str, list[str]]:
        """The golden statements this case authors for each dialect it names, in
        authored order: a choreography's by round and then node.

        ``given.apply`` is setup, so its statements are not among them.
        """
        # A thawed document can change between any two reads.
        if isinstance(self.raw, FrozenDict):
            return self._shared_golden_sql
        return self._project_golden_sql()

    @cached_property
    def _shared_golden_sql(self) -> Mapping[str, list[str]]:
        return frozen_view(self._project_golden_sql())

    def _project_golden_sql(self) -> dict[str, list[str]]:
        golden: dict[str, list[str]] = {}
        for group in statement_groups(self.raw):
            if group.member == "apply":
                continue
            for entry in group.entries:
                sql = entry.get("sql") if isinstance(entry, dict) else None
                if isinstance(sql, dict):
                    for dialect, statement in sql.items():
                        golden.setdefault(dialect, []).append(statement)
        return golden

    def golden_statements(self, dialect: str) -> list[str]:
        """:attr:`golden_sql` for *dialect*, empty where the case names it nowhere."""
        return self.golden_sql.get(dialect, [])

    @property
    def reservations(self) -> frozenset[int]:
        """The indices of the golden statements tagged ``purpose: reservation``:
        native key sequence reservations, which no step's statement count covers."""
        return frozenset(
            index
            for index, entry in enumerate(self.golden_entries())
            if entry.get("purpose") == "reservation"
        )

    def statement_binds(self, index: int, dialect: str | None = None) -> list[Any]:
        """The authored binds for golden statement *index* (default ``[]``).

        ``binds`` follows the same scalar-or-dialect-keyed polymorphism as ``sql``:
        a flat list when the bind holes are shared across dialects, OR a
        dialect-keyed map (``postgres`` / ``mariadb``) when the hole structure
        diverges (a Postgres per-segment JSON key list vs a MariaDB single
        ``'$.a.b'`` path bind). When a map, this resolves the list for *dialect*;
        *dialect* is REQUIRED in that case (a flat list ignores it).
        """
        entries = self.golden_entries()
        if index >= len(entries):
            return []
        raw = entries[index].get("binds", [])
        if isinstance(raw, dict):
            if dialect is None:
                raise KeyError(
                    f"{self.path.name}: statement {index} has dialect-keyed binds; "
                    f"a dialect is required to resolve them"
                )
            if dialect not in raw:
                raise KeyError(
                    f"{self.path.name}: statement {index} binds map has no key "
                    f"{dialect!r} (keys: {sorted(raw)})"
                )
            return list(raw[dialect])
        return list(raw)

    @property
    def golden_dialects(self) -> set[str]:
        """The dialects every golden statement entry declares (empty if none).

        Computed as the intersection across entries, so ``golden_statements(d)``
        leaves none out for any ``d`` this returns.
        """
        entries = self.golden_entries()
        dialect_sets = [set(e["sql"]) for e in entries if isinstance(e.get("sql"), dict)]
        if not dialect_sets:
            return set()
        return set.intersection(*dialect_sets)

    def reference_sql_for(self, dialect: str) -> str | None:
        """The independent naive oracle for *dialect*, or ``None`` if unauthored.

        ``referenceSql`` is a plain string when one naive spelling runs verbatim on
        every dialect (the authored default), OR a dialect-keyed map when the naive
        spelling itself is dialect-specific (the structured-document extraction:
        Postgres spells it ``->>`` over a bare key, MariaDB
        ``nullif(json_unquote(json_extract(col, '$.path')), 'null')`` — a different
        function family from the ``json_value`` golden, with ``nullif(…, 'null')``
        collapsing the JSON ``null`` leaf).
        When a map, its keys MUST equal the golden ``sql`` map's keys, so resolving a dialect
        the golden ``sql`` declares always succeeds. A request for a *dialect* the map
        does NOT carry is a loud :class:`KeyError` — never a silently skipped oracle,
        which would let a per-dialect golden go unchecked. An entirely UNAUTHORED
        ``referenceSql`` (absent) still yields ``None``: a trivial case legitimately
        runs no oracle.
        """
        raw = self.then.get("referenceSql")
        if raw is None:
            return None
        if isinstance(raw, dict):
            if dialect not in raw:
                raise KeyError(
                    f"{self.path.name}: referenceSql map has no key {dialect!r} "
                    f"(keys: {sorted(raw)})"
                )
            return raw[dialect]
        return raw

    @property
    def expected_rows(self) -> list[dict[str, Any]]:
        return self.then.get("rows", [])

    @property
    def classified_ordinals(self) -> frozenset[int]:
        """The result positions ``then.storedDataIssues`` classifies."""
        return frozenset(entry["ordinal"] for entry in self.then.get("storedDataIssues", []))

    @property
    def expected_graph(self) -> dict[str, list[dict[str, Any]]] | None:
        return self.then.get("graph")

    @property
    def expected_graphs(self) -> list[dict[str, Any]] | None:
        """The ordered per-milestone graphs of a `history` / `asOfRange`
        snapshot read (``then.graphs``), or ``None`` (m-snapshot-read, Q5a).

        Each entry is ``{"pin": {dimension: start-instant}, "graph": {Class: [node, …]}}``:
        the milestone's own edge coordinate paired with the graph materialized at it.
        Coexists with :attr:`expected_graph` exactly as ``then.rows`` does.
        """
        return self.then.get("graphs")

    @property
    def database_calls(self) -> int:
        """The one count :func:`declared_database_calls` answers.

        Raises :class:`ValueError` for a count a boundary case keys by dialect,
        which is no one number.
        """
        declared = declared_database_calls(self.raw)
        if isinstance(declared, dict):
            raise ValueError(f"{self.path.name}: then.databaseCalls is keyed by dialect")
        return declared

    @property
    def tolerance(self) -> Decimal | None:
        """Absolute numeric comparison tolerance, or ``None`` for exact.

        Declared only by cases whose results are inherently inexact (stddev /
        variance / repeating-decimal avg) and so cannot be authored exactly.
        Authored as a plain number; parsed through ``str`` so a YAML ``1.0e-9``
        becomes ``Decimal('1.0E-9')`` without float noise.
        """
        raw = self.then.get("tolerance")
        return None if raw is None else Decimal(str(raw))


def _load_yaml(path: Path) -> Any:
    return read_corpus_yaml(path)


# Cache frozen templates by resolved path. The corpus must remain unchanged
# during a run. Tests that mutate a case take a deep copy.
_METADATA_CACHE: dict[Path, Model] = {}
_MODEL_CACHE: dict[tuple[Path, str], Model] = {}
_CASE_CACHE: dict[tuple[Path, Path], Case] = {}
_TEMPLATE_CACHE: dict[Path, tuple[Case, ...]] = {}


_BINDINGS_CACHE: dict[Path, Mapping[str, Any]] = {}


def _default_bindings(path: Path) -> Mapping[str, Any]:
    if path not in _BINDINGS_CACHE:
        _BINDINGS_CACHE[path] = frozen_view(_load_yaml(path))
    return _BINDINGS_CACHE[path]


def _corpus_default_bindings() -> Mapping[str, Any]:
    """The corpus default binding of the repository's own compatibility root."""
    return _default_bindings(find_core_root(Path(__file__)) / "compatibility" / _DEFAULT_BINDINGS)


def load_model_metadata(compatibility_root: Path, model_rel: str) -> Model:
    """Load canonical model metadata without reading fixture rows, cached by path."""
    model_path = (compatibility_root / model_rel).resolve()
    if model_path not in _METADATA_CACHE:
        descriptor = frozen_view(derive_temporal_structure(_load_yaml(model_path)))
        _METADATA_CACHE[model_path] = Model(
            path=model_path, descriptor=descriptor, fixtures=FrozenDict()
        )
    return _METADATA_CACHE[model_path]


def load_model(compatibility_root: Path, model_rel: str) -> Model:
    """Load a model descriptor (relative to ``core/compatibility``) + its fixtures.

    Memoized per resolved root + ``model_rel``. The returned descriptor and
    fixtures are deeply frozen and shared between callers — see
    :func:`discover_cases` for the contract.
    """
    root = compatibility_root.resolve()
    key = (root, model_rel)
    cached = _MODEL_CACHE.get(key)
    if cached is not None:
        return cached

    model_path = (root / model_rel).resolve()
    descriptor = load_model_metadata(root, model_rel).descriptor

    fixtures_path = root / "fixtures" / f"{model_path.stem}.yaml"
    fixtures: dict[str, list[dict[str, Any]]] = FrozenDict()
    if fixtures_path.is_file():
        loaded = _load_yaml(fixtures_path)
        if loaded:
            fixtures = frozen_view(loaded)
    model = Model(path=model_path, descriptor=descriptor, fixtures=fixtures)
    _MODEL_CACHE[key] = model
    return model


def load_case(compatibility_root: Path, case_path: Path) -> Case:
    """Load a single compatibility case, resolving and loading its model.

    Memoized per resolved root + resolved case path. The returned case is deeply
    frozen and shared between callers — see :func:`discover_cases`.
    """
    root = compatibility_root.resolve()
    resolved_case_path = case_path.resolve()
    key = (root, resolved_case_path)
    cached = _CASE_CACHE.get(key)
    if cached is not None:
        return cached

    raw = frozen_view(_load_yaml(resolved_case_path))
    evolve = raw.get("when", {}).get("evolve", {})
    # An evolution case names its endpoints under `when.evolve` rather than a
    # top-level `model`. Its LATER endpoint is the case's model, so every check
    # written against `case.model` keeps holding without knowing the shape.
    model = load_model(root, evolve.get("later") or raw["model"])
    earlier = evolve.get("earlier")
    provisioning = raw.get("given", {}).get("provisioningModel")
    defaults_path = root / _DEFAULT_BINDINGS
    case = Case(
        path=resolved_case_path,
        raw=raw,
        model=model,
        default_bindings=(
            _default_bindings(defaults_path)
            if defaults_path.is_file()
            else _corpus_default_bindings()
        ),
        earlier_model=load_model(root, earlier) if isinstance(earlier, str) else None,
        provisioning_model=(
            load_model(root, provisioning) if isinstance(provisioning, str) else None
        ),
    )
    _CASE_CACHE[key] = case
    return case


def discover_cases(compatibility_root: Path) -> list[Case]:
    """Discover and load every case under ``cases/`` (sorted by path).

    The returned :class:`Case` / :class:`Model` graph — ``raw``, ``descriptor``,
    ``fixtures``, and every nested document node — is **deeply immutable**.
    Writing through any of it (item assignment, ``append``, ``+=``, …) raises
    :class:`TypeError`. A caller that needs to modify a case — every such caller
    today is a negative test building malformed input — must ``copy.deepcopy``
    it, or the sub-structure it damages, first::

        case = copy.deepcopy(next(c for c in discover_cases(root) if ...))
        case.when["writeSequence"][0]["statements"] += 1

    ``copy.deepcopy`` of any frozen node yields a plain, fully-mutable
    ``dict``/``list``, so the copy is writable all the way down. Stating the
    contract this way — enforced by the objects rather than by the accident of a
    fresh parse per call — is what lets the graph be shared instead of re-parsed.

    The corpus is parsed at most once per resolved root per process. Repeat calls
    return the same :class:`Case` objects in a fresh ``list``, so a caller may
    filter or re-sort the list it is handed without disturbing the next caller's.
    """
    root = compatibility_root.resolve()
    cached = _TEMPLATE_CACHE.get(root)
    if cached is None:
        cases_dir = root / "cases"
        case_files = sorted(cases_dir.glob("**/*.yaml")) + sorted(cases_dir.glob("**/*.yml"))
        cached = tuple(load_case(root, path) for path in sorted(set(case_files)))
        _TEMPLATE_CACHE[root] = cached
    return list(cached)


# Separate suites own these shapes, including the database phase of evolution.
_SEPARATELY_GRADED_SHAPES = frozenset({"rejected", "evolution"})

# The keyed mutation each target writeSequence mutation is graded as:
# a replacement's golden states its completed row, so it grades as the update of
# its bounded or unbounded form, and every other verb as itself.
_TARGET_STEP_MUTATIONS: Final[Mapping[str, str]] = {
    "amend": "amend",
    "replace": "amend",
    "amendUntil": "amendUntil",
    "replaceUntil": "amendUntil",
    "delete": "delete",
    "terminate": "terminate",
    "terminateUntil": "terminateUntil",
}


def dialect_executed_cases(compatibility_root: Path) -> list[Case]:
    """Cases for the per-dialect compatibility sweep.

    The API suite owns API-conformance cases. Dedicated suites cover rejection
    and evolution, including database checks for executable evolution cells.
    """
    return [
        case
        for case in discover_cases(compatibility_root)
        if case.lane != "api-conformance" and case.shape not in _SEPARATELY_GRADED_SHAPES
    ]


def temporal_corruption_refusal(entity: str) -> str:
    """Why a `given.corrupt` entry addressing *entity* is refused.

    One sentence, so the corpus's static validation, the harness loader, and
    every language adapter tell a case reaching for a temporal Entity the same
    thing wherever it is refused (`m-case-format` *Corrupting stored state*).
    """
    return (
        f"given.corrupt addresses {entity}, a temporal Entity: its model primary key "
        "addresses a milestone chain rather than one row (m-case-format *Corrupting "
        "stored state*)"
    )
