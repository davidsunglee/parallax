"""Execute public-API stories through the shipped Postgres adapter.

Boundary cases run in test_boundary_run; their hand-authored stories retain the
fake-port DML proof in test_write_no_drift.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable, Mapping, Sequence
from decimal import Decimal
from pathlib import Path
from typing import Any, cast

import pytest

from parallax.conformance import engine
from parallax.conformance._lanes import scenario as scenario_lane
from parallax.conformance._lifecycle_observation import LifecycleObservation
from parallax.conformance._mechanism import envelope
from parallax.conformance._mechanism.flat_rows import flat_rows
from parallax.conformance._mechanism.given_state import apply_given_apply
from parallax.conformance.animal_owner import Person as AnimalOwnerPerson
from parallax.conformance.class_models import MODELS
from parallax.conformance.composed_beast_document_models import Fox as DocumentFox
from parallax.conformance.composed_beast_document_models import Wolf as DocumentWolf
from parallax.conformance.composed_beast_models import Beast, Keeper, Wolf
from parallax.conformance.dormant_position_models import Prototype, Workbench
from parallax.conformance.graph_stories import (
    GRAPH_STORIES,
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
    ACCOUNT_PAGE_STORIES,
    READ_STORIES,
    AccountPageStory,
    ReadStory,
)
from parallax.conformance.stories import WRITE_STORIES, WriteStory
from parallax.conformance.story_models import Order, OrderStatus
from parallax.core import LATEST, DomainModel, Entity, ObjectQuery, Pin
from parallax.core._execution._options import (
    OMITTED,
    Omitted,
)
from parallax.core.internal.base import UsageError
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import IsolationLevel
from parallax.core.internal.dialect import Dialect
from parallax.core.internal.entity import UnloadedRelationshipError
from parallax.core.internal.entity._model import class_index, model_of
from parallax.core.internal.execution import RetryPolicy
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
    connect,
    edge_of,
    is_view_loaded,
    pin_of,
    view,
)
from tests._support.bindings import TEST_BINDING, bound_model
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import (
    CollectionKinds,
    case_document,
    case_fixtures,
    compare_binds,
    compare_graph,
    compare_rows,
    instance_row,
)
from tests._support.db_port import ConnectsAsItself
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root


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


# Boundary cases execute in test_boundary_run and retain their fake-port DML proof.
_EXECUTED_STORIES = [story for story in WRITE_STORIES if story.kind != "boundary"]
_STORY_IDS = [story.case_id for story in _EXECUTED_STORIES]


@pytest.mark.parametrize("story", _EXECUTED_STORIES, ids=_STORY_IDS)
def test_story_runs_through_the_shipped_surface(story: WriteStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    # A story's scripted-clock factory supplies this consumer with a fresh
    # clock independent of `test_write_no_drift.py`.
    clock = story.clock() if story.clock is not None else None
    db = own_root(
        connect(profile_run.port, meta, clock=clock, binding=TEST_BINDING)
    ).using_database_login()

    result = story.run(db)
    if result is not None:
        # Commit and abort stories both conclude with an observing find; its
        # rows must equal the mirrored case's final `expectRows`. A scenario's
        # `expectRows` is
        # INSTANCE-form, m-case-format — physical-column-keyed, `instance_row`,
        # never the canonical camelCase `engine.wire_row` used to render).
        compare_rows([instance_row(row) for row in result], _final_find_expect_rows(story.case_id))
        return

    # A writeSequence story observes no rows; the committed table state must
    # equal the case's `then.tableState`, table for table.
    expected_state = cast(
        "dict[str, dict[str, list[dict[str, Any]]]]",
        case_document(corpus_case(story.case_id))["then"]["tableState"],
    )
    observed_state = engine.read_table_state(profile_run.port, bound_model(model_of(meta)))
    assert set(observed_state) >= set(expected_state), (story.case_id, observed_state)
    for qualifier, tables in expected_state.items():
        for table, expected_rows in tables.items():
            compare_rows([dict(row) for row in observed_state[qualifier][table]], expected_rows)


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
_GRAPH_STORIES_BY_ID = {story.case_id: story for story in GRAPH_STORIES}


class _CountingDatabase(ScopedDatabase):
    """A ``Database`` that records what each of its own operations put on the wire.

    A result carries no record of the execution that produced it
    (`m-execution-lifecycle`), and stories use the public API —
    so the per-operation Database Call counts a scenario step's own oracle grades
    are observed here, at the one boundary where "one operation" exists as a
    thing. ``database_calls`` holds one entry per :meth:`find` and :meth:`transact`
    call, in call order, which is the same partition the case's steps draw.
    """

    __slots__ = ("_root", "database_calls", "observation")
    _root: Database[Any]
    observation: LifecycleObservation
    database_calls: list[int]

    def __init__(self, adapter: Any, model: Any, clock: Any = None) -> None:
        observation = LifecycleObservation()
        root = own_root(
            Database(
                adapter.open(),
                model,
                clock=clock,
                lifecycle_provider=observation.provider,
                binding=TEST_BINDING,
            )
        )
        scoped = cast("Any", root.using_database_login())
        object.__setattr__(self, "_execution", scoped._execution)
        object.__setattr__(self, "_root", root)
        object.__setattr__(self, "observation", observation)
        object.__setattr__(self, "database_calls", [])

    def _counted[T](self, run: Callable[[], T]) -> T:
        mark = self.observation.database_calls
        try:
            return run()
        finally:
            self.database_calls.append(self.observation.database_calls - mark)

    def find[S](
        self, query: ObjectQuery[Any, S], *, sharing_scope: SharingScope = "root"
    ) -> Snapshot[S]:
        return self._counted(
            lambda: super(_CountingDatabase, self).find(query, sharing_scope=sharing_scope)
        )

    def transact[T](
        self,
        fn: Callable[[TxnContext], T],
        *,
        retry: RetryPolicy | Omitted = OMITTED,
        concurrency: ConcurrencyPreference | Omitted = OMITTED,
        isolation: IsolationLevel | Omitted = OMITTED,
    ) -> T:
        return self._counted(
            lambda: super(_CountingDatabase, self).transact(
                fn,
                retry=retry,
                concurrency=concurrency,
                isolation=isolation,
            )
        )


def _counting_connect(adapter: Any, model: Any, *, clock: Any = None) -> _CountingDatabase:
    return _CountingDatabase(adapter, model, clock)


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


class _PageScopeDatabase(_CountingDatabase):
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


def _kind_runs(db: _CountingDatabase) -> list[tuple[str, int]]:
    """The statements one handle ran, run-length encoded by port method.

    Inside a single transaction the operation boundary is gone, so the step
    partition a grouped scenario grades is recovered from the wire itself: a run
    of reads is a find, a run of writes is the flush its buffered writes reached
    the database through.
    """
    runs: list[tuple[str, int]] = []
    for call in db.observation.calls:
        if runs and runs[-1][0] == call.kind:
            runs[-1] = (call.kind, runs[-1][1] + 1)
        else:
            runs.append((call.kind, 1))
    return runs


def test_diamond_identity_shares_one_child_node(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-001"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_back_reference_cycle_resolves_to_the_root(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-011"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # The typed lane merges every projection of one row onto one node, so the
    # back-reference IS the root object rather than a lookalike re-fetch — the
    # in-memory cycle the wire lane unwinds finitely into a value tree.
    assert order.items[0].order is order
    assert order.items[1].order is order
    assert db.database_calls == [2]


def test_closed_world_unloaded_access_raises_without_sql(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-009"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    assert is_view_loaded(order, Order.statuses) is False
    with pytest.raises(UnloadedRelationshipError, match="statuses"):
        order.statuses  # noqa: B018 - the access itself is the assertion
    # The access issues no SQL of its own: the materializing find is the only
    # Database Call on record (m-snapshot-read-009 is this suite's official grader
    # for the closed-world absence witness, `lane: api-conformance`).
    assert db.database_calls == [1]


def test_empty_root_materializes_no_children(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-004"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    assert snapshot.results() == []
    assert db.database_calls == [1]


def test_empty_intermediate_level_short_circuits(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-005"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    assert order.items == ()
    assert db.database_calls == [2]


def test_a_three_hop_include_loads_every_level_in_four_calls(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-051"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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
    assert db.database_calls == [then["databaseCalls"]]


def _grade_union_level(story_id: str, snapshot: Any, db: Any) -> None:
    then = case_document(corpus_case(story_id))["then"]
    compare_graph(
        {"RateSheet": [envelope.graph_root(root) for root in snapshot.wire().checked().results()]},
        then["graph"],
        CollectionKinds(engine.load_case_metamodel(corpus_case(story_id))),
    )
    assert db.database_calls == [then["databaseCalls"]]


def test_a_temporal_union_level_reads_every_branch_at_the_root_pin(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-read-planning-028"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_an_ordered_union_level_sorts_across_its_branches(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-read-planning-029"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_an_ordered_union_level_sorts_by_members_of_its_document(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-read-planning-030"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_pinned_graph_at_a_past_valid_time_instant(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-navigate-013"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_mutation_has_no_writeback(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-010"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    mutated, reread = story.run(db)
    assert mutated.name == "Mutant"  # the in-memory copy sees the edit
    assert reread.result().name == "Ada"  # the re-read never observes it


def test_an_edited_copy_keeps_its_source_nodes_views(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-015"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, edited = story.run(db)
    order = snapshot.result()
    assert (edited.name, order.name) == ("Mutant", "Ada")
    # The copy is closed-world exactly as the node is, and answers the absence
    # the same way rather than failing on a member the rebuild dropped.
    assert is_view_loaded(edited, Order.statuses) is False
    with pytest.raises(UnloadedRelationshipError, match="statuses"):
        edited.statuses  # noqa: B018 - the access itself is the assertion
    # Neither the derivation nor the access issues SQL: the materializing find is
    # still the only Database Call on record.
    assert db.database_calls == [1]


def test_an_edit_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-016"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, edited = story.run(db)
    order = snapshot.result()
    assert (edited.name, order.name) == ("Mutant", "Ada")
    # What only this lane can show: the copy's items are the SAME objects, not
    # lookalike values. The case's own `expectGraph` grades the CONTENTS at both
    # positions and cannot tell one shared node from two equal ones.
    assert is_view_loaded(edited, Order.items) is True
    assert [item.id for item in edited.items] == [12, 11]
    assert edited.items[0] is order.items[0]
    assert edited.items[1] is order.items[1]
    # Neither the derivation nor the access issues SQL: the materializing find's
    # own two levels are still the only Database Calls on record.
    assert db.database_calls == [2]


def test_a_write_keeps_a_loaded_to_one_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-017"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, loaded_order, reread = story.run(db)
    item = snapshot.result()
    # What only this lane can show: the write replaced no node — the view still
    # holds the SAME object, which the case's `expectGraph` (contents alone)
    # cannot distinguish from an equal-valued rebuild. And the value it holds is
    # the one the read paid for, while the database is where the write is
    # observable, which is what the re-read is for.
    assert item.order is loaded_order
    assert (loaded_order.name, reread.name) == ("Ada", "Rewritten")
    # The story's own first operation: the materializing read the surviving view
    # hangs off, before the write and the re-read that follow it.
    assert db.database_calls[0] == 2


def _committed_item_ids(db: ScopedDatabase, order_id: int) -> list[int]:
    """The line items ``order_id`` owns in the DATABASE, read after a story ran.

    The composition stories' own oracle for the half their returned snapshot
    cannot show: that the insert really committed against the very order whose
    relationship the surviving view answers for. Without it a story whose
    transaction did nothing would satisfy every assertion about that view.
    """
    reread = db.find(Order.where(Order.id == order_id).include(Order.items)).result()
    return [item.id for item in reread.items]


def test_a_write_keeps_a_loaded_empty_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-018"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # Loaded and EMPTY: the view answers a value rather than raising, and the
    # value is still empty though the table now holds item 31. The per-language
    # half of the distinction m-snapshot-read-019 holds from the other side.
    assert is_view_loaded(order, Order.items) is True
    assert order.items == ()
    assert db.database_calls[0] == 2
    # The write is load-bearing: order 3 really owns item 31 now, so the empty
    # tuple above is a value only the surviving view can answer.
    assert _committed_item_ids(db, 3) == [31]


def test_a_write_keeps_an_unloaded_relationship_absent(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-019"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    order = snapshot.result()
    # Unloaded, not empty — the same fixture row, relationship and write as
    # m-snapshot-read-018, differing only in the include the read declared. This
    # language surfaces the absence by raising, so an assertion that `items` is
    # `()` here would fail, which is what keeps the two apart.
    assert is_view_loaded(order, Order.items) is False
    with pytest.raises(UnloadedRelationshipError, match="items"):
        order.items  # noqa: B018 - the access itself is the assertion
    # The access issues no SQL of its own, the write's own unit of work aside:
    # the materializing find is the only Database Call this snapshot ever cost.
    assert db.database_calls[0] == 1
    # This case's lane has no corpus executor at all, so the write it composes
    # across is proven here or nowhere: order 3 really owns item 31, and the
    # relationship stayed absent across a write that genuinely landed on it.
    assert _committed_item_ids(db, 3) == [31]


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


def _wire_path(snapshot: Snapshot[Any], path: str) -> list[object]:
    current: list[object] = cast("list[object]", _projected_nodes(snapshot))
    for segment in path.split("."):
        reached: list[object] = []
        for node in current:
            if not isinstance(node, Mapping):
                continue
            value = cast("Mapping[str, object]", node).get(segment)
            if isinstance(value, list):
                reached.extend(cast("list[object]", value))
            elif value is not None:
                reached.append(value)
        current = reached
    return current


def _assert_surviving_view(case_id: str, entity: str, nodes: Sequence[object]) -> None:
    """Grade a composition story's surviving relationship view against the whole
    ``expectGraph`` its access step authors, through the SAME model-driven
    comparator the wire lane grades that step by — so every leaf the case states
    is asserted here rather than the handful an assertion happens to name."""
    compare_graph(
        {entity: list(nodes)},
        _access_expect_graph(case_id),
        CollectionKinds(engine.load_case_metamodel(corpus_case(case_id))),
    )


def _assert_read_step_graph(case_id: str, index: int, snapshot: Snapshot[Any]) -> None:
    """Grade one of a story's own finds against the whole ``expectGraph`` the
    scenario's step at ``index`` authors — the observable's READ placement.

    The graded value is the whole graph that find materialized: each root's own
    members, plus the ``member`` relationship its Include Path populated, read
    off the typed nodes the story holds and compared through the SAME
    model-driven comparator the wire lane grades the step by. The observation is
    read from the source envelope's public Wire projection, so no test-owned
    traversal of Typed fields participates.
    """
    step = _scenario_steps(case_id)[index]
    case = corpus_case(case_id)
    model = engine.load_case_metamodel(case)
    query = scenario_lane.step_query(step, model)
    observed = scenario_lane.read_step_graph(case, model, index, step, query, snapshot.wire())
    assert observed is not None
    compare_graph(
        cast("dict[str, Any]", observed["graph"]),
        cast("dict[str, Any]", step["expectGraph"]),
        CollectionKinds(model),
    )


def _assert_find_step_rows(case_id: str, index: int, snapshot: Snapshot[Any]) -> None:
    """Grade one of a composition story's own finds against the ``expectRows``
    the scenario's find at ``index`` states.

    Both of them: the materializing read whose root the surviving view hangs off,
    and the read-back where the write IS observable. A story that rooted on
    another row — or whose read-back reached rows the case does not state —
    fails on the step it mirrors rather than on the relationship view alone.
    """
    case = corpus_case(case_id)
    model = engine.load_case_metamodel(case)
    step = _scenario_finds(case_id)[index]
    query = scenario_lane.step_query(step, model)
    compare_rows(
        [
            dict(row)
            for row in flat_rows(model, query, _projected_roots(snapshot), value_objects=True)
        ],
        cast("list[dict[str, Any]]", step["expectRows"]),
    )


def _assert_composition_units(case_id: str, db: _CountingDatabase) -> None:
    """A composition story's units of work each cost the Database Calls the scenario
    step they mirror authors, and together the case's own ``then.databaseCalls``.

    ``db.database_calls`` holds the story's own ``find`` and ``transact`` calls in
    AUTHORED order, one per scenario step that touches the database — every find
    and every write, which is the same partition the case's own steps draw. A
    zero-Database-Call `access` rides on the counter of the find its `on` names, so
    its declared cost is added there rather than counted on its own: a
    re-fetching access breaks that find's equality.

    Per step and in total, because the aggregate alone admits compensating
    errors: a read-back that re-read the root with an include costs one
    Database Call too many, which a write that skipped its resolving read would pay for.
    """
    steps = _scenario_steps(case_id)
    expected = [
        cast("int", step["databaseCalls"])
        + sum(
            cast("int", rider["databaseCalls"])
            for rider in steps
            if rider.get("action") == "access" and rider.get("on") == index
        )
        for index, step in enumerate(steps)
        if "write" in step or "objectQuery" in step
    ]
    assert db.database_calls == expected, case_id
    assert sum(db.database_calls) == case_document(corpus_case(case_id))["then"]["databaseCalls"], (
        case_id
    )


def test_a_delete_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-020"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, loaded_items, _committed, reread = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    _assert_surviving_view(story.case_id, "OrderItem", _wire_path(snapshot, "items"))
    # The multiset comparison above cannot see order; the relationship declares
    # `id desc`, and the destroyed row is still in its declared position.
    assert [item.id for item in loaded_items] == [12, 11]
    # What only this lane can show: it is the SAME object — an eviction that
    # replaced it with an equal-valued rebuild would satisfy the case's
    # `expectGraph` and fail here.
    assert snapshot.result().items[1] is loaded_items[1]
    # The delete is load-bearing: item 11 is gone from the database, so the node
    # the view still answers denotes a row no read can reach.
    _assert_find_step_rows(story.case_id, 1, reread)
    _assert_composition_units(story.case_id, db)


def test_a_rectangle_split_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-025"]
    meta = _reset_for(story.case_id, profile_run)
    # The case's own `at:` instant, so the rectangles the split chains open where
    # the case says they do and its read-back rows are gradable at all.
    clock = story.clock() if story.clock is not None else None
    db = _counting_connect(profile_run.port, meta, clock=clock)
    snapshot, loaded_coverages, _committed, reread = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    _assert_surviving_view(story.case_id, "Coverage", _wire_path(snapshot, "coverages"))
    assert snapshot.result().coverages[0] is loaded_coverages[0]
    # The re-read takes the SAME pin and answers the middle rectangle the split
    # chained, so the two disagree by construction — which is what a bitemporal
    # store is for.
    _assert_find_step_rows(story.case_id, 1, reread)
    _assert_composition_units(story.case_id, db)


def test_a_termination_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-021"]
    meta = _reset_for(story.case_id, profile_run)
    # The case's own `at:` instant, so the close binds what the case says it does.
    clock = story.clock() if story.clock is not None else None
    db = _counting_connect(profile_run.port, meta, clock=clock)
    snapshot, loaded_lines, _committed, reread = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    _assert_surviving_view(story.case_id, "InvoiceLine", _wire_path(snapshot, "lines"))
    assert sorted(line.id for line in loaded_lines) == [1000, 1001]
    # What only this lane can show: each is the SAME object. An equal-valued rebuild
    # would satisfy the case's `expectGraph` and fail here.
    for retained, loaded in zip(snapshot.result().lines, loaded_lines, strict=True):
        assert retained is loaded
    # The terminate is load-bearing: the same relationship at Latest holds 1000 alone.
    _assert_find_step_rows(story.case_id, 1, reread)
    _assert_composition_units(story.case_id, db)


def test_an_edit_chain_keeps_a_loaded_relationship_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-022"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, renamed, restated = story.run(db)
    order = snapshot.result()
    _assert_find_step_rows(story.case_id, 0, snapshot)
    # The case's own access names step 0, so its `expectGraph` is the SOURCE's
    # view — graded here through the same comparator the wire lane uses.
    _assert_surviving_view(story.case_id, "OrderItem", _wire_path(snapshot, "items"))
    # What only this lane holds: the copies themselves. Each hop of the chain
    # answers the SAME materialized children, which is what makes the chain a
    # chain of copies rather than one dict written twice — and the change-free
    # hop carries the authored one's assignment while the source keeps its own.
    assert (order.name, renamed.name, restated.name) == ("Ada", "Mutant", "Mutant")
    assert [copy.items[0] is order.items[0] for copy in (renamed, restated)] == [True, True]
    assert [copy.items[1] is order.items[1] for copy in (renamed, restated)] == [True, True]
    _assert_composition_units(story.case_id, db)


def test_a_write_keeps_a_loaded_value_object_document(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-023"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot, loaded_customer, _committed, reread = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    _assert_surviving_view(story.case_id, "Customer", _wire_path(snapshot, "customer"))
    # The comparator above already grades `phones` POSITIONALLY (a
    # `multiplicity: many` Value Object); this states the order in the open, so a
    # reader can see that the surviving document and the written one are the same
    # two elements in opposite sequence.
    assert [(phone.type, phone.number) for phone in loaded_customer.address.phones] == [
        ("home", "555-1234"),
        ("work", "555-9999"),
    ]
    # What only this lane can show: the write replaced no node — the view still
    # holds the SAME object, which the case's `expectGraph` cannot distinguish
    # from an equal-valued rebuild.
    assert snapshot.result().customer is loaded_customer
    # The re-read is where the write IS observable, and it disagrees with the
    # surviving view on both the changed leaf and the element order.
    _assert_find_step_rows(story.case_id, 1, reread)
    _assert_composition_units(story.case_id, db)


def test_a_write_keeps_a_view_over_freshly_inserted_rows(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-024"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    _created, snapshot, loaded_items, _committed, reread = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    _assert_surviving_view(story.case_id, "OrderItem", _wire_path(snapshot, "items"))
    # What only this lane can show: it is the SAME object, not an equal-valued
    # rebuild the case's contents comparison would also accept.
    assert snapshot.result().items[0] is loaded_items[0]
    # The update is load-bearing: the row the view still answers for carries the
    # rewritten sku in the database, so `C-610` is a value only the surviving
    # view can produce — and the insert before it is what put the row there.
    _assert_find_step_rows(story.case_id, 1, reread)
    _assert_composition_units(story.case_id, db)


def test_a_multi_hop_access_drops_its_null_branches(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-026"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_find_step_rows(story.case_id, 0, snapshot)
    order = snapshot.result()
    # The walk the case states, performed on the developer surface: every status's
    # own `order_item` view, in traversal order, with the order-level status's
    # loaded-NULL branch dropped.
    reached = [status.order_item for status in order.statuses if status.order_item is not None]
    _assert_surviving_view(story.case_id, "OrderItem", _wire_path(snapshot, "statuses.orderItem"))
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
    _assert_composition_units(story.case_id, db)


def test_a_grouped_read_observes_its_own_relationship_writes(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-unit-work-029"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    before, after = story.run(db)
    # Both finds, against the graph each of them authors: step 0's two fixture
    # items and step 2's three, with the group's own insert and update in them.
    _assert_read_step_graph(story.case_id, 0, before)
    _assert_read_step_graph(story.case_id, 2, after)
    # The two reads are separate materializations of one relationship, so the
    # second answers NEW nodes rather than the first's — the half a contents
    # comparison cannot see, and the opposite of what a surviving-view story
    # asserts. The first still answers what it fetched.
    assert [item.id for item in before.result().items] == [12, 11]
    assert [item.id for item in after.result().items] == [13, 12, 11]
    assert after.result().items[2] is not before.result().items[1]
    assert before.result().items[1].sku == "A-100"
    # In total, and step by step. The group's own steps run inside ONE
    # transaction, so what separates them at the wire is which port method ran
    # each statement: two reads for the first find, two writes for the group's
    # own insert and update, which the dependent find's Flush presents, then
    # that find's two reads — no resolving read for the write, because the
    # group's own find already published the row its update settles against.
    steps = _scenario_steps(story.case_id)
    assert db.database_calls == [case_document(corpus_case(story.case_id))["then"]["databaseCalls"]]
    assert _kind_runs(db) == [
        ("read", steps[0]["databaseCalls"]),
        ("write", len(steps[2]["flush"])),
        ("read", len(steps[2]["statements"])),
    ]
    # The group really committed: a fresh read outside it observes what the
    # dependent find observed inside it.
    assert _committed_item_ids(db, 1) == [13, 12, 11]


def test_a_finite_transaction_time_pinned_view_is_read_only(profile_run: Any) -> None:
    meta = _reset_for("m-temporal-write-092", profile_run)
    db = _counting_connect(profile_run.port, meta)
    before = engine.read_table_state(profile_run.port, bound_model(model_of(meta)))
    with raises_code(UsageError, "transaction-time-pin-read-only") as refused:
        a_finite_transaction_time_pinned_view_is_read_only(db)
    assert refused.value.code == "transaction-time-pin-read-only"
    # The case's own `databaseCalls: 0` on the mutate step, graded as durable state:
    # the superseded milestone and the current one stand exactly as they were, so
    # nothing appended and nothing was rewritten.
    assert engine.read_table_state(profile_run.port, bound_model(model_of(meta))) == before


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
    db = _counting_connect(profile_run.port, meta)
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


def test_one_to_one_peer_attaches_as_a_single_object(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-007"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    by_id = {person.id: person for person in snapshot.results()}
    assert by_id[1].passport is not None
    assert by_id[1].passport.number == "P-AAA"
    assert by_id[2].passport is not None
    assert by_id[2].passport.number == "P-BBB"
    assert by_id[3].passport is None  # no passport on record -> a null peer
    assert db.database_calls == [2]


def test_animal_owner_reaches_root_and_narrowed_subtype_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-snapshot-read-012"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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
    typed = cast("InvalidData[object]", record)
    assert typed.data is None
    (issue,) = typed.issues
    assert (issue.code, issue.entity, issue.member, issue.object_key, issue.path) == (
        "stored-data-family-tag-unknown",
        _BEAST,
        None,
        None,
        (),
    )
    assert issue.stored_value == stored


def test_an_older_reader_diagnoses_a_stored_subtype_it_does_not_compose(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-147"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    with pytest.raises(InvalidDataError) as refused:
        snapshot.results()
    assert [record.ordinal for record in refused.value.invalid_data] == [1]
    akela, baloo, raksha = snapshot.checked().results()
    assert isinstance(akela, Wolf)
    assert isinstance(raksha, Wolf)
    assert (akela.howl, raksha.howl) == ("aroo", "yip")
    _unknown_tag(baloo, "bear")
    assert cast("InvalidData[object]", baloo).object_key is None
    assert db.database_calls == [1]

    query = Beast.where(Beast.all).order_by(Beast.id.asc())
    with db.stream(query, batch_size=2) as stream:
        delivered: list[Any] = []
        with pytest.raises(InvalidDataError):
            delivered.extend(stream)
    assert [beast.name for beast in delivered] == ["Akela"]
    with db.wire.stream(query, batch_size=2) as wire_stream:
        streamed = list(wire_stream.checked())
    _unknown_tag(streamed[1], "bear")
    assert [cast("WireEntity", streamed[index])["name"] for index in (0, 2)] == [
        "Akela",
        "Raksha",
    ]


def test_a_broad_include_diagnoses_a_child_subtype_its_reader_does_not_compose(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-148"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    mowgli, bagheera, kaa = snapshot.checked().results()
    assert isinstance(mowgli, Keeper)
    assert [beast.name for beast in mowgli.beasts] == ["Akela", "Raksha"]
    assert all(isinstance(beast, Wolf) for beast in mowgli.beasts)
    # The root reaching the unrepresentable child is unavailable itself; its own
    # key decoded, so the record still names it.
    _unknown_tag(bagheera, "bear")
    assert cast("InvalidData[object]", bagheera).object_key is not None
    assert isinstance(kaa, Keeper)
    assert kaa.beasts == ()
    assert db.database_calls == [2]

    query = Keeper.where(Keeper.all).order_by(Keeper.id.asc()).include(Keeper.beasts)
    with db.stream(query, batch_size=1) as stream:
        streamed = list(stream.checked())
    assert [type(root).__name__ for root in streamed] == ["Keeper", "InvalidData", "Keeper"]
    _unknown_tag(streamed[1], "bear")
    with db.wire.stream(query, batch_size=1) as wire_stream:
        wired = list(wire_stream.checked())
    _unknown_tag(wired[1], "bear")


def test_a_narrowed_include_keeps_its_guard_over_the_only_composed_subtype(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-149"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    by_name = {keeper.name: keeper for keeper in snapshot.results()}
    wolves = view(by_name["Mowgli"], Keeper.beasts.narrow(Wolf))
    assert [wolf.name for wolf in cast("tuple[Any, ...]", wolves)] == ["Akela", "Raksha"]
    assert view(by_name["Bagheera"], Keeper.beasts.narrow(Wolf)) == ()
    assert is_view_loaded(by_name["Bagheera"], Keeper.beasts) is False
    assert db.database_calls == [2]


def test_a_document_reader_diagnoses_a_stored_subtype_it_does_not_compose(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-151"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    akela, bruno, bear = snapshot.checked().results()
    assert isinstance(akela, DocumentWolf)
    assert isinstance(bruno, DocumentFox)
    assert (akela.howl, bruno.brush) == ("aroo", "red")
    _unknown_tag(bear, "bear")
    assert db.database_calls == [1]


def test_a_subtype_document_filter_reads_only_the_composed_subtypes(profile_run: Any) -> None:
    # The `name` disjunct admits the stored bear too, but the protected filter's
    # branches are the reader's composed subtypes alone, so it is neither
    # returned nor diagnosed.
    story = _GRAPH_STORIES_BY_ID["m-inheritance-152"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    assert sorted((type(beast).__name__, beast.name) for beast in snapshot.results()) == [
        ("Fox", "Bruno"),
        ("Wolf", "Akela"),
    ]
    assert db.database_calls == [1]


def test_a_subtype_document_filter_leaves_its_include_levels_unfiltered(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-153"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    akela, bruno = snapshot.checked().results()
    _unknown_tag(akela, "bear")
    assert isinstance(bruno, DocumentFox)
    assert bruno.followers == ()
    assert db.database_calls == [2]


def test_a_subtype_with_no_composed_concrete_reads_no_roots_without_a_statement(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-154"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    assert snapshot.results() == []
    assert snapshot.wire().results() == []
    assert db.database_calls == [0]
    query = Prototype.where(Prototype.all)
    assert db.wire.find(query).results() == []
    with db.stream(query, batch_size=2) as stream:
        assert list(stream) == []
    with db.wire.stream(query, batch_size=2) as wire_stream:
        assert list(wire_stream) == []
    assert db.observation.database_calls == 0


def test_includes_of_a_subtype_with_no_composed_concrete_load_without_a_statement(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-160"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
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


def test_includes_of_a_tpcs_position_with_no_concrete_load_without_a_statement(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-162"]
    db = _counting_connect(profile_run.port, _reset_for(story.case_id, profile_run))
    snapshot = story.run(db)

    bench, shed = snapshot.wire().results()
    assert (bench["conceptId"], bench["concept"], bench["concepts"]) == (8, None, [])
    assert (shed["concept"], shed["concepts"], shed["gadgets"]) == (None, [], [])
    assert "prototypes" not in bench
    assert db.database_calls == [2]


def test_narrowed_pets_view_populates_per_owner(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-065"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {person.name: person for person in snapshot.results()}
    alice_dogs = view(by_name["Alice"], AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", alice_dogs)] == ["Rex"]
    bob_dogs = view(by_name["Bob"], AnimalOwnerPerson.pets.narrow(Dog))
    assert [dog.name for dog in cast("tuple[Any, ...]", bob_dogs)] == ["Fido"]
    carol_dogs = view(by_name["Carol"], AnimalOwnerPerson.pets.narrow(Dog))
    assert carol_dogs == ()
    assert db.database_calls == [2]


def test_equivalent_narrow_spellings_dedupe_to_one_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-066"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    by_name = {person.name: person for person in snapshot.results()}
    alice_view = view(by_name["Alice"], AnimalOwnerPerson.pets.narrow(Cat, Dog))
    assert {pet.name for pet in cast("tuple[Any, ...]", alice_view)} == {"Rex", "Whiskers"}
    assert db.database_calls == [2]


def test_distinct_narrowed_views_populate_independently(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-067"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    alice = next(person for person in snapshot.results() if person.name == "Alice")
    alice_dogs = view(alice, AnimalOwnerPerson.pets.narrow(Dog))
    alice_cats = view(alice, AnimalOwnerPerson.pets.narrow(Cat))
    assert [pet.name for pet in cast("tuple[Any, ...]", alice_dogs)] == ["Rex"]
    assert [pet.name for pet in cast("tuple[Any, ...]", alice_cats)] == ["Whiskers"]
    assert db.database_calls == [3]


def test_a_redundant_narrow_populates_a_view_beside_the_broad_one(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-068"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    alice = next(person for person in snapshot.results() if person.name == "Alice")
    redundant = view(alice, AnimalOwnerPerson.pets.narrow(Pet))
    # The redundant narrow reaches exactly what the broad hop reaches, yet lands
    # under its own derived view key rather than merging into `pets`.
    assert sorted(pet.name for pet in alice.pets) == ["Rex", "Whiskers"]
    assert sorted(pet.name for pet in cast("tuple[Any, ...]", redundant)) == ["Rex", "Whiskers"]
    assert db.database_calls == [3]


def test_disjoint_root_guards_fill_one_owner_view(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-074"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_a_root_guard_beside_a_broad_path_stays_its_own_hop(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-075"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_guarded_branches_keep_their_own_parents(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-078"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_a_guarded_root_continues_through_a_narrowed_hop(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-076"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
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


def test_transaction_time_only_vo_owner_as_of_latest(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-value-object-028"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Supplier", "id")
    assert db.database_calls == [1]


def test_transaction_time_only_vo_owner_as_of_a_past_instant(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-value-object-029"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Supplier", "id")
    assert db.database_calls == [1]


def test_bitemporal_vo_owner_as_of_latest(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-value-object-030"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Branch", "id")
    assert db.database_calls == [1]


def test_bitemporal_vo_owner_as_of_a_past_audit_point(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-value-object-031"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Branch", "id")
    assert db.database_calls == [1]


def _assert_typed_per_variant_graph(case_id: str, snapshot: Any, entity_name: str) -> None:
    del entity_name
    _assert_projected_graph(case_id, snapshot)


def test_tph_abstract_root_read_materializes_typed_per_variant_instances(profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-106"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Payment")
    assert db.database_calls == [1]


def test_tph_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-107"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Animal")
    assert db.database_calls == [1]


def test_tph_or_across_branches_materializes_typed_per_variant_instances(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-108"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Animal")
    assert db.database_calls == [1]


def test_tpcs_narrow_to_abstract_subtype_materializes_typed_per_variant_instances(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-inheritance-109"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_typed_per_variant_graph(story.case_id, snapshot, "Document")
    assert db.database_calls == [1]


def _assert_customer_predicate_rows(case_id: str, snapshot: Any) -> None:
    """Compare the corpus's id/name projection with the materialized instances."""
    expected = cast("list[dict[str, Any]]", case_document(corpus_case(case_id))["then"]["rows"])
    observed = [
        {field: row[field] for field in ("id", "name")}
        for row in _projected_rows(case_id, snapshot)
    ]
    compare_rows(observed, expected)


