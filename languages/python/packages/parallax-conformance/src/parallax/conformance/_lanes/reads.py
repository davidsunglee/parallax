from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from typing import cast

from parallax.conformance import _case_ingress, case_format
from parallax.conformance._actual_wire import ActualWireProjection
from parallax.conformance._database_control import CaseDatabase
from parallax.conformance._lifecycle_observation import (
    LifecycleObservation,
    LifecycleRun,
    lifecycle_run,
)
from parallax.conformance._mechanism import case_document, envelope
from parallax.conformance._mechanism.case_document import ByFind, ByPage, ByStream, CaseDelivery
from parallax.conformance._mechanism.dialects import dialect_for
from parallax.conformance._mechanism.envelope import READ_ERRORS, Emission, UnclassifiedEngineError
from parallax.conformance._mechanism.flat_rows import flat_rows, omitted_value_objects
from parallax.conformance._mechanism.given_state import apply_given_corrupt
from parallax.conformance._mechanism.model_facts import (
    case_serving_model,
    declaring_metadata,
    load_case_metamodel,
    load_case_setup_metamodel,
    read_scans,
)
from parallax.conformance._mechanism.planned_reads import planned_read
from parallax.conformance._mechanism.transaction_control import read_only, transact
from parallax.core.internal import read_delivery
from parallax.core.internal.db_port import MappingRow
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    CompiledEntity,
    MemberIdentity,
    TemporalDimension,
    ValueObjectAttributeIdentity,
    ValueObjectIdentity,
)
from parallax.core.internal.metamodel import Metamodel as AcceptedMetamodel
from parallax.core.internal.object_query import ObjectQueryNode
from parallax.core.internal.object_query import deserialize as deserialize_query
from parallax.core.internal.temporal_read import Pin
from parallax.core.internal.unit_work import Clock
from parallax.snapshot import (
    Database,
    ReadOnlyTxnContext,
    ScopedDatabase,
    SharingScope,
    TxnContext,
    pin_of,
)

__all__ = [
    "ObservedDelivery",
    "case_database",
    "compile_read_case",
    "run_graph_case",
    "run_graphs_case",
    "run_read_case",
]


def case_database(
    case: case_format.Case,
    port: CaseDatabase,
    observation: LifecycleObservation,
    *,
    clock: Clock | None = None,
) -> Database[object]:
    """A Handle connected from ``port`` serving ``case``'s model under its edition,
    configured with the case's own root record
    (:func:`~parallax.conformance.case_format.database_options`).

    The caller owns what comes back: a Handle opens a runtime of its own, so
    every lane below composes one inside a ``with`` and the runtime is closed
    where the case that needed it ends. The root's defaults govern only the
    transactions a lane opens through it; a standalone read or stream stays the
    standalone operation it is under any root.
    """
    return observation.connect(
        port,
        case_serving_model(case),
        options=case_format.database_options(case),
        clock=clock,
    )


def _read_query(case: case_format.Case, model: AcceptedMetamodel) -> ObjectQueryNode:
    when = case.document.get("when")
    if not isinstance(when, Mapping):
        raise UnclassifiedEngineError(f"{case.path.name}: read case has no `when`")
    body = cast("Mapping[str, object]", when)
    if "objectQuery" not in body:
        raise UnclassifiedEngineError(f"{case.path.name}: read case has no `objectQuery`")
    return _case_ingress.normalize_case_query(deserialize_query(body["objectQuery"]), model)


def _is_transactional(case: case_format.Case) -> bool:
    """Whether a read-shape case runs inside a unit of work: exactly when it
    carries `when.uow`, the block spelling what its outer invocation requests.

    The block's presence is the boundary; its contents are the request. A read
    carrying the block with no `concurrency` of its own is still a transactional
    read whose preference production resolves against the root, and a read
    carrying no block is the plain, non-transactional `db.wire.find` surface every
    other reachable read models, which takes no lock under any root
    (`m-case-format` *Root configuration*).
    """
    when = case.document.get("when")
    return isinstance(when, Mapping) and isinstance(
        cast("Mapping[str, object]", when).get("uow"), Mapping
    )


