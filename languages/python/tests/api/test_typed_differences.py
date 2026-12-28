"""What the Typed form does instead of stating an input the corpus refuses.

Each case here is `unreachable` in the Typed form, and each expression is the
nearest public spelling of its input. `test_object_query_no_drift` and
`test_write_no_drift` hold the refusals whose corpus rule they also classify.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Generator
from contextlib import contextmanager
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest
from pydantic import ValidationError

from parallax.conformance import engine
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance.class_models import MODELS
from parallax.conformance.dormant_position_models import Concept, Prototype, Sloop, Widget
from parallax.conformance.predicate_models import Basket
from parallax.conformance.read_models import (
    CardPayment,
    CashPayment,
    Magazine,
    Payment,
)
from parallax.conformance.story_models import (
    ORDERS_MODEL,
    Account,
    Order,
    Position,
    Wallet,
)
from parallax.conformance.value_type_models import ColumnsCollectionTwinItem
from parallax.conformance.vo_models import (
    Contact,
    ContactAddress,
    ContactGeo,
    ContactPoint,
    Customer,
)
from parallax.core import Attr, DomainModel, EditError, Entity, ObjectQuery, attr
from parallax.core.internal.base import InvalidValueError, UsageError
from parallax.core.internal.entity import AttributeAssignment
from parallax.snapshot import Database, ScopedDatabase
from tests._support import snapshot_models as sm
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_fixtures
from tests._support.errors import raises_code
from tests._support.query_probes import canonical_document, predicate_document
from tests._support.root_ownership import own_root

_ITEM = ColumnsCollectionTwinItem
_INSTANT = dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
_ADDRESS = ContactAddress(
    street="1 Main St",
    city="Oslo",
    geo=ContactGeo(country="NO", point=ContactPoint(lat=59.9, lon=10.7)),
)


@contextmanager
def _without_database_calls(case_id: str, profile_run: Any) -> Generator[ScopedDatabase]:
    case = corpus_case(case_id)
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    observed = LifecycleObservation()
    yield own_root(
        Database.connect(
            profile_run.port,
            MODELS[Path(case.model).stem],
            lifecycle_provider=observed.provider,
            binding=TEST_BINDING,
        )
    ).using_database_login()
    assert observed.database_calls == 0


def _constructed(cls: type[Any], **members: object) -> Callable[[], object]:
    return lambda: cls(**members)


@pytest.mark.parametrize(
    ("error", "attempt"),
    [
        pytest.param(
            AttributeError, lambda: cast("Any", Customer).contact, id="m-value-object-034"
        ),
        pytest.param(
            TypeError,
            lambda: Customer.where(Customer.all).include(cast("Any", Customer.address)),
            id="m-value-object-035",
        ),
        pytest.param(
            AttributeError, lambda: cast("Any", Customer.address).any(), id="m-value-object-036"
        ),
        pytest.param(
            AttributeError, lambda: cast("Any", _ITEM.counts).asc(), id="m-object-query-010"
        ),
        pytest.param(UsageError, lambda: Order.name.is_null(), id="m-predicate-050"),
        pytest.param(UsageError, lambda: _ITEM.tags == "urgent", id="m-predicate-052"),
        pytest.param(UsageError, lambda: _ITEM.detail.labels == "x", id="m-predicate-053"),
        pytest.param(AttributeError, lambda: Customer.address.phones.type, id="m-predicate-054"),
        pytest.param(
            UsageError, lambda: _ITEM.where(_ITEM.tags.element == "urgent"), id="m-predicate-056"
        ),
        pytest.param(TypeError, lambda: cast("Any", Order.items.exists)(), id="m-predicate-058"),
        pytest.param(
            TypeError,
            lambda: Customer.address.geo.exists(Customer.address.geo.country == "US"),
            id="m-predicate-107",
        ),
        pytest.param(TypeError, lambda: ~cast("Any", Order.all), id="m-predicate-023"),
    ],
)
def test_a_query_step_no_class_offers_is_refused_while_the_query_is_written(
    error: type[Exception], attempt: Callable[[], object]
) -> None:
    with pytest.raises(error):
        attempt()


def test_an_attribute_without_a_direction_is_no_sort_key() -> None:
    query = Order.where(Order.all)
    with pytest.raises(AttributeError):
        query.order_by(cast("Any", Order.sku))
    assert canonical_document(query.order_by(Order.sku.asc()), ORDERS_MODEL)["orderBy"] == [
        {"attr": "parallax.compatibility.Order.sku", "direction": "asc"}
    ]


class _ArchiveVariant(Entity, name="SharedVariant", namespace="archive", table="archive_shared"):
    id: Attr[int] = attr(primary_key=True)
    archive_label: Attr[str] = attr(max_length=16)


class _CatalogVariant(Entity, name="SharedVariant", namespace="catalog", table="catalog_shared"):
    id: Attr[int] = attr(primary_key=True)
    catalog_label: Attr[str] = attr(max_length=16)


@pytest.mark.parametrize(
    ("query", "model", "path"),
    [
        pytest.param(
            _ArchiveVariant.where(_ArchiveVariant.archive_label == "A-1"),
            DomainModel(_ArchiveVariant, _CatalogVariant),
            "archive.SharedVariant.archiveLabel",
            id="m-predicate-048",
        ),
        pytest.param(
            sm.Animal.where(cast("Any", sm.Dog.name == "Rex")),
            sm.ANIMAL_MODEL,
            "parallax.compatibility.Animal.name",
            id="m-predicate-049",
        ),
    ],
)
def test_a_member_names_the_entity_that_declares_it(
    query: ObjectQuery[Any, Any], model: DomainModel, path: str
) -> None:
    comparison = cast("dict[str, object]", predicate_document(query, model)["eq"])
    assert comparison["path"] == path


@pytest.mark.parametrize(
    ("case_id", "query", "code"),
    [
        pytest.param(
            "m-predicate-057",
            Order.where(Order.items.any(cast("Any", Order.name == "Ada"))),
            "attribute-outside-active-position",
            id="m-predicate-057",
        ),
        pytest.param(
            "m-predicate-108",
            Basket.where(Basket.owner.exists(cast("Any", Basket.label == "one"))),
            "attribute-outside-active-position",
            id="m-predicate-108",
        ),
        pytest.param(
            "m-temporal-read-024",
            Position.where(Position.all),
            "query-clause-invalid",
            id="m-temporal-read-024",
        ),
    ],
)
def test_a_read_refuses_a_query_by_a_rule_of_its_own(
    case_id: str, query: ObjectQuery[Any, Any], code: str, profile_run: Any
) -> None:
    with _without_database_calls(case_id, profile_run) as db, raises_code(UsageError, code):
        db.find(query)


@pytest.mark.parametrize(
    ("error", "member", "construct"),
    [
        pytest.param(
            ValidationError,
            "id",
            _constructed(CardPayment, amount=Decimal("200.00"), card_network="Visa"),
            id="m-inheritance-089",
        ),
        pytest.param(
            ValidationError,
            "version",
            _constructed(Account, id=7, owner="Newton", balance=Decimal("5.00"), version=1),
            id="m-unit-work-099",
        ),
        pytest.param(
            ValidationError,
            "street",
            _constructed(ContactAddress, street=42, city="Oslo", geo=_ADDRESS.geo),
            id="m-value-object-043",
        ),
        pytest.param(
            ValidationError,
            "name",
            _constructed(Contact, id=1, address=_ADDRESS),
            id="m-value-object-069",
        ),
        pytest.param(
            ValidationError,
            "id",
            _constructed(Contact, id="five", name="Acme", address=_ADDRESS),
            id="m-value-object-070",
        ),
        pytest.param(
            TypeError,
            "address",
            _constructed(Contact, id=1, name="Acme", address="1 Main St"),
            id="m-value-object-071",
        ),
        pytest.param(
            TypeError,
            "phones",
            _constructed(
                ContactAddress, street="1 Main St", city="Oslo", geo=_ADDRESS.geo, phones="555"
            ),
            id="m-value-object-072",
        ),
        pytest.param(
            TypeError,
            "phones",
            _constructed(
                ContactAddress, street="1 Main St", city="Oslo", geo=_ADDRESS.geo, phones=("555",)
            ),
            id="m-value-object-073",
        ),
    ],
)
def test_a_malformed_instance_is_refused_at_construction(
    error: type[Exception], member: str, construct: Callable[[], object]
) -> None:
    with pytest.raises(error, match=member):
        construct()


@pytest.mark.parametrize(
    "undeclared",
    [
        pytest.param({"tendered": Decimal("25.00")}, id="m-inheritance-086"),
        pytest.param({"tagValue": "card"}, id="m-inheritance-087"),
        pytest.param({"_type": "parallax.compatibility.CardPayment"}, id="m-inheritance-169"),
    ],
)
def test_an_instance_carries_no_member_its_class_does_not_declare(
    undeclared: dict[str, object],
) -> None:
    declared: dict[str, Any] = {"id": 10, "amount": Decimal("200.00"), "card_network": "Visa"}
    assert cast("Any", CardPayment)(**declared, **undeclared) == CardPayment(**declared)


def test_an_abstract_position_drops_the_member_and_is_refused_as_a_target(
    profile_run: Any,
) -> None:
    # `m-inheritance-088`
    amount = Decimal("200.00")
    payment = cast("Any", Payment)(id=10, amount=amount, cardNetwork="Visa")
    assert payment == Payment(id=10, amount=amount)
    with (
        _without_database_calls("m-inheritance-088", profile_run) as db,
        raises_code(UsageError, "abstract-write-target"),
    ):
        db.transact(lambda tx: tx.insert(payment))


@pytest.mark.parametrize(
    ("case_id", "instance", "assignment"),
    [
        pytest.param(
            "m-inheritance-131",
            CardPayment(id=10, amount=Decimal("200.00"), card_network="Visa"),
            CashPayment.tendered.set(Decimal("25.00")),
            id="m-inheritance-131",
        ),
        pytest.param(
            "m-inheritance-189",
            Widget(id=10, label="spinner", workbench_id=None),
            Prototype.draft.set("preliminary"),
            id="m-inheritance-189",
        ),
        pytest.param(
            "m-inheritance-190",
            Sloop(id=10, label="cutter", workbench_id=None),
            Concept.sketch.set("preliminary"),
            id="m-inheritance-190",
        ),
    ],
)
def test_an_assignment_naming_another_classs_member_is_refused(
    case_id: str, instance: Entity, assignment: AttributeAssignment[Any], profile_run: Any
) -> None:
    with (
        _without_database_calls(case_id, profile_run) as db,
        raises_code(UsageError, "write-instruction-invalid"),
    ):
        db.transact(lambda tx: tx.amend(tx.insert(instance), assignment))


@pytest.mark.parametrize(
    "assign",
    [
        pytest.param(lambda: Account.version.set(2), id="m-concurrency-044"),
        pytest.param(lambda: Position.tx_start.set(_INSTANT), id="m-temporal-write-086"),
        pytest.param(lambda: Position.tx_end.set(_INSTANT), id="m-temporal-write-087"),
        pytest.param(lambda: Position.valid_start.set(_INSTANT), id="m-temporal-write-088"),
        pytest.param(lambda: Position.valid_end.set(_INSTANT), id="m-temporal-write-089"),
    ],
)
def test_no_assignment_names_a_framework_owned_member(assign: Callable[[], object]) -> None:
    with raises_code(EditError, "edit-rejected") as caught:
        assign()
    assert caught.value.codes == {"edit-framework-owned"}


def test_a_native_value_outside_its_type_is_refused_as_a_value() -> None:
    # `m-pk-gen-024` and `m-unit-work-098`
    with raises_code(EditError, "edit-rejected"):
        Account.balance.set(cast("Any", {"increment": 5}))
    with raises_code(EditError, "edit-rejected"):
        Account.balance.set(Decimal("99999999999999999999.00"))
    # `m-predicate-write-014` and `m-predicate-write-063`
    with raises_code(EditError, "edit-rejected"):
        _ITEM.counts.set(cast("Any", (5, "6")))
    with raises_code(EditError, "edit-rejected"):
        Customer.address.set(cast("Any", {"street": 1, "city": "Oslo"}))


def test_a_native_integer_is_a_numeric_value() -> None:
    # `m-predicate-write-062` refuses the JSON number 7 where a decimal string is owed.
    assert Wallet.balance.set(cast("Any", 7)).value == Decimal(7)


def test_a_constructed_value_outside_its_type_is_refused_by_the_write(profile_run: Any) -> None:
    # `m-value-object-075`
    with (
        _without_database_calls("m-value-object-075", profile_run) as db,
        raises_code(InvalidValueError, "write-value-type-mismatch"),
    ):
        db.transact(lambda tx: tx.insert(Contact(id=2**63, name="Acme", address=_ADDRESS)))


def test_a_target_write_without_its_key_is_refused(profile_run: Any) -> None:
    # `m-unit-work-096`
    with (
        _without_database_calls("m-unit-work-096", profile_run) as db,
        pytest.raises(TypeError, match="key"),
    ):
        db.transact(
            lambda tx: cast("Any", tx).amend_if(
                Magazine, Magazine.title.set("Spring issue"), version=1
            )
        )
