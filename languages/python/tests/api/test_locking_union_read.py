from __future__ import annotations

import threading
from collections.abc import Callable
from contextlib import closing
from typing import Any

import pytest

from parallax.conformance._lifecycle_recording import RecordingLifecycleProvider
from parallax.core import AbstractRoot, Attr, ConcreteSubtype, DomainModel, Entity, attr
from parallax.core.execution_lifecycle import DatabaseCallStarted
from parallax.core.internal.db_error import DatabaseError
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.metamodel import TablePerConcreteSubtype
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_NAMESPACE = "locking.union"


class Craft(Entity, namespace=_NAMESPACE, inheritance=AbstractRoot(TablePerConcreteSubtype())):
    id: Attr[int] = attr(primary_key=True)
    rank: Attr[int]
    berth: Attr[int | None]


class Raft(Craft, table="lu_raft", namespace=_NAMESPACE, inheritance=ConcreteSubtype()):
    logs: Attr[int]


class Kayak(Craft, table="lu_kayak", namespace=_NAMESPACE, inheritance=ConcreteSubtype()):
    paddles: Attr[int]


_MODEL = DomainModel(Craft, Raft, Kayak)
_TABLES = {1: "lu_raft", 2: "lu_kayak", 3: "lu_raft", 4: "lu_kayak", 5: "lu_raft", 6: "lu_kayak"}
_BERTHS = {1: 10, 2: 20, 3: 30, 4: 40, 5: None, 6: None}
_BY_RANK = Craft.where(Craft.all).order_by(Craft.rank.asc())


def _seeded(profile_run: Any, provider: RecordingLifecycleProvider | None = None) -> ScopedDatabase:
    profile_run.reset(
        model_of(_MODEL),
        {
            "Raft": [
                {"id": key, "rank": key * 10, "berth": _BERTHS[key], "logs": 4} for key in (1, 3, 5)
            ],
            "Kayak": [
                {"id": key, "rank": key * 10, "berth": _BERTHS[key], "paddles": 2}
                for key in (2, 4, 6)
            ],
        },
        TEST_BINDING,
    )
    return own_root(
        connect(profile_run.port, _MODEL, lifecycle_provider=provider, binding=TEST_BINDING)
    ).using_database_login()


def _writable_from_a_peer(profile_run: Any) -> dict[int, object]:
    outcomes: dict[int, object] = {}
    for key, table in _TABLES.items():
        with closing(profile_run.control()) as peer:
            peer.execute_write("set lock_timeout = '200ms'", ())
            try:
                outcomes[key] = peer.execute_write(
                    f"update px.{table} set rank = rank where id = {key}", ()
                )
            except DatabaseError as failure:
                outcomes[key] = failure.category
    return outcomes


def _locked(*keys: int) -> dict[int, object]:
    return {key: "lockWaitTimeout" if key in keys else 1 for key in _TABLES}


def test_an_uncapped_locking_union_read_locks_what_each_branch_returns(profile_run: Any) -> None:
    db = _seeded(profile_run)

    def read_then_probe(tx: TxnContext) -> dict[int, object]:
        crafts = tx.find(Craft.where(Craft.id < 5)).results()
        assert sorted(((type(craft), craft.id) for craft in crafts), key=lambda row: row[1]) == [
            (Raft, 1),
            (Kayak, 2),
            (Raft, 3),
            (Kayak, 4),
        ]
        return _writable_from_a_peer(profile_run)

    assert db.transact(read_then_probe) == _locked(1, 2, 3, 4)


def test_a_capped_locking_union_read_leaves_skipped_and_unselected_rows_writable(
    profile_run: Any,
) -> None:
    db = _seeded(profile_run)

    def page_then_probe(tx: TxnContext) -> dict[int, object]:
        page = tx.page(_BY_RANK, size=2, offset=1)
        assert [(type(craft), craft.id) for craft in page.results()] == [(Kayak, 2), (Raft, 3)]
        return _writable_from_a_peer(profile_run)

    # Craft 1 is skipped, 2 and 3 are delivered, and 4 is the lookahead.
    assert db.transact(page_then_probe) == _locked(2, 3, 4)