def compile_read_case(case: case_format.Case, dialect_name: str) -> tuple[list[Emission], int]:
    """Compile a read case to its ordered emissions and Database Call count.

    The statements are the ones production's own read issues for the case's
    query over a database holding no rows, delivered as the case states and run
    exactly as the run lane runs it: inside a transaction opened with the case's
    `when.uow` keywords when it carries that block, so the shared-row-lock
    suffix is the one that transaction resolves.
    """
    if case.shape != "read":
        raise UnclassifiedEngineError(
            f"{case.path.name}: only `read`-shape compile is implemented (a write/rejected/"
            f"scenario case compiles through its own dedicated lane; shape={case.shape})"
        )
    model = load_case_metamodel(case)
    query = _read_query(case, model)
    try:
        statements = planned_read(
            case_serving_model(case),
            case_format.database_options(case),
            dialect_for(dialect_name),
            query,
            delivery=_delivery(case),
            transaction=case_format.transaction_keywords(case) if _is_transactional(case) else None,
            access_mode=case_format.access_mode(case),
        )
    except READ_ERRORS as exc:
        raise UnclassifiedEngineError(f"{case.path.name}: {exc}") from exc
    return [Emission("/objectQuery", statement) for statement in statements], len(statements)


def run_read_case(
    case: case_format.Case,
    port: CaseDatabase,
    lifecycle: LifecycleRun | None = None,
) -> tuple[list[Emission], list[MappingRow], int]:
    """Run a `then.rows` read case through production's ordinary Wire read.

    The whole read is ``wire.find`` on the surface :func:`_case_read` selects:
    canonicalization, compilation, the read-lock suffix, the Database Call,
    judgement, and publication are all production's, and `then.rows` chooses none
    of them. What is left here is rendering the published roots into the scalar
    columns the case states (:func:`~parallax.conformance._mechanism.flat_rows.flat_rows`),
    so a row this adapter reports is a value production published rather than a
    row re-derived from the query.

    A case carrying `when.uow` is RUN in a transaction (`m-concurrency` *What
    each strategy promises*), opened with only the fields that block authors: the
    lock suffix is derived inside production from the preference that call
    resolves — the authored one, else the root this lane connected — and the read
    target's own Concurrency Facet, exactly as it is for a developer's
    ``tx.find``, rather than from a lock this lane asked a compiler for while
    executing outside any boundary. Begin and commit reach the database but are no
    Database Call, so the Database Calls a locking case reports are the read's
    alone.
    """
    model = load_case_metamodel(case)
    query = _read_query(case, model)
    delivered = _deliver(case, query, ByFind(), port, lifecycle, "root")
    omitted = omitted_value_objects(model, query)
    roots = [_conforming_row(case, omitted, root) for root in delivered.roots]
    return (
        _read_emissions(delivered.observed),
        flat_rows(model, query, roots, value_objects=False),
        delivered.observed.database_calls,
    )


type _Reader = ScopedDatabase | TxnContext | ReadOnlyTxnContext


def _case_read[T](case: case_format.Case, db: ScopedDatabase, read: Callable[[_Reader], T]) -> T:
    """``read`` through the surface the case's outer invocation names: the
    standalone ``db`` without `when.uow`, else the transaction that block
    requests, opened through the entrypoint its access mode selects."""
    if not _is_transactional(case):
        return read(db)
    keywords = case_format.transaction_keywords(case)
    if case_format.access_mode(case) == "read_only":
        return read_only(
            db,
            read,
            **case_format.read_only_keywords(keywords, where=f"{case.path.name}: when.uow"),
        )
    return transact(db, read, **keywords)


def _conforming_row(
    case: case_format.Case, omitted: frozenset[ValueObjectIdentity], root: object
) -> object:
    """One published result position as the root a `then.rows` case grades.

    A record whose every issue lies on the root itself, under a top-level Value
    Object `then.rows` leaves out, still reads as a row, because no diagnosis
    touches what the case states, so its hydrated data is what is graded. Any
    other record is no row, and this lane names the shape rather than grading it
    as though it were one: graph cases grade `InvalidData` through
    `then.storedDataIssues`.

    The declaration alone cannot place an issue on the root: an Include reentering
    the root's own family reaches a different object through the same inherited
    occurrence, so the affected object is compared as well.
    """
    if not isinstance(root, read_delivery.InvalidData):
        return root
    record = cast("read_delivery.InvalidData[object]", root)
    if record.data is None or not all(
        issue.object_key == record.object_key and _outermost_occurrence(issue.member) in omitted
        for issue in record.issues
    ):
        raise UnclassifiedEngineError(
            f"{case.path.name}: a `then.rows` read published an InvalidData record that is no "
            "row — stored data contradicting what a row states is graded through a "
            "`then.graph` case's own `storedDataIssues`"
        )
    return record.data


