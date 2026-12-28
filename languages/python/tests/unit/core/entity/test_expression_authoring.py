"""What each expression family authors, and what selected-model binding makes
of the operations a dotted continuation defers to it.

Authoring reaches no model, so a continuation past a relationship keeps its
Python names and offers every candidate operation; the serving model's Entity
Classes resolve it when an operation binds the query.
"""

from __future__ import annotations

from typing import Any, cast

import pytest

from parallax.conformance.dormant_position_models import (
    DORMANT_POSITION_COLUMNS,
    Concept,
    Craft,
    Gadget,
    Prototype,
    Sloop,
    Widget,
    Workbench,
)
from parallax.core import (
    MANY_TO_ONE,
    ONE_TO_MANY,
    Attr,
    DomainModel,
    Entity,
    Int32,
    Rel,
    ValueObject,
    attr,
    rel,
)
from parallax.core._execution._read_query import resolve_read_query
from parallax.core.internal.base import InvalidValueError, UsageError
from parallax.core.internal.entity import model_of
from parallax.core.internal.entity._authored_resolver import object_query_node
from parallax.core.internal.entity._expressions import AuthoredQuantifier
from parallax.core.internal.predicate import (
    Comparison,
    FieldSubject,
    Presence,
    Quantifier,
    serialize,
)
from parallax.core.internal.predicate._resolved import (
    CURRENT,
    RelatedObject,
    ResolvedComparison,
    ResolvedNarrow,
    ResolvedNullCheck,
    ResolvedPresence,
    ResolvedQuantifier,
    ResolvedStringMatch,
)
from tests._support.errors import raises_code
from tests._support.query_probes import predicate_node, typed_resolved
from tests._support.snapshot_models import ANIMAL_MODEL, Animal, AnimalOwner, Dog, Pet

_NS = "expression.authoring"


class Note(ValueObject):
    words: Attr[tuple[str, ...]]


class Part(ValueObject):
    sku: Attr[str]
    note: Attr[Note | None]


class Address(ValueObject):
    city: Attr[str]


