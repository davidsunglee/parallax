"""Assembling a Snapshot Graph from materialized rows, and comparing it as authored.

A graph is what an instance-form read publishes: nodes keyed by declared member
name, related objects attached under the view key the hop they arrived through
owns, and Value Object occurrences carried by their owner rather than fetched
beside it. This module builds that structure from rows the levels already
materialized and compares it to ``then.graph``.

Comparison is where the result form's kinds are told apart: an entity result set
and a relationship collection are multisets, a ``many`` Value Object member's
document order is semantic, and a to-one view that reached no row holds a node
position carrying ``null`` — which equals ``null`` and nothing else, so a loaded
empty stays distinct from a node.

A milestone set states ``then.graphs`` instead of one graph, and its partition
interpretation lives here once for both the eager read that materializes a graph
per milestone and the streamed delivery that publishes each root at its own edge.
"""

from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from functools import partial
from typing import Any, NamedTuple

from .. import portable_literal
from ..case import Case, Entity, Model
from ..case_assertions import (
    CaseFailure,
    coerce_identity_key,
    scalars_equal,
)
from ..document_codec import DocumentEncodingError
from ..inheritance import TYPE_KEY, Family, resolve_root_source_set
from ..multiset import multiset_matches
from . import includes, materialize


def _refuse_unpublished_roots(case: Case, root_rows: Sequence[materialize.PublishedRow]) -> None:
    """Refuse roots that did not come from the materialization seam.

    A graph node is built from what the read published, so a root that reached
    here without the derivation the seam owns would carry storage into the
    assembled graph — a raw discriminator, a branch literal, an undecoded
    document — and the comparison against ``then.graph`` would grade a physical
    row against a logical one.
    """
    if all(isinstance(row, materialize.PublishedRow) for row in root_rows):
        return
    raise CaseFailure(
        f"{case.path.name}: a Snapshot Graph is assembled from the roots a read "
        f"PUBLISHED, but these did not come through the materialization seam "
        f"(materialize_read / materialize_hop_level), so they may still carry storage "
        f"the read never asked for."
    )


# --- nodes and assembly ------------------------------------------------------


def graph_node(case: Case, entity: Entity, row: materialize.PublishedRow) -> dict[str, Any] | None:
    """One materialized node keyed the way `then.graph` keys one, or ``None``
    where the row's stored state left the position unhydratable.

    A classified position keeps its place in the ordered result and publishes no
    value where none could be produced without inventing one (`m-snapshot-read`
    *Invalid stored data*); `then.graph` carries ``null`` there and the diagnosis
    rides `then.storedDataIssues`.

    Every node is per-variant, at every level (`m-case-format` *Read targeting*),
    so a row aligned to its position's superset is narrowed to its own concrete
    here, the one place a node is built.

    A graph leaf is keyed by the DECLARED member name (`m-case-format` *Graph
    keys*), while a read row arrives keyed by its physical column, so the
    attribute half is renamed here. Value Object occurrences and relationship
    views are already name-keyed by
    :func:`..materialize.materialize_variant_owner_node` and the assembly, and a
    participant's `_type` names no declared member, so both pass through.

    Both the occurrence decode and the rename map come from the node's OWN
    concrete Entity where the row states one: an abstract-root read narrows each
    node to its variant's declared columns, two concrete siblings may spell one
    column name for two different members, and an occurrence a single concrete
    declares is invisible from the abstract position the read targeted.
    """
    if materialize.is_unavailable(row):
        return None
    concrete = materialize.variant_entity(case.model, entity, row)
    try:
        node = materialize.materialize_variant_owner_node(
            case, entity, materialize.narrow_to_variant_columns(case, row)
        )
    except DocumentEncodingError:
        # A stored scalar no value of its declared type spells — a collection
        # element included — leaves the position unhydratable.
        return None
    names = {attribute["column"]: attribute["name"] for attribute in concrete.attributes}
    return {names.get(key, key): value for key, value in node.items()}