# The seven Customer nested-predicate stories share ONE execution shape
# (reset, run, `then.rows`, one Database Call), so a single parametrized runner
# drives them — the READ-story generic-runner precedent below — with the
# behavior each case witnesses preserved as the parameter id.
@pytest.mark.parametrize(
    "case_id",
    [
        pytest.param("m-value-object-001", id="nested-eq-city-selects-matching-owners"),
        pytest.param("m-value-object-002", id="deep-nested-eq-country-selects-the-matching-owner"),
        pytest.param("m-value-object-007", id="nested-is-null-collapses-every-not-present-state"),
        pytest.param("m-value-object-015", id="to-many-nested-exists-is-a-nonempty-test"),
        pytest.param(
            "m-value-object-016", id="to-many-nested-not-exists-folds-every-not-present-state"
        ),
        pytest.param("m-value-object-017", id="to-many-any-element-eq-matches-some-element"),
        pytest.param(
            "m-value-object-019", id="to-many-scoped-exists-requires-one-element-to-satisfy-both"
        ),
    ],
)
def test_customer_nested_predicate_story_selects_the_golden_owners(
    case_id: str, profile_run: Any
) -> None:
    story = _GRAPH_STORIES_BY_ID[case_id]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_customer_predicate_rows(story.case_id, snapshot)
    assert db.database_calls == [1]