def _outermost_occurrence(member: MemberIdentity | None) -> ValueObjectIdentity | None:
    """The top-level occurrence holding ``member``, or ``None`` for one outside any."""
    occurrence = member.value_object if isinstance(member, ValueObjectAttributeIdentity) else member
    if not isinstance(occurrence, ValueObjectIdentity):
        return None
    return ValueObjectIdentity(occurrence.entity, occurrence.path[:1])


@dataclass(frozen=True, slots=True)
class ObservedDelivery:
    """What one delivery of a case's read published and ran.

    ``roots`` are the checked roots in delivery order; ``has_next`` is a page's
    own fact, as production reported it, and ``None`` for any other delivery.
    """

    roots: list[object]
    observed: LifecycleObservation
    has_next: bool | None


def _delivery(case: case_format.Case) -> CaseDelivery:
    return case_document.delivery_of(case_document.when(case), f"{case.path.name}: when")


def _deliver(
    case: case_format.Case,
    query: ObjectQueryNode,
    delivery: CaseDelivery,
    port: CaseDatabase,
    lifecycle: LifecycleRun | None,
    scope: SharingScope,
) -> ObservedDelivery:
    """One Wire delivery of the case's own Object Query on the surface
    :func:`_case_read` selects, at ``scope``, and what it ran.

    The whole lane is production's ``wire.find``, ``wire.stream``, or
    ``wire.page``: target resolution, validation, planning, per-level
    compilation and execution, row conversion, projection merging, root
    classification, the include-tree unwind, and a page's ``has_next``. The
    statements and the Database Call count come back beside the result rather
    than on it, because no envelope retains the execution that produced it. A
    streamed delivery's roots are accumulated for reporting, which is the
    harness's memory rather than a claim about production's.
    """
    observed = lifecycle_run(lifecycle).observation()
    apply_given_corrupt(case, load_case_setup_metamodel(case), port)

    def delivered(reader: _Reader) -> tuple[list[object], bool | None]:
        roots: list[object] = []
        match delivery:
            case ByFind():
                roots.extend(reader.wire.find(query, sharing_scope=scope).checked().results())
                return roots, None
            case ByStream(page_size=page_size):
                with reader.wire.stream(query, page_size=page_size, sharing_scope=scope) as stream:
                    roots.extend(stream.checked())
                return roots, None
            case ByPage(size=size, offset=offset):
                page = reader.wire.page(query, size=size, offset=offset, sharing_scope=scope)
                roots.extend(page.checked().results())
                return roots, page.has_next

    with case_database(case, port, observed) as root:
        db = root.using_database_login()
        try:
            roots, has_next = _case_read(case, db, delivered)
        except READ_ERRORS as exc:
            raise UnclassifiedEngineError(f"{case.path.name}: {exc}") from exc
    return ObservedDelivery(roots, observed, has_next)


def run_graph_case(
    case: case_format.Case,
    port: CaseDatabase,
    lifecycle: LifecycleRun | None = None,
    *,
    sharing_scope: SharingScope = "root",
) -> tuple[
    list[Emission],
    dict[str, list[MappingRow | None]],
    int,
    list[dict[str, object]] | None,
    bool | None,
]:
    """Run a single-graph read as the case delivers it, reporting the Wire result
    production published as the wire `then.graph` shape (root-class-keyed), the
    record a root whose stored state contradicted the model published in place
    of itself, and a page's own ``has_next``.

    Delivery is the verb and representation is not, so there is one entry point
    rather than a Typed and a Wire one: no corpus model composes Entity Classes,
    which puts the Typed lane out of reach for every delivery. The Typed/Wire
    equivalence is stated where it can be executed, in each language's API
    Conformance Suite.
    """
    model = load_case_metamodel(case)
    query = _read_query(case, model)
    delivery = _delivery(case)
    if not _is_single_graph(case, query, model):
        raise UnclassifiedEngineError(
            f"{case.path.name}: a `then.graph` case read a milestone SET — "
            "a milestone-set read asserts `then.graphs`"
        )
    delivered = _deliver(case, query, delivery, port, lifecycle, sharing_scope)
    roots = delivered.roots
    return (
        _read_emissions(delivered.observed),
        {
            envelope.graph_root_key(query.target.canonical, model): [
                envelope.graph_root(root) for root in roots
            ]
        },
        delivered.observed.database_calls,
        _stored_data_records(roots, model),
        delivered.has_next,
    )


