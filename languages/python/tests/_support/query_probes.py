"""Reading the canonical export of a Typed query, for suites that pin query shape.

An Object Query and a Predicate expose no canonical inspection and no
serialization: the one way to see what they carry canonically is the first-party
export through :func:`~parallax.core.internal.object_query.object_query_node`, which
judges and spells the query under a serving model exactly as a read of it would.
These helpers are that export plus the canonical serde; execution itself never
consumes it. A query the export refuses is spelled from its authored state instead
(:func:`authored_document`).
"""

from __future__ import annotations

import functools
from typing import Any, cast

from parallax.core._execution._publication import SelectedReadModel, read_projection
from parallax.core._execution._read_pipeline import interpreted
from parallax.core._execution._read_query import resolve_read_query
from parallax.core.internal.entity import DomainModel
from parallax.core.internal.entity._authored_resolver import (
    include_path_node,
    object_query_node,
)
from parallax.core.internal.entity._expressions import (
    AuthoredConstant,
    AuthoredMemberPath,
    AuthoredNarrow,
    AuthoredPredicate,
    AuthoredPresence,
    AuthoredQuantifier,
    PreparedOperation,
    UnfinishedOperation,
)
from parallax.core.internal.entity._model import class_index, model_of
from parallax.core.internal.execution import prepare_model
from parallax.core.internal.metamodel import EntityIdentity
from parallax.core.internal.object_query import ObjectQueryNode, object_query
from parallax.core.internal.object_query._fluent import (
    ObjectQuery,
    mutation_selection,
    typed_read_query,
)
from parallax.core.internal.object_query._resolved import ResolvedObjectQuery
from parallax.core.internal.object_query.serde import serialize
from parallax.core.internal.predicate import (
    Comparison,
    FalseNode,
    FieldSubject,
    Narrow,
    PredicateNode,
    Presence,
    Quantifier,
    Range,
    ScalarLiteral,
    TrueNode,
)
from parallax.core.internal.predicate import serialize as serialize_predicate
from parallax.core.internal.predicate._interpretation import Compare, InRange
from parallax.core.internal.wire import encode_wire
from tests._support.bindings import TEST_BINDING

__all__ = [
    "authored_document",
    "authored_target",
    "canonical_document",
    "canonical_query",
    "predicate_document",
    "predicate_node",
    "typed_resolved",
]


def canonical_query(query: ObjectQuery[Any, Any], model: DomainModel) -> ObjectQueryNode:
    """``query``'s canonical ``m-object-query`` node under ``model``."""
    return object_query_node(query, model)


def predicate_node(query: ObjectQuery[Any, Any], model: DomainModel) -> PredicateNode:
    """``query``'s canonical predicate under ``model``."""
    return canonical_query(query, model).predicate


def canonical_document(query: ObjectQuery[Any, Any], model: DomainModel) -> dict[str, object]:
    """``query``'s canonical Object Query document under ``model``."""
    return serialize(canonical_query(query, model))


def authored_document(query: ObjectQuery[Any, Any], model: DomainModel) -> dict[str, object]:
    """``query``'s Object Query document as authored, for a query the export under
    ``model`` refuses. Nothing is judged or completed, an unfinished path keeps the
    Python names it was written with, and an authored form no refused query uses raises."""
    authored = query._query  # pyright: ignore[reportPrivateUsage] - the clauses as written, before a read completes them
    return serialize(
        object_query(
            authored.target,
            _authored_node(authored.predicate),
            narrow_to=authored.narrow_to,
            temporal=authored.temporal,
            order_by=authored.order_by,
            limit=authored.limit,
            includes=tuple(
                include_path_node(path, authored.target, model_of(model), class_index(model))
                for path in authored.includes
            ),
        )
    )


def authored_target(query: ObjectQuery[Any, Any]) -> dict[str, object]:
    """The target of a write by Predicate that ``query`` states, as authored."""
    selection = mutation_selection(query)
    return {
        "entity": selection.target.canonical,
        "predicate": serialize_predicate(_authored_node(selection.predicate)),
    }


def _authored_node(authored: AuthoredPredicate) -> PredicateNode:
    match authored:
        case AuthoredConstant(truth=truth):
            return TrueNode() if truth else FalseNode()
        case PreparedOperation(AuthoredMemberPath() as path, operator, operands, prepared_type):
            subject = FieldSubject(_authored_path(path))
            literals = [
                cast("ScalarLiteral", encode_wire(prepared_type, cast("Any", operand)))
                for operand in operands
            ]
            match operator:
                case Compare(op=op):
                    (literal,) = literals
                    return Comparison(op, subject, literal)
                case InRange():
                    lower, upper = literals
                    return Range(subject, lower, upper)
                case _:
                    raise NotImplementedError(operator)
        case UnfinishedOperation(AuthoredMemberPath() as path, Compare(op=op), (operand,)):
            literal = cast("ScalarLiteral", operand)
            return Comparison(op, FieldSubject(_authored_path(path)), literal)
        case AuthoredQuantifier(kind=kind, collection=collection, where=where):
            return Quantifier(
                kind, _authored_path(collection), None if where is None else _authored_node(where)
            )
        case AuthoredPresence(negated=negated, target=target, where=where):
            return Presence(
                "notExists" if negated else "exists",
                _authored_path(target),
                None if where is None else _authored_node(where),
            )
        case AuthoredNarrow(to=to, operand=operand, target=None):
            return Narrow(to=to, operand=TrueNode() if operand is None else _authored_node(operand))
        case _:
            raise NotImplementedError(authored)


def _authored_path(path: AuthoredMemberPath) -> str:
    assert isinstance(path.receiver, EntityIdentity)
    return ".".join((path.receiver.canonical, *path.names))


def predicate_document(query: ObjectQuery[Any, Any], model: DomainModel) -> dict[str, object]:
    """``query``'s canonical predicate clause under ``model``, for a suite pinning
    selection shape."""
    return serialize_predicate(predicate_node(query, model))


@functools.cache
def _selected(model: DomainModel) -> SelectedReadModel:
    return read_projection(prepare_model(model, edition="query-probe", binding=TEST_BINDING))


def typed_resolved(
    query: ObjectQuery[Any, Any],
    model: DomainModel,
) -> ResolvedObjectQuery:
    """``query`` resolved through the Typed adapter against ``model``, exactly as a
    read resolves it once it has adopted that model."""
    selected = _selected(model)
    return resolve_read_query(
        interpreted(selected, typed_read_query(query)), model=selected.model.meta
    )
