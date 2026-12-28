"""Case documents and the corpus-grading comparators.

The run sweep and the API-suite story lane grade against the same case oracles,
so the comparators are surface-neutral rather than owned by either.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Final, cast

if TYPE_CHECKING:
    from parallax.core.internal.entity import Entity, ValueObject
    from parallax.core.internal.inheritance import InheritanceEntityView
    from parallax.core.internal.metamodel import (
        EntityIdentity,
        Metamodel,
        OccurrenceMetadata,
        RelationshipOrder,
        ValueObjectMetadata,
    )
    from tests._support.bind_positions import BindPosition


def case_document(case: Any) -> dict[str, Any]:
    """A case's raw YAML document as a plain ``dict`` (test-side typed accessor)."""
    return cast("dict[str, Any]", dict(case.document))


def case_fixtures(case: Any) -> dict[str, Any]:
    """The fixtures the case's lifecycle loads before its action (m-case-format),
    read from the model that provisions it.

    A writeSequence case starts from an EMPTY schema and builds its own state
    unless it opts in with `given.fixtures: true`; every other shape starts from
    the model's default fixtures (a case that injects nothing omits `given`).
    """
    doc = case_document(case)
    given = cast("dict[str, Any]", doc.get("given") or {})
    if case.shape == "writeSequence" and not given.get("fixtures"):
        return {}
    from parallax.conformance import engine, provision

    return provision.load_fixtures(engine.case_setup_model_ref(case))


def _wire_row(row: dict[str, Any]) -> dict[str, Any]:
    # Observed rows arrive already wire-rendered; authored expectation rows are
    # normalized by this test-only adapter so dates / uuids / bytes are compared
    # in one canonical form without restoring production carrier inference.
    return {key: _wire_value(value) for key, value in row.items()}


def _to_decimal(value: object) -> object:
    """Coerce a numeric (or a wire-rendered numeric string) to an exact ``Decimal``.

    The corpus grades numerics as exact Decimals (m-case-format), so a ``decimal``
    money column matches to the cent regardless of scale. A wire-rendered decimal
    arrives as a numeric *string* — its canonical wire form is the exact string, not
    a float — so a numeric-looking string is parsed too; a non-numeric string / date
    / uuid raises and passes through for exact ``==``.
    """
    from decimal import Decimal, InvalidOperation

    if isinstance(value, (int, float, str)):
        try:
            return Decimal(str(value))
        except InvalidOperation:
            return value
    return value


def _to_instant(value: object) -> object:
    """Coerce an ISO-8601 instant spelling to the instant it names.

    `m-case-format` admits both spellings of one UTC instant — the ``Z`` suffix a
    canonical Wire Value carries (`m-wire`) and the ``+00:00`` offset the corpus
    authors — so a residual difference between two strings that name the same
    moment is a spelling difference, not a value one. Anything that is not an
    instant spelling passes through for exact ``==``.
    """
    import datetime as dt

    if not isinstance(value, str):
        return value
    try:
        parsed = dt.datetime.fromisoformat(value)
    except ValueError:
        return value
    return parsed if parsed.tzinfo is not None else value


def same_wire_value(observed: object, expected: object) -> bool:
    """Wire equality where a boolean matches only a boolean, at any depth."""
    if isinstance(observed, bool) or isinstance(expected, bool):
        return observed is expected
    if isinstance(observed, list) and isinstance(expected, list):
        items, golden = cast("list[object]", observed), cast("list[object]", expected)
        return len(items) == len(golden) and all(map(same_wire_value, items, golden, strict=True))
    if isinstance(observed, dict) and isinstance(expected, dict):
        fields, golden = cast("dict[str, object]", observed), cast("dict[str, object]", expected)
        return fields.keys() == golden.keys() and all(
            same_wire_value(value, golden[key]) for key, value in fields.items()
        )
    return observed == expected


