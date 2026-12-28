"""What a Typed read shows that no document of its result can.

A case's own graph, rows and Database Calls are held to its public run by one driver
for each shape of case. These tests hold what remains: the identity, native values and
pins of materialized nodes, the views a node holds and refuses, how a stream delivers a
root its reader cannot, and the row lock and lifecycle a read has beside its rows.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Mapping, Sequence
from contextlib import closing
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance import case_format, engine
from parallax.conformance._lifecycle_observation import (
    LifecycleObservation,
    execution_lifecycle_observation,
)
from parallax.conformance._mechanism.transaction_control import transact
from parallax.conformance.animal_owner import Person as AnimalOwner
from parallax.conformance.class_models import MODELS
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.dormant_position_models import Prototype, Workbench
from parallax.conformance.forms import Form
from parallax.conformance.graph_models import Coverage, Policy
from parallax.conformance.read_models import Animal, Cat, DepositRate, Dog
from parallax.conformance.scripted_clock import ScriptedClock
from parallax.conformance.story_models import Account, Order, OrderItem, OrderStatus
from parallax.conformance.typed_queries import GRAPH_READS
from parallax.conformance.vo_models import (
    Customer,
    CustomerAddress,
    CustomerGeo,
    CustomerPhone,
    CustomerPoint,
    Location,
)
from parallax.core import LATEST, TX_TIME, Edge, Entity, Pin, ServingModel
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.execution import prepare_model
from parallax.core.internal.metamodel import EntityIdentity
from parallax.core.internal.read_delivery import InvalidData, InvalidDataError
from parallax.snapshot import (
    Database,
    Snapshot,
    TxnContext,
    WireEntity,
    edge_of,
    is_view_loaded,
    pin_of,
    view,
)
from tests._support.api_trials import exercises, trials
from tests._support.bindings import TEST_BINDING
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    compare_graph,
    compare_rows,
    instance_document,
    instance_row,
    same_wire_value,
)
from tests._support.query_probes import canonical_document
from tests._support.root_ownership import own_root
from tests.api._scenario_trace import (
    TracedDatabase,
    grade_scenario,
    grade_write_binds,
    reset_for,
    wire_rows,
)


def _database(case_id: str, profile_run: Any, clock: ScriptedClock | None = None) -> TracedDatabase:
    return TracedDatabase(profile_run.port, reset_for(corpus_case(case_id), profile_run), clock)


@exercises("m-snapshot-read-001")
def test_two_paths_to_one_row_share_its_node(profile_run: Any) -> None:
    db = _database("m-snapshot-read-001", profile_run)

    order = db.find(GRAPH_READS["m-snapshot-read-001"]).result()

    assert len(order.items) == 2
    assert order.items[0] is order.items_by_ship_date[0]
    assert order.items[1] is order.items_by_ship_date[1]


@exercises("m-read-planning-028")
def test_a_temporal_union_level_pins_every_child_at_its_root(profile_run: Any) -> None:
    db = _database("m-read-planning-028", profile_run)

    snapshot = db.find(GRAPH_READS["m-read-planning-028"])

    retail = next(sheet for sheet in snapshot.results() if sheet.id == 100)
    projected = next(sheet for sheet in snapshot.wire().results() if sheet["id"] == 100)
    read_pin = Pin(
        valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
        tx_time=dt.datetime(2024, 1, 15, tzinfo=dt.UTC),
    )
    assert len(retail.rates) == 4
    for child in (*retail.rates, *cast("list[WireEntity]", projected["rates"])):
        assert pin_of(child) == read_pin
        assert edge_of(child).valid_time != read_pin.valid_time


@exercises("m-navigate-013")
def test_an_included_child_holds_its_own_edge_beside_the_read_pin(profile_run: Any) -> None:
    db = _database("m-navigate-013", profile_run)

    snapshot = db.find(GRAPH_READS["m-navigate-013"])

    policy = next(policy for policy in snapshot.results() if policy.id == 1)
    edge = edge_of(policy.coverages[0])
    assert edge.valid_time == dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    assert edge.tx_time == dt.datetime(2024, 4, 1, tzinfo=dt.UTC)
    assert snapshot.pin == Pin(valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC), tx_time=LATEST)


@exercises("m-snapshot-read-017")
def test_a_write_keeps_a_loaded_to_one_view(profile_run: Any) -> None:
    case_id = "m-snapshot-read-017"
    db = _database(case_id, profile_run)
    item = db.find(OrderItem.where(OrderItem.id == 11).include(OrderItem.order)).result()
    loaded = item.order

    def rewrite(tx: TxnContext) -> None:
        observed = tx.find(Order.where(Order.id == 1)).result()
        tx.amend(observed.edit(name="Rewritten"))

    db.transact(rewrite)

    assert item.order is not None and loaded is not None
    _assert_surviving_view(case_id, "Order", [item.order], [loaded])
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)
    assert db.find(Order.where(Order.id == 1)).result().name == "Rewritten"


@exercises("m-snapshot-read-018")
def test_a_write_keeps_a_loaded_empty_relationship_view(profile_run: Any) -> None:
    case_id = "m-snapshot-read-018"
    db = _database(case_id, profile_run)
    query = Order.where(Order.id == 3).include(Order.items)
    order = db.find(query).result()

    db.transact(lambda tx: tx.insert(OrderItem(id=31, order_id=3, sku="C-300", quantity=7)))

    assert is_view_loaded(order, Order.items) is True
    _assert_surviving_view(case_id, "OrderItem", order.items, ())
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)
    assert [item.id for item in db.find(query).result().items] == [31]


@exercises("m-snapshot-read-020")
def test_a_delete_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    case_id = "m-snapshot-read-020"
    db = _database(case_id, profile_run)
    order = db.find(Order.where(Order.id == 1).include(Order.items)).result()
    loaded = order.items

    db.transact(lambda tx: tx.delete(tx.find(OrderItem.where(OrderItem.id == 11)).result()))

    _assert_surviving_view(case_id, "OrderItem", order.items, loaded)
    assert [item.id for item in order.items] == [12, 11]
    db.find(OrderItem.where(OrderItem.order_id == 1))
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)


@exercises("m-snapshot-read-022")
def test_an_edit_chain_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    case_id = "m-snapshot-read-022"
    db = _database(case_id, profile_run)
    order = db.find(Order.where(Order.id == 1).include(Order.items)).result()

    renamed = order.edit(name="Mutant")
    restated = renamed.edit()

    assert (order.name, renamed.name, restated.name) == ("Ada", "Mutant", "Mutant")
    for copy in (renamed, restated):
        _assert_surviving_view(case_id, "OrderItem", copy.items, order.items)
    grade_scenario(case_id, db)


@exercises("m-snapshot-read-023")
def test_a_write_keeps_a_loaded_value_object_document(profile_run: Any) -> None:
    case_id = "m-snapshot-read-023"
    db = _database(case_id, profile_run)
    location = db.find(Location.where(Location.id == 100).include(Location.customer)).result()
    loaded = location.customer
    rewritten = CustomerAddress(
        street="1 Park Ave",
        city="Bergen",
        geo=CustomerGeo(country="NO", elevation=10.5, point=CustomerPoint(lat=59.9, lon=10.7)),
        phones=(
            CustomerPhone(type="work", number="555-9999"),
            CustomerPhone(type="home", number="555-1234"),
        ),
    )

    def rewrite(tx: TxnContext) -> None:
        observed = tx.find(Customer.where(Customer.id == 1)).result()
        tx.amend(observed.edit(address=rewritten))

    db.transact(rewrite)

    assert location.customer is not None and loaded is not None
    _assert_surviving_view(case_id, "Customer", [location.customer], [loaded])
    db.find(Customer.where(Customer.id == 1))
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)


@exercises("m-snapshot-read-025")
def test_a_rectangle_split_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    case_id = "m-snapshot-read-025"
    db = _database(case_id, profile_run, ScriptedClock([dt.datetime(2024, 7, 1, tzinfo=dt.UTC)]))
    pin = dt.datetime(2024, 5, 1, tzinfo=dt.UTC)
    policy = db.find(
        Policy.where(Policy.id == 2).as_of(valid_time=pin, tx_time=LATEST).include(Policy.coverages)
    ).result()
    loaded = policy.coverages

    def split(tx: TxnContext) -> None:
        observed = tx.find(
            Coverage.where(Coverage.id == 20).as_of(
                valid_time=dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
            )
        ).result()
        tx.amend(
            observed.edit(amount=Decimal("999.00")), until=dt.datetime(2024, 9, 1, tzinfo=dt.UTC)
        )

    db.transact(split)

    _assert_surviving_view(case_id, "Coverage", policy.coverages, loaded)
    db.find(Coverage.where(Coverage.policy_id == 2).as_of(valid_time=pin, tx_time=LATEST))
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)


@exercises("m-snapshot-read-026")
def test_a_multi_hop_access_drops_its_null_branches(profile_run: Any) -> None:
    case_id = "m-snapshot-read-026"
    db = _database(case_id, profile_run)
    order = db.find(Order.where(Order.id == 1).include(Order.statuses.order_item)).result()

    def walk() -> list[OrderItem]:
        return [status.order_item for status in order.statuses if status.order_item is not None]

    reached = walk()
    _assert_surviving_view(case_id, "OrderItem", reached, walk())
    assert [item.id for item in reached].count(11) == 2
    first, second = (item for item in reached if item.id == 11)
    assert first is second
    assert len(order.statuses) == len(reached) + 1
    assert all(is_view_loaded(status, OrderStatus.order_item) for status in order.statuses)
    grade_scenario(case_id, db)


@exercises("m-unit-work-029")
def test_a_grouped_read_observes_its_own_relationship_writes(profile_run: Any) -> None:
    case_id = "m-unit-work-029"
    db = _database(case_id, profile_run)
    query = Order.where(Order.id == 1).include(Order.items)

    def read_your_own_writes(tx: TxnContext) -> tuple[Order, Order]:
        before = tx.find(query).result()
        tx.insert(OrderItem(id=13, order_id=1, sku="D-130", quantity=6))
        tx.amend(before.items[1].edit(sku="Rewritten"))
        return before, tx.find(query).result()

    before, after = db.transact(read_your_own_writes)

    assert [(item.id, item.sku) for item in before.items] == [(12, "B-200"), (11, "A-100")]
    assert [item.id for item in after.items] == [13, 12, 11]
    grade_scenario(case_id, db)
    grade_write_binds(case_id, db.observation)
    assert [item.id for item in db.find(query).result().items] == [13, 12, 11]


def _assert_surviving_view(
    case_id: str, entity: str, kept: Sequence[Entity], loaded: Sequence[Entity]
) -> None:
    """Hold ``kept`` to the graph the case's access step states and to the very objects
    ``loaded``, which comparing the graph cannot tell from equal ones."""
    case = corpus_case(case_id)
    steps = case_document(case)["when"]["scenario"]
    (graph,) = (step["expectGraph"] for step in steps if "expectGraph" in step)
    compare_graph(
        {entity: [instance_document(node) for node in kept]},
        cast("Mapping[str, Any]", graph),
        CollectionKinds(engine.load_case_metamodel(case)),
    )
    for retained, read in zip(kept, loaded, strict=True):
        assert retained is read, case_id


def test_milestones_of_a_concrete_subtype_hold_the_axes_its_root_owns(profile_run: Any) -> None:
    db = _database("m-inheritance-100", profile_run)

    rates = db.find(
        DepositRate.where(DepositRate.all).history(TX_TIME).as_of(valid_time=LATEST)
    ).results()

    january, february = (dt.datetime(2024, month, 1, tzinfo=dt.UTC) for month in (1, 2))
    assert {rate.grade: (rate.amount, edge_of(rate), pin_of(rate)) for rate in rates} == {
        grade: (
            Decimal(amount),
            Edge(valid_time=january, tx_time=recorded),
            Pin(valid_time=january, tx_time=recorded),
        )
        for grade, amount, recorded in (("B", "2.25", january), ("A", "2.50", february))
    }


@exercises("m-inheritance-066")
def test_equivalent_narrowings_reach_one_view(profile_run: Any) -> None:
    db = _database("m-inheritance-066", profile_run)

    people = db.find(GRAPH_READS["m-inheritance-066"]).results()

    alice = next(person for person in people if person.name == "Alice")
    narrowed = cast("tuple[Any, ...]", view(alice, AnimalOwner.pets.narrow(Cat, Dog)))
    assert sorted(pet.name for pet in narrowed) == ["Rex", "Whiskers"]


@exercises("m-inheritance-076")
def test_a_guarded_path_loads_only_the_views_it_reaches(profile_run: Any) -> None:
    db = _database("m-inheritance-076", profile_run)

    animals = {
        animal.name: animal for animal in db.find(GRAPH_READS["m-inheritance-076"]).results()
    }

    alice = animals["Rex"].owner
    assert is_view_loaded(alice, AnimalOwner.pets) is False
    dogs = view(alice, AnimalOwner.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", dogs)] == ["Rex"]
    # One owner reached from two roots is one node in each.
    assert animals["Whiskers"].owner == alice
    assert animals["Whiskers"].owner is not alice
    assert is_view_loaded(animals["Tusker"], Animal.owner) is False


_BEAST = EntityIdentity("parallax.compatibility", "Beast")


def _unknown_tag(record: object, stored: object) -> None:
    """``record`` is an unavailable position diagnosed only by ``stored``'s tag."""
    assert isinstance(record, InvalidData)
    (issue,) = record.issues
    assert (issue.code, issue.entity, issue.member, issue.object_key, issue.path) == (
        "stored-data-family-tag-unknown",
        _BEAST,
        None,
        None,
        (),
    )
    assert issue.stored_value == stored