class ClassifiedGraph(NamedTuple):
    """An assembled graph and the unknown-family-tag diagnoses of each root.

    ``issues`` is positionally aligned with the graph's roots: each entry is the
    `then.storedDataIssues` vocabulary for every distinct unknown-tag diagnosis
    that root reaches, itself included, and is empty for a root reaching none.
    """

    graph: dict[str, list[dict[str, Any] | None]]
    issues: list[list[dict[str, Any]]]


def root_issues(rows: Sequence[materialize.PublishedRow]) -> list[list[dict[str, Any]]]:
    """The unknown-family-tag diagnoses of include-free roots, one entry per root."""
    return [materialize.family_tag_issues(row) for row in rows]


def assemble_graph(
    case: Case,
    query: dict[str, Any],
    steps: list[includes.FetchStep],
    root_rows: Sequence[materialize.PublishedRow],
    children_by_step: dict[includes.HopKey, dict[Any, list[materialize.PublishedRow]]],
) -> dict[str, list[dict[str, Any] | None]]:
    """The root-keyed object graph :func:`assemble_classified_graph` builds."""
    return assemble_classified_graph(case, query, steps, root_rows, children_by_step).graph


def assemble_classified_graph(
    case: Case,
    query: dict[str, Any],
    steps: list[includes.FetchStep],
    root_rows: Sequence[materialize.PublishedRow],
    children_by_step: dict[includes.HopKey, dict[Any, list[materialize.PublishedRow]]],
) -> ClassifiedGraph:
    """Build the root-keyed object graph following the deep-fetch paths.

    Each path is walked hop by hop; at each hop the child rows for a given parent are
    attached under the hop's VIEW KEY — the ordinary relationship name for a broad
    hop, the derived ``<rel>[<Concrete>,<Concrete>]`` for a narrowed one (m-read-planning).
    A path-root guard contributes no key of its own: it withholds the path's whole
    attachment from the root objects it excludes, so an unguarded object's view stays
    UNSET rather than empty — the observable difference between "no such related row"
    and "this object never participated".

    Classification is root-local (`m-read-delivery`): a root reaching an
    unhydratable node is itself unavailable and publishes ``null``, and every
    unknown-tag diagnosis it reaches is reported against it once per root. A
    diagnosis is identified by its family and rejected tag, so equal diagnoses
    collapse however many rows or paths reach them. An unhydratable child is never
    silently dropped from a root that otherwise publishes.

    The roots are what the read PUBLISHED, so they arrive from the materialization
    seam; the child rows are the levels' own and are materialized by
    :mod:`.includes` as each level is executed.
    """
    _refuse_unpublished_roots(case, root_rows)
    root_entity = includes.deepfetch_root_entity(case.model, query)
    assembly = _GraphAssembly(case, steps, children_by_step, root_entity, root_rows)
    family = Family(case.model.entity_defs)
    root_position = includes.deepfetch_root_position(family, query)
    for path in includes.deepfetch_paths_raw(query):
        assembly.walk(family, resolve_root_source_set(family, root_position, path), path)
    return ClassifiedGraph({root_entity.name: assembly.published()}, assembly.issues)


def _pk_attr(entity: Entity) -> str:
    for attribute in entity.attributes:
        if attribute.get("primaryKey"):
            return attribute["name"]
    return entity.attributes[0]["name"]


