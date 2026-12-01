"""The paged read doors over scripted ports: argument refusal, its precedence, and
the obligations a page keeps when it issues no statement.

What a real database can show — the window each page reads, write licensing,
and the rows a locking page locks — is graded in `tests/api/test_offset_page.py`.
"""

from __future__ import annotations

import datetime as dt
from collections.abc import Callable
from decimal import Decimal
from typing import Any, Never, cast
from unittest.mock import patch

import pytest

from parallax.conformance._lifecycle_recording import RecordingLifecycleProvider
from parallax.conformance.dormant_position_models import DORMANT_POSITION_COLUMNS, Concept
from parallax.conformance.graph_models import POLICY_MODEL, Policy
from parallax.conformance.guide_models import Customer, Order
from parallax.conformance.scripted_clock import FixedClock
from parallax.core import (
    LATEST,
    TX_TIME,
    ConnectionAcquisitionError,
    DomainModel,
    UnsupportedError,
    UsageError,
)
from parallax.core.execution_lifecycle import (
    DatabaseCallFinished,
    DatabaseReadCompleted,
    DirectFailure,
    ReadFailed,
    ReadFinished,
    ReadStarted,
)
from parallax.core.internal.base import INT64
from parallax.core.internal.db_port import ArrayBind, MappingRow
from parallax.core.internal.object_query._fluent import ObjectQuery
from parallax.snapshot import (
    CheckedSnapshotPage,
    ReadOnlyTxnContext,
    ScopedDatabase,
    Snapshot,
    SnapshotPage,
    TxnContext,
    connect,
)
from parallax.snapshot._handle import _read
from tests._support import mirrored_models as mm
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import (
    BeginCall,
    CommitCall,
    Read,
    ReadCall,
    RollbackCall,
    ScriptedAdapter,
    Transact,
    Write,
    WriteCall,
)
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root
from tests.unit._transact_support import (
    ACCOUNT,
    FIXED,
    INSERT_SQL,
    NEW_ROW,
    account_db,
    new_account,
)

_ACCOUNTS = mm.Account.where(mm.Account.all)
_WIRE_ACCOUNTS: dict[str, object] = {
    "target": "parallax.compatibility.Account",
    "predicate": {"true": {}},
}


class _Count(int):
    pass


_NOT_SIZES = [0, -1, True, _Count(2), 1.5, "10", None]
_NOT_OFFSETS = [-1, False, _Count(0), 1.5, "10", None]

type _Reads = ScopedDatabase | ReadOnlyTxnContext | TxnContext
type _Door = Callable[[_Reads, object, object], object]


def _typed(reads: _Reads, size: object, offset: object) -> object:
    return reads.page(_ACCOUNTS, size=cast("int", size), offset=cast("int", offset))


def _wire(reads: _Reads, size: object, offset: object) -> object:
    return reads.wire.page(_WIRE_ACCOUNTS, size=cast("int", size), offset=cast("int", offset))


_DOORS = [pytest.param(_typed, id="typed"), pytest.param(_wire, id="wire")]


def _in_every_context(port: ScriptedAdapter, attempt: Callable[[_Reads], None]) -> None:
    db = account_db(port)
    attempt(db)
    db.read_only(attempt)
    db.transact(attempt)


def _recording_db(port: ScriptedAdapter, recorder: RecordingLifecycleProvider) -> ScopedDatabase:
    return own_root(
        connect(
            port,
            ACCOUNT,
            clock=FixedClock(FIXED),
            lifecycle_provider=recorder,
            binding=TEST_BINDING,
        )
    ).using_database_login()


@pytest.mark.parametrize("door", _DOORS)
@pytest.mark.parametrize("size", _NOT_SIZES)
def test_a_size_that_is_not_a_positive_int_is_refused_before_any_io(
    door: _Door, size: object
) -> None:
    port = ScriptedAdapter(Transact(), Transact())

    def attempt(reads: _Reads) -> None:
        with pytest.raises(ValueError, match=r"^size requires a positive built-in int"):
            door(reads, size, 0)

    _in_every_context(port, attempt)
    assert port.acquisitions == 2
    assert not any(isinstance(call, ReadCall) for call in port.calls)


@pytest.mark.parametrize("door", _DOORS)
@pytest.mark.parametrize("offset", _NOT_OFFSETS)
def test_an_offset_that_is_not_a_nonnegative_int_is_refused_before_any_io(
    door: _Door, offset: object
) -> None:
    port = ScriptedAdapter(Transact(), Transact())

    def attempt(reads: _Reads) -> None:
        with pytest.raises(ValueError, match=r"^offset requires a nonnegative built-in int"):
            door(reads, 1, offset)

    _in_every_context(port, attempt)
    # Each acquisition is a transaction's own; no page acquired or read anything.
    assert port.acquisitions == 2
    assert not any(isinstance(call, ReadCall) for call in port.calls)