@exercises("m-inheritance-147")
def test_an_older_reader_diagnoses_a_stored_subtype_it_does_not_compose(profile_run: Any) -> None:
    db = _database("m-inheritance-147", profile_run)
    query = GRAPH_READS["m-inheritance-147"]

    snapshot = db.find(query)

    with pytest.raises(InvalidDataError) as refused:
        snapshot.results()
    assert [record.ordinal for record in refused.value.invalid_data] == [1]
    akela, baloo, raksha = snapshot.checked().results()
    assert isinstance(akela, Wolf)
    assert isinstance(raksha, Wolf)
    assert (akela.howl, raksha.howl) == ("aroo", "yip")
    _unknown_tag(baloo, "bear")
    assert cast("InvalidData", baloo).object_key is None

    delivered: list[Beast] = []
    with db.stream(query, page_size=2) as stream, pytest.raises(InvalidDataError):
        delivered.extend(stream)
    assert [beast.name for beast in delivered] == ["Akela"]
    with db.wire.stream(query, page_size=2) as wire_stream:
        streamed = list(wire_stream.checked())
    _unknown_tag(streamed[1], "bear")
    assert [cast("WireEntity", streamed[index])["name"] for index in (0, 2)] == [
        "Akela",
        "Raksha",
    ]


@exercises("m-inheritance-148")
def test_a_broad_include_diagnoses_a_child_subtype_its_reader_does_not_compose(
    profile_run: Any,
) -> None:
    db = _database("m-inheritance-148", profile_run)
    query = GRAPH_READS["m-inheritance-148"]

    mowgli, bagheera, kaa = db.find(query).checked().results()

    assert isinstance(mowgli, Keeper)
    assert [beast.name for beast in mowgli.beasts] == ["Akela", "Raksha"]
    assert all(isinstance(beast, Wolf) for beast in mowgli.beasts)
    # The root reaching the unrepresentable child is unavailable itself; its own
    # key decoded, so the record still names it.
    _unknown_tag(bagheera, "bear")
    assert cast("InvalidData", bagheera).object_key is not None
    assert isinstance(kaa, Keeper)
    assert kaa.beasts == ()

    with db.stream(query, page_size=1) as stream:
        streamed = list(stream.checked())
    assert [type(root).__name__ for root in streamed] == ["Keeper", "InvalidData", "Keeper"]
    _unknown_tag(streamed[1], "bear")
    with db.wire.stream(query, page_size=1) as wire_stream:
        wired = list(wire_stream.checked())
    _unknown_tag(wired[1], "bear")