class _GraphAssembly:
    """One graph's node registry and root-local classification, filled path by path.

    Per-view row registries are keyed by primary key so a shared hop (e.g.
    Order.items consumed by two paths) reuses the same child objects, while two
    DISTINCT views over one relationship (a broad and a narrowed hop, or two
    narrowed hops) keep independent node sets. Nodes key by (view, entity, pk).
    """

    def __init__(
        self,
        case: Case,
        steps: list[includes.FetchStep],
        children_by_step: dict[includes.HopKey, dict[Any, list[materialize.PublishedRow]]],
        root_entity: Entity,
        root_rows: Sequence[materialize.PublishedRow],
    ) -> None:
        self._case = case
        self._step_by_hopkey = {step.hop_key: step for step in steps}
        self._children_by_step = children_by_step
        self._registry: dict[tuple[str, str, Any], dict[str, Any] | None] = {}
        self.root_nodes = [self._node_for("", root_entity, row) for row in root_rows]
        self.issues = root_issues(root_rows)
        self._unavailable: set[int] = set()
        self._reached: list[set[materialize.UnknownFamilyTag]] = [set() for _ in root_rows]

    def _key(
        self, view: str, entity: Entity, row: materialize.PublishedRow
    ) -> tuple[str, str, Any]:
        pk_col = includes.column_of(entity, _pk_attr(entity))
        return (view, entity.name, coerce_identity_key(row[pk_col]))

    def _node_for(
        self, view: str, entity: Entity, row: materialize.PublishedRow
    ) -> dict[str, Any] | None:
        key = self._key(view, entity, row)
        if key not in self._registry:
            # Instance-form graph node: decode + project each top-level value-object
            # document column into its declared composite, at EVERY level (root AND
            # child), so a VO-bearing deep-fetch child materializes its document with
            # the owner exactly as a root value-object read does (m-value-object /
            # m-sql "Read projection", slot 4).
            self._registry[key] = graph_node(self._case, entity, row)
        return self._registry[key]

    def walk(
        self, family: Family, root_source: tuple[str, ...] | None, path: dict[str, Any]
    ) -> None:
        """Attach one Include Path's levels beneath every root it starts from.

        A position whose stored state left it unhydratable publishes no value, so it
        carries no relationship view either: it holds its place in the ordered
        result and nothing hangs off it (m-snapshot-read *Invalid stored data*).
        Each parent travels with the ordinal of the root it was reached from.
        """
        parents = [(ordinal, node) for ordinal, node in enumerate(self.root_nodes) if node]
        parent_hop: includes.HopKey | None = None
        for index, segment in enumerate(path["segments"]):
            hop = includes.resolve_hop(
                family, segment, parent=parent_hop, root_source=root_source if index == 0 else None
            )
            step = self._step_by_hopkey[hop.key]
            admitted = {
                id(node)
                for node in includes.guarded_parents(self._case, step, [n for _, n in parents])
            }
            parents = [
                (ordinal, child)
                for ordinal, parent in parents
                if id(parent) in admitted
                for child in self._attach(step, ordinal, parent)
            ]
            parent_hop = hop.key

    def _attach(
        self, step: includes.FetchStep, ordinal: int, parent: dict[str, Any]
    ) -> list[dict[str, Any]]:
        """Attach *step*'s children to *parent* under its view key, and return them.

        A materialized node is keyed by declared member name, so the correlation
        member is addressed by name rather than by column. An unhydratable child
        makes the root at *ordinal* unavailable and reports its diagnosis there.
        """
        bucket = self._children_by_step[step.hop_key]
        children: list[dict[str, Any]] = []
        for row in bucket.get(coerce_identity_key(parent.get(step.parent_attr)), []):
            node = self._node_for(step.view_key, step.child_entity, row)
            if node is not None:
                children.append(node)
                continue
            self._unavailable.add(ordinal)
            tag = row.get(TYPE_KEY)
            if isinstance(tag, materialize.UnknownFamilyTag) and tag not in self._reached[ordinal]:
                self._reached[ordinal].add(tag)
                self.issues[ordinal].extend(materialize.family_tag_issues(row))
        if step.to_many:
            parent[step.view_key] = children
        else:
            parent[step.view_key] = children[0] if children else None
        return children

    def published(self) -> list[dict[str, Any] | None]:
        """The root nodes as published: ``null`` wherever a root reached an
        unhydratable node."""
        return [
            None if ordinal in self._unavailable else node
            for ordinal, node in enumerate(self.root_nodes)
        ]