@pytest.mark.parametrize(
    "case_id",
    [
        pytest.param("m-value-object-023", id="whole-nested-composite"),
        pytest.param("m-value-object-024", id="composite-under-a-filter"),
    ],
)
def test_customer_owner_materializes_its_composite(case_id: str, profile_run: Any) -> None:
    story = _GRAPH_STORIES_BY_ID[case_id]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_vo_owner_graph(story.case_id, snapshot, "Customer", "id")
    assert db.database_calls == [1]


def _assert_customer_locations_graph(case_id: str, snapshot: Any) -> None:
    _assert_projected_graph(case_id, snapshot)


def test_customer_locations_deep_fetch_materializes_the_child_document_too(
    profile_run: Any,
) -> None:
    story = _GRAPH_STORIES_BY_ID["m-read-planning-018"]
    meta = _reset_for(story.case_id, profile_run)
    db = _counting_connect(profile_run.port, meta)
    snapshot = story.run(db)
    _assert_customer_locations_graph(story.case_id, snapshot)
    assert db.database_calls == [2]


def test_every_graph_story_mirrors_an_active_case_exactly_once() -> None:
    assert len(_GRAPH_STORIES_BY_ID) == len(GRAPH_STORIES)
    for story in GRAPH_STORIES:
        model_ref = str(case_document(corpus_case(story.case_id))["model"])
        assert story.model == model_ref.removeprefix("models/").removesuffix(".yaml"), story.case_id


