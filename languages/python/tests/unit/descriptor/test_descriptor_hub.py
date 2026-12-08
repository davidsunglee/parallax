"""The six public doors of ``parallax.descriptor``
(`declarations.md` "Descriptor and metadata boundary").

The three ``domain_model_from_*`` doors converge on one sealed fixed-source
``DomainModel`` and share a
fixed phase order — syntax, schema, value, then every semantic model rule as a
``MetamodelValidationError`` inside the same call. The three export doors run the
same conversion over a class-backed or a descriptor-backed model. These pin the
door-level contracts the private ingestion, adaptation, and export modules are
already tested through: which phase each door can fail in, that text input is
accepted as ``str`` or UTF-8 ``bytes``, that repeated document results are
structurally equal and repeated text results byte-identical, and that both
frontends export the same canonical document.
"""

from __future__ import annotations

import json
from collections.abc import Callable, Mapping
from enum import IntEnum
from typing import cast

import pytest
import yaml

from parallax.core import (
    MANY_TO_ONE,
    Attr,
    DomainModel,
    Entity,
    InternalError,
    Rel,
    UsageError,
    attr,
    index,
    rel,
)
from parallax.core.internal.entity import model_of
from parallax.core.internal.model_formation import MetamodelValidationError
from parallax.descriptor import (
    DescriptorError,
    domain_model_from_document,
    domain_model_from_json,
    domain_model_from_yaml,
    export_document,
    export_json,
    export_yaml,
)
from parallax.descriptor import _hub as hub_module
from tests._support.errors import raises_code

_YAML = """
entities:
  - name: Author
    namespace: bookshop
    table: author
    attributes:
      - name: id
        type: int64
        primaryKey: true
      - name: name
        type: string
        maxLength: 200
    relationships:
      - name: books
        reverseOf: Book.author
  - name: Book
    namespace: bookshop
    table: book
    attributes:
      - name: id
        type: int64
        primaryKey: true
      - name: title
        type: string
      - name: authorId
        type: int64
        column: authorId
    relationships:
      - name: author
        cardinality: many-to-one
        join:
          source: authorId
          target: { entity: Author, attribute: id }
    indices:
      - name: book_author_id
        attributes: [authorId]
"""


def _document() -> Mapping[str, object]:
    return cast("Mapping[str, object]", yaml.safe_load(_YAML))


def _class_backed() -> tuple[DomainModel, type]:
    """The same model as classes, with one of its Entity Classes.

    Declared per call rather than at module scope so each caller's assertions
    are about its own class objects: a class may be composed into any number of
    Domain Models, so sharing them would let one case's model answer another's
    lookup.
    """

    class Author(Entity, table="author", namespace="bookshop"):
        id: Attr[int] = attr(primary_key=True)
        name: Attr[str] = attr(max_length=200)
        books: Rel[tuple[Book, ...]] = rel(reverse_of="author")

    class Book(
        Entity,
        table="book",
        namespace="bookshop",
        indices=(index("book_author_id", "author_id"),),
    ):
        id: Attr[int] = attr(primary_key=True)
        title: Attr[str] = attr()
        author_id: Attr[int] = attr(name="authorId", column="authorId")
        author: Rel[Author] = rel(cardinality=MANY_TO_ONE, join=("author_id", "id"))

    return DomainModel(Author, Book), Author


# --------------------------------------------------------------------------- #
# The three doors agree, and each yields a sealed Domain Model.                #
# --------------------------------------------------------------------------- #
def test_every_door_yields_the_same_sealed_model() -> None:
    document = _document()
    built_models = [
        domain_model_from_document(document),
        domain_model_from_json(json.dumps(document)),
        domain_model_from_yaml(_YAML),
    ]
    exported = [export_document(model) for model in built_models]
    assert exported[0] == exported[1] == exported[2]
    for built in built_models:
        assert built.entity("bookshop.Author").identity.name == "Author"
        assert [entity.identity.canonical for entity in built.entities] == [
            "bookshop.Author",
            "bookshop.Book",
        ]