class Owner(Entity, table="ea_owner", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    manager_id: Attr[int | None]
    name: Attr[str | None] = attr(max_length=16)
    tags: Attr[tuple[str, ...]]
    address: Attr[Address | None]
    manager: Rel[Owner | None] = rel(cardinality=MANY_TO_ONE, join=("manager_id", "id"))
    baskets: Rel[tuple[Basket, ...]] = rel(reverse_of="owner")


class Basket(Entity, table="ea_basket", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    owner_id: Attr[int | None]
    holder_id: Attr[int | None]
    tags: Attr[tuple[str, ...]]
    marks: Attr[tuple[int, ...]] = attr(type=Int32)
    parts: Attr[tuple[Part, ...]]
    owner: Rel[Owner | None] = rel(cardinality=MANY_TO_ONE, join=("owner_id", "id"))


class Holder(Entity, table="ea_holder", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)
    baskets: Rel[tuple[Basket, ...]] = rel(cardinality=ONE_TO_MANY, join=("id", "holder_id"))


class Stranger(Entity, table="ea_stranger", namespace=_NS):
    id: Attr[int] = attr(primary_key=True)


MODEL = DomainModel(Owner, Basket, Holder)
_BASKET = f"{_NS}.Basket"


def _resolved(query: Any) -> Any:
    return typed_resolved(query, MODEL).predicate


def _kind(query: Any) -> str:
    node = predicate_node(query, MODEL)
    assert isinstance(node, Quantifier)
    return node.kind


def test_collections_quantify_and_refuse_whole_value_use() -> None:
    assert _kind(Basket.where(Basket.tags.all(Basket.tags.element == "a"))) == "all"
    assert _kind(Basket.where(Basket.parts.all(Part.sku == "a"))) == "all"
    assert _kind(Holder.where(Holder.baskets.all(Basket.id > 0))) == "all"
    for collection in (Basket.tags, Basket.parts):
        with pytest.raises(TypeError, match="no truth value"):
            bool(collection)
    with raises_code(
        UsageError, "query-expression-invalid", match="many Value Object is not one scalar value"
    ):
        _ = Basket.parts == ()
    with raises_code(
        UsageError, "query-expression-invalid", match="a Value Object is not one scalar value"
    ):
        _ = Part.note != None  # noqa: E711


def test_a_scalar_element_is_read_only_inside_its_own_collections_quantifier() -> None:
    with raises_code(UsageError, "query-path-invalid", match="read only inside"):
        Basket.where(Basket.tags.element == "a")
    with raises_code(UsageError, "query-path-invalid", match="not an element of"):
        Basket.tags.any(Basket.marks.element == 1)
    with raises_code(UsageError, "query-path-invalid", match="not an element of"):
        Basket.parts.any(cast("Any", Basket.tags.element == "a"))
    nested = Basket.tags.any(Basket.marks.any(Basket.marks.element == 1))
    assert isinstance(nested.authored, AuthoredQuantifier)


def test_a_scalar_element_resolves_inside_its_quantifier() -> None:
    resolved = _resolved(Basket.where(Basket.tags.any(Basket.tags.element.starts_with("a"))))
    assert isinstance(resolved, ResolvedQuantifier)
    assert isinstance(resolved.where, ResolvedStringMatch)


def test_a_string_pattern_is_admitted_as_a_string_literal() -> None:
    for known in (
        lambda: Owner.name.starts_with("\ud800"),
        lambda: Basket.tags.element.contains("\ud800"),
        lambda: Part.sku.like(cast("Any", 5)),
    ):
        with raises_code(
            InvalidValueError, "query-expression-invalid", match="developer-input rule violated"
        ):
            known()
    deferred = Basket.where(Basket.owner.name.ends_with("\ud800"))
    with raises_code(
        InvalidValueError, "query-expression-invalid", match="developer-input rule violated"
    ):
        _resolved(deferred)


def test_include_takes_only_include_paths() -> None:
    with pytest.raises(TypeError, match="is not an Include path"):
        Basket.where(Basket.all).include(Basket.tags)  # pyright: ignore[reportArgumentType]
    narrowed = Basket.owner.narrow(Owner)
    assert narrowed == Basket.owner.narrow(Owner)
    assert narrowed != object()
    assert hash(narrowed) == hash(Basket.owner.narrow(Owner))
    assert repr(narrowed).startswith("IncludePath(")
    with pytest.raises(AttributeError):
        _ = narrowed._hidden


def test_a_to_one_relationship_tests_presence() -> None:
    assert predicate_node(Basket.where(Basket.owner.not_exists()), MODEL) == Presence(
        "notExists", f"{_BASKET}.owner"
    )


def test_a_to_one_relationship_matches_its_target_against_one_predicate() -> None:
    matched = Basket.where(Basket.owner.exists(Owner.name == "Ada"))
    assert predicate_node(matched, MODEL) == Presence(
        "exists", f"{_BASKET}.owner", Comparison("eq", FieldSubject("name"), "Ada")
    )
    resolved = _resolved(matched)
    assert isinstance(resolved, ResolvedPresence) and resolved.negated is False
    assert isinstance(resolved.where, ResolvedComparison)
    assert resolved.where.position == CURRENT
    unmatched = _resolved(Basket.where(Basket.owner.not_exists(Owner.name == "Ada")))
    assert isinstance(unmatched, ResolvedPresence) and unmatched.negated is True
    assert unmatched.where == resolved.where


def test_a_match_nests_and_reads_its_own_targets_collections() -> None:
    nested = Basket.where(
        Basket.owner.exists(Owner.manager.exists(Owner.tags.any(Owner.tags.element == "vip")))
    )
    assert serialize(predicate_node(nested, MODEL)) == {
        "exists": {
            "path": f"{_BASKET}.owner",
            "where": {
                "exists": {
                    "path": "manager",
                    "where": {"any": {"path": "tags", "where": {"eq": {"value": "vip"}}}},
                }
            },
        }
    }
    resolved = _resolved(nested)
    assert isinstance(resolved, ResolvedPresence)
    assert isinstance(resolved.where, ResolvedPresence)
    assert isinstance(resolved.where.where, ResolvedQuantifier)


def test_a_match_reads_no_collection_element_from_outside() -> None:
    with raises_code(UsageError, "query-path-invalid", match="not inside a match"):
        Basket.owner.exists(cast("Any", Basket.tags.element == "a"))
    with raises_code(UsageError, "query-path-invalid", match="not inside a match"):
        Basket.owner.manager.not_exists(cast("Any", Basket.tags.element == "a"))


def test_a_deferred_match_resolves_at_the_reached_target() -> None:
    matched = _resolved(Basket.where(Basket.owner.manager.exists(Owner.name == "Ada")))
    assert isinstance(matched, ResolvedPresence)
    assert isinstance(matched.position, RelatedObject)
    assert isinstance(matched.where, ResolvedComparison)
    assert matched.where.position == CURRENT


def test_a_deferred_value_object_presence_takes_no_operand() -> None:
    with raises_code(UsageError, "path-target-kind-mismatch"):
        _resolved(Basket.where(Basket.owner.address.exists(Address.city == "Oslo")))
    with pytest.raises(TypeError):
        Owner.address.exists(Address.city == "Oslo")  # pyright: ignore[reportCallIssue]


def test_a_deferred_continuation_offers_every_candidate_operation() -> None:
    deferred = Basket.owner.name
    with pytest.raises(AttributeError):
        _ = deferred._private
    assert repr(deferred) == f"UnfinishedExpr({_BASKET}.owner.name)"
    assert predicate_node(Basket.where(Basket.owner.tags.any()), MODEL) == Quantifier(
        "any", f"{_BASKET}.owner.tags"
    )


@pytest.mark.parametrize(
    ("predicate", "resolved_type"),
    [
        pytest.param(Basket.owner.name.is_null(), ResolvedNullCheck, id="is-null"),
        pytest.param(Basket.owner.name.is_not_null(), ResolvedNullCheck, id="is-not-null"),
        pytest.param(Basket.owner.name.like("A%"), ResolvedStringMatch, id="string"),
        pytest.param(Basket.owner.name == "Ada", ResolvedComparison, id="comparison"),
    ],
)
def test_a_deferred_scalar_operation_resolves_at_the_related_position(
    predicate: Any, resolved_type: type
) -> None:
    resolved = _resolved(Basket.where(predicate))
    assert isinstance(resolved, resolved_type)
    assert isinstance(resolved.position, RelatedObject)


@pytest.mark.parametrize(
    "predicate",
    [
        pytest.param(
            Basket.owner.tags.all(Basket.owner.tags.element == "a"), id="all-over-elements"
        ),
        pytest.param(Basket.owner.tags.none(), id="bare-none"),
        pytest.param(Basket.owner.tags.any(), id="bare-any"),
    ],
)
def test_a_deferred_quantifier_resolves_over_the_related_collection(predicate: Any) -> None:
    resolved = _resolved(Basket.where(predicate))
    assert isinstance(resolved, ResolvedQuantifier)
    assert isinstance(resolved.position, RelatedObject)


def test_deferred_presence_and_subtype_tests_resolve_at_the_reached_target() -> None:
    present = _resolved(Basket.where(Basket.owner.address.exists()))
    absent = _resolved(Basket.where(Basket.owner.manager.not_exists()))
    narrowed = _resolved(Basket.where(Basket.owner.manager.is_a(Owner)))
    assert isinstance(present, ResolvedPresence) and present.negated is False
    assert isinstance(absent, ResolvedPresence) and absent.negated is True
    assert isinstance(narrowed, ResolvedNarrow)
    assert isinstance(narrowed.target, RelatedObject)


def test_a_deferred_element_bound_to_a_relationship_is_outside_any_scalar_scope() -> None:
    query = Basket.where(Basket.owner.baskets.any(Basket.owner.baskets.element == 1))
    with raises_code(UsageError, "predicate-subject-outside-scope"):
        _resolved(query)


def test_a_value_object_field_is_read_only_from_its_element() -> None:
    with raises_code(UsageError, "predicate-subject-outside-scope"):
        _resolved(Basket.where(cast("Any", Part.sku == "a")))


def test_a_class_the_serving_model_does_not_compose_is_refused() -> None:
    query = Holder.where(Holder.baskets.any(cast("Any", Stranger.id == 1)))
    with pytest.raises(ValueError, match="names no declared entity"):
        _resolved(query)


def test_the_export_never_respells_another_class_as_the_bound_entity() -> None:
    # Inside `Holder.baskets` only paths applicable to a basket are relative;
    # `Holder.id` there is refused by the export exactly as by resolution.
    own = predicate_node(Holder.where(Holder.baskets.any(Basket.id == 1)), MODEL)
    assert serialize(own)["any"]["where"] == {"eq": {"path": "id", "value": 1}}  # type: ignore[index] - the exported document's shape
    outer = Holder.where(Holder.baskets.any(cast("Any", Holder.id == 1)))
    with pytest.raises(UsageError) as exported:
        predicate_node(outer, MODEL)
    with pytest.raises(UsageError) as resolved:
        _resolved(outer)
    assert exported.value.code == resolved.value.code


def test_a_target_local_narrow_exports_its_reached_entitys_paths_relative() -> None:
    narrowed = predicate_node(
        Basket.where(Basket.owner.is_a(Owner, where=Owner.name == "Ada")), MODEL
    )
    assert serialize(narrowed) == {
        "narrow": {
            "path": f"{_BASKET}.owner",
            "to": [f"{_NS}.Owner"],
            "operand": {"eq": {"path": "name", "value": "Ada"}},
        }
    }


def _wire_accepts(query: Any, model: DomainModel) -> dict[str, object]:
    node = object_query_node(query, model)
    resolve_read_query(node, model=model_of(model))
    return serialize(node.predicate)


def test_an_ancestor_receiver_exports_relative_to_the_scope_it_binds() -> None:
    ancestor = AnimalOwner.where(AnimalOwner.pets.any(Animal.name == "Ada"))
    inherited = AnimalOwner.where(AnimalOwner.pets.any(Pet.name == "Ada"))
    for query in (ancestor, inherited):
        assert _wire_accepts(query, ANIMAL_MODEL)["any"]["where"] == {  # type: ignore[index] - the exported document's shape
            "eq": {"path": "name", "value": "Ada"}
        }


def test_an_ancestor_receiver_inside_a_narrowing_exports_relative() -> None:
    query = AnimalOwner.where(
        AnimalOwner.animals.any(Animal.is_a(Dog, where=Pet.license_id == "x"))
    )
    narrowed = _wire_accepts(query, ANIMAL_MODEL)["any"]["where"]  # type: ignore[index] - the exported document's shape
    assert narrowed["narrow"]["operand"] == {"eq": {"path": "licenseId", "value": "x"}}


@pytest.mark.parametrize(
    ("query", "model", "code"),
    [
        pytest.param(
            Basket.where(Basket.owner.is_a(Owner, where=cast("Any", Basket.id == 1))),
            MODEL,
            "predicate-subject-outside-scope",
            id="member-of-another-family-under-a-target-narrow",
        ),
        pytest.param(
            AnimalOwner.where(AnimalOwner.animals.any(cast("Any", Pet.license_id == "x"))),
            ANIMAL_MODEL,
            "subtype-attribute-outside-narrow-scope",
            id="member-of-a-subtype",
        ),
        pytest.param(
            AnimalOwner.where(AnimalOwner.animals.any(cast("Any", Pet.is_a(Dog)))),
            ANIMAL_MODEL,
            "subtype-attribute-outside-narrow-scope",
            id="subtype-test-from-a-subtype",
        ),
        pytest.param(
            AnimalOwner.where(AnimalOwner.animals.any(cast("Any", AnimalOwner.is_a(Dog)))),
            ANIMAL_MODEL,
            "attribute-outside-active-position",
            id="subtype-test-from-another-family",
        ),
        pytest.param(
            Workbench.where(Workbench.prototypes.any(cast("Any", Workbench.id == 1))),
            DORMANT_POSITION_COLUMNS,
            "predicate-subject-outside-scope",
            id="member-of-another-family-where-no-concrete-is-bound",
        ),
        pytest.param(
            Workbench.where(Workbench.concept.exists(cast("Any", Workbench.id == 1))),
            DORMANT_POSITION_COLUMNS,
            "predicate-subject-outside-scope",
            id="member-of-another-family-in-a-match-of-no-concrete",
        ),
    ],
)
def test_a_receiver_outside_the_bound_position_is_refused_by_resolution_and_export(
    query: Any, model: DomainModel, code: str
) -> None:
    with pytest.raises(UsageError) as exported:
        object_query_node(query, model)
    with pytest.raises(UsageError) as resolved:
        typed_resolved(query, model)
    assert exported.value.code == resolved.value.code == code


@pytest.mark.parametrize(
    ("query", "path"),
    [
        (Workbench.where(Workbench.prototypes.any(Prototype.draft == "x")), "draft"),
        (Workbench.where(Workbench.prototype.exists(Gadget.label == "x")), "label"),
        (Workbench.where(Workbench.prototype.exists(cast("Any", Widget.spin == 1))), "spin"),
        (Workbench.where(Workbench.concepts.any(Craft.label == "x")), "label"),
        (Workbench.where(Workbench.concept.exists(Concept.sketch == "x")), "sketch"),
        (Workbench.where(Workbench.concept.exists(cast("Any", Sloop.hull == "x"))), "hull"),
    ],
)
def test_a_target_with_no_concrete_subtype_reads_the_members_of_its_family(
    query: Any, path: str
) -> None:
    (scope,) = _wire_accepts(query, DORMANT_POSITION_COLUMNS).values()
    assert cast("Any", scope)["where"]["eq"]["path"] == path


def test_a_query_over_an_entity_the_serving_model_lacks_has_no_export() -> None:
    with raises_code(UsageError, "query-expression-invalid", match="declares no such Entity"):
        object_query_node(Stranger.where(Stranger.id == 1), MODEL)