def _scalar_equal(observed: object, expected: object) -> bool:
    """Exact wire equality, with exact-Decimal and instant fallbacks.

    :func:`same_wire_value` decides first, and alone for a boolean or a whole
    document; only a residual scalar difference in an admitted second spelling
    reconciles — the wire-rendered ``decimal`` string ``"99.99"`` against the
    authored number ``99.99`` in Decimal space, and the canonical ``...Z`` instant
    against the authored ``...+00:00`` one as the moment both name.
    """
    from decimal import Decimal

    if same_wire_value(observed, expected):
        return True
    if isinstance(observed, bool | list | dict) or isinstance(expected, bool | list | dict):
        return False
    left, right = _to_decimal(observed), _to_decimal(expected)
    if isinstance(left, Decimal) and isinstance(right, Decimal):
        return left == right
    return _to_instant(observed) == _to_instant(expected)


def _row_equal(observed: dict[str, Any], expected: dict[str, Any]) -> bool:
    return observed.keys() == expected.keys() and all(
        _scalar_equal(observed[key], expected[key]) for key in observed
    )


def compare_binds(
    observed: Sequence[object],
    expected: Sequence[object],
    positions: Mapping[int, BindPosition] | None = None,
) -> None:
    """Order-SENSITIVE positional bind comparison with the same exact-Decimal
    fallback ``compare_rows`` uses (m-case-format): an authored golden literal
    (``5.00``, a plain YAML float) and a real ``decimal``-typed bind
    (``Decimal("5.00")``, e.g. an idiomatic entity instance's own field value)
    reconcile in Decimal space; a value-object document write's own bind (a
    ``StructuredDocument``, `m-core`) unwraps to its underlying JSON
    document before comparing, so it reconciles against the golden's plain
    dict/list literal exactly like `parallax.conformance.engine._json_bind`'s
    own emission-wire rendering; an array bind (an ``ArrayBind`` carrier)
    reconciles element by element, each element as a bind of its own, against
    the golden's list of equal length, a literal JSON-null element as null like
    ``StructuredDocument(None)``; everything else is exact wire equality.

    At each of ``positions`` the bind additionally carries the golden's float
    zero sign (`tests._support.bind_positions`).
    """
    from parallax.core.internal.db_port import ArrayBind

    obs = [_wire_value(_array_elements(value)) for value in observed]
    exp = [_wire_value(value) for value in expected]
    assert len(obs) == len(exp), f"bind count: observed {obs!r} != expected {exp!r}"
    for index, (bind, left, right) in enumerate(zip(observed, obs, exp, strict=True)):
        if isinstance(bind, ArrayBind):
            elements = cast("list[object]", left)
            assert isinstance(right, list), (index, left, right)
            golden = cast("list[object]", right)
            assert len(elements) == len(golden), (index, left, right)
            assert all(map(_scalar_equal, elements, golden, strict=True)), (index, left, right)
        else:
            assert _scalar_equal(left, right), (index, left, right)
    if positions:
        from tests._support.bind_positions import assert_zero_signs

        assert_zero_signs(obs, exp, positions)


def _array_elements(bind: object) -> object:
    from parallax.core.internal.db_port import ArrayBind

    if not isinstance(bind, ArrayBind):
        return bind
    return list(bind.values)


def _wire_value(value: object) -> object:
    import datetime as dt
    import decimal
    import uuid

    from parallax.core.internal.base import TemporalBound
    from parallax.core.internal.db_port import StructuredDocument
    from parallax.core.internal.entity import ValueObject

    if isinstance(value, StructuredDocument):
        return wire_value_deep(value.document)
    if isinstance(value, ValueObject):
        return {name: _wire_value(held) for name, held in value_object_members(value).items()}
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, Mapping):
        source = cast("Mapping[object, object]", value)
        return {str(name): _wire_value(item) for name, item in source.items()}
    if isinstance(value, (list, tuple)):
        source = cast("Sequence[object]", value)
        return [_wire_value(item) for item in source]
    if isinstance(value, decimal.Decimal | uuid.UUID):
        return str(value)
    if isinstance(value, dt.datetime):
        return value.astimezone(dt.UTC).isoformat()
    if isinstance(value, dt.date | dt.time):
        return value.isoformat()
    if isinstance(value, bytes):
        return value.hex()
    return "infinity" if isinstance(value, TemporalBound) else value


def compare_rows(observed: list[dict[str, Any]], expected: list[dict[str, Any]]) -> None:
    """Order-insensitive multiset comparison (greedy — result sets are tiny)."""
    obs = [_wire_row(row) for row in observed]
    remaining = [_wire_row(row) for row in expected]
    assert len(obs) == len(remaining), f"row count: observed {obs!r} != expected {remaining!r}"
    for row in obs:
        for index, candidate in enumerate(remaining):
            if _row_equal(row, candidate):
                del remaining[index]
                break
        else:
            raise AssertionError(f"observed row unmatched: {row!r}\n  expected pool: {remaining!r}")