def test_numeric_descriptor_ingests_and_round_trips_through_every_export() -> None:
    document = {
        "entity": {
            "name": "Price",
            "table": "price",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "amount", "type": "numeric(12,2)"},
            ],
        }
    }
    from_document = domain_model_from_document(document)
    from_json = domain_model_from_json(json.dumps(document))
    from_yaml = domain_model_from_yaml(yaml.safe_dump(document))
    canonical = export_document(from_document)
    assert export_document(from_json) == canonical
    assert export_document(from_yaml) == canonical
    entity = cast("dict[str, object]", canonical["entity"])
    attributes = cast("list[dict[str, object]]", entity["attributes"])
    assert attributes[1]["type"] == "numeric(12,2)"
    assert export_document(domain_model_from_json(export_json(from_document))) == canonical
    assert export_document(domain_model_from_yaml(export_yaml(from_document))) == canonical


class _Width(IntEnum):
    SKU = 50


@pytest.mark.parametrize("length", [50.0, 2_147_483_647.0, _Width.SKU], ids=repr)
def test_an_integral_max_length_exports_as_a_plain_integer(length: float) -> None:
    document = {
        "entity": {
            "name": "Product",
            "table": "product",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "sku", "type": "string", "maxLength": length},
            ],
        }
    }
    built = domain_model_from_document(document)
    entity = cast("dict[str, object]", export_document(built)["entity"])
    attributes = cast("list[dict[str, object]]", entity["attributes"])
    exported = attributes[1]["maxLength"]
    assert type(exported) is int
    assert exported == length


def test_retired_decimal_descriptor_spelling_fails_schema_validation() -> None:
    document = {
        "entity": {
            "name": "Price",
            "table": "price",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "amount", "type": "decimal(12,2)"},
            ],
        }
    }
    with raises_code(DescriptorError, "descriptor-schema-invalid"):
        domain_model_from_document(document)


def test_a_descriptor_backed_model_composes_no_class() -> None:
    # A descriptor-backed model composes no Entity Class, so a class key names
    # no Entity of it at all — the identity spelling is what it answers.
    _, author_class = _class_backed()
    built = domain_model_from_yaml(_YAML)
    with raises_code(UsageError, "metamodel-entity-not-found"):
        built.entity(author_class)


def test_class_and_descriptor_backed_models_publish_the_same_resolved_metadata() -> None:
    class_backed, _ = _class_backed()
    built = domain_model_from_yaml(_YAML)
    assert len(built.entities) == len(class_backed.entities)
    for described, declared in zip(built.entities, class_backed.entities, strict=True):
        assert (described.identity, described.inheritance, described.parent) == (
            declared.identity,
            declared.inheritance,
            declared.parent,
        )
        for scope in ("declared", "effective"):
            left, right = getattr(described, scope), getattr(declared, scope)
            assert (left.container, left.persistence, left.layout) == (
                right.container,
                right.persistence,
                right.layout,
            )
            assert left.relationships == right.relationships
            assert [a.identity for a in left.attributes] == [a.identity for a in right.attributes]


@pytest.mark.parametrize(
    "door", [export_document, export_json, export_yaml], ids=lambda door: door.__name__
)
def test_an_export_door_refuses_an_accepted_metamodel(door: Callable[..., object]) -> None:
    with pytest.raises(TypeError, match="takes a Domain Model"):
        door(model_of(domain_model_from_yaml(_YAML)))


def test_the_text_doors_accept_utf8_bytes() -> None:
    document = _document()
    assert export_document(
        domain_model_from_json(json.dumps(document).encode())
    ) == export_document(domain_model_from_json(json.dumps(document)))
    assert export_document(domain_model_from_yaml(_YAML.encode())) == export_document(
        domain_model_from_yaml(_YAML)
    )


def test_repeated_document_export_is_structurally_equal_and_freshly_built() -> None:
    built = domain_model_from_yaml(_YAML)
    first, second = export_document(built), export_document(built)
    assert first == second
    assert first is not second
    first["entities"] = []
    assert export_document(built) == second


# --------------------------------------------------------------------------- #
# The fixed phase order.                                                      #
# --------------------------------------------------------------------------- #
def test_undecodable_bytes_fail_as_a_syntax_defect_of_the_declared_format() -> None:
    for door, spelling in ((domain_model_from_json, "json"), (domain_model_from_yaml, "yaml")):
        with raises_code(DescriptorError, "descriptor-invalid-syntax") as caught:
            door(b"\xff\xfe not utf-8")
        assert caught.value.format == spelling
        assert isinstance(caught.value.__cause__, UnicodeDecodeError)