def run_graphs_case(
    case: case_format.Case,
    port: CaseDatabase,
    lifecycle: LifecycleRun | None = None,
    *,
    sharing_scope: SharingScope = "root",
) -> tuple[list[Emission], list[dict[str, object]], int, bool | None]:
    """Run a milestone-set (`history` / `asOfRange`) read as the case delivers
    it, reporting production's per-milestone roots as the wire `then.graphs`
    shape — an array of `{pin, graph}` entries, each pin keyed by declared as-of
    dimension spelling — and a page's own ``has_next``.

    Every form publishes one root per milestone at its own retained milestone
    pin, so the entries are recovered from those pins rather than from a second
    read per milestone: partitioned in result order for a whole result
    (:func:`_milestone_partition`), and grouped by milestone rank for a stream or
    a page, which arrive in the Continuation Order (:func:`_milestone_groups`).
    """
    model = load_case_metamodel(case)
    query = _read_query(case, model)
    delivery = _delivery(case)
    if _is_single_graph(case, query, model):
        raise UnclassifiedEngineError(
            f"{case.path.name}: a `then.graphs` case read a single instant — "
            "a single-instant read asserts `then.graph`"
        )
    delivered = _deliver(case, query, delivery, port, lifecycle, sharing_scope)
    root_key = envelope.graph_root_key(query.target.canonical, model)
    groups = (
        _milestone_partition(delivered.roots)
        if isinstance(delivery, ByFind)
        else _milestone_groups(declaring_metadata(model, query.target.canonical), delivered.roots)
    )
    graphs_wire: list[dict[str, object]] = [
        {"pin": ActualWireProjection(model).pin(pin), "graph": {root_key: roots}}
        for pin, roots in groups
    ]
    return (
        _read_emissions(delivered.observed),
        graphs_wire,
        delivered.observed.database_calls,
        delivered.has_next,
    )


def _is_single_graph(
    case: case_format.Case, query: ObjectQueryNode, model: AcceptedMetamodel
) -> bool:
    """Whether the read answers one graph rather than a milestone SET.

    The dispatch is the query's own — a scanned axis is what makes a read
    milestone-set (`m-temporal-read`) — read as production validates it rather
    than inferred from the result, because both forms now publish one ordered
    Snapshot.
    """
    try:
        return not read_scans(query, model)
    except READ_ERRORS as exc:
        raise UnclassifiedEngineError(f"{case.path.name}: {exc}") from exc


def _milestone_partition(roots: Sequence[object]) -> list[tuple[Pin, list[MappingRow | None]]]:
    """One ordered milestone-set result partitioned back into its own graphs.

    Roots arrive in the executor's chronological milestone order, so a partition
    closes as soon as the pin changes: grouping by first appearance would fold
    two milestones a scan legitimately answers twice.
    """
    partitions: list[tuple[Pin, list[MappingRow | None]]] = []
    for root in roots:
        pin = _milestone_pin(root)
        if not partitions or partitions[-1][0] != pin:
            partitions.append((pin, []))
        partitions[-1][1].append(envelope.graph_root(root))
    return partitions


def _milestone_groups(
    entity: CompiledEntity, roots: Sequence[object]
) -> list[tuple[Pin, list[MappingRow | None]]]:
    """One milestone-set delivery in the Continuation Order grouped back into
    its own graphs.

    Deliberately NOT :func:`_milestone_partition`'s adjacency rule. A delivery
    arrives in the Continuation Order — the key, then the edge — so two roots of
    one milestone are adjacent only when they share a key, and a milestone
    several objects stand at reaches the caller in as many runs as there are
    objects. Grouping globally is what a whole-result read's own executor does,
    which is why the same `then.graphs` states both.

    The entries are ordered by milestone rank, Valid Time before Transaction Time, for
    the same reason: what a milestone-set result states is which milestones the
    read reached, and ordering the entries by an order the delivery happens to
    have visited them in would make the observation depend on the page size the
    member exists to say nothing about.
    """
    groups: dict[Pin, list[MappingRow | None]] = {}
    for root in roots:
        groups.setdefault(_milestone_pin(root), []).append(envelope.graph_root(root))
    return sorted(groups.items(), key=lambda entry: _milestone_rank(entity, entry[0]))


