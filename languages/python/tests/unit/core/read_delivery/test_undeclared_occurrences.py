"""The stored documents a temporal Columns row keeps beside its member row: each
occurrence whose stored document holds a key its shape does not declare, found
on an ordinary writable read and on a write's own read alike."""

from __future__ import annotations

import pytest

from parallax.core.internal.base import DocumentValue, StructuredDocument
from parallax.core.internal.entity._layout import CatalogedModel, EntityLayout
from parallax.core.internal.read_delivery._convert import (
    _undeclared_occurrences,  # pyright: ignore[reportPrivateUsage]
    occurrence_completer,
)
from parallax.core.internal.read_delivery._page import ABSENT
from tests._support.bindings import TEST_BINDING
from tests.unit._corpus_model_support import model as corpus_model
from tests.unit._corpus_model_support import target

_UNDECLARED: DocumentValue = {
    "street": "1 Quay",
    "dock": "Q-7",
    "phones": [{"number": "555", "x": 1}],
}
_DECLARED: DocumentValue = {"street": "1 Quay", "phones": [{"number": "555"}]}


def _supplier() -> EntityLayout:
    model = CatalogedModel(corpus_model("supplier"), TEST_BINDING)
    return model.layouts.entity(target(model.meta, "Supplier").identity)


def _row(address: object) -> tuple[object, ...]:
    """A Supplier member row whose Attributes are judged and whose `address`
    occurrence holds ``address``."""
    return (1, "Acme", None, None, address)


@pytest.mark.parametrize(
    ("address", "retained"),
    [
        (_UNDECLARED, {4: _UNDECLARED}),
        (StructuredDocument(_UNDECLARED), {4: _UNDECLARED}),
        (_DECLARED, None),
        (None, None),
        (ABSENT, None),
    ],
    ids=["undeclared", "document-read", "declared", "no-document", "uncarried"],
)
def test_both_reads_keep_only_a_document_holding_an_undeclared_key(
    address: object, retained: dict[int, object] | None
) -> None:
    layout = _supplier()
    undeclared = _undeclared_occurrences(layout, (None,) * len(layout.members))
    assert undeclared is not None
    assert undeclared(_row(address)) == retained
    _member_row, findings, kept = occurrence_completer(layout, retaining=True)(_row(address))
    assert (findings, kept) == ((), retained)
