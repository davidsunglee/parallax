"""The frontend-neutral Temporality Profile derivation and its inverse."""

from __future__ import annotations

import pytest

from parallax.core.internal.metamodel import (
    EntityIdentity,
    Table,
    TemporalDimension,
    derive_temporal_structure,
    temporality_profile,
)
from parallax.core.internal.metamodel._temporal_structure import primary_key_index_name


@pytest.mark.parametrize(
    ("temporality", "expected"),
    [
        (None, ()),
        ("nontemporal", ()),
        ("transaction-time", (("txStart", "in_z"), ("txEnd", "out_z"))),
        (
            "bitemporal",
            (
                ("validStart", "from_z"),
                ("validEnd", "thru_z"),
                ("txStart", "in_z"),
                ("txEnd", "out_z"),
            ),
        ),
    ],
)
def test_a_profile_derives_its_endpoints_over_framework_fixed_columns(
    temporality: str | None, expected: tuple[tuple[str, str], ...]
) -> None:
    axes = derive_temporal_structure(temporality)
    assert (
        tuple(
            (endpoint.name, endpoint.column) for axis in axes for endpoint in (axis.start, axis.end)
        )
        == expected
    )


def test_an_unknown_profile_is_refused() -> None:
    with pytest.raises(ValueError, match="not a temporality profile"):
        derive_temporal_structure("valid-time")


@pytest.mark.parametrize(
    ("dimensions", "expected"),
    [
        ((), "nontemporal"),
        ((TemporalDimension.TRANSACTION_TIME,), "transaction-time"),
        ((TemporalDimension.VALID_TIME, TemporalDimension.TRANSACTION_TIME), "bitemporal"),
    ],
)
def test_the_profile_of_a_derived_axis_set_round_trips(
    dimensions: tuple[TemporalDimension, ...], expected: str
) -> None:
    profile = temporality_profile(dimensions)
    assert profile == expected
    assert tuple(axis.dimension for axis in derive_temporal_structure(profile)) == dimensions


def test_a_dimension_set_no_profile_derives_has_no_spelling() -> None:
    with pytest.raises(ValueError, match="no temporality profile derives"):
        temporality_profile((TemporalDimension.VALID_TIME,))


@pytest.mark.parametrize(
    ("name", "container", "expected"),
    [
        ("Product", Table("products"), "products_pk"),
        ("Line", Table("OrderLines"), "order_lines_pk"),
        ("TaxRate", None, "tax_rate_pk"),
    ],
)
def test_the_derived_primary_key_index_folds_its_table_or_entity_name(
    name: str, container: Table | None, expected: str
) -> None:
    assert primary_key_index_name(EntityIdentity(None, name), container) == expected
