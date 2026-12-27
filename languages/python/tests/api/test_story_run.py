"""Execute public-API stories through the shipped Postgres adapter.

Boundary cases run in test_boundary_run; their hand-authored stories retain the
fake-port DML proof in test_write_no_drift.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Mapping, Sequence
from contextlib import closing
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance import case_format, engine
from parallax.conformance._actual_wire import ActualWireProjection
from parallax.conformance._lanes import scenario as scenario_lane
from parallax.conformance._lifecycle_observation import (
    LifecycleObservation,
    execution_lifecycle_observation,
)
from parallax.conformance._mechanism import envelope
from parallax.conformance._mechanism.flat_rows import flat_rows
from parallax.conformance._mechanism.given_state import apply_given_apply
from parallax.conformance.animal_owner import Person as AnimalOwnerPerson
from parallax.conformance.api_suite import MIXED_FORM_STORIES, WIRE_READS
from parallax.conformance.class_models import MODELS
from parallax.conformance.composed_beast_document_models import Fox as DocumentFox
from parallax.conformance.composed_beast_document_models import Wolf as DocumentWolf
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.dormant_position_models import Prototype, Workbench
from parallax.conformance.graph_stories import (
    GRAPH_STORIES,
    GRAPH_STORIES_BY_ID,
    GraphStory,
    a_finite_transaction_time_pinned_view_is_read_only,
    history_of_a_concrete_temporal_node_distinguishes_milestones,
)
from parallax.conformance.rate_sheet_document_models import SheetDeposit as DocumentSheetDeposit
from parallax.conformance.rate_sheet_document_models import SheetLoan as DocumentSheetLoan
from parallax.conformance.read_models import (
    Animal,
    Bike,
    Car,
    Cat,
    Dog,
    Pet,
    SheetDeposit,
    SheetLoan,
)
from parallax.conformance.read_stories import (
    PAGE_STORIES_BY_ID,
    READ_STORIES,
    READ_STORIES_BY_ID,
    PageStory,
    ReadStory,
)
from parallax.conformance.stories import WRITE_STORIES_BY_ID, WriteStory
from parallax.conformance.story_models import Order, OrderItem, OrderStatus
from parallax.core import LATEST, DomainModel, Entity, ObjectQuery, Pin, ServingModel
from parallax.core._execution._options import (
    OMITTED,
    Omitted,
)
from parallax.core.internal.base import UsageError
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.db_port import IsolationLevel
from parallax.core.internal.entity import UnloadedRelationshipError
from parallax.core.internal.entity._model import class_index, model_of
from parallax.core.internal.execution import RetryPolicy, prepare_model
from parallax.core.internal.metamodel import EntityIdentity
from parallax.core.internal.read_delivery import InvalidData, InvalidDataError
from parallax.snapshot import (
    Database,
    ScopedDatabase,
    SharingScope,
    Snapshot,
    SnapshotPage,
    TxnContext,
    WireEntity,
    edge_of,
    is_view_loaded,
    pin_of,
    view,
)
from tests._support.api_trials import exercises, trials
from tests._support.bindings import TEST_BINDING, bound_model
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    case_fixtures,
    compare_binds,
    compare_graph,
    compare_rows,
    instance_document,
    instance_row,
)
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root
from tests._support.sweep_goldens import entry_binds
from tests.api._scenario_trace import TracedDatabase, TracedUnit, grade_find, grade_scenario


def _scenario_steps(case_id: str) -> list[dict[str, Any]]:
    """The case's own ``when.scenario`` steps, in authored order."""
    return cast("list[dict[str, Any]]", case_document(corpus_case(case_id))["when"]["scenario"])


def _scenario_finds(case_id: str) -> list[dict[str, Any]]:
    """The scenario's find steps, in authored order."""
    finds = [step for step in _scenario_steps(case_id) if "objectQuery" in step]
    assert finds, case_id
    return finds


def _final_find_expect_rows(case_id: str) -> list[dict[str, Any]]:
    """The last scenario find step's ``expectRows`` — the story's returned oracle."""
    return cast("list[dict[str, Any]]", _scenario_finds(case_id)[-1]["expectRows"])


def _canonical_name(model: DomainModel, instance: Entity) -> str:
    index = class_index(model)
    assert index is not None, model
    identity = index.identity_of(type(instance))
    assert identity is not None, instance
    return identity.canonical


def _reset_for(case_id: str, profile_run: Any) -> DomainModel:
    """Provision one case's schema and fixtures, and answer the model to connect with.

    The schema comes from the case's own corpus model and the Domain Model from
    the class family mirroring it: the two are structurally identical (the
    descriptor no-drift guard is the proof), and only the class-backed model
    carries the class index a story's own observing find needs to materialize
    typed instances.
    """
    case = corpus_case(case_id)
    profile_run.reset(engine.load_case_setup_metamodel(case), case_fixtures(case), TEST_BINDING)
    apply_given_apply(case, profile_run.port)
    return MODELS[Path(case.model).stem]