def _milestone_rank(entity: CompiledEntity, pin: Pin) -> tuple[object, ...]:
    """One milestone's chronological rank: its coordinates in canonical axis order."""
    coordinates = {
        TemporalDimension.VALID_TIME: pin.valid_time,
        TemporalDimension.TRANSACTION_TIME: pin.tx_time,
    }
    axes = sorted(entity.declared_as_of_axes, key=lambda axis: axis.dimension.value)
    return tuple(coordinates[axis.dimension] for axis in axes)


def _milestone_pin(root: object) -> Pin:
    """The milestone pin production retained for one milestone-set root.

    The empty Pin a root with an undecoded start retains is faithful inspection
    but no observation: `then.graphs` states every pin with at least one
    coordinate, so it is refused rather than reported as ``{}``.
    """
    node = envelope.graph_root(root)
    if node is None:
        raise UnclassifiedEngineError("a milestone-set root published no value to pin")
    pin = pin_of(node)
    if pin == Pin():
        raise UnclassifiedEngineError("a milestone-set root published no decoded milestone start")
    return pin


def _read_emissions(observed: LifecycleObservation) -> list[Emission]:
    """The read's own emissions: the statements production actually ran, in order."""
    return [Emission("/objectQuery", statement) for statement in observed.statements]


def _stored_data_records(
    roots: Sequence[object], model: AcceptedMetamodel
) -> list[dict[str, object]] | None:
    """The `then.storedDataIssues` observation, or ``None`` for a clean read.

    One entry per INVALID result position, in result order: the position itself,
    whether hydration completed, and the closed diagnosis set the root carries.
    A conforming read reports nothing at all, so a case that authors no
    expectation is never handed an empty array to explain.
    """
    records = [
        _stored_data_record(cast("read_delivery.InvalidData[object]", root), model)
        for root in roots
        if isinstance(root, read_delivery.InvalidData)
    ]
    return records or None


def _stored_data_record(
    record: read_delivery.InvalidData[object], model: AcceptedMetamodel
) -> dict[str, object]:
    """One published :class:`~parallax.core.internal.read_delivery.InvalidData` on the wire.

    ``hydrated`` states the one thing the graph position cannot: whether the
    ``null`` at that position means "no value could be produced without inventing
    one" or is the node's own collapsed value.
    """
    return {
        "ordinal": record.ordinal,
        "hydrated": record.data is not None,
        "issues": sorted(
            (_stored_data_issue(issue, model) for issue in record.issues),
            key=lambda issue: (
                cast("str", issue["code"]),
                cast("str", issue.get("member") or ""),
                cast("str", issue["entity"]),
            ),
        ),
    }


def _stored_data_issue(
    issue: read_delivery.StoredDataIssue, model: AcceptedMetamodel
) -> dict[str, object]:
    """One diagnosis as its cross-language record (`m-read-delivery`).

    ``member`` is absent for an unresolved family tag alone — its discriminator
    names no declared member — and ``objectKey`` is absent wherever the affected
    object's own identity did not decode.
    """
    rendered: dict[str, object] = {"code": issue.code, "entity": issue.entity.canonical}
    if issue.member is not None:
        rendered["member"] = _member_path(issue.member)
    if issue.object_key is not None:
        rendered["objectKey"] = ActualWireProjection(model).object_key(issue.object_key)
    return rendered


def _member_path(member: MemberIdentity) -> str:
    """One member identity as the dotted path the corpus addresses members by.

    The same spelling a nested predicate authors
    (``parallax.compatibility.Customer.address.geo.country``), so a diagnosis
    names a member exactly as a case already names one.
    """
    match member:
        case AttributeIdentity():
            return f"{member.entity.canonical}.{member.name}"
        case ValueObjectIdentity():
            return ".".join((member.entity.canonical, *member.path))
        case ValueObjectAttributeIdentity():
            occurrence = member.value_object
            return ".".join((occurrence.entity.canonical, *occurrence.path, member.name))