# --------------------------------------------------------------------------- #
# Read stories use one generic runner, unlike                                 #
# the write/graph stories above — every read-only example's execution shape   #
# is identical (reset, `db.find(build())`, compare), so ONE parametrized test #
# drives every `read_stories.READ_STORIES` entry instead of a hand-rolled     #
# per-case function. Grading is the case's own `then.rows` (order-insensitive,#
# exact-typed, physical-column-keyed — `instance_row`, never the canonical    #
# camelCase `orderedOn` spelling `then.rows` never uses) plus `then.databaseCalls`#
# when the case declares it. `_type` is reported only for a case whose #
# own oracle rows declare it (an abstract-root inheritance read) — the        #
# API-suite's own polymorphism observation (`queries-and-results.md`:         #
# `type(node)`"), not a field the developer surface itself exposes.           #
#                                                                              #
# `story.concurrency` (the `m-concurrency` matrix) opts a story into the         #
# transactional half: `tx.find(build())` inside a `db.transact` of the        #
# declared Concurrency Preference, still graded against the SAME `then.rows`  #
# oracle, PLUS the statements this story's own find actually executed         #
# (`_StatementCapturePort` below) — the runtime proof that the preference and #
# the read target's own Concurrency Facet together drive whether the          #
# emitted SQL carries the shared read-lock suffix (unobservable from          #
# `then.rows` alone: two stories can return identical rows while one holds a  #
# lock and the other does not).                                               #
# --------------------------------------------------------------------------- #
_READ_STORY_IDS = [story.case_id for story in READ_STORIES]