def test_malformed_text_fails_in_the_syntax_phase() -> None:
    with raises_code(DescriptorError, "descriptor-invalid-syntax") as caught:
        domain_model_from_json("{not json")
    assert caught.value.format == "json"
    with raises_code(DescriptorError, "descriptor-invalid-syntax") as caught:
        domain_model_from_yaml("entities: [\n")
    assert caught.value.format == "yaml"


def test_the_document_door_has_no_syntax_phase() -> None:
    # Schema validation is its first gate, so a document that would be a syntax
    # failure as text is simply a schema failure here.
    with raises_code(DescriptorError, "descriptor-schema-invalid") as caught:
        domain_model_from_document(cast("Mapping[str, object]", {"entity": "not a mapping"}))
    assert caught.value.format is None


def test_a_schema_valid_but_unconstructible_value_fails_in_the_value_phase() -> None:
    text = _YAML.replace("type: string\n        maxLength: 200", "type: numeric(0,9)")
    with raises_code(DescriptorError, "descriptor-value-invalid") as caught:
        domain_model_from_yaml(text)
    assert [v.rule for v in caught.value.violations] == ["type-spelling-invalid"]


def test_a_nested_value_object_spelling_fails_in_the_value_phase_at_its_own_path() -> None:
    document = {
        "entity": {
            "name": "Customer",
            "table": "customer",
            "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            "valueObjects": [
                {
                    "name": "contact",
                    "valueObjects": [
                        {
                            "name": "phone",
                            "attributes": [{"name": "number", "type": "numeric(2,5)"}],
                        }
                    ],
                }
            ],
        }
    }
    with raises_code(DescriptorError, "descriptor-value-invalid") as caught:
        domain_model_from_document(document)
    assert [(v.path, v.rule) for v in caught.value.violations] == [
        (
            ("entity", "valueObjects", 0, "valueObjects", 0, "attributes", 0, "type"),
            "type-spelling-invalid",
        )
    ]


def test_a_model_value_refusing_construction_fails_in_the_value_phase_naming_its_entity() -> None:
    # A qualified reference with an empty namespace passes the schema, and the
    # Entity Identity it denotes refuses construction.
    text = _YAML.replace(
        "target: { entity: Author, attribute: id }", "target: { entity: .Author, attribute: id }"
    )
    with raises_code(
        DescriptorError,
        "descriptor-value-invalid",
        match=r"entity 'bookshop\.Book': an Entity namespace",
    ) as caught:
        domain_model_from_yaml(text)
    assert caught.value.violations == ()
    assert isinstance(caught.value.__cause__, ValueError)


def test_a_semantic_model_rule_fails_last_and_is_not_a_descriptor_error() -> None:
    # An unresolvable relationship target is a Model Formation concern, so it
    # survives every ingestion phase and fails inside the same call as the
    # representation-independent error — never as a `DescriptorError`.
    text = _YAML.replace(
        "target: { entity: Author, attribute: id }", "target: { entity: Ghost, attribute: id }"
    )
    with pytest.raises(MetamodelValidationError) as caught:
        domain_model_from_yaml(text)
    assert not isinstance(caught.value, DescriptorError)


@pytest.mark.parametrize("door", ["document", "json", "yaml"])
def test_schema_valid_join_type_mismatch_reaches_shared_formation(door: str) -> None:
    text = _YAML.replace(
        "name: authorId\n        type: int64", "name: authorId\n        type: int32"
    )
    document = cast("Mapping[str, object]", yaml.safe_load(text))
    with pytest.raises(MetamodelValidationError) as failure:
        if door == "document":
            domain_model_from_document(document)
        elif door == "json":
            domain_model_from_json(json.dumps(document))
        else:
            domain_model_from_yaml(text)
    assert not isinstance(failure.value, DescriptorError)
    assert [issue.code for issue in failure.value.issues] == ["relationship-join-type-mismatch"]


