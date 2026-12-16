"""Where an edit of a pending Bitemporal opening goes when a unique value
another write releases keeps it from combining in place."""

from __future__ import annotations

import datetime as dt
from typing import Any

from parallax.core import Attr, Bitemporal, DomainModel, attr, index
from parallax.core.internal.base import INFINITY
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import ScopedDatabase, TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_JAN, _JUN = (dt.datetime(2024, month, 1, tzinfo=dt.UTC) for month in (1, 6))


class Assignment(
    Bitemporal,
    table="bwo_assignment",
    namespace="bitemporal.write.order",
    indices=(index("bwo_assignment_code", "code", unique=True),),
):
    id: Attr[int] = attr(primary_key=True)
    code: Attr[str] = attr(max_length=8)
    label: Attr[str] = attr(max_length=16)


_MODEL = DomainModel(Assignment)


def _db(profile_run: Any, *stored: tuple[int, str, str, dt.datetime]) -> ScopedDatabase:
    profile_run.reset(model_of(_MODEL), {}, TEST_BINDING)
    db = own_root(connect(profile_run.port, _MODEL, binding=TEST_BINDING)).using_database_login()

    def seed(tx: TxnContext) -> None:
        for key, code, label, valid_from in stored:
            tx.insert(Assignment(id=key, code=code, label=label), valid_from=valid_from)

    db.transact(seed)
    return db


def _current(profile_run: Any) -> list[tuple[object, ...]]:
    return [
        tuple(row)
        for row in profile_run.port.execute(
            "select id, code, label, from_z, thru_z from px.bwo_assignment "
            "where out_z = 'infinity' order by id, from_z",
            [],
        )
    ]


def test_an_edit_of_an_opening_taking_a_value_released_since_moves_after_the_release(
    profile_run: Any,
) -> None:
    db = _db(profile_run, (1, "c", "held", _JAN))

    def hand_over(tx: TxnContext) -> None:
        holder = tx.find(Assignment.where(Assignment.id == 1).as_of(valid_time=_JAN)).result()
        opened = tx.insert(Assignment(id=2, code="x", label="opened"), valid_from=_JAN)
        tx.amend(holder.edit(code="d"))
        tx.amend(holder.edit(label="moved"))
        tx.amend(opened.edit(code="c"))

    db.transact(hand_over)

    assert _current(profile_run) == [
        (1, "d", "moved", _JAN, INFINITY),
        (2, "c", "opened", _JAN, INFINITY),
    ]


def test_an_edit_kept_apart_from_its_opening_reaches_only_what_the_opening_covers(
    profile_run: Any,
) -> None:
    db = _db(profile_run, (1, "c", "held", _JAN), (2, "s", "stored", _JUN))

    def hand_over(tx: TxnContext) -> None:
        holder = tx.find(Assignment.where(Assignment.id == 1).as_of(valid_time=_JAN)).result()
        opened = tx.insert(Assignment(id=2, code="x", label="opened"), valid_from=_JAN, until=_JUN)
        tx.amend(opened.edit(code="y"))
        tx.amend(holder.edit(code="x"))
        tx.amend(opened.edit(label="late"))

    db.transact(hand_over)

    assert _current(profile_run) == [
        (1, "x", "held", _JAN, INFINITY),
        (2, "y", "late", _JAN, _JUN),
        (2, "s", "stored", _JUN, INFINITY),
    ]