def test_a_participating_page_refused_its_arguments_flushes_nothing() -> None:
    port = ScriptedAdapter(Transact(Write()))

    def fn(tx: TxnContext) -> None:
        tx.insert(new_account())
        with pytest.raises(ValueError, match=r"^size"):
            tx.page(_ACCOUNTS, size=0)
        assert port.calls == [BeginCall()]

    account_db(port).transact(fn)
    assert port.calls == [BeginCall(), WriteCall(INSERT_SQL, (7, "Newton", 5.00, 1)), CommitCall()]


def test_the_sharing_scope_is_judged_before_the_size() -> None:
    db = account_db(ScriptedAdapter())
    with pytest.raises(ValueError, match=r"^sharing_scope"):
        db.page(_ACCOUNTS, size=0, sharing_scope=cast("Any", "everything"))


def test_the_size_is_judged_before_the_offset() -> None:
    db = account_db(ScriptedAdapter())
    with pytest.raises(ValueError, match=r"^size"):
        db.page(_ACCOUNTS, size=0, offset=-1)
    with pytest.raises(ValueError, match=r"^size"):
        db.wire.page(_WIRE_ACCOUNTS, size=0, offset=-1)


def test_both_scalars_are_judged_before_a_malformed_wire_query() -> None:
    malformed: Any = {"target": "parallax.compatibility.Account"}
    db = account_db(ScriptedAdapter(Transact()))
    with pytest.raises(ValueError, match=r"^size"):
        db.wire.page(malformed, size=0)
    with pytest.raises(ValueError, match=r"^offset"):
        db.wire.page(malformed, size=1, offset=-1)

    def fn(rtx: ReadOnlyTxnContext) -> None:
        with pytest.raises(ValueError, match=r"^offset"):
            rtx.wire.page(malformed, size=1, offset=-1)

    db.read_only(fn)


def test_a_page_at_its_limit_still_leases_and_completes_its_read() -> None:
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter()
    db = _recording_db(port, recorder)

    page = db.page(_ACCOUNTS.limit(2), size=2, offset=2)

    assert (page.results(), page.has_next) == ([], False)
    assert port.acquisitions == 1
    assert port.calls == []
    (root,) = recorder.roots
    assert isinstance(root.events[0], ReadStarted)
    assert isinstance(root.events[-1], ReadFinished)
    assert not isinstance(root.events[-1].outcome, ReadFailed)


def test_a_participating_page_at_its_limit_still_flushes_first() -> None:
    port = ScriptedAdapter(Transact(Write()))

    def fn(tx: TxnContext) -> SnapshotPage[mm.Account]:
        tx.insert(new_account())
        page = tx.page(_ACCOUNTS.limit(1), size=3, offset=5)
        assert port.calls == [BeginCall(), WriteCall(INSERT_SQL, (7, "Newton", 5.00, 1))]
        return page

    page = account_db(port).transact(fn)
    assert (page.results(), page.has_next) == ([], False)


def test_a_page_of_a_position_with_no_concrete_still_leases_and_issues_no_statement() -> None:
    port = ScriptedAdapter()
    db = own_root(connect(port, DORMANT_POSITION_COLUMNS, binding=TEST_BINDING))
    query = Concept.where(Concept.all)

    typed = db.using_database_login().page(query, size=2, offset=1)
    wired = db.using_database_login().wire.page(query, size=2, offset=1)

    assert (typed.results(), typed.has_next) == ([], False)
    assert (wired.results(), wired.has_next) == ([], False)
    assert port.calls == []
    assert port.acquisitions == 2


_SCANS = [
    pytest.param(lambda: Policy.where(Policy.all).history(TX_TIME), id="history"),
    pytest.param(
        lambda: Policy.where(Policy.all).as_of_range(
            tx_time=(dt.datetime(2024, 1, 1, tzinfo=dt.UTC), dt.datetime(2024, 2, 1, tzinfo=dt.UTC))
        ),
        id="range",
    ),
]


@pytest.mark.parametrize("scan", _SCANS)
def test_a_deferred_scan_with_includes_is_refused_before_any_lease_or_read(
    scan: Callable[[], ObjectQuery[Policy, Policy]],
) -> None:
    port = ScriptedAdapter(Transact())
    query = scan().as_of(valid_time=LATEST).include(Policy.coverages)
    db = own_root(
        connect(port, POLICY_MODEL, clock=FixedClock(FIXED), binding=TEST_BINDING)
    ).using_database_login()

    with raises_code(UnsupportedError, "execution-feature-deferred"):
        db.page(query, size=2)
    with raises_code(UnsupportedError, "execution-feature-deferred"):
        db.transact(lambda tx: tx.page(query, size=2))

    # The one acquisition is the transaction's own; no page leased or read.
    assert port.acquisitions == 1
    assert [type(call) for call in port.calls] == [BeginCall, RollbackCall]


