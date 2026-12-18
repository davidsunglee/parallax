"""How a flat Page's rows are judged: a read's level recording each row key once
judges them as it records them, and a write's acquisition leaves its occurrences
unjudged however its level is proved."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any, Final

import pytest

from parallax.core._execution._read_query import resolve_read_query
from parallax.core.execution_lifecycle._activity import INERT
from parallax.core.internal import read_planning
from parallax.core.internal.base import DocumentValue, StructuredDocument
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.entity._layout import CatalogedModel
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.metamodel import Metamodel
from parallax.core.internal.object_query import deserialize
from parallax.core.internal.read_delivery import _acquired_rows, _convert
from parallax.core.internal.read_delivery._page import ABSENT, ROOT_LEVEL, entity_state, page_rows
from parallax.core.internal.read_delivery._page_reader import (
    PageReadContext,
    PageResult,
    read_page,
)
from parallax.core.internal.read_delivery._read_plan import (
    EmptyRead,
    ReadPlan,
    ReadPlanCache,
)
from parallax.core.internal.temporal_read import Pin
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import Read, ScriptedAdapter
from tests.unit._corpus_model_support import model
from tests.unit._prepared_read_support import result_row
from tests.unit.snapshot._document_page_models import DOC_ORDERS

_DOC: Final = model_of(DOC_ORDERS)
_DOCUMENT: Final = model("document")
_ADDRESS: Final[dict[str, DocumentValue]] = {
    "street": "Main",
    "city": None,
    "geo": None,
    "phones": [],
}


def _order(order_id: int, badge: str) -> dict[str, object]:
    return {
        "id": order_id,
        "payload": StructuredDocument({"name": "Ada", "badge": badge, "address": _ADDRESS}),
    }


def _acquisition_plan(meta: Metamodel, name: str, *, complete: bool = False) -> ReadPlan:
    query = resolve_read_query(deserialize({"target": name, "predicate": {"true": {}}}), model=meta)
    return ReadPlanCache(0).plan_acquisition(
        edition="test",
        model=CatalogedModel(meta, TEST_BINDING),
        dialect=POSTGRES,
        query=read_planning.plan_root(
            query,
            meta,
            projection=read_planning.ReadProjectionRequest("all" if complete else "none", complete),
        ),
        preference=None,
        coverage_shared_lock=False,
    )


def _acquisition_page(plan: ReadPlan, rows: Sequence[Mapping[str, object]]) -> PageResult[object]:
    with ScriptedAdapter(Read(rows=rows)) as adapter:
        runtime = adapter.open()
        try:
            with runtime.login_source().new_context("writer_only") as connection:
                return read_page(plan, PageReadContext[object](connection, INERT))
        finally:
            runtime.close()


def test_an_acquisition_defers_its_payload_on_a_level_that_records_each_key_once() -> None:
    stage = _acquisition_page(
        _acquisition_plan(_DOC, "DocOrder", complete=True),
        (_order(1, "0e"), _order(2, "0f")),
    )

    page = page_rows(stage.page)
    assert not page.schema.may_repeat_rows(ROOT_LEVEL)
    assert list(page.logical_rows) == [0, 1]
    assert [page.decoders.pending(fetched_row) for fetched_row in (0, 1)] == [True, True]
    admitted = list(_acquired_rows.admitted_member_rows(stage.page))
    assert [row[2] for row in admitted] == [b"\x0e", b"\x0f"]
    assert all(row[3] == StructuredDocument(_ADDRESS) for row in admitted)


def test_a_union_acquisition_keeps_colliding_concrete_keys_as_distinct_rows() -> None:
    rows = (
        {
            "id": 1,
            "title": "Invoice A",
            "folder_id": 3,
            "currency": "USD",
            "amount_due": "10.00",
            "body": None,
            "paid_amount": None,
            "family_variant": "Invoice",
        },
        {
            "id": 1,
            "title": "Memo B",
            "folder_id": 3,
            "currency": None,
            "amount_due": None,
            "body": "Text",
            "paid_amount": None,
            "family_variant": "Memo",
        },
    )

    stage = _acquisition_page(_acquisition_plan(_DOCUMENT, "Document"), rows)

    page = page_rows(stage.page)
    assert page.schema.may_repeat_rows(ROOT_LEVEL)
    assert list(page.logical_rows) == [0, 0]
    assert [page.layouts[root].concrete.name for root in page.roots] == ["Invoice", "Memo"]
    assert [row[1] for row in _acquired_rows.admitted_member_rows(stage.page)] == [
        "Invoice A",
        "Memo B",
    ]


def test_an_acquisition_projecting_no_value_object_leaves_its_occurrence_unjudged() -> None:
    stage = _acquisition_page(
        _acquisition_plan(_DOC, "DocOrder"),
        ({"id": 1, "payload": StructuredDocument({"name": "Ada", "badge": "0e"})},),
    )

    (row,) = _acquired_rows.publishable_member_rows(stage.page)
    assert row[:3] == (1, "Ada", b"\x0e")
    assert row[3] is ABSENT


def test_a_level_recording_each_key_once_judges_its_rows_as_it_records_them(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    query = resolve_read_query(
        deserialize({"target": "DocOrder", "predicate": {"true": {}}}),
        model=_DOC,
    )
    plan = ReadPlanCache(0).plan(
        edition="",
        model=CatalogedModel(_DOC, TEST_BINDING),
        dialect=POSTGRES,
        query=query,
        preference=None,
    )
    root = plan.root_read()
    assert not isinstance(root, EmptyRead)
    compiled, converter = root
    builder = plan.page_builder()
    refs = tuple(
        converter.record_row(result_row(compiled, cells), builder, source=ROOT_LEVEL)[0]
        for cells in (_order(1, "0e"), _order(2, "zz"))
    )
    page = page_rows(builder.finish(refs, Pin()))

    def refuse(*_args: object, **_kwargs: object) -> Any:
        raise AssertionError("reading a recorded row judged it again")

    monkeypatch.setattr(_convert, "judge_positions", refuse)
    monkeypatch.setattr(_convert.EntityReadMapping, "decode_payload", refuse)
    first, second = (entity_state(page, ref) for ref in page.roots)

    assert first.member_row[2] == b"\x0e"
    assert first.findings == ()
    assert [issue.code for issue in second.findings] == ["stored-data-leaf-undecodable"]