class _StatementCapturePort(ConnectsAsItself):
    """A pass-through ``m-db-port`` decorator capturing every SQL statement +
    binds a read story's find ACTUALLY executes: `then.rows` alone cannot
    distinguish whether a `m-concurrency` story's runtime developer path emitted
    the shared read-lock suffix; only the statement text can. ``transaction``
    nests another capture wrapper sharing this SAME ``statements`` list, because
    the underlying provider hands ``body`` ITSELF rather than this decorator, so
    a `tx.find` inside `db.transact` is captured from the SAME single execution
    as a non-transactional `db.find`.
    """

    def __init__(
        self, inner: Any, statements: list[tuple[str, tuple[object, ...]]] | None = None
    ) -> None:
        self._inner = inner
        self.statements: list[tuple[str, tuple[object, ...]]] = (
            statements if statements is not None else []
        )

    @property
    def dialect(self) -> Dialect:
        return cast("Dialect", self._inner.dialect)

    def execute(
        self,
        sql: str,
        binds: Any,
        document_reads: Sequence[tuple[int, int]] = (),
        *,
        read_only: bool = False,
    ) -> list[dict[str, Any]]:
        self.statements.append((sql, tuple(binds)))
        return self._inner.execute(sql, binds, document_reads=document_reads, read_only=read_only)

    def execute_write(self, sql: str, binds: Any) -> int:
        return self._inner.execute_write(sql, binds)

    def transaction(
        self, body: Any, *, isolation: str | None = None, access_mode: str | None = None
    ) -> Any:
        statements = self.statements

        def wrapped(conn: Any) -> Any:
            return body(_StatementCapturePort(conn, statements=statements))

        return self._inner.transaction(wrapped, isolation=isolation, access_mode=access_mode)