def test_a_page_whose_lease_fails_reports_the_failed_read() -> None:
    recorder = RecordingLifecycleProvider()
    refusal = ConnectionAcquisitionError("the pool is exhausted", reason="timeout")
    port = ScriptedAdapter(acquisition_failures=[refusal])
    db = _recording_db(port, recorder)

    with pytest.raises(ConnectionAcquisitionError) as caught:
        db.page(_ACCOUNTS, size=2)

    assert caught.value is refusal
    (root,) = recorder.roots
    finished = root.events[-1]
    assert isinstance(finished, ReadFinished)
    assert isinstance(finished.outcome, ReadFailed)
    assert port.calls == []


@pytest.mark.parametrize(
    ("door", "publication"),
    [
        pytest.param(_typed, _read.TypedPublication, id="typed"),
        pytest.param(_wire, _read.WirePublication, id="wire"),
    ],
)
def test_a_page_whose_publication_fails_releases_and_reports_the_failed_read(
    door: _Door,
    publication: type[_read.TypedPublication] | type[_read.WirePublication],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    recorder = RecordingLifecycleProvider()
    port = ScriptedAdapter(Read(rows=[NEW_ROW]))
    db = _recording_db(port, recorder)
    failure = RuntimeError("page publication failed")

    def fail_publication(*args: object, **kwargs: object) -> Never:
        raise failure

    monkeypatch.setattr(_read, "_publish_in_scope", fail_publication)
    with (
        pytest.raises(RuntimeError) as caught,
        patch.object(
            publication, "release", autospec=True, side_effect=publication.release
        ) as release,
    ):
        door(db, 1, 0)

    assert caught.value is failure
    release.assert_called_once()
    assert len(port.cleanups) == 1
    (root,) = recorder.roots
    (call,) = [event for event in root.events if isinstance(event, DatabaseCallFinished)]
    assert call.outcome == DatabaseReadCompleted(returned_rows=1)
    finished = root.events[-1]
    assert isinstance(finished, ReadFinished)
    assert isinstance(finished.outcome, ReadFailed)
    assert isinstance(finished.outcome.failure, DirectFailure)
    assert finished.outcome.failure.diagnostic.message == str(failure)


def _scoped(*rows: MappingRow) -> ScopedDatabase:
    return account_db(ScriptedAdapter(Read(rows=list(rows))))


def test_a_page_is_its_own_envelope_with_no_singular_accessor() -> None:
    page = _scoped(NEW_ROW, {**NEW_ROW, "id": 8}).page(_ACCOUNTS, size=1)

    assert not isinstance(page, Snapshot)
    assert page.has_next is True
    assert [account.id for account in page.results()] == [7]
    assert page.results() is not page.results()
    for absent in ("result", "result_or_none", "__iter__", "__len__", "__getitem__"):
        assert not hasattr(page, absent)
    checked = page.checked()
    assert isinstance(checked, CheckedSnapshotPage)
    assert (checked.has_next, checked.pin, checked.edition) == (True, page.pin, page.edition)
    for absent in ("result", "result_or_none", "wire", "checked"):
        assert not hasattr(checked, absent)
    assert repr(page) == f"SnapshotPage(roots=1, pin={page.pin!r}, has_next=True)"
    assert repr(checked) == f"CheckedSnapshotPage(roots=1, pin={page.pin!r}, has_next=True)"


def test_a_typed_page_projects_to_a_wire_page_keeping_its_fact() -> None:
    page = _scoped(NEW_ROW).page(_ACCOUNTS, size=2)
    projected = page.wire()

    assert isinstance(projected, SnapshotPage)
    assert projected.has_next is False
    assert [dict(node)["id"] for node in projected.results()] == [7]
    assert (projected.pin, projected.edition) == (page.pin, page.edition)
    assert dict(page.wire(page.results()[0]))["owner"] == "Newton"


def test_a_wire_page_answers_no_projection() -> None:
    page = _scoped(NEW_ROW).wire.page(_WIRE_ACCOUNTS, size=2)
    with raises_code(UsageError, "snapshot-wire-envelope-ineligible"):
        cast("Any", page).wire()


def test_an_offset_page_fetches_and_publishes_only_its_kept_roots_includes() -> None:
    order = {
        "id": 10,
        "customer_id": 7,
        "placed_on": dt.date(2024, 4, 1),
        "total": Decimal("5.00"),
        "version": 1,
    }
    port = ScriptedAdapter(
        Read(rows=[order, {**order, "id": 11, "customer_id": 8}]),
        Read(rows=[{"id": 7, "name": "Ada", "email": None}]),
    )
    db = own_root(connect(port, DomainModel(Customer, Order), binding=TEST_BINDING))

    page = db.using_database_login().page(Order.where(Order.all).include(Order.customer), size=1)

    (kept,) = page.results()
    assert kept.id == 10
    assert kept.customer is not None and kept.customer.id == 7
    assert page.has_next is True
    _, included = port.calls
    assert isinstance(included, ReadCall)
    assert included.binds == (ArrayBind(INT64, [7]),)