def assert_family_tag_issues(case: Case, observed: Sequence[Sequence[dict[str, Any]]]) -> None:
    """Grade the unknown-family-tag diagnoses a read derived against the authored ones.

    The oracle classifies stored tags itself, so it grades exactly that code:
    every position *observed* reports one at must be authored as unhydrated with
    the same issues, and no other position may author one. Diagnoses of other
    codes in `then.storedDataIssues` are graded per language, against the same
    stored states.
    """
    authored: dict[int, tuple[bool, list[str]]] = {}
    for entry in case.then.get("storedDataIssues", []):
        tagged = [
            issue for issue in entry["issues"] if issue["code"] == materialize.FAMILY_TAG_UNKNOWN
        ]
        if tagged:
            authored[entry["ordinal"]] = (entry["hydrated"], _issue_multiset(tagged))
    derived = {
        ordinal: (False, _issue_multiset(issues))
        for ordinal, issues in enumerate(observed)
        if issues
    }
    if authored != derived:
        raise CaseFailure(
            f"{case.path.name}: the {materialize.FAMILY_TAG_UNKNOWN} diagnoses the read "
            f"classified != then.storedDataIssues.\n"
            f"  derived:  {derived!r}\n"
            f"  authored: {authored!r}"
        )


def _issue_multiset(issues: Sequence[Mapping[str, Any]]) -> list[str]:
    return sorted(json.dumps(dict(issue), sort_keys=True, default=str) for issue in issues)


# --- comparison --------------------------------------------------------------


def graphs_equal(
    left: Mapping[str, list[Any]],
    right: Mapping[str, list[Any]],
    model: Model | None = None,
    *,
    ordered_roots: bool = False,
) -> bool:
    """Compare assembled graphs while preserving semantic collection order.

    Entity result sets are multisets unless their delivery states an order.
    Relationship collections remain multisets. A Value Object occurrence with
    ``multiplicity: many`` is different: its authored
    document order is semantic, so its elements compare positionally. Passing
    the model enables that distinction; the model-free form remains useful for
    generic graph comparison that contains relationships only.

    A node position holds ``None`` where a to-one view is loaded and empty
    (`m-case-format`: a to-one member is a single node or null), at the top
    level as well as nested — the nodes a step's `expectGraph` states are the
    ones a to-one hop reached, so a loaded-null one arrives as a top-level
    ``None``. Null equals null and nothing else, which is what keeps
    loaded-null distinct from a node.
    """
    if model is None and not ordered_roots:
        return _generic_values_equal(left, right)
    if left.keys() != right.keys():
        return False
    for entity_name, actual in left.items():
        expected = right[entity_name]
        matches = (
            _generic_values_equal
            if model is None
            else partial(
                _ModelGraphComparison(model).node_or_null, entity=model.entity(entity_name)
            )
        )
        if ordered_roots:
            if len(actual) != len(expected) or not all(
                matches(a, b) for a, b in zip(actual, expected, strict=True)
            ):
                return False
        elif not multiset_matches(actual, expected, matches):
            return False
    return True


def _generic_values_equal(a: Any, b: Any) -> bool:
    if isinstance(a, dict) or isinstance(b, dict):
        if not isinstance(a, dict) or not isinstance(b, dict):
            return False
        if a.keys() != b.keys():
            return False
        return all(_generic_values_equal(a[key], b[key]) for key in a)

    if isinstance(a, list) or isinstance(b, list):
        if not isinstance(a, list) or not isinstance(b, list):
            return False
        return multiset_matches(a, b, _generic_values_equal)

    return scalars_equal(a, b, None)


def _member_values_equal(
    a: Any, b: Any, attribute: dict[str, Any] | None, *, temporal_end: bool = False
) -> bool:
    """Compare one non-structural member value under its declared type, if any.

    An open temporal end compares ``infinity`` exactly rather than as a timestamp.
    """
    if a is None or b is None:
        return a is None and b is None
    if temporal_end and (a == "infinity" or b == "infinity"):
        return a == b
    if attribute is not None:
        return portable_literal.declared_values_equal(a, b, attribute, None)
    return scalars_equal(a, b, None)