@pytest.mark.parametrize("locking", [False, True], ids=["unlocked", "locking"])
def test_a_union_stream_seeks_in_each_table_through_both_null_tails(
    profile_run: Any, locking: bool
) -> None:
    db = _seeded(profile_run)
    query = Craft.where(Craft.all).order_by(Craft.berth.asc())

    def stream(source: ScopedDatabase | TxnContext) -> tuple[list[int], dict[int, object]]:
        delivered: list[int] = []
        probed: dict[int, object] = {}
        with source.stream(query, page_size=2) as crafts:
            for craft in crafts:
                delivered.append(craft.id)
                if len(delivered) == 2:
                    probed = _writable_from_a_peer(profile_run)
        return delivered, probed

    delivered, probed = db.transact(stream) if locking else stream(db)

    # Each Table's NULL berths follow every berth, in key order, across pages
    # whose continuations read the NULL tail of both Tables. The first page
    # locks its delivered rows and its lookahead, craft 3.
    assert delivered == [1, 2, 3, 4, 5, 6]
    assert probed == (_locked(1, 2, 3) if locking else _locked())


def _behind_updater(profile_run: Any, update: str, operation: Callable[[], object]) -> object:
    outcomes: list[object] = []

    def run() -> None:
        try:
            outcomes.append(operation())
        except BaseException as error:
            outcomes.append(error)

    with (
        closing(profile_run.control(autocommit=False)) as peer,
        closing(profile_run.control()) as observer,
    ):
        ((pid,),) = peer.execute("select pg_backend_pid()", [])
        peer.execute_write(update, [])
        thread = threading.Thread(target=run)
        thread.start()
        try:
            waited = False
            poll = threading.Event()
            for _ in range(500):
                ((blocked,),) = observer.execute(
                    "select count(*) from pg_stat_activity "
                    "where datname = current_database() and ? = any(pg_blocking_pids(pid)) "
                    "and position('union all' in query) > 0",
                    [pid],
                )
                if blocked:
                    waited = True
                    break
                if not thread.is_alive():
                    break
                poll.wait(0.02)
            assert waited, f"the union read did not wait behind the updater: {outcomes!r}"
            peer.execute("commit", [])
        finally:
            peer.execute("rollback", [])
            thread.join(timeout=30)
        assert not thread.is_alive()
    (outcome,) = outcomes
    if isinstance(outcome, BaseException):
        raise outcome
    return outcome


def _payload(craft: Craft) -> int:
    assert isinstance(craft, Raft | Kayak)
    return craft.logs if isinstance(craft, Raft) else craft.paddles


@pytest.mark.parametrize("capped", [False, True], ids=["uncapped", "capped"])
def test_a_locking_union_read_that_waited_publishes_the_committed_row(
    profile_run: Any, capped: bool
) -> None:
    db = _seeded(profile_run)

    def read(tx: TxnContext) -> list[tuple[int, int]]:
        crafts = tx.page(_BY_RANK, size=2, offset=1) if capped else tx.find(_BY_RANK)
        return [(craft.id, _payload(craft)) for craft in crafts.results()]

    observed = _behind_updater(
        profile_run, "update px.lu_raft set logs = 9 where id = 3", lambda: db.transact(read)
    )
    expected = [(1, 4), (2, 2), (3, 9), (4, 2), (5, 4), (6, 2)]
    assert observed == (expected[1:3] if capped else expected)


def test_a_locking_union_read_licenses_an_ungated_write_of_each_concrete(
    profile_run: Any,
) -> None:
    provider = RecordingLifecycleProvider()
    db = _seeded(profile_run, provider)

    def read_and_amend(tx: TxnContext) -> None:
        raft, kayak = tx.find(Craft.where(Craft.id.in_([3, 4])).order_by(Craft.id.asc())).results()
        assert isinstance(raft, Raft)
        assert isinstance(kayak, Kayak)
        tx.amend(raft.edit(logs=7))
        tx.amend(kayak.edit(paddles=3))

    db.transact(read_and_amend)

    statements = [
        event.statement.sql
        for event in provider.roots[-1].events
        if isinstance(event, DatabaseCallStarted)
    ]
    assert len(statements) == 3
    assert statements[0].count("for share of t0") == 2
    assert statements[1:] == [
        "update px.lu_raft set logs = ? where id = ?",
        "update px.lu_kayak set paddles = ? where id = ?",
    ]
    assert db.find(Raft.where(Raft.id == 3)).result().logs == 7
    assert db.find(Kayak.where(Kayak.id == 4)).result().paddles == 3
