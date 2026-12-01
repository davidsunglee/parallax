from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import cast

from parallax.conformance import case_format
from parallax.conformance._mechanism.envelope import UnclassifiedEngineError
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.snapshot import SharingScope

__all__ = [
    "ByFind",
    "ByPage",
    "ByStream",
    "CaseDelivery",
    "RunOnly",
    "concurrency",
    "delivery_of",
    "eligibility",
    "has_action_step",
    "scenario_steps",
    "sharing_scope",
    "unit_fate",
    "when",
    "write_sequence_entries",
]


@dataclass(frozen=True, slots=True)
class RunOnly:
    """A case the corpus declares compile-ineligible (`compileEligibility: run-only`)."""

    reason: str


def eligibility(case: case_format.Case) -> RunOnly | None:
    """The case's compile eligibility: ``None`` when compile-eligible, else run-only."""
    raw = case.document.get("compileEligibility")
    if not isinstance(raw, Mapping):
        return None
    declaration = cast("Mapping[str, object]", raw)
    if declaration.get("mode") != "run-only":
        return None
    reason = declaration.get("reason")
    return RunOnly(reason=str(reason) if isinstance(reason, str) else "run-only")


def when(case: case_format.Case) -> Mapping[str, object]:
    """The case's ``when`` block, refused by name when the case carries none."""
    raw = case.document.get("when")
    if not isinstance(raw, Mapping):
        raise UnclassifiedEngineError(f"{case.path.name}: case has no `when`")
    return cast("Mapping[str, object]", raw)


def scenario_steps(case: case_format.Case) -> list[Mapping[str, object]]:
    """The case's ``when.scenario`` steps, in order."""
    steps = when(case).get("scenario")
    if not isinstance(steps, list):
        raise UnclassifiedEngineError(
            f"{case.path.name}: scenario case has no `when.scenario` list"
        )
    return [cast("Mapping[str, object]", step) for step in cast("list[object]", steps)]


def unit_fate(case: case_format.Case, label: str) -> Mapping[str, object]:
    """The fate ``then.units`` states for `uow` group ``label`` — empty where it
    states none, which a golden-graded group's commit is (`m-case-format` *Unit
    fates*)."""
    then = case.document.get("then")
    units = cast("Mapping[str, object]", then).get("units") if isinstance(then, Mapping) else None
    fate = cast("Mapping[str, object]", units).get(label) if isinstance(units, Mapping) else None
    return cast("Mapping[str, object]", fate) if isinstance(fate, Mapping) else {}


def write_sequence_entries(case: case_format.Case) -> list[Mapping[str, object]]:
    """The case's ``when.writeSequence`` entries, in order."""
    entries = when(case).get("writeSequence")
    if not isinstance(entries, list):
        raise UnclassifiedEngineError(
            f"{case.path.name}: writeSequence case has no `when.writeSequence` list"
        )
    return [cast("Mapping[str, object]", entry) for entry in cast("list[object]", entries)]


def concurrency(case: case_format.Case) -> ConcurrencyPreference:
    """The Concurrency Preference a case's writes are PLANNED under
    (`m-unit-work` "Strategy selection"): the preference the outer invocation
    resolves to — the declared `when.uow.concurrency`, else the root's
    `given.databaseOptions.concurrency`, else the built-in `optimistic` —
    calculated by :func:`~parallax.conformance.case_format.effective_options`.

    A planning value, never a request: the lanes lower and grade against it,
    and forward only what the case authored
    (:func:`~parallax.conformance.case_format.transaction_keywords`) to
    ``db.transact`` over a root connected with the case's own record
    (:func:`~parallax.conformance.case_format.database_options`), so an omitted
    preference is resolved by production rather than restated as though the
    case had asked for it.

    A preference is not a strategy: what each step's own Entity participates
    under is derived from this value and that Entity's Concurrency Facet, so
    an unversioned Non-Temporal target still locks and still writes ungated
    under the default. A case whose golden SQL depends on that choice declares
    the preference explicitly (`m-case-format`); `when.uow` is schema-legal on
    writeSequence shape (`compatibility-case.schema.json`'s writeSequence
    `propertyNames` admits `uow` alongside `writeSequence`)."""
    return case_format.effective_options(case).concurrency


@dataclass(frozen=True, slots=True)
class ByFind:
    """A read delivered whole."""


@dataclass(frozen=True, slots=True)
class ByStream:
    """A read streamed one root at a time, ``batch_size`` roots per page."""

    batch_size: int


@dataclass(frozen=True, slots=True)
class ByPage:
    """One page of a read: ``size`` roots, ``offset`` roots into its order."""

    size: int
    offset: int


type CaseDelivery = ByFind | ByStream | ByPage


def delivery_of(carrier: Mapping[str, object], where: str) -> CaseDelivery:
    """How the read ``carrier`` states is delivered: whole, streamed by its
    `stream` member, or paged by its `page` member (`m-case-format` *Streamed
    reads*, *Paged reads*).

    One reader for both placements — a `read` case's own ``when``, and a
    scenario READ step — so a delivery is read one way in both, and ``where``
    names the placement a malformed one is reported at.
    """
    if "stream" in carrier and "page" in carrier:
        raise UnclassifiedEngineError(
            f"{where}: a read is delivered by `stream` or by `page`, never both"
        )
    if "stream" in carrier:
        stream = carrier["stream"]
        size = _count(stream, "batchSize")
        if size is None or size < 1:
            raise UnclassifiedEngineError(
                f"{where}.stream: a streamed delivery declares a positive integer "
                f"`batchSize` (got {stream!r})"
            )
        return ByStream(size)
    if "page" in carrier:
        page = carrier["page"]
        size, offset = _count(page, "size"), _count(page, "offset")
        if size is None or size < 1 or offset is None or offset < 0:
            raise UnclassifiedEngineError(
                f"{where}.page: a paged delivery declares a positive integer `size` and a "
                f"nonnegative integer `offset` (got {page!r})"
            )
        return ByPage(size, offset)
    return ByFind()


def _count(member: object, name: str) -> int | None:
    value = cast("Mapping[str, object]", member).get(name) if isinstance(member, Mapping) else None
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def sharing_scope(case: case_format.Case) -> SharingScope:
    """The Sharing Scope the case's read declares (`m-case-format` *Sharing scope
    twins*), which is `root` where it declares none."""
    return cast("SharingScope", when(case).get("sharingScope", "root"))


def has_action_step(steps: Sequence[Mapping[str, object]]) -> bool:
    """Whether a scenario carries at least one lifecycle **action** step
    (m-case-format "Lifecycle action steps") — the discriminator between the
    engine's two scenario paths, which are never mixed.

    A scenario carrying one runs on the snapshot-read path, which holds each
    find's materialized view across the steps that follow it so a `mutate` and
    an `access` have something to name; every other scenario runs on the keyed
    unit-of-work path, which holds `uow` groups instead and sees no action step
    at all. **Both** paths execute `write:` steps: the shapes overlap in the
    write step alone, which is why the split is drawn on the action step."""
    return any("action" in step for step in steps)