def test_statement_capture_forwards_document_read_metadata() -> None:
    class _Inner:
        def execute(
            self,
            sql: str,
            binds: Any,
            document_reads: Sequence[tuple[int, int]] = (),
            *,
            read_only: bool = False,
        ) -> list[dict[str, Any]]:
            assert (sql, tuple(binds), tuple(document_reads)) == (
                "select false, payload",
                (),
                ((0, 1),),
            )
            return []

    assert _StatementCapturePort(_Inner()).execute("select false, payload", [], ((0, 1),)) == []


@pytest.mark.parametrize("story", READ_STORIES, ids=_READ_STORY_IDS)
def test_read_story_runs_through_the_shipped_surface(story: ReadStory, profile_run: Any) -> None:
    meta = _reset_for(story.case_id, profile_run)
    port = _StatementCapturePort(profile_run.port)
    db = own_root(connect(port, meta, binding=TEST_BINDING)).using_database_login()
    if story.concurrency is not None:
        snapshot = db.transact(lambda tx: tx.find(story.build()), concurrency=story.concurrency)
    else:
        snapshot = db.find(story.build())
    then = cast("dict[str, Any]", case_document(corpus_case(story.case_id))["then"])
    expected_rows = cast("list[dict[str, Any]]", then["rows"])
    expects_type = any("_type" in row for row in expected_rows)
    observed_rows = [
        instance_row(
            instance,
            wire_type=_canonical_name(meta, instance) if expects_type else None,
        )
        for instance in snapshot.results()
    ]
    compare_rows(observed_rows, expected_rows)
    _assert_read_story_statements(story.case_id, port, then)