def compare_rows_in_order(observed: list[dict[str, Any]], expected: list[dict[str, Any]]) -> None:
    """Positional row comparison, with :func:`compare_rows`' own value semantics.

    Paged and streamed scenario steps state the roots in Continuation Order.
    """
    obs = [_wire_row(row) for row in observed]
    exp = [_wire_row(row) for row in expected]
    assert len(obs) == len(exp), f"row count: observed {obs!r} != expected {exp!r}"
    for index, (left, right) in enumerate(zip(obs, exp, strict=True)):
        assert _row_equal(left, right), (index, left, right)


def instance_row(instance: Entity, *, wire_type: str | None = None) -> dict[str, Any]:
    """Render one materialized entity instance's OWN scalar/value-object
    members to a PHYSICAL-COLUMN-keyed row — the same key convention
    ``then.rows`` / ``expectRows`` use (`m-case-format` "Triple equivalence":
    a case's expected row is asserted against the golden SQL's OWN projected
    column names, e.g. ``ordered_on``, never the canonical camelCase wire
    name ``orderedOn`` a write row is keyed by).
    ``wire_type`` additionally reports ``_type``, the canonical name of
    ``type(instance)`` — the API-suite's own observation of polymorphism
    (`queries-and-results.md`: "every materialized node is an instance of its concrete
    entity class, so the corpus's `_type` is observable as `type(node)`"), needed only
    when grading a case whose rows state that key.
    """
    from parallax.core.internal.entity._declaration import wire_names_of

    names = wire_names_of(type(instance))
    column_by_py = {py_name: column for column, py_name in names.column_to_py.items()}
    row = {column_by_py[py_name]: getattr(instance, py_name) for py_name in names.py_to_name}
    if wire_type is not None:
        row["_type"] = wire_type
    return row


def instance_document(instance: Entity) -> dict[str, Any]:
    """One materialized instance's own members under their canonical names, the key
    convention a graph node uses."""
    from parallax.core.internal.entity._declaration import wire_names_of

    names = wire_names_of(type(instance)).py_to_name
    return {name: getattr(instance, py_name) for py_name, name in names.items()}


def value_object_members(value: ValueObject) -> dict[str, object]:
    """The members ``value`` holds under their canonical names. An absent member
    answers ``None``, which a document spells by leaving out its key."""
    from parallax.core.internal.entity._declaration import shape_of

    return {
        name: held
        for py_name, name in shape_of(type(value)).py_to_name.items()
        if (held := getattr(value, py_name)) is not None
    }


# --------------------------------------------------------------------------- #
# Graph comparison (m-case-format `then.graph` / `then.graphs` leaves): a      #
# recursive structural comparison over nested dicts/lists, sharing the same   #
# exact-Decimal / wire-normalized scalar rules `compare_rows` uses.           #
# --------------------------------------------------------------------------- #
def wire_value_deep(value: object) -> object:
    if isinstance(value, Mapping):
        mapping = cast("Mapping[str, object]", value)
        return {key: wire_value_deep(v) for key, v in mapping.items()}
    if isinstance(value, list):
        items = cast("list[object]", value)
        return [wire_value_deep(v) for v in items]
    return _wire_value(value)


@dataclass(frozen=True, slots=True)
class CollectionKinds:
    """Pages and streams preserve root order. Ordinary roots form a multiset."""

    model: Metamodel
    entity: str | None = None
    ordered_roots: bool = False


type _Level = _Roots | _Node | _Occurrence
"""What one graph position's keys mean — the model position a mapping occupies."""


@dataclass(frozen=True, slots=True)
class _Key:
    """How the value under one key compares, and what its own keys mean.

    ``ordered`` is absent where the model declares no collection at the key, which
    is what turns a list arriving there into a named grading gap rather than a
    silently chosen rule.
    """

    ordered: bool | None
    level: _Level | None
    order_by: tuple[RelationshipOrder, ...] = ()


_UNDECLARED: Final = _Key(None, None)
_SCALAR_COLLECTION: Final = _Key(True, None)
"""A scalar collection: its elements are scalars, compared in stored order."""