# --------------------------------------------------------------------------- #
# Temporal endpoint names are reserved whatever the Temporality Profile.       #
# --------------------------------------------------------------------------- #
_TEMPORAL_ENDPOINT_NAMES = ("validStart", "validEnd", "txStart", "txEnd")


def _ledger(
    temporality: str | None = None, *, extra: Mapping[str, object] | None = None
) -> dict[str, object]:
    entity: dict[str, object] = {
        "name": "Ledger",
        "table": "ledger",
        "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
    }
    if temporality is not None:
        entity["temporality"] = temporality
    entity.update(extra or {})
    return {"entity": entity}


def _with_attribute(document: dict[str, object], name: str) -> dict[str, object]:
    entity = cast("dict[str, list[object]]", document["entity"])
    entity["attributes"].append({"name": name, "type": "timestamp"})
    return document


def _formation_codes(document: Mapping[str, object]) -> list[str]:
    with pytest.raises(MetamodelValidationError) as caught:
        domain_model_from_document(document)
    assert not isinstance(caught.value, DescriptorError)
    return [issue.code for issue in caught.value.issues]


@pytest.mark.parametrize("name", _TEMPORAL_ENDPOINT_NAMES)
def test_a_non_temporal_descriptor_attribute_may_not_bear_an_endpoint_name(name: str) -> None:
    document = _with_attribute(_ledger(), name)
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


@pytest.mark.parametrize("name", ["validStart", "validEnd"])
def test_a_transaction_time_descriptor_attribute_may_not_bear_a_valid_time_name(
    name: str,
) -> None:
    # The profile derives no Valid-Time endpoint, so ingestion's duplicate-endpoint
    # rule does not apply; the name still belongs to the framework.
    document = _with_attribute(_ledger("transaction-time"), name)
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


@pytest.mark.parametrize(
    ("temporality", "name"),
    [("transaction-time", "txStart"), ("bitemporal", "validEnd"), ("bitemporal", "txEnd")],
)
def test_authoring_a_derived_endpoint_stays_an_ingestion_value_defect(
    temporality: str, name: str
) -> None:
    document = _with_attribute(_ledger(temporality), name)
    with raises_code(DescriptorError, "descriptor-value-invalid") as caught:
        domain_model_from_document(document)
    assert [v.rule for v in caught.value.violations] == ["temporal-attribute-declared"]