@pytest.mark.parametrize("story", ACCOUNT_PAGE_STORIES, ids=lambda story: story.case_id)
def test_page_story_runs_through_the_shipped_surface(
    story: AccountPageStory, profile_run: Any
) -> None:
    meta = _reset_for(story.case_id, profile_run)
    port = _StatementCapturePort(profile_run.port)
    db = own_root(connect(port, meta, binding=TEST_BINDING)).using_database_login()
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
        then["graph"],
        CollectionKinds(engine.load_case_metamodel(case), ordered_roots=True),
    )
    assert page.has_next is then["page"]["hasNext"], story.case_id
    _assert_read_story_statements(story.case_id, port, then)


def _assert_read_story_statements(
    case_id: str, port: _StatementCapturePort, then: dict[str, Any]
) -> None:
    expected_database_calls = then.get("databaseCalls")
    if expected_database_calls is not None:
        assert len(port.statements) == expected_database_calls, case_id

    golden_statements = then.get("statements")
    assert golden_statements is not None, case_id
    golden_statements = cast("list[dict[str, Any]]", golden_statements)
    assert len(port.statements) == len(golden_statements), (case_id, port.statements)
    for (sql, binds), entry in zip(port.statements, golden_statements, strict=True):
        golden_sql = entry["sql"]
        golden_text = (
            cast("dict[str, str]", golden_sql)["postgres"]
            if isinstance(golden_sql, dict)
            else golden_sql
        )
        assert sql == cast("str", golden_text), case_id
        golden_binds = entry.get("binds", [])
        if isinstance(golden_binds, dict):
            golden_binds = cast("dict[str, object]", golden_binds)["postgres"]
        compare_binds(binds, cast("list[object]", golden_binds))


def test_every_read_story_mirrors_an_active_case_exactly_once() -> None:
    by_id = {story.case_id: story for story in READ_STORIES}
    assert len(by_id) == len(READ_STORIES)
    for story in READ_STORIES:
        assert corpus_case(story.case_id).shape == "read", story.case_id
        model_ref = str(case_document(corpus_case(story.case_id))["model"])
        assert story.model == model_ref.removeprefix("models/").removesuffix(".yaml"), story.case_id