class _NodeShape(NamedTuple):
    value_objects: dict[str, dict[str, Any]]
    relationships: dict[str, dict[str, Any]]
    attributes: dict[str, dict[str, Any]]
    temporal_end_members: set[str]


def _node_shape(entity: Entity) -> _NodeShape:
    temporal_end_columns = {axis["end_column"] for axis in entity.temporal_runtime_axes}
    return _NodeShape(
        value_objects={value_object["name"]: value_object for value_object in entity.value_objects},
        relationships={
            relationship["name"]: relationship for relationship in entity.relationship_metadata
        },
        attributes={attribute["name"]: attribute for attribute in entity.attributes},
        temporal_end_members={
            attribute["name"]
            for attribute in entity.attributes
            if attribute["column"] in temporal_end_columns
        },
    )


class _ModelGraphComparison:
    def __init__(self, model: Model) -> None:
        self._model = model

    def node_or_null(self, a: Any, b: Any, entity: Entity) -> bool:
        if a is None or b is None:
            return a is None and b is None
        return self._entity_node(a, b, entity)

    def _entity_node(self, a: Any, b: Any, entity: Entity) -> bool:
        if not isinstance(a, dict) or not isinstance(b, dict) or a.keys() != b.keys():
            return False
        shape = _node_shape(materialize.variant_entity(self._model, entity, a))
        return all(self._entity_member(key, a[key], b[key], shape) for key in a)

    def _entity_member(self, key: str, a: Any, b: Any, shape: _NodeShape) -> bool:
        if key in shape.value_objects:
            return self._value_object(a, b, shape.value_objects[key])
        relationship = shape.relationships.get(key.split("[", 1)[0])
        if relationship is None:
            return _member_values_equal(
                a,
                b,
                shape.attributes.get(key),
                temporal_end=key in shape.temporal_end_members,
            )
        target = self._model.entity(relationship["join"]["target"]["entity"])
        if relationship["cardinality"] == "one-to-many":
            return (
                isinstance(a, list)
                and isinstance(b, list)
                and multiset_matches(a, b, partial(self._entity_node, entity=target))
            )
        return self.node_or_null(a, b, target)

    def _value_object(self, a: Any, b: Any, declaration: dict[str, Any]) -> bool:
        if declaration.get("multiplicity", "one") == "many":
            if not isinstance(a, list) or not isinstance(b, list) or len(a) != len(b):
                return False
            return all(
                self._value_object_member(left_item, right_item, declaration)
                for left_item, right_item in zip(a, b, strict=True)
            )
        if a is None or b is None:
            return a is None and b is None
        return self._value_object_member(a, b, declaration)

    def _value_object_member(self, a: Any, b: Any, declaration: dict[str, Any]) -> bool:
        if not isinstance(a, dict) or not isinstance(b, dict) or a.keys() != b.keys():
            return False
        nested_by_name = {nested["name"]: nested for nested in declaration.get("valueObjects", [])}
        attributes_by_name = {
            attribute["name"]: attribute for attribute in declaration.get("attributes", [])
        }
        return all(
            self._value_object(a[key], b[key], nested_by_name[key])
            if key in nested_by_name
            else _member_values_equal(a[key], b[key], attributes_by_name.get(key))
            for key in a
        )


# --- milestone sets ----------------------------------------------------------


