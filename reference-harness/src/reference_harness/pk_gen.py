"""Independent primary-key generation oracles (m-pk-gen).

Every ``key-sequence`` key declaration names a model-wide logical allocator.
Declarations sharing a key must agree on the batch size, initial value,
increment size (each with its schema default filled), and the key's declared
type. Only each Entity's own authored attributes are read, so a family key
declared once on its ancestor counts once however many positions inherit it.

The harness also provisions each allocator's native sequence and derives the
keys and the position its reservations reach from the declaration alone.
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass
from typing import Any

from .formation_issues import FormationIssue
from .references import entity_identity
from .value_object_resolve import RejectionError

KEY_SEQUENCE = "key-sequence"
PK_GEN_KEY_SEQUENCE_CONFLICT = "pk-gen-key-sequence-conflict"
PK_GEN_KEY_SEQUENCE_SUBTYPE_OVERRIDE = "pk-gen-key-sequence-subtype-override"
MODEL_REJECTED_RULES: frozenset[str] = frozenset(
    {PK_GEN_KEY_SEQUENCE_CONFLICT, PK_GEN_KEY_SEQUENCE_SUBTYPE_OVERRIDE}
)


def _key_sequences(
    entity_defs: Sequence[Mapping[str, Any]],
) -> Iterator[tuple[Mapping[str, Any], str, NativeSequence]]:
    for owner in sorted(entity_defs, key=lambda item: (item.get("namespace") or "", item["name"])):
        for attribute in owner.get("attributes", []) or []:
            generation = attribute.get("pkGeneration") if isinstance(attribute, dict) else None
            if isinstance(generation, dict) and generation.get("strategy") == KEY_SEQUENCE:
                yield owner, attribute["name"], native_sequence(attribute)


def validate_shared_allocators(
    entity_defs: Sequence[Mapping[str, Any]], issues: list[FormationIssue]
) -> None:
    first: dict[str, tuple[str, NativeSequence]] = {}
    for owner, name, sequence in _key_sequences(entity_defs):
        declared = f"{entity_identity(owner)}.{name}"
        if (owner.get("inheritance") or {}).get("parent") is not None:
            issues.append(
                FormationIssue(
                    code=PK_GEN_KEY_SEQUENCE_SUBTYPE_OVERRIDE,
                    location={"attribute": declared},
                    related=[],
                )
            )
        earlier, terms = first.setdefault(sequence.allocator, (declared, sequence))
        if terms != sequence:
            raise RejectionError(
                PK_GEN_KEY_SEQUENCE_CONFLICT,
                f"{declared} declares {sequence}, but {earlier} declares {terms}",
            )


_SEQUENCE_BOUNDS: Mapping[str, tuple[int, int]] = {
    "postgres": (-(2**63), 2**63 - 1),
    "mariadb": (-(2**63) + 1, 2**63 - 2),
}
"""The values each dialect's native sequences hold (m-dialect *Native sequences*)."""

SEQUENCE_EXHAUSTION: Mapping[str, str] = {"postgres": "2200H", "mariadb": "4084"}
"""The native code each dialect reports for a sequence past its bound (m-dialect
*Native sequences*)."""

_KEY_BOUNDS: Mapping[str, tuple[int, int]] = {
    "int32": (-(2**31), 2**31 - 1),
    "int64": (-(2**63), 2**63 - 1),
}


@dataclass(frozen=True, slots=True)
class NativeSequence:
    """One ``key-sequence`` allocator as its declaration states it (m-pk-gen
    *Native key sequences*), with the schema defaults filled."""

    allocator: str
    data_type: str
    batch_size: int
    initial_value: int
    increment_size: int

    @property
    def step(self) -> int:
        """The native increment: one reserved block per step."""
        return self.batch_size * self.increment_size

    def key_range(self, dialect: str) -> tuple[int, int]:
        """The key type's values within *dialect*'s sequence bounds."""
        key_low, key_high = _KEY_BOUNDS[self.data_type]
        low, high = _SEQUENCE_BOUNDS[dialect]
        return max(key_low, low), min(key_high, high)

    def block_start(self, reservations: int) -> int:
        """The first key the reservation after *reservations* earlier ones answers."""
        return self.initial_value + reservations * self.step

    def block(self, first: int, dialect: str) -> list[int]:
        """The keys a block reserved at *first* hands out, clipped to the key range."""
        high = self.key_range(dialect)[1]
        return [
            key
            for key in (first + offset * self.increment_size for offset in range(self.batch_size))
            if key <= high
        ]


def native_sequences(entity_defs: Sequence[Mapping[str, Any]]) -> dict[str, NativeSequence]:
    """Every ``key-sequence`` allocator the raw *entity_defs* declare, by key, read
    off its first declaration in canonical Entity order (formation makes every
    declaration of one key agree)."""
    sequences: dict[str, NativeSequence] = {}
    for _, _, sequence in _key_sequences(entity_defs):
        sequences.setdefault(sequence.allocator, sequence)
    return sequences


def native_sequence(attribute: Mapping[str, Any]) -> NativeSequence:
    """The allocator a ``key-sequence`` key *attribute* declares."""
    generation = attribute["pkGeneration"]
    return NativeSequence(
        allocator=generation["name"],
        data_type=str(attribute["type"]),
        batch_size=generation.get("batchSize", 100),
        initial_value=generation.get("initialValue", 1),
        increment_size=generation.get("incrementSize", 1),
    )