def test_a_subtype_s_profile_derives_no_endpoint_its_attributes_could_repeat() -> None:
    # The subtype's profile is its root's to declare, so `txStart` is an
    # ordinary authored name that formation reserves.
    document = {
        "entities": [
            {
                "name": "Animal",
                "table": "animal",
                "inheritance": {
                    "role": "root",
                    "strategy": "table-per-hierarchy",
                    "tag": {"column": "kind"},
                },
                "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            },
            {
                "name": "Dog",
                "temporality": "transaction-time",
                "inheritance": {"role": "concrete-subtype", "parent": "Animal", "tagValue": "dog"},
                "attributes": [{"name": "txStart", "type": "timestamp"}],
            },
        ]
    }
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


def test_a_non_temporal_descriptor_relationship_may_not_bear_an_endpoint_name() -> None:
    document = {
        "entities": [
            {
                "name": "Owner",
                "table": "owner",
                "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            },
            {
                "name": "Lot",
                "table": "lot",
                "attributes": [
                    {"name": "id", "type": "int64", "primaryKey": True},
                    {"name": "ownerId", "type": "int64"},
                ],
                "relationships": [
                    {
                        "name": "validEnd",
                        "cardinality": "many-to-one",
                        "join": {
                            "source": "ownerId",
                            "target": {"entity": "Owner", "attribute": "id"},
                        },
                    }
                ],
            },
        ]
    }
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


def test_a_non_temporal_descriptor_value_object_may_not_bear_an_endpoint_name() -> None:
    document = _ledger(
        extra={
            "valueObjects": [
                {"name": "txEnd", "attributes": [{"name": "opened", "type": "timestamp"}]}
            ]
        }
    )
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


def test_a_descriptor_subtype_of_a_temporal_root_may_not_bear_an_endpoint_name() -> None:
    document = {
        "entities": [
            {
                "name": "Account",
                "table": "account",
                "temporality": "transaction-time",
                "inheritance": {
                    "role": "root",
                    "strategy": "table-per-hierarchy",
                    "tag": {"column": "kind"},
                },
                "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
            },
            {
                "name": "Savings",
                "inheritance": {
                    "role": "concrete-subtype",
                    "parent": "Account",
                    "tagValue": "savings",
                },
                "attributes": [{"name": "txStart", "type": "timestamp", "nullable": True}],
            },
        ]
    }
    assert _formation_codes(document) == ["metamodel-temporal-member-reserved"]


@pytest.mark.parametrize("temporality", [None, "transaction-time", "bitemporal"])
def test_a_nested_descriptor_value_object_member_may_bear_an_endpoint_name(
    temporality: str | None,
) -> None:
    document = _ledger(
        temporality,
        extra={
            "valueObjects": [
                {
                    "name": "audit",
                    "attributes": [
                        {"name": name, "type": "timestamp"} for name in _TEMPORAL_ENDPOINT_NAMES
                    ],
                }
            ]
        },
    )
    model = domain_model_from_document(document)
    assert [entity.identity.name for entity in model.entities] == ["Ledger"]


# --------------------------------------------------------------------------- #
# Export over both frontends.                                                 #
# --------------------------------------------------------------------------- #
def test_both_frontends_export_the_same_canonical_document() -> None:
    class_backed, _ = _class_backed()
    exported = export_document(class_backed)
    assert exported == export_document(domain_model_from_yaml(_YAML))
    entities = cast("list[dict[str, object]]", exported["entities"])
    book = next(entity for entity in entities if entity["name"] == "Book")
    attributes = cast("list[dict[str, object]]", book["attributes"])
    author_id = next(attribute for attribute in attributes if attribute["name"] == "authorId")
    assert author_id["column"] == "authorId"


def test_exported_text_is_byte_identical_on_repeat_and_re_ingests() -> None:
    built = domain_model_from_yaml(_YAML)
    as_json, as_yaml = export_json(built), export_yaml(built)
    assert (export_json(built), export_yaml(built)) == (as_json, as_yaml)
    assert export_document(domain_model_from_json(as_json)) == export_document(built)
    assert export_document(domain_model_from_yaml(as_yaml)) == export_document(built)


def test_yaml_export_round_trips_a_next_line_character_in_free_text_names() -> None:
    document = {
        "entities": [
            {
                "name": "Author",
                "namespace": "bookshop",
                "table": "auth\x85or",
                "attributes": [
                    {"name": "id", "type": "int64", "primaryKey": True, "column": "i\x85d"}
                ],
            }
        ]
    }
    built = domain_model_from_document(document)
    assert export_document(domain_model_from_yaml(export_yaml(built))) == export_document(built)


def test_export_reads_a_json_compatible_tree_of_ordinary_containers() -> None:
    document = export_document(domain_model_from_yaml(_YAML))
    assert type(document) is dict
    entities = document["entities"]
    assert type(entities) is list
    assert all(type(entity) is dict for entity in cast("list[object]", entities))
    assert json.loads(json.dumps(document)) == document


@pytest.mark.parametrize(
    ("door", "serializer", "target"),
    [(export_json, "json", "json"), (export_yaml, "yaml", "yaml")],
)
def test_a_serialization_defect_surfaces_as_an_export_error_with_no_partial_output(
    monkeypatch: pytest.MonkeyPatch,
    door: Callable[[DomainModel], str],
    serializer: str,
    target: str,
) -> None:
    # Export renews no validation, so the only way a text door can fail is an
    # implementation defect in the serializer it composes. Inducing one is the
    # only way to reach that boundary.
    built = domain_model_from_yaml(_YAML)
    before = export_document(built)

    class _Broken:
        @staticmethod
        def dumps(*_args: object, **_kwargs: object) -> str:
            raise TypeError("induced serialization defect")

        dump = dumps

    monkeypatch.setattr(hub_module, serializer, _Broken)
    with raises_code(InternalError, "descriptor-export-failed") as caught:
        door(built)
    assert caught.value.args[1].startswith(f"[{target}] ")
    assert isinstance(caught.value.__cause__, TypeError)
    assert not isinstance(caught.value, DescriptorError)
    monkeypatch.undo()
    assert export_document(built) == before