def assert_milestone_partition(
    case: Case,
    root_entity: Entity,
    root_rows: Sequence[dict[str, Any]],
    nodes: Sequence[dict[str, Any] | None],
    graph_specs: list[dict[str, Any]],
    *,
    ordered: bool = False,
) -> None:
    """Assert ``then.graphs`` against milestone rows and the nodes built from them.

    ``nodes`` is positionally aligned with ``root_rows``. For a page or stream, roots
    within each pin keep their delivered order and the entries follow chronological
    milestone rank.
    """
    # An as-of attribute's from-column is the edge coordinate a pin keys on (per axis,
    # keyed by the ATTRIBUTE name the pin uses — `transaction-time` / `valid-time`).
    from_column_by_attr = {
        axis["dimension"]: axis["start_column"] for axis in root_entity.temporal_runtime_axes
    }

    # The declared graphs PARTITION the milestone set: every root row belongs to
    # EXACTLY ONE graph, so the pins must be pairwise disjoint. `owner` records which
    # graph index claimed each root-row index; a second claim on any row is a loud
    # overlap failure (this is the fundamental partition guarantee — it catches both a
    # literally-duplicate pin dict and two distinct pins that happen to match the same
    # rows). `seen_pins` additionally rejects an identical pin dict up front for a
    # sharper diagnostic than the row-overlap message.
    owner: dict[int, int] = {}
    seen_pins: dict[tuple[tuple[str, str], ...], int] = {}
    for graph_index, spec in enumerate(graph_specs):
        pin = spec["pin"]
        expected = spec["graph"]
        attr_name = next((name for name in pin if name not in from_column_by_attr), None)
        if attr_name is not None:
            raise CaseFailure(
                f"{case.path.name}: then.graphs[{graph_index}].pin names as-of attribute "
                f"{attr_name!r}, which {root_entity.name} does not declare "
                f"(declared: {sorted(from_column_by_attr)})."
            )
        pin_key = tuple(sorted(pin.items()))
        if pin_key in seen_pins:
            raise CaseFailure(
                f"{case.path.name}: then.graphs[{graph_index}] repeats the pin declared by "
                f"then.graphs[{seen_pins[pin_key]}] ({pin!r}); each milestone MUST be "
                f"pinned by exactly one graph — the pins MUST be pairwise disjoint."
            )
        seen_pins[pin_key] = graph_index
        group = [
            index
            for index, row in enumerate(root_rows)
            if all(
                portable_literal.values_equal(
                    row.get(from_column_by_attr[name]), coordinate, "timestamp", None
                )
                for name, coordinate in pin.items()
            )
        ]
        if not group:
            raise CaseFailure(
                f"{case.path.name}: then.graphs[{graph_index}] pin {pin!r} matched no milestone "
                f"row; each declared graph MUST be pinned to a real milestone's "
                f"from-instant."
            )
        overlap = [index for index in group if index in owner]
        if overlap:
            shared = [dict(root_rows[index]) for index in overlap]
            raise CaseFailure(
                f"{case.path.name}: then.graphs[{graph_index}] (pin {pin!r}) claims milestone "
                f"row(s) already claimed by then.graphs[{owner[overlap[0]]}] — the "
                f"declared graphs MUST partition the milestone set, so every row belongs "
                f"to EXACTLY ONE graph (no overlapping pins).\n"
                f"  shared: {shared!r}"
            )
        for index in group:
            owner[index] = graph_index
        assembled = {root_entity.name: [nodes[index] for index in group]}
        if not graphs_equal(assembled, expected, case.model, ordered_roots=ordered):
            raise CaseFailure(
                f"{case.path.name}: then.graphs[{graph_index}] (pin {pin!r}) assembled graph "
                f"!= expected.\n"
                f"  assembled: {assembled!r}\n"
                f"  expected:  {expected!r}"
            )

    if len(owner) != len(root_rows):
        stray = [row for index, row in enumerate(root_rows) if index not in owner]
        raise CaseFailure(
            f"{case.path.name}: {len(stray)} milestone row(s) matched no then.graphs "
            f"pin — every milestone MUST be pinned into exactly one graph.\n"
            f"  unmatched: {stray!r}"
        )
    if ordered:
        _assert_milestone_order(case, from_column_by_attr, graph_specs)


def _assert_milestone_order(
    case: Case, axes: Mapping[str, str], graph_specs: list[dict[str, Any]]
) -> None:
    ranks = [
        tuple(
            portable_literal.decode(spec["pin"][axis], "timestamp")
            for axis in axes
            if axis in spec["pin"]
        )
        for spec in graph_specs
    ]
    if ranks != sorted(ranks):
        raise CaseFailure(f"{case.path.name}: then.graphs entries are out of milestone rank order.")
