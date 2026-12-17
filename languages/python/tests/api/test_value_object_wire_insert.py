"""The node a Wire insert answers for a Value Object occurrence, against real
Postgres (`m-snapshot-read`, `m-document-codec`).

The insert's answer is the node a read of the same row publishes: a field with
no value has no key at any depth, and a ``many`` is always present, as the
empty array when it holds nothing.
"""

from __future__ import annotations

from typing import Any

import pytest

from parallax.conformance.class_models import MODELS
from parallax.core.internal.entity._model import model_of
from parallax.snapshot import TxnContext, connect
from tests._support.bindings import TEST_BINDING
from tests._support.root_ownership import own_root

_CUSTOMER = MODELS["customer"]


@pytest.mark.parametrize(
    ("authored", "answered"),
    [
        (
            {
                "street": "Storgata 1",
                "city": None,
                "geo": None,
                "phones": [{"type": "home", "number": None}],
            },
            {"street": "Storgata 1", "phones": [{"type": "home"}]},
        ),
        (
            {
                "street": "Storgata 1",
                "geo": {"country": "NO", "elevation": None, "point": {"lat": 59.5, "lon": None}},
            },
            {
                "street": "Storgata 1",
                "geo": {"country": "NO", "point": {"lat": 59.5}},
                "phones": [],
            },
        ),
    ],
    ids=["leaves-and-collection-elements", "nested-occurrence"],
)
def test_an_insert_answers_no_key_for_a_value_object_field_with_no_value(
    profile_run: Any, authored: dict[str, object], answered: dict[str, object]
) -> None:
    profile_run.reset(model_of(_CUSTOMER), {}, TEST_BINDING)
    db = own_root(connect(profile_run.port, _CUSTOMER, binding=TEST_BINDING)).using_database_login()

    def insert(tx: TxnContext) -> object:
        opened = tx.wire.insert(
            "parallax.compatibility.Customer", {"id": 1, "name": "Ada", "address": authored}
        )
        return opened["address"]

    assert db.transact(insert) == answered
    (read,) = db.wire.find(
        {"target": "parallax.compatibility.Customer", "predicate": {"true": {}}}
    ).results()
    assert read["address"] == answered
