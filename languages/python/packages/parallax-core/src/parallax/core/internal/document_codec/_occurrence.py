from __future__ import annotations

from collections.abc import Callable, Iterable
from dataclasses import dataclass
from typing import TypeVar, cast

from parallax.core.internal.base import NeutralType
from parallax.core.internal.document_codec._shape import MemberShape, ScalarDefinition
from parallax.core.internal.metamodel import Multiplicity

Encoded = TypeVar("Encoded")


@dataclass(frozen=True, slots=True)
class OccurrenceCarrier:
    """How one occurrence storage form exposes ordered values and Many elements."""

    absent: object
    values: Callable[[object, MemberShape], Iterable[object]]
    elements: Callable[[object], Iterable[object]]


def encode_occurrence[Encoded](
    value: object,
    shape: MemberShape,
    multiplicity: Multiplicity,
    carrier: OccurrenceCarrier,
    *,
    encode_leaf: Callable[[NeutralType, object], Encoded],
    build_object: Callable[[Iterable[tuple[str, Encoded]]], Encoded],
    build_array: Callable[[Iterable[Encoded]], Encoded],
) -> Encoded:
    """Encode one occurrence directly into caller-owned final containers,
    every declared member included: null where it holds no value, the empty
    array for a ``many``."""
    if multiplicity is Multiplicity.MANY:
        return build_array(
            _encode_object(
                element,
                shape,
                carrier,
                encode_leaf=encode_leaf,
                build_object=build_object,
                build_array=build_array,
            )
            for element in carrier.elements(value)
        )
    if value is None:
        return cast("Encoded", value)
    return _encode_object(
        value,
        shape,
        carrier,
        encode_leaf=encode_leaf,
        build_object=build_object,
        build_array=build_array,
    )


def _encode_object[Encoded](
    record: object,
    shape: MemberShape,
    carrier: OccurrenceCarrier,
    *,
    encode_leaf: Callable[[NeutralType, object], Encoded],
    build_object: Callable[[Iterable[tuple[str, Encoded]]], Encoded],
    build_array: Callable[[Iterable[Encoded]], Encoded],
) -> Encoded:
    def entries() -> Iterable[tuple[str, Encoded]]:
        values = iter(carrier.values(record, shape))
        for member, value in zip(shape.members, values, strict=True):
            if value is carrier.absent or value is None:
                if member.multiplicity is Multiplicity.MANY:
                    yield member.name, build_array(())
                else:
                    yield member.name, cast("Encoded", None)
                continue
            if isinstance(member, ScalarDefinition):
                if member.multiplicity is Multiplicity.MANY:
                    element_type = member.type
                    yield (
                        member.name,
                        build_array(
                            encode_leaf(element_type, element)
                            for element in carrier.elements(value)
                        ),
                    )
                else:
                    yield member.name, encode_leaf(member.type, value)
                continue
            yield (
                member.name,
                encode_occurrence(
                    value,
                    member.shape,
                    member.multiplicity,
                    carrier,
                    encode_leaf=encode_leaf,
                    build_object=build_object,
                    build_array=build_array,
                ),
            )

    return build_object(entries())