@exercises("m-inheritance-154")
def test_a_subtype_with_no_composed_concrete_streams_no_roots_without_a_statement(
    profile_run: Any,
) -> None:
    db = _database("m-inheritance-154", profile_run)
    query = Prototype.where(Prototype.all)

    with db.stream(query, page_size=2) as stream:
        assert list(stream) == []
    with db.wire.stream(query, page_size=2) as wire_stream:
        assert list(wire_stream) == []

    assert db.observation.database_calls == 0


@exercises("m-inheritance-160")
def test_an_include_of_a_subtype_with_no_composed_concrete_is_loaded_and_empty(
    profile_run: Any,
) -> None:
    db = _database("m-inheritance-160", profile_run)

    for workbench in db.find(GRAPH_READS["m-inheritance-160"]).results():
        assert workbench.prototype_id is not None
        assert is_view_loaded(workbench, Workbench.prototype)
        assert is_view_loaded(workbench, Workbench.prototypes)
        assert (workbench.prototype, workbench.prototypes) == (None, ())
        assert is_view_loaded(workbench, Workbench.concepts) is False


@pytest.mark.parametrize(
    ("case", "form"),
    trials(
        "test_snapshot_read_run.py::test_a_find_locks_the_row_its_concurrency_asks_for",
        lambda exercise: corpus_case(exercise.case_id),
        lambda exercise: exercise.form,
    ),
)
def test_a_find_locks_the_row_its_concurrency_asks_for(
    case: case_format.Case, form: Form, profile_run: Any
) -> None:
    db = _database(case.case_id, profile_run)
    document = case_document(case)
    (stated,) = document["then"]["rows"]
    keywords = case_format.transaction_keywords(case)
    query = Account.where(Account.id == 2)
    assert same_wire_value(
        canonical_document(query, MODELS["account"]), document["when"]["objectQuery"]
    )

    def find_and_probe(tx: TxnContext) -> Snapshot[Any]:
        found: Snapshot[Any] = (
            tx.wire.find(document["when"]["objectQuery"]) if form == "wire" else tx.find(query)
        )
        probe = "select id from px.account where id = ? for no key update nowait"
        with closing(profile_run.control()) as peer:
            if keywords.get("concurrency") == "locking":
                with pytest.raises(DatabaseError) as failure:
                    peer.execute(probe, [stated["id"]])
                assert failure.value.category == "lockWaitTimeout"
            else:
                assert peer.execute(probe, [stated["id"]]) == [(stated["id"],)]
        return found

    snapshot = transact(db, find_and_probe, **keywords)

    compare_rows(
        wire_rows(case, document["when"], snapshot)
        if form == "wire"
        else [instance_row(root) for root in snapshot.results()],
        [stated],
    )
    assert db.observation.database_calls == case_format.database_calls(case, db.dialect_name)


@pytest.mark.parametrize(
    "case",
    trials(
        "test_snapshot_read_run.py::test_a_wire_read_reports_its_execution_lifecycle",
        lambda exercise: corpus_case(exercise.case_id),
    ),
)
def test_a_wire_read_reports_its_execution_lifecycle(
    case: case_format.Case, profile_run: Any
) -> None:
    document = case_document(case)
    then = document["then"]
    reset_for(case, profile_run)
    observation = LifecycleObservation()
    db = own_root(
        Database.connect(
            profile_run.port,
            ServingModel(
                prepare_model(
                    MODELS[Path(case.model).stem],
                    edition=engine.case_edition(case),
                    binding=TEST_BINDING,
                )
            ),
            lifecycle_provider=observation.provider,
        )
    ).using_database_login()

    snapshot = db.wire.find(document["when"]["objectQuery"])

    compare_rows(wire_rows(case, document["when"], snapshot), then["rows"])
    assert observation.database_calls == case_format.database_calls(
        case, profile_run.port.dialect.name
    )
    assert (
        execution_lifecycle_observation(
            observation.roots, [statement.sql for statement in observation.statements]
        )
        == then["executionLifecycle"]
    )
