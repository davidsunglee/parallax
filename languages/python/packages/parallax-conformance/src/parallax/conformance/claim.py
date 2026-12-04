from __future__ import annotations

from dataclasses import dataclass
from typing import Final

import psycopg

from parallax.conformance.profile import profile_dialects

__all__ = ["ADAPTER", "ORDERED_WRITE_TRANSPORT_TAG", "SNAPSHOT_CLAIM", "Adapter", "Claim"]

ORDERED_WRITE_TRANSPORT_TAG: Final[str] = "ordered-write-transport"


@dataclass(frozen=True, slots=True)
class Adapter:
    """The adapter identity reported in every envelope's ``adapter`` field."""

    language: str
    name: str
    version: str

    def to_json(self) -> dict[str, str]:
        return {"language": self.language, "name": self.name, "version": self.version}


@dataclass(frozen=True, slots=True)
class Claim:
    """A conformance claim: the broad filters plus the ``caseTags`` selection.

    Every filter is authored except the dialects, which are derived from the
    declared matrix profiles — a claimed dialect is one some profile actually
    runs the suite against, so a claim no adapter backs is unwritable — and the
    ordered-write-transport exclusion :attr:`excluded_tags` adds where run
    connections hold no ordered write transport.
    """

    modules: tuple[str, ...]
    case_shapes: tuple[str, ...]
    include: tuple[str, ...]
    exclude: tuple[str, ...]
    commands: tuple[str, ...]
    provisioning: str

    @property
    def dialects(self) -> tuple[str, ...]:
        """The dialects the declared profiles run the suite against."""
        return profile_dialects()

    @property
    def excluded_tags(self) -> tuple[str, ...]:
        """The authored exclusions, plus ``ordered-write-transport`` where the
        libpq psycopg loaded cannot run a pipeline, so no run connection this
        process opens holds ordered write transport."""
        if psycopg.capabilities.has_pipeline():
            return self.exclude
        return (*self.exclude, ORDERED_WRITE_TRANSPORT_TAG)

    def capabilities(self) -> dict[str, object]:
        """The ``capabilities`` block of a ``describe`` envelope."""
        case_tags: dict[str, list[str]] = {}
        if self.include:
            case_tags["include"] = list(self.include)
        if excluded := self.excluded_tags:
            case_tags["exclude"] = list(excluded)
        capabilities: dict[str, object] = {
            "modules": list(self.modules),
            "dialects": list(self.dialects),
            "caseShapes": list(self.case_shapes),
        }
        if case_tags:
            capabilities["caseTags"] = case_tags
        capabilities["commands"] = list(self.commands)
        capabilities["provisioning"] = self.provisioning
        return capabilities


ADAPTER: Final[Adapter] = Adapter(language="python", name="parallax-core", version="0.2.0")

# The canonical slice-snapshot-1 claim (core/spec/slices.md, adapter aside).
SNAPSHOT_CLAIM: Final[Claim] = Claim(
    modules=(
        "m-api-conformance",
        "m-auto-retry",
        "m-predicate-write",
        "m-case-format",
        "m-concurrency",
        "m-conformance-adapter",
        "m-core",
        "m-database-binding",
        "m-db-error",
        "m-read-planning",
        "m-descriptor",
        "m-dialect",
        "m-document-codec",
        "m-edit",
        "m-execution",
        "m-execution-authority",
        "m-execution-lifecycle",
        "m-inheritance",
        "m-metamodel",
        "m-model-evolution",
        "m-model-formation",
        "m-navigate",
        "m-object-query",
        "m-pk-gen",
        "m-predicate",
        "m-read-delivery",
        "m-relationship",
        "m-schema-delta",
        "m-snapshot-read",
        "m-sql",
        "m-storage-layout",
        "m-temporal-read",
        "m-temporal-write",
        "m-unit-work",
        "m-value-object",
        "m-wire",
        "m-write-payload",
        "m-planned-step",
    ),
    case_shapes=(
        "read",
        "writeSequence",
        "scenario",
        "conflict",
        "boundary",
        "edit",
        "error",
        "concurrencySuccess",
        "rejected",
        "evolution",
    ),
    include=("slice-snapshot-1",),
    exclude=(),
    commands=("describe", "compile", "run"),
    provisioning="self-managed",
)