@dataclass(frozen=True, slots=True)
class _Roots:
    """A root-keyed graph: each key one Entity's own name, each value its result set."""

    model: Metamodel
    ordered: bool

    def key(self, name: str) -> _Key:
        level = _entity_level(self.model, name)
        return _UNDECLARED if level is None else _Key(self.ordered, level)


@dataclass(frozen=True, slots=True)
class _Node:
    """One Entity node: its declared members, plus the relationship views a deep
    fetch keys onto it — the plain relationship name or the narrowed
    ``<rel>[<Concrete>,…]`` derived key (`m-case-format`)."""

    model: Metamodel
    view: InheritanceEntityView

    def key(self, name: str) -> _Key:
        occurrence = self._occurrence(name)
        if occurrence is not None:
            return _occurrence_key(self.model, occurrence)
        if self._collection(name):
            return _SCALAR_COLLECTION
        return self._related(name)

    def _collection(self, name: str) -> bool:
        """Whether ``name`` denotes a scalar collection Attribute, family-wide."""
        from parallax.core.internal.metamodel import Multiplicity

        attribute = self.view.applicable_attribute(name) or next(
            (member for member in self.view.superset_attributes if member.identity.name == name),
            None,
        )
        return attribute is not None and attribute.multiplicity is Multiplicity.MANY

    def _occurrence(self, name: str) -> ValueObjectMetadata | None:
        """The occurrence ``name`` denotes, family-wide: an abstract position's node
        is a concrete variant, so the projection superset answers where the
        position's own applicable set cannot."""
        own = self.view.applicable_value_object(name)
        if own is not None:
            return own
        return next(
            (
                occurrence
                for occurrence in self.view.superset_value_objects
                if occurrence.identity.path[-1] == name
            ),
            None,
        )

    def _related(self, name: str) -> _Key:
        from parallax.core.internal.relationship import relationship_facet_of

        local = name.split("[", 1)[0]
        declared = next(
            (
                member
                for member in self.view.applicable_relationships
                if member.identity.name == local
            ),
            None,
        )
        if declared is None:
            return _UNDECLARED
        direction = relationship_facet_of(self.model).relationship(declared.identity)
        assert direction is not None
        return _Key(
            False, _node_level(self.model, direction.join.target.entity), direction.order_by
        )


@dataclass(frozen=True, slots=True)
class _Occurrence:
    """One Value Object occurrence's document: its leaves and nested occurrences."""

    model: Metamodel
    declared: OccurrenceMetadata

    def key(self, name: str) -> _Key:
        from parallax.core.internal.metamodel import Multiplicity

        nested = self.declared.value_object(name)
        if nested is not None:
            return _occurrence_key(self.model, nested)
        leaf = self.declared.attribute(name)
        if leaf is not None and leaf.multiplicity is Multiplicity.MANY:
            return _SCALAR_COLLECTION
        return _UNDECLARED


def _occurrence_key(model: Metamodel, declared: OccurrenceMetadata) -> _Key:
    """One occurrence key: a `many` holds the ordered element documents the stored
    order is, a `one` a single document and never a collection."""
    from parallax.core.internal.metamodel import Multiplicity

    ordered = True if declared.multiplicity is Multiplicity.MANY else None
    return _Key(ordered, _Occurrence(model, declared))


def _entity_level(model: Metamodel, name: str) -> _Node | None:
    """The node level a graph key's Entity spelling denotes, absent for a name the
    model declares no Entity under."""
    from parallax.core.internal.metamodel import entity_by_name

    entity = entity_by_name(model, name)
    return None if entity is None else _node_level(model, entity.identity)


def _node_level(model: Metamodel, identity: EntityIdentity) -> _Node | None:
    """One Entity's node level, absent only for an Identity the model lacks."""
    from parallax.core.internal.inheritance import inheritance_facet_of

    view = inheritance_facet_of(model).entity(identity)
    return None if view is None else _Node(model, view)


def _member_key(key: _Key, name: str) -> _Key:
    return _UNDECLARED if key.level is None else key.level.key(name)


def _element_key(key: _Key) -> _Key:
    """One element of a graph collection: the level its own key names, carrying no
    collection of its own."""
    return _Key(None, key.level)