def _run_write_story(story: WriteStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    # A story's scripted-clock factory supplies this consumer with a fresh
    # clock independent of `test_write_no_drift.py`.
    clock = story.clock() if story.clock is not None else None
    db = TracedDatabase(profile_run.port, meta, clock=clock)
    result = story.run(db)

    document = case_document(corpus_case(story.case_id))
    expected_state = cast(
        "dict[str, dict[str, list[dict[str, Any]]]]", document["then"].get("tableState", {})
    )
    if "scenario" in document["when"]:
        grade_scenario(story.case_id, db)
    else:
        assert expected_state, story.case_id
        _assert_database_calls(story.case_id, db)
    if result is not None:
        # A scenario's `expectRows` is INSTANCE-form, m-case-format —
        # physical-column-keyed, `instance_row`, never canonical camelCase.
        compare_rows([instance_row(row) for row in result], _final_find_expect_rows(story.case_id))
    if expected_state:
        observed_state = engine.read_table_state(profile_run.port, bound_model(model_of(meta)))
        assert set(observed_state) >= set(expected_state), (story.case_id, observed_state)
        for qualifier, tables in expected_state.items():
            for table, expected_rows in tables.items():
                compare_rows([dict(row) for row in observed_state[qualifier][table]], expected_rows)


@pytest.mark.parametrize(
    "story",
    trials(
        "test_story_run.py::test_story_runs_through_the_shipped_surface",
        lambda exercise: WRITE_STORIES_BY_ID[exercise.case_id],
    ),
)
def test_story_runs_through_the_shipped_surface(story: WriteStory, profile_run: Any) -> None:
    _run_write_story(story, profile_run)


@pytest.mark.parametrize("case_id", sorted(MIXED_FORM_STORIES))
def test_a_story_mixing_both_forms_leaves_its_cases_state(case_id: str, profile_run: Any) -> None:
    _run_write_story(WRITE_STORIES_BY_ID[case_id], profile_run)


# --------------------------------------------------------------------------- #
# Graph stories (`m-snapshot-read` / `m-navigate`)                             #
# the read-side sibling of the write stories above, executed through the SAME #
# shipped `parallax.snapshot.connect` + `parallax-postgres` surface. Grading  #
# is bespoke per story (unlike the write stories' shared row/table-state      #
# comparators): each assertion mirrors its case's own `then.graph` or         #
# scenario oracle as closely as one in-process assertion                      #
# can — the developer-facing guarantees a wire grade cannot see (reference    #
# identity surviving materialization, `is_view_loaded` /                      #
# `UnloadedRelationshipError`, `pin_of`/`edge_of` on a materialized node).     #
# --------------------------------------------------------------------------- #


@pytest.fixture
def story(request: pytest.FixtureRequest) -> GraphStory:
    """The graph story of the case the test's ``exercises`` mark names."""
    mark = cast("pytest.Item", request.node).get_closest_marker("exercises")
    assert mark is not None
    case_id, _ = cast("tuple[str, str]", mark.args)
    return GRAPH_STORIES_BY_ID[case_id]


class _PageScopeTransaction:
    """A ``TxnContext`` façade reading every ``find`` as :class:`_PageScopeDatabase`
    does; every other verb passes straight through."""

    __slots__ = ("_compared", "_tx")

    def __init__(self, tx: TxnContext, compared: list[object]) -> None:
        self._tx = tx
        self._compared = compared

    def find[S](self, query: ObjectQuery[Any, S]) -> Snapshot[S]:
        snapshot = self._tx.find(query, sharing_scope="page")
        _assert_projects_as_direct_wire(snapshot, self._tx.wire.find(query))
        self._compared.append(query)
        return snapshot

    def __getattr__(self, name: str) -> Any:
        return getattr(self._tx, name)


class _PageScopeDatabase(TracedDatabase):
    """Reads every ``find`` at page scope and holds its projection to direct Wire
    at root scope, so a story's own reads state what page scope must not change."""

    __slots__ = ("compared",)
    compared: list[object]

    def __init__(self, adapter: Any, model: Any, clock: Any = None) -> None:
        super().__init__(adapter, model, clock)
        object.__setattr__(self, "compared", [])

    def find[S](
        self, query: ObjectQuery[Any, S], *, sharing_scope: SharingScope = "page"
    ) -> Snapshot[S]:
        snapshot = super().find(query, sharing_scope=sharing_scope)
        _assert_projects_as_direct_wire(snapshot, self.wire.find(query))
        self.compared.append(query)
        return snapshot

    def transact[T](
        self,
        fn: Callable[[TxnContext], T],
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        concurrency: ConcurrencyPreference | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> T:
        return super().transact(
            lambda tx: fn(cast("TxnContext", _PageScopeTransaction(tx, self.compared))),
            retry=retry,
            concurrency=concurrency,
            isolation=isolation,
        )


def _assert_projects_as_direct_wire(snapshot: Snapshot[Any], direct: Snapshot[WireEntity]) -> None:
    assert snapshot.wire().checked().results() == direct.checked().results()


@pytest.mark.parametrize("story", GRAPH_STORIES, ids=[story.case_id for story in GRAPH_STORIES])
def test_a_graph_story_reads_the_same_at_page_scope(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    clock = story.clock() if story.clock is not None else None
    db = _PageScopeDatabase(profile_run.port, meta, clock)
    story.run(db)
    assert db.compared


@exercises("m-snapshot-read-001")
def test_diamond_identity_shares_one_child_node(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # The diamond: both include paths reach OrderItem 12 then OrderItem 11 (id
    # desc / shipped_on asc happen to agree here) — one materialized node, not
    # two lookalike copies. Reference identity is what only this lane can show:
    # the case's own `then.graph` grades the value at both positions and cannot
    # distinguish one shared node from two equal ones.
    assert order.items[0] is order.items_by_ship_date[0]
    assert order.items[1] is order.items_by_ship_date[1]
    assert db.database_calls == [3]


@exercises("m-snapshot-read-011")
def test_back_reference_cycle_resolves_to_the_root(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # The typed lane merges every projection of one row onto one node, so the
    # back-reference IS the root object rather than a lookalike re-fetch — the
    # in-memory cycle the wire lane unwinds finitely into a value tree.
    assert order.items[0].order is order
    assert order.items[1].order is order
    assert db.database_calls == [2]


@exercises("m-snapshot-read-009")
def test_closed_world_unloaded_access_raises_without_sql(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    assert is_view_loaded(order, Order.statuses) is False
    with pytest.raises(UnloadedRelationshipError, match="statuses"):
        order.statuses  # noqa: B018 - the access itself is the assertion
    # The access issues no SQL of its own: the materializing find is the only
    # Database Call on record (m-snapshot-read-009 is this suite's official grader
    # for the closed-world absence witness, `lane: api-conformance`).
    assert db.database_calls == [1]


@exercises("m-snapshot-read-004")
def test_empty_root_materializes_no_children(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    assert snapshot.results() == []
    assert db.database_calls == [1]


@exercises("m-snapshot-read-005")
def test_empty_intermediate_level_short_circuits(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    assert order.items == ()
    assert db.database_calls == [2]


@exercises("m-snapshot-read-051")
def test_a_three_hop_include_loads_every_level_in_four_calls(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    tickets = {ticket.id: ticket for ticket in snapshot.results()}
    assert sorted(tickets) == [50, 51, 52, 53, 54]

    nordic = tickets[50].parking.vehicle
    assert type(nordic) is Car
    assert nordic.dealer is not None
    assert nordic.dealer.name == "Nordic"
    velo = tickets[51].parking.vehicle
    assert type(velo) is Bike
    assert velo.dealer is not None
    assert velo.dealer.name == "Velo"
    assert tickets[52].parking.vehicle is None
    assert tickets[53].parking.vehicle.dealer is None
    assert tickets[54].parking is None

    case = corpus_case(story.case_id)
    then = case_document(case)["then"]
    roots = snapshot.wire().checked().results()
    observed = {"Ticket": [envelope.graph_root(root) for root in roots]}
    compare_graph(observed, then["graph"], CollectionKinds(engine.load_case_metamodel(case)))
    assert db.database_calls == [case_format.database_calls(case, db.dialect_name)]


def _grade_union_level(story_id: str, snapshot: Any, db: TracedDatabase) -> None:
    case = corpus_case(story_id)
    then = case_document(case)["then"]
    compare_graph(
        {"RateSheet": [envelope.graph_root(root) for root in snapshot.wire().checked().results()]},
        then["graph"],
        CollectionKinds(engine.load_case_metamodel(case)),
    )
    assert db.database_calls == [case_format.database_calls(case, db.dialect_name)]


@exercises("m-read-planning-028")
def test_a_temporal_union_level_reads_every_branch_at_the_root_pin(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    retail = next(sheet for sheet in snapshot.results() if sheet.id == 100)

    rates = {rate.id: rate for rate in retail.rates}
    assert sorted(rates) == [1, 2, 3, 4]
    assert type(rates[1]) is SheetDeposit
    assert rates[1].grade == "B"
    assert type(rates[2]) is SheetLoan
    read_pin = Pin(
        valid_time=dt.datetime(2024, 6, 1, tzinfo=dt.UTC),
        tx_time=dt.datetime(2024, 1, 15, tzinfo=dt.UTC),
    )
    projected = next(sheet for sheet in snapshot.wire().results() if sheet["id"] == 100)
    for child in (*retail.rates, *cast("list[WireEntity]", projected["rates"])):
        assert pin_of(child) == read_pin
        assert edge_of(child).valid_time != read_pin.valid_time
    _grade_union_level(story.case_id, snapshot, db)


@exercises("m-read-planning-029")
def test_an_ordered_union_level_sorts_across_its_branches(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    sheets = {sheet.id: sheet for sheet in snapshot.results()}

    assert [type(rate) for rate in sheets[100].ranked_rates] == [
        SheetLoan,
        SheetDeposit,
        SheetLoan,
        SheetDeposit,
    ]
    assert [rate.id for rate in sheets[100].ranked_rates] == [2, 1, 4, 3]
    assert [rate.id for rate in sheets[101].ranked_rates] == [6, 5]
    _grade_union_level(story.case_id, snapshot, db)


@exercises("m-read-planning-030")
def test_an_ordered_union_level_sorts_by_members_of_its_document(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    sheets = {sheet.id: sheet for sheet in snapshot.results()}

    assert [type(rate) for rate in sheets[100].ranked_rates] == [
        DocumentSheetLoan,
        DocumentSheetDeposit,
        DocumentSheetLoan,
        DocumentSheetDeposit,
    ]
    assert [rate.id for rate in sheets[100].ranked_rates] == [2, 1, 4, 3]
    assert [rate.id for rate in sheets[101].ranked_rates] == [6, 5]
    _grade_union_level(story.case_id, snapshot, db)


@exercises("m-navigate-013")
def test_pinned_graph_at_a_past_valid_time_instant(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    policy = next(p for p in snapshot.results() if p.id == 1)
    coverage = policy.coverages[0]
    assert coverage.amount == Decimal("600.00")  # the HEAD as of 2024-03-01, not the current 700
    edge = edge_of(coverage)
    assert edge.valid_time == dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    assert edge.tx_time == dt.datetime(2024, 4, 1, tzinfo=dt.UTC)
    pin = snapshot.pin
    assert pin.valid_time == dt.datetime(2024, 3, 1, tzinfo=dt.UTC)
    assert pin.tx_time is LATEST


@exercises("m-snapshot-read-010")
def test_mutation_has_no_writeback(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    mutated, reread = story.run(db)
    assert mutated.name == "Mutant"  # the in-memory copy sees the edit
    assert reread.result().name == "Ada"  # the re-read never observes it
    grade_scenario(story.case_id, db)


@exercises("m-snapshot-read-015")
def test_an_edited_copy_keeps_its_source_nodes_views(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot, edited = story.run(db)
    order = snapshot.result()
    assert (edited.name, order.name) == ("Mutant", "Ada")
    # The copy is closed-world exactly as the node is, and answers the absence
    # the same way rather than failing on a member the rebuild dropped.
    assert is_view_loaded(edited, Order.statuses) is False
    with pytest.raises(UnloadedRelationshipError, match="statuses"):
        edited.statuses  # noqa: B018 - the access itself is the assertion
    grade_scenario(story.case_id, db)


@exercises("m-snapshot-read-016")
def test_an_edit_keeps_a_loaded_relationship_view(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot, edited = story.run(db)
    order = snapshot.result()
    assert (edited.name, order.name) == ("Mutant", "Ada")
    assert is_view_loaded(edited, Order.items) is True
    assert [item.id for item in edited.items] == [12, 11]
    _assert_surviving_view(story.case_id, "OrderItem", edited.items, order.items)
    grade_scenario(story.case_id, db)


@exercises("m-snapshot-read-017")
def test_a_write_keeps_a_loaded_to_one_view(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    _snapshot, loaded_order, kept_order = story.run(db)
    _assert_surviving_view(story.case_id, "Order", [kept_order], [loaded_order])
    grade_scenario(story.case_id, db)
    # The view holds the value the read paid for, while the database is where the
    # write is observable.
    reread = db.find(Order.where(Order.id == 1)).result()
    assert (kept_order.name, reread.name) == ("Ada", "Rewritten")
    _assert_story_write_binds(story.case_id, db)


def _assert_story_write_binds(case_id: str, db: TracedDatabase) -> None:
    """The story's writes reached the database with the binds the case's own
    writes declare, statement for statement: each write step's statements and
    each find's ``flush``.

    The corpus owns the SQL text and the wire executors grade it; what a story
    owes is that its public spelling writes the case's values in the case's
    order. A read-back cannot always see that: a member the case never assigns,
    a different inserted value, or a close at another instant can leave every
    row a story re-reads unchanged.
    """
    expected = [
        entry_binds(statement)
        for step in _scenario_steps(case_id)
        for statement in cast(
            "list[dict[str, Any]]",
            step.get("flush", []) + (step.get("statements", []) if "write" in step else []),
        )
    ]
    observed = [statement.binds for statement in db.observation.writes]
    assert len(observed) == len(expected), (case_id, observed)
    for emitted, golden in zip(observed, expected, strict=True):
        compare_binds(emitted, golden)


def _committed_item_ids(db: ScopedDatabase, order_id: int) -> list[int]:
    """The line items ``order_id`` owns in the DATABASE, read after a story ran.

    The composition stories' own oracle for the half their returned snapshot
    cannot show: that the insert really committed against the very order whose
    relationship the surviving view answers for. Without it a story whose
    transaction did nothing would satisfy every assertion about that view.
    """
    reread = db.find(Order.where(Order.id == order_id).include(Order.items)).result()
    return [item.id for item in reread.items]


@exercises("m-snapshot-read-018")
def test_a_write_keeps_a_loaded_empty_relationship_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # Loaded and EMPTY: the view answers a value rather than raising, and the
    # value is still empty though the table now holds item 31. The per-language
    # half of the distinction m-snapshot-read-019 holds from the other side.
    assert is_view_loaded(order, Order.items) is True
    _assert_surviving_view(story.case_id, "OrderItem", order.items, ())
    grade_scenario(story.case_id, db)
    # The write is load-bearing: order 3 really owns item 31 now, so the empty
    # tuple above is a value only the surviving view can answer.
    assert _committed_item_ids(db, 3) == [31]
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-019")
def test_a_write_keeps_an_unloaded_relationship_absent(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # Unloaded, not empty — the same fixture row, relationship and write as
    # m-snapshot-read-018, differing only in the include the read declared. This
    # language surfaces the absence by raising, so an assertion that `items` is
    # `()` here would fail, which is what keeps the two apart.
    assert is_view_loaded(order, Order.items) is False
    with pytest.raises(UnloadedRelationshipError, match="items"):
        order.items  # noqa: B018 - the access itself is the assertion
    grade_scenario(story.case_id, db)
    # This case's lane has no corpus executor at all, so the write it composes
    # across is proven here or nowhere: order 3 really owns item 31, and the
    # relationship stayed absent across a write that genuinely landed on it.
    assert _committed_item_ids(db, 3) == [31]
    _assert_story_write_binds(story.case_id, db)


def _access_expect_graph(case_id: str) -> dict[str, Any]:
    """The scenario's single ``expectGraph`` — the surviving view's own oracle."""
    graphs = [step["expectGraph"] for step in _scenario_steps(case_id) if "expectGraph" in step]
    assert len(graphs) == 1, case_id
    return cast("dict[str, Any]", graphs[0])


def _projected_roots(snapshot: Snapshot[Any] | SnapshotPage[Any]) -> list[object]:
    return cast("list[object]", snapshot.wire().checked().results())


def _projected_nodes(
    snapshot: Snapshot[Any] | SnapshotPage[Any],
) -> list[Mapping[str, object] | None]:
    return [envelope.graph_root(root) for root in _projected_roots(snapshot)]


def _assert_surviving_view(
    case_id: str, entity: str, kept: Sequence[Entity], loaded: Sequence[Entity]
) -> None:
    """Grade the view an access answered: the whole ``expectGraph`` its step
    authors, held by the very objects ``loaded`` from the read.

    The graph compares contents alone, so an equal-valued rebuild of any node
    fails only the identity half.
    """
    compare_graph(
        {entity: [instance_document(node) for node in kept]},
        _access_expect_graph(case_id),
        CollectionKinds(engine.load_case_metamodel(corpus_case(case_id))),
    )
    for retained, read in zip(kept, loaded, strict=True):
        assert retained is read, case_id


@exercises("m-snapshot-read-020")
def test_a_delete_keeps_a_loaded_relationship_view(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    _snapshot, loaded_items, kept_items, _reread = story.run(db)
    _assert_surviving_view(story.case_id, "OrderItem", kept_items, loaded_items)
    # The multiset comparison above cannot see order; the relationship declares
    # `id desc`, and the destroyed row is still in its declared position.
    assert [item.id for item in kept_items] == [12, 11]
    grade_scenario(story.case_id, db)
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-025")
def test_a_rectangle_split_keeps_a_loaded_relationship_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    # The case's own `at:` instant, so the rectangles the split chains open where
    # the case says they do and its read-back rows are gradable at all.
    clock = story.clock() if story.clock is not None else None
    db = TracedDatabase(profile_run.port, meta, clock=clock)
    _snapshot, loaded_coverages, kept_coverages, _reread = story.run(db)
    _assert_surviving_view(story.case_id, "Coverage", kept_coverages, loaded_coverages)
    grade_scenario(story.case_id, db)
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-021")
def test_a_termination_keeps_a_loaded_relationship_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    # The case's own `at:` instant, so the close binds what the case says it does.
    clock = story.clock() if story.clock is not None else None
    db = TracedDatabase(profile_run.port, meta, clock=clock)
    _snapshot, loaded_lines, kept_lines, _reread = story.run(db)
    _assert_surviving_view(story.case_id, "InvoiceLine", kept_lines, loaded_lines)
    grade_scenario(story.case_id, db)
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-022")
def test_an_edit_chain_keeps_a_loaded_relationship_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot, renamed, restated = story.run(db)
    order = snapshot.result()
    # Each hop of the chain answers the SAME materialized children, and the
    # change-free hop carries the authored one's assignment while the source
    # keeps its own.
    assert (order.name, renamed.name, restated.name) == ("Ada", "Mutant", "Mutant")
    for copy in (renamed, restated):
        _assert_surviving_view(story.case_id, "OrderItem", copy.items, order.items)
    grade_scenario(story.case_id, db)


@exercises("m-snapshot-read-023")
def test_a_write_keeps_a_loaded_value_object_document(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    _snapshot, loaded_customer, kept_customer, _reread = story.run(db)
    _assert_surviving_view(story.case_id, "Customer", [kept_customer], [loaded_customer])
    # The comparator above already grades `phones` POSITIONALLY (a
    # `multiplicity: many` Value Object); this states the order in the open, so a
    # reader can see that the surviving document and the written one are the same
    # two elements in opposite sequence.
    assert [(phone.type, phone.number) for phone in kept_customer.address.phones] == [
        ("home", "555-1234"),
        ("work", "555-9999"),
    ]
    grade_scenario(story.case_id, db)
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-024")
def test_a_write_keeps_a_view_over_freshly_inserted_rows(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    _snapshot, loaded_items, kept_items, _reread = story.run(db)
    _assert_surviving_view(story.case_id, "OrderItem", kept_items, loaded_items)
    grade_scenario(story.case_id, db)
    _assert_story_write_binds(story.case_id, db)


@exercises("m-snapshot-read-026")
def test_a_multi_hop_access_drops_its_null_branches(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()

    # The walk the case states, performed on the developer surface: every status's
    # own `order_item` view, in traversal order, with the order-level status's
    # loaded-NULL branch dropped.
    def walk() -> list[OrderItem]:
        return [status.order_item for status in order.statuses if status.order_item is not None]

    loaded, reached = walk(), walk()
    _assert_surviving_view(story.case_id, "OrderItem", reached, loaded)
    assert sorted(item.id for item in reached) == [11, 11, 12]
    # What only this lane can show: the two statuses reaching item 11 reach the
    # SAME node, so the repeat in the contents is one object named twice rather
    # than two equal ones — and the dropped branch is a loaded null, not an
    # unloaded view.
    assert reached[0] is reached[1]
    assert [is_view_loaded(status, OrderStatus.order_item) for status in order.statuses] == [
        True,
        True,
        True,
        True,
    ]
    grade_scenario(story.case_id, db)


@exercises("m-unit-work-029")
def test_a_grouped_read_observes_its_own_relationship_writes(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    before, after = story.run(db)
    # The two reads are separate materializations of one relationship, so the
    # second answers NEW nodes rather than the first's — the half a contents
    # comparison cannot see, and the opposite of what a surviving-view story
    # asserts. The first still answers what it fetched.
    assert [item.id for item in before.result().items] == [12, 11]
    assert [item.id for item in after.result().items] == [13, 12, 11]
    assert after.result().items[2] is not before.result().items[1]
    assert before.result().items[1].sku == "A-100"
    grade_scenario(story.case_id, db)
    # The group really committed: a fresh read outside it observes what the
    # dependent find observed inside it.
    assert _committed_item_ids(db, 1) == [13, 12, 11]
    _assert_story_write_binds(story.case_id, db)


@exercises("m-temporal-write-092")
def test_a_finite_transaction_time_pinned_view_is_read_only(profile_run: Any) -> None:
    meta = _reset_for("m-temporal-write-092", profile_run)
    db = TracedDatabase(profile_run.port, meta)
    case = corpus_case("m-temporal-write-092")
    document = case_document(case)
    pinned_find, mutate = document["when"]["scenario"]
    with raises_code(UsageError, mutate["expectError"]):
        a_finite_transaction_time_pinned_view_is_read_only(db)
    (unit,) = db.entries
    assert isinstance(unit, TracedUnit)
    assert unit.concurrency == document["when"]["uow"]["concurrency"]
    find, amend = unit.calls
    grade_find(case, 0, find)
    assert (amend.verb, getattr(amend.error, "code", None)) == ("amend", mutate["expectError"])
    assert [find.cost, amend.cost] == [pinned_find["databaseCalls"], mutate["databaseCalls"]]
    _assert_database_calls(case.case_id, db)


def test_history_of_a_concrete_temporal_node_distinguishes_milestones(profile_run: Any) -> None:
    # This history check is not tied to any case's exercised status.
    # `m-inheritance-100`'s point read is graded by its `ReadStory`
    # below (`test_read_story_runs_through_the_shipped_surface`), through the
    # generic case-driven runner, exactly like every other read story. This
    # proves the SEPARATE milestone-HISTORY shape over the SAME fixture: a
    # concrete TPCS node (DepositRate) whose family's as-of axes are declared
    # on the root (Rate) alone still gets its own pin/edge attached, and a
    # `.history(...)` milestone-set read's closed historical correction and
    # current row remain distinct identities sharing one business key.
    meta = _reset_for("m-inheritance-100", profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = history_of_a_concrete_temporal_node_distinguishes_milestones(db)
    nodes = snapshot.results()
    assert len(nodes) == 2
    by_amount = {node.amount: node for node in nodes}
    historical = by_amount[Decimal("2.25")]
    current = by_amount[Decimal("2.50")]
    assert historical is not current  # distinct identities per milestone
    assert historical.grade == "B"
    assert current.grade == "A"
    historical_edge = edge_of(historical)
    current_edge = edge_of(current)
    assert historical_edge.valid_time == dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    assert historical_edge.tx_time == dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    assert current_edge.valid_time == dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    assert current_edge.tx_time == dt.datetime(2024, 2, 1, tzinfo=dt.UTC)
    # Both `pin_of` calls succeed (the root-owned axes attach a pin to a
    # concrete node exactly as they would at the abstract root or an
    # abstract-subtype position).
    pin_of(historical)
    pin_of(current)


@exercises("m-snapshot-read-007")
def test_one_to_one_peer_attaches_as_a_single_object(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_id = {person.id: person for person in snapshot.results()}
    assert by_id[1].passport is not None
    assert by_id[1].passport.number == "P-AAA"
    assert by_id[2].passport is not None
    assert by_id[2].passport.number == "P-BBB"
    assert by_id[3].passport is None  # no passport on record -> a null peer
    assert db.database_calls == [2]


@exercises("m-snapshot-read-012")
def test_animal_owner_reaches_root_and_narrowed_subtype_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    alice = snapshot.result()
    assert isinstance(alice, AnimalOwnerPerson)
    assert alice.name == "Alice"
    assert {pet.name for pet in alice.animals} == {"Rex", "Whiskers"}
    dogs = view(alice, AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", dogs)] == ["Rex"]
    assert db.database_calls == [3]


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
def test_an_older_reader_diagnoses_a_stored_subtype_it_does_not_compose(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    with pytest.raises(InvalidDataError) as refused:
        snapshot.results()
    assert [record.ordinal for record in refused.value.invalid_data] == [1]
    akela, baloo, raksha = snapshot.checked().results()
    assert isinstance(akela, Wolf)
    assert isinstance(raksha, Wolf)
    assert (akela.howl, raksha.howl) == ("aroo", "yip")
    _unknown_tag(baloo, "bear")
    assert cast("InvalidData", baloo).object_key is None
    assert db.database_calls == [1]

    query = Beast.where(Beast.all).order_by(Beast.id.asc())
    with db.stream(query, page_size=2) as stream:
        delivered: list[Any] = []
        with pytest.raises(InvalidDataError):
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
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    mowgli, bagheera, kaa = snapshot.checked().results()
    assert isinstance(mowgli, Keeper)
    assert [beast.name for beast in mowgli.beasts] == ["Akela", "Raksha"]
    assert all(isinstance(beast, Wolf) for beast in mowgli.beasts)
    # The root reaching the unrepresentable child is unavailable itself; its own
    # key decoded, so the record still names it.
    _unknown_tag(bagheera, "bear")
    assert cast("InvalidData", bagheera).object_key is not None
    assert isinstance(kaa, Keeper)
    assert kaa.beasts == ()
    assert db.database_calls == [2]

    query = Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts)
    with db.stream(query, page_size=1) as stream:
        streamed = list(stream.checked())
    assert [type(root).__name__ for root in streamed] == ["Keeper", "InvalidData", "Keeper"]
    _unknown_tag(streamed[1], "bear")
    with db.wire.stream(query, page_size=1) as wire_stream:
        wired = list(wire_stream.checked())
    _unknown_tag(wired[1], "bear")


@exercises("m-inheritance-149")
def test_a_narrowed_include_keeps_its_guard_over_the_only_composed_subtype(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    by_name = {keeper.name: keeper for keeper in snapshot.results()}
    wolves = view(by_name["Mowgli"], Keeper.beasts.narrow(Wolf))
    assert [wolf.name for wolf in cast("tuple[Any, ...]", wolves)] == ["Akela", "Raksha"]
    assert view(by_name["Bagheera"], Keeper.beasts.narrow(Wolf)) == ()
    assert is_view_loaded(by_name["Bagheera"], Keeper.beasts) is False
    assert db.database_calls == [2]


@exercises("m-inheritance-151")
def test_a_document_reader_diagnoses_a_stored_subtype_it_does_not_compose(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    akela, bruno, bear = snapshot.checked().results()
    assert isinstance(akela, DocumentWolf)
    assert isinstance(bruno, DocumentFox)
    assert (akela.howl, bruno.brush) == ("aroo", "red")
    _unknown_tag(bear, "bear")
    assert db.database_calls == [1]


@exercises("m-inheritance-152")
def test_a_subtype_document_filter_reads_only_the_composed_subtypes(
    story: GraphStory, profile_run: Any
) -> None:
    # The `name` disjunct admits the stored bear too, but the protected filter's
    # branches are the reader's composed subtypes alone, so it is neither
    # returned nor diagnosed.
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    assert sorted((type(beast).__name__, beast.name) for beast in snapshot.results()) == [
        ("Fox", "Bruno"),
        ("Wolf", "Akela"),
    ]
    assert db.database_calls == [1]


@exercises("m-inheritance-153")
def test_a_subtype_document_filter_leaves_its_include_levels_unfiltered(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    akela, bruno = snapshot.checked().results()
    _unknown_tag(akela, "bear")
    assert isinstance(bruno, DocumentFox)
    assert bruno.followers == ()
    assert db.database_calls == [2]


@exercises("m-inheritance-154")
def test_a_subtype_with_no_composed_concrete_reads_no_roots_without_a_statement(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    assert snapshot.results() == []
    assert snapshot.wire().results() == []
    assert db.database_calls == [0]
    query = Prototype.where(Prototype.all)
    assert db.wire.find(query).results() == []
    with db.stream(query, page_size=2) as stream:
        assert list(stream) == []
    with db.wire.stream(query, page_size=2) as wire_stream:
        assert list(wire_stream) == []
    assert db.observation.database_calls == 0


@exercises("m-inheritance-160")
def test_includes_of_a_subtype_with_no_composed_concrete_load_without_a_statement(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    bench, shed = snapshot.results()
    for workbench in (bench, shed):
        assert workbench.prototype_id is not None
        assert is_view_loaded(workbench, Workbench.prototype)
        assert is_view_loaded(workbench, Workbench.prototypes)
        assert (workbench.prototype, workbench.prototypes) == (None, ())
        assert is_view_loaded(workbench, Workbench.concepts) is False
    assert [gadget.label for gadget in bench.gadgets] == ["Cog", "Gear"]
    assert db.database_calls == [2]


@exercises("m-inheritance-162")
def test_includes_of_a_tpcs_position_with_no_concrete_load_without_a_statement(
    story: GraphStory, profile_run: Any
) -> None:
    db = TracedDatabase(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    bench, shed = snapshot.wire().results()
    assert (bench["conceptId"], bench["concept"], bench["concepts"]) == (8, None, [])
    assert (shed["concept"], shed["concepts"], shed["gadgets"]) == (None, [], [])
    assert "prototypes" not in bench
    assert db.database_calls == [2]


@exercises("m-inheritance-065")
def test_narrowed_pets_view_populates_per_owner(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {person.name: person for person in snapshot.results()}
    alice_dogs = view(by_name["Alice"], AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", alice_dogs)] == ["Rex"]
    bob_dogs = view(by_name["Bob"], AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", bob_dogs)] == ["Fido"]
    carol_dogs = view(by_name["Carol"], AnimalOwnerPerson.pets.narrow(Dog))
    assert carol_dogs == ()
    assert db.database_calls == [2]


@exercises("m-inheritance-066")
def test_equivalent_narrow_spellings_dedupe_to_one_view(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {person.name: person for person in snapshot.results()}
    alice_view = view(by_name["Alice"], AnimalOwnerPerson.pets.narrow(Cat, Dog))
    assert {pet.name for pet in cast("tuple[Any, ...]", alice_view)} == {"Rex", "Whiskers"}
    assert db.database_calls == [2]


@exercises("m-inheritance-067")
def test_distinct_narrowed_views_populate_independently(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    alice = next(person for person in snapshot.results() if person.name == "Alice")
    alice_dogs = view(alice, AnimalOwnerPerson.pets.narrow(Dog))
    alice_cats = view(alice, AnimalOwnerPerson.pets.narrow(Cat))
    assert [pet.name for pet in cast("tuple[Any, ...]", alice_dogs)] == ["Rex"]
    assert [pet.name for pet in cast("tuple[Any, ...]", alice_cats)] == ["Whiskers"]
    assert db.database_calls == [3]


@exercises("m-inheritance-068")
def test_a_redundant_narrow_populates_a_view_beside_the_broad_one(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    alice = next(person for person in snapshot.results() if person.name == "Alice")
    redundant = view(alice, AnimalOwnerPerson.pets.narrow(Pet))
    # The redundant narrow reaches exactly what the broad hop reaches, yet lands
    # under its own derived view key rather than merging into `pets`.
    assert sorted(pet.name for pet in alice.pets) == ["Rex", "Whiskers"]
    assert sorted(pet.name for pet in cast("tuple[Any, ...]", redundant)) == ["Rex", "Whiskers"]
    assert db.database_calls == [3]


@exercises("m-inheritance-074")
def test_disjoint_root_guards_fill_one_owner_view(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {animal.name: animal for animal in snapshot.results()}
    # Both guards fill the ORDINARY `owner` view, so the Dog and the Cat reach
    # their owner under the same key rather than a per-guard one.
    assert by_name["Rex"].owner.name == "Alice"
    assert by_name["Fido"].owner.name == "Bob"
    assert by_name["Whiskers"].owner.name == "Alice"
    # The WildBoar is admitted by neither guard, so its `owner` stays UNSET —
    # closed-world "never participated", not "no owner".
    assert is_view_loaded(by_name["Tusker"], Animal.owner) is False
    with pytest.raises(UnloadedRelationshipError, match="owner"):
        _ = by_name["Tusker"].owner
    assert db.database_calls == [3]


@exercises("m-inheritance-075")
def test_a_root_guard_beside_a_broad_path_stays_its_own_hop(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {animal.name: animal for animal in snapshot.results()}
    # The subsumed guard adds a statement and nothing else: the graph is exactly
    # the broad path's, the WildBoar included.
    assert {name: animal.owner.name for name, animal in by_name.items()} == {
        "Rex": "Alice",
        "Fido": "Bob",
        "Whiskers": "Alice",
        "Tusker": "Carol",
    }
    assert db.database_calls == [3]


@exercises("m-inheritance-078")
def test_guarded_branches_keep_their_own_parents(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {animal.name: animal for animal in snapshot.results()}
    # Both guarded owner hops fill the ordinary `owner` view; the Cat is admitted
    # by neither, so its whole branch of every path is absent.
    assert by_name["Rex"].owner.name == "Alice"
    assert by_name["Fido"].owner.name == "Bob"
    assert by_name["Tusker"].owner.name == "Carol"
    assert is_view_loaded(by_name["Whiskers"], Animal.owner) is False
    # `pets` continues from the DOG branch's owners alone, so the owner the
    # WildBoar branch reached carries none of it.
    assert sorted(pet.name for pet in by_name["Rex"].owner.pets) == ["Rex", "Whiskers"]
    assert [pet.name for pet in by_name["Fido"].owner.pets] == ["Fido"]
    assert is_view_loaded(by_name["Tusker"].owner, AnimalOwnerPerson.pets) is False
    assert db.database_calls == [4]


@exercises("m-inheritance-076")
def test_a_guarded_root_continues_through_a_narrowed_hop(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {animal.name: animal for animal in snapshot.results()}
    alice = by_name["Rex"].owner
    assert alice.name == "Alice"
    # The root guard contributed no key of its own; the segment narrow did.
    assert is_view_loaded(alice, AnimalOwnerPerson.pets) is False
    alice_dogs = view(alice, AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", alice_dogs)] == ["Rex"]
    bob_dogs = view(by_name["Fido"].owner, AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", bob_dogs)] == ["Fido"]
    # The Cat reaches the same owner state through its own Root View; root-local
    # publication keeps that node distinct. The guard excludes only the WildBoar,
    # whose whole branch of the path is therefore absent.
    assert by_name["Whiskers"].owner is not alice
    assert by_name["Whiskers"].owner == alice
    assert is_view_loaded(by_name["Tusker"], Animal.owner) is False
    assert db.database_calls == [3]


def _read_case_query(case_id: str) -> tuple[Any, Any]:
    case = corpus_case(case_id)
    model = engine.load_case_metamodel(case)
    when = cast("dict[str, object]", case_document(case)["when"])
    return model, scenario_lane.step_query({"objectQuery": when["objectQuery"]}, model)


def _projected_graph(
    case_id: str, snapshot: Snapshot[Any] | SnapshotPage[Any]
) -> dict[str, list[object]]:
    model, query = _read_case_query(case_id)
    return {
        envelope.graph_root_key(query.target.canonical, model): cast(
            "list[object]", _projected_nodes(snapshot)
        )
    }


def _assert_projected_graph(case_id: str, snapshot: Snapshot[Any]) -> None:
    case = corpus_case(case_id)
    model = engine.load_case_metamodel(case)
    compare_graph(
        _projected_graph(case_id, snapshot),
        cast("dict[str, Any]", case_document(case)["then"]["graph"]),
        CollectionKinds(model),
    )


def _projected_rows(case_id: str, snapshot: Snapshot[Any]) -> list[dict[str, object]]:
    model, query = _read_case_query(case_id)
    return [
        dict(row) for row in flat_rows(model, query, _projected_roots(snapshot), value_objects=True)
    ]


def _assert_vo_owner_graph(case_id: str, snapshot: Any, entity_name: str, pk_member: str) -> None:
    del entity_name, pk_member
    _assert_projected_graph(case_id, snapshot)


@exercises("m-value-object-028")
def test_transaction_time_only_vo_owner_as_of_latest(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Supplier", "id")
    assert db.database_calls == [1]


@exercises("m-value-object-029")
def test_transaction_time_only_vo_owner_as_of_a_past_instant(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Supplier", "id")
    assert db.database_calls == [1]


@exercises("m-value-object-030")
def test_bitemporal_vo_owner_as_of_latest(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Branch", "id")
    assert db.database_calls == [1]


@exercises("m-value-object-031")
def test_bitemporal_vo_owner_as_of_a_past_audit_point(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Branch", "id")
    assert db.database_calls == [1]


def _assert_typed_per_variant_graph(case_id: str, snapshot: Any, entity_name: str) -> None:
    del entity_name
    _assert_projected_graph(case_id, snapshot)


@exercises("m-inheritance-106")
def test_tph_abstract_root_read_materializes_typed_per_variant_instances(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Payment")
    assert db.database_calls == [1]


@exercises("m-inheritance-107")
def test_tph_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Animal")
    assert db.database_calls == [1]


@exercises("m-inheritance-108")
def test_tph_or_across_branches_materializes_typed_per_variant_instances(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Animal")
    assert db.database_calls == [1]


@exercises("m-inheritance-109")
def test_tpcs_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Document")
    assert db.database_calls == [1]


def _assert_customer_predicate_rows(case_id: str, snapshot: Any) -> None:
    """Compare the corpus's id/name projection with the materialized instances; a
    classified position states its key alone."""
    expected = cast("list[dict[str, Any]]", case_document(corpus_case(case_id))["then"]["rows"])
    observed = [
        {field: value for field, value in row.items() if field in ("id", "name")}
        for row in _projected_rows(case_id, snapshot)
    ]
    compare_rows(observed, expected)


# The seven Customer nested-predicate stories share ONE execution shape
# (reset, run, `then.rows`, one Database Call), so a single parametrized runner
# drives them — the READ-story generic-runner precedent below — with the
# behavior each case witnesses preserved as the parameter id.
@pytest.mark.parametrize(
    (),
    [
        pytest.param(
            id="nested-eq-city-selects-matching-owners", marks=exercises("m-value-object-001")
        ),
        pytest.param(
            id="deep-nested-eq-country-selects-the-matching-owner",
            marks=exercises("m-value-object-002"),
        ),
        pytest.param(
            id="nested-is-null-collapses-every-not-present-state",
            marks=exercises("m-value-object-007"),
        ),
        pytest.param(
            id="to-many-nested-exists-is-a-nonempty-test", marks=exercises("m-value-object-015")
        ),
        pytest.param(
            id="to-many-nested-not-exists-folds-every-not-present-state",
            marks=exercises("m-value-object-016"),
        ),
        pytest.param(
            id="to-many-any-element-eq-matches-some-element", marks=exercises("m-value-object-017")
        ),
        pytest.param(
            id="to-many-scoped-exists-requires-one-element-to-satisfy-both",
            marks=exercises("m-value-object-019"),
        ),
    ],
)
def test_customer_nested_predicate_story_selects_the_golden_owners(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_customer_predicate_rows(story.case_id, snapshot)
    assert db.database_calls == [1]


@pytest.mark.parametrize(
    (),
    [
        pytest.param(id="whole-nested-composite", marks=exercises("m-value-object-023")),
        pytest.param(id="composite-under-a-filter", marks=exercises("m-value-object-024")),
    ],
)
def test_customer_owner_materializes_its_composite(story: GraphStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Customer", "id")
    assert db.database_calls == [1]


def _assert_customer_locations_graph(case_id: str, snapshot: Any) -> None:
    _assert_projected_graph(case_id, snapshot)


@exercises("m-read-planning-018")
def test_customer_locations_deep_fetch_materializes_the_child_document_too(
    story: GraphStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_customer_locations_graph(story.case_id, snapshot)
    assert db.database_calls == [2]


def test_every_graph_story_mirrors_an_active_case_exactly_once() -> None:
    assert len(GRAPH_STORIES_BY_ID) == len(GRAPH_STORIES)
    for story in GRAPH_STORIES:
        model_ref = str(case_document(corpus_case(story.case_id))["model"])
        assert story.model == model_ref.removeprefix("models/").removesuffix(".yaml"), story.case_id


def _assert_database_calls(case_id: str, db: TracedDatabase) -> None:
    stated = case_format.database_calls(corpus_case(case_id), db.dialect_name)
    assert db.observation.database_calls == stated, case_id


def _run_read_story(story: ReadStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    case = case_document(corpus_case(story.case_id))
    then = case["then"]
    expected_rows = cast("list[dict[str, Any]]", then["rows"])
    expected_concurrency = case["when"].get("uow", {}).get("concurrency")

    def find_and_probe(tx: TxnContext) -> Snapshot[Any]:
        found = tx.find(story.build())
        (row,) = expected_rows
        probe = "select id from px.account where id = ? for no key update nowait"
        with closing(profile_run.control()) as peer:
            if expected_concurrency == "locking":
                with pytest.raises(DatabaseError) as failure:
                    peer.execute(probe, [row["id"]])
                assert failure.value.category == "lockWaitTimeout"
            else:
                assert peer.execute(probe, [row["id"]]) == [(row["id"],)]
        return found

    assert (story.concurrency is None) == (expected_concurrency is None), story.case_id
    if story.concurrency is not None:
        snapshot = db.transact(find_and_probe, concurrency=story.concurrency)
    else:
        snapshot = db.find(story.build())
    expects_type = any("_type" in row for row in expected_rows)
    observed_rows = [
        instance_row(
            instance,
            wire_type=_canonical_name(meta, instance) if expects_type else None,
        )
        for instance in snapshot.results()
    ]
    compare_rows(observed_rows, expected_rows)
    _assert_database_calls(story.case_id, db)


@pytest.mark.parametrize(
    "story",
    trials(
        "test_story_run.py::test_read_story_runs_through_the_shipped_surface",
        lambda exercise: READ_STORIES_BY_ID[exercise.case_id],
    ),
)
def test_read_story_runs_through_the_shipped_surface(story: ReadStory, profile_run: Any) -> None:
    _run_read_story(story, profile_run)


@pytest.mark.parametrize("case_id", sorted(WIRE_READS))
def test_a_typed_story_of_a_wire_read_answers_its_cases_rows(
    case_id: str, profile_run: Any
) -> None:
    _run_read_story(READ_STORIES_BY_ID[case_id], profile_run)


@pytest.mark.parametrize(
    "case_id",
    trials(
        "test_story_run.py::test_a_wire_read_reports_its_execution_lifecycle",
        lambda exercise: exercise.case_id,
    ),
)
def test_a_wire_read_reports_its_execution_lifecycle(case_id: str, profile_run: Any) -> None:
    case = corpus_case(case_id)
    document = case_document(case)
    then = document["then"]
    _reset_for(case_id, profile_run)
    observation = LifecycleObservation()
    model = engine.load_case_metamodel(case)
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

    query = scenario_lane.step_query(document["when"], model)
    compare_rows(
        [
            dict(row)
            for row in flat_rows(model, query, snapshot.checked().results(), value_objects=True)
        ],
        then["rows"],
    )
    assert observation.database_calls == case_format.database_calls(
        case, profile_run.port.dialect.name
    )
    assert (
        execution_lifecycle_observation(
            observation.roots, [statement.sql for statement in observation.statements]
        )
        == then["executionLifecycle"]
    )


def _milestones_in_order(graphs: list[dict[str, Any]]) -> dict[str, list[object]]:
    """A milestone-set page's roots in delivery order: its rank-ordered groups joined."""
    roots: dict[str, list[object]] = {}
    for group in graphs:
        for key, nodes in group["graph"].items():
            roots.setdefault(key, []).extend(nodes)
    return roots


@pytest.mark.parametrize(
    "story",
    trials(
        "test_story_run.py::test_page_story_runs_through_the_shipped_surface",
        lambda exercise: PAGE_STORIES_BY_ID[exercise.case_id],
    ),
)
def test_page_story_runs_through_the_shipped_surface(story: PageStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    db = TracedDatabase(profile_run.port, meta)
    query = story.build()
    if story.concurrency is None:
        page = db.page(query, size=story.size, offset=story.offset)
    else:
        page = db.transact(
            lambda tx: tx.page(query, size=story.size, offset=story.offset),
            concurrency=story.concurrency,
        )

    case = corpus_case(story.case_id)
    then = case_document(case)["then"]
    compare_graph(
        _projected_graph(story.case_id, page),
        then["graph"] if "graph" in then else _milestones_in_order(then["graphs"]),
        CollectionKinds(engine.load_case_metamodel(case), ordered_roots=True),
    )
    if "graphs" in then:
        model = engine.load_case_metamodel(case)
        assert [
            ActualWireProjection(model).pin(pin_of(root))
            for root in cast("list[Entity]", page.results())
        ] == [
            group["pin"]
            for group in then["graphs"]
            for nodes in group["graph"].values()
            for _ in nodes
        ]
    assert page.has_next is then["page"]["hasNext"], story.case_id
    _assert_database_calls(story.case_id, db)


def test_every_read_story_mirrors_an_active_case_exactly_once() -> None:
    assert len(READ_STORIES_BY_ID) == len(READ_STORIES)
    for story in READ_STORIES:
        assert corpus_case(story.case_id).shape == "read", story.case_id
        model_ref = str(case_document(corpus_case(story.case_id))["model"])
        assert story.model == model_ref.removeprefix("models/").removesuffix(".yaml"), story.case_id
