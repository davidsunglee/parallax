"""The stored documents a temporal Columns row keeps beside its member row: each
occurrence whose stored document holds a key its shape does not declare, found
while decoding on an ordinary writable read and on a write's own read alike."""

from __future__ import annotations

import datetime as dt

import pytest

from parallax.core.internal.base import INFINITY, DocumentValue, StructuredDocument
from parallax.core.internal.entity._layout import CatalogedModel, EntityLayout
from parallax.core.internal.read_delivery._convert import occurrence_completer
from parallax.core.internal.read_delivery._page import (
    ABSENT,
    ROOT_LEVEL,
    EntityState,
    PageBuilder,
    ViewSchema,
    entity_state,
    page_rows,
)
from parallax.core.internal.temporal_read import Pin
from tests._support.bindings import TEST_BINDING
from tests.unit._corpus_model_support import model as corpus_model
from tests.unit._corpus_model_support import target
from tests.unit._prepared_read_support import bound_cells, compiled_read

_UNDECLARED: DocumentValue = {
    "street": "1 Quay",
    "dock": "Q-7",
    "phones": [{"number": "555", "x": 1}],
}
_DECLARED: DocumentValue = {"street": "1 Quay", "phones": [{"number": "555"}]}
_MODEL = corpus_model("supplier")
_CATALOGED = CatalogedModel(_MODEL, TEST_BINDING)
_STORED = pytest.mark.parametrize(
    ("address", "retained"),
    [
        (_UNDECLARED, {4: _UNDECLARED}),
        (_DECLARED, None),
        (None, None),
    ],
    ids=["undeclared", "declared", "no-document"],
)


def _supplier() -> EntityLayout:
    return _CATALOGED.layouts.entity(target(_MODEL, "Supplier").identity)


def _row(address: object) -> tuple[object, ...]:
    """A Supplier member row whose Attributes are judged and whose `address`
    occurrence holds ``address``."""
    return (1, "Acme", None, None, address)


@_STORED
@pytest.mark.parametrize("singleton", [True, False], ids=["judged-recorded", "judged-later"])
def test_a_page_that_keeps_undeclared_keys_retains_them_in_the_judged_state(
    address: DocumentValue | None, retained: dict[int, object] | None, singleton: bool
) -> None:
    converter, row = bound_cells(
        _CATALOGED,
        compiled_read(_MODEL, "Supplier"),
        {
            "sup_id": 1,
            "name": "Acme",
            "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
            "out_z": INFINITY,
            "address": address,
        },
        singleton=singleton,
    )
    states: list[EntityState] = []
    for keeps in (True, False):
        builder = PageBuilder(
            ViewSchema.of(repeating_levels=frozenset() if singleton else None),
            keeps_undeclared=keeps,
        )
        ref, _entity, _document = converter.record_row(row, builder, source=ROOT_LEVEL)
        states.append(entity_state(page_rows(builder.finish((ref,), Pin())), ref))
    kept, plain = states
    assert (kept.findings, kept.retained) == ((), retained)
    assert (plain.member_row, plain.retained) == (kept.member_row, None)


@_STORED
@pytest.mark.parametrize("wrapped", [False, True], ids=["document", "document-read"])
def test_a_writes_own_read_keeps_only_a_document_holding_an_undeclared_key(
    address: DocumentValue | None, retained: dict[int, object] | None, wrapped: bool
) -> None:
    stored = StructuredDocument(address) if wrapped and address is not None else address
    _member_row, findings, kept = occurrence_completer(_supplier(), retaining=True)(_row(stored))
    assert (findings, kept) == ((), retained)


def test_a_writes_own_read_keeps_nothing_for_an_uncarried_occurrence() -> None:
    assert occurrence_completer(_supplier(), retaining=True)(_row(ABSENT))[1:] == ((), None)