def _values_equal(observed: object, expected: object, key: _Key, path: str) -> bool:
    if isinstance(expected, Mapping):
        expected_map = cast("Mapping[str, object]", expected)
        if not isinstance(observed, Mapping):
            return False
        observed_map = cast("Mapping[str, object]", observed)
        return set(observed_map) == set(expected_map) and all(
            _values_equal(
                observed_map[name], expected_map[name], _member_key(key, name), f"{path}.{name}"
            )
            for name in expected_map
        )
    if isinstance(expected, list):
        expected_items = cast("list[object]", expected)
        if not isinstance(observed, list):
            return False
        observed_items = cast("list[object]", observed)
        if len(observed_items) != len(expected_items):
            return False
        if key.ordered is None:
            raise AssertionError(
                f"{path}: the model declares no collection at this position, so neither "
                "graph comparison rule (m-case-format) decides its elements"
            )
        element = _element_key(key)
        if key.ordered:
            return all(
                _values_equal(item, candidate, element, f"{path}[{index}]")
                for index, (item, candidate) in enumerate(
                    zip(observed_items, expected_items, strict=True)
                )
            )
        if key.order_by:
            _check_child_order(key, observed_items, path)
        return _unordered_equal(observed_items, expected_items, element, path)
    return _scalar_equal(observed, expected)


def _check_child_order(key: _Key, children: list[Any], path: str) -> None:
    """Only the published list owes the declared order. Tied children can permute."""
    from itertools import pairwise

    from parallax.core.internal.metamodel import NullPlacement, SortDirection
    from parallax.core.internal.wire import decode_wire

    assert isinstance(key.level, _Node)
    for left, right in pairwise(children):
        for term in key.order_by:
            name = term.attribute.name
            a, b = left[name], right[name]
            if a == b:
                continue
            if a is None or b is None:
                ordered = (a is None) == (term.nulls is NullPlacement.NULLS_FIRST)
            else:
                attr = key.level.view.applicable_attribute(name)
                assert attr is not None
                first: Any = decode_wire(attr.type, a)
                second: Any = decode_wire(attr.type, b)
                if first == second:
                    continue
                ordered = (first < second) == (term.direction is SortDirection.ASCENDING)
            assert ordered, f"{path}: children out of order at {name}: {a!r}, {b!r}"
            break


def _unordered_equal(
    observed: list[object], expected: list[object], element: _Key, path: str
) -> bool:
    """Whether each observed element pairs off with a distinct expected one."""
    remaining = list(expected)
    for item in observed:
        for index, candidate in enumerate(remaining):
            if _values_equal(item, candidate, element, path):
                del remaining[index]
                break
        else:
            return False
    return True


def _root_key(kinds: CollectionKinds) -> _Key:
    if kinds.entity is None:
        return _Key(None, _Roots(kinds.model, kinds.ordered_roots))
    level = _entity_level(kinds.model, kinds.entity)
    assert level is not None, f"{kinds.entity!r} names no Entity the graded model declares"
    return _Key(None, level)


def compare_graph(
    observed: Mapping[str, Any], expected: Mapping[str, Any], kinds: CollectionKinds
) -> None:
    """Assert one assembled `then.graph` / `then.graphs` leaf equals ``expected``
    (m-case-format), both sides normalized through the same wire-value rules
    `compare_rows` uses for a flat row, and every collection compared by the kind
    ``kinds`` reads off the model."""
    observed_wire = wire_value_deep(dict(observed))
    expected_wire = wire_value_deep(dict(expected))
    assert _values_equal(observed_wire, expected_wire, _root_key(kinds), kinds.entity or "graph"), (
        f"graph mismatch:\n  observed: {observed_wire!r}\n  expected: {expected_wire!r}"
    )


def compare_stored_data_issues(observed: object, expected: object) -> None:
    """Assert a read's classified positions equal what the case authored.

    Both sides are compared as authored — an ordered list of records, each
    carrying its ordinal and its own diagnosis set.
    A conforming read publishes none and a case that expects none authors none,
    so the absent-versus-empty distinction never arises: the harness compares the
    two absences directly.
    """
    assert same_wire_value(observed, expected), (
        f"stored-data classification mismatch:\n  observed: {observed!r}\n  expected: {expected!r}"
    )
