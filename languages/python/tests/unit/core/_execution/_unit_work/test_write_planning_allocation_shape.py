"""What write planning costs for what the flush did not hand it.

The shape graded here is a structure planning derives whose size comes from
something other than the writes it was given: the model's Entity count, for
Entities no write in the flush names.

A prepared write carries the exact target Metadata its ingress resolved, and the
model's Inheritance and Temporal facets were compiled when the model was
accepted; the planner and its settlement module hold the model and those facets
by reference. Between them nothing planning needs about a target has to be
searched for — so what the accepted model declares BESIDE the target is not
planning's to pay for, and
planning builds no spelling index — a canonical/bare spelling map or a name-count
dictionary, sized by the model's Entity count — to resolve a spelling no prepared
input carries.

`test_write_planner.py` proves the absence structurally, by failing the flush
that reaches the spelling scan at all. This prices the same claim from the other
side, where a lookup that stopped being a dictionary and became something else
sized the same way would still be caught.

Two readings of the Entity count: what one key derivation allocates and what
one flush allocates, empty or settling a write, which are the sites a spelling
index or a dependency graph would be built per call. Dependency ordering reads
the referential rank the relationship module compiled with the model, so a
flush builds no rank map either.
"""

from __future__ import annotations

import sys
import tracemalloc
from collections.abc import Callable, Sequence
from typing import Final

from parallax.core._execution._planning import build_write_planner
from parallax.core._execution._unit_work.write_items import ComposedWrite
from parallax.core._formation_profile import form_metamodel
from parallax.core.internal.metamodel import (
    Metamodel,
    Table,
)
from parallax.core.internal.unit_work import (
    KeyedWriteInstruction,
    WritePlanningRequest,
    object_key,
)
from tests._support.bindings import bound_model
from tests._support.clock_probes import inert_instant
from tests._support.planner_probes import TEST_ACTOR_IDENTITY, observed_buffer
from tests._support.write_preparation import prepare_instruction, write_preparation_of
from tests.unit._metamodel_support import Declaration, attribute, identity, key, source
from tests.unit.memory_instruments import (
    REPEATS,
    Seam,
    allocation,
    in_a_child_interpreter,
    serve_one_measurement,
)

FEW: Final = 8
"""The floor every reading below is compared against."""

MANY: Final = 800
"""A hundred times the floor, for the readings whose seam is linear in nothing.

An index over this model would be two dictionaries of eight hundred entries
against two of eight, which is tens of thousands of bytes against hundreds — no
threshold is needed to tell the two readings apart, and none is used.
"""

INSTANT: Final = inert_instant()
"""One unresolved holder for every request below.

Non-temporal settlement never reads the instant, so the holder is shared rather
than re-created per seam, which would put its own allocation inside the window.
"""


def _model(entities: int) -> Metamodel:
    """An accepted model of ``entities`` independent single-key Entities.

    Independent, so no relationship adds an edge, and the compiled ranks fall
    back to the model's own canonical order.
    """
    declarations: list[Declaration] = []
    for index in range(entities):
        entity = identity(f"Entity{index}")
        declarations.append(
            Declaration(
                identity=entity,
                container=Table(f"entity{index}"),
                attributes=(key(entity), attribute(entity, "value")),
            )
        )
    return form_metamodel(source(*declarations))


def _prepared_writes(model: Metamodel, count: int) -> Sequence[ComposedWrite]:
    return observed_buffer(
        [
            KeyedWriteInstruction("amend", "Entity0", {"id": row + 1, "value": row})
            for row in range(count)
        ],
        model,
        None,
    )


def _flush_of(entities: int, writes: int) -> Seam:
    """One flush's planning over ``writes`` prepared writes against ``entities``.

    The planner, the buffer, and the request are built before the window, which
    is where a caller builds them: a planner is model-scoped and a Planning
    Request is the value a unit of work hands across the seam, so measuring
    their construction would measure the caller rather than the flush.
    """
    model = _model(entities)
    planner = build_write_planner(bound_model(model))
    request = WritePlanningRequest(
        actor_identity=TEST_ACTOR_IDENTITY,
        transaction_instant=INSTANT,
        preference="optimistic",
    )
    prepared = tuple(_prepared_writes(model, writes))

    def run(sample: Callable[[], None]) -> None:
        for stage in planner.plan_stages(prepared):
            planner.settle_stage(stage, request)
        sample()

    return run


def _key_derivation_over(entities: int, *, prepared: bool) -> Seam:
    """One ``object_key`` against a model of ``entities``.

    Both entry points, because the branch that still resolves a spelling is the
    one this reading has to reach as well: a prepared write names its target by
    Metadata and a raw authored one names it by string, and neither may build an
    index over the model to answer with.
    """
    model = _model(entities)
    raw = KeyedWriteInstruction("amend", "Entity0", {"id": 1, "value": 2})
    instruction = prepare_instruction(raw, write_preparation_of(model)) if prepared else raw

    def run(sample: Callable[[], None]) -> None:
        object_key(instruction, model)
        sample()

    return run


@in_a_child_interpreter
def test_a_key_derivation_costs_the_same_whatever_else_the_model_declares() -> None:
    # The reading the removed dictionaries would fail outright: they were built
    # per call, so a hundred times the Entities cost a hundred times the entries.
    # Equality rather than a bound, because what the derivation reads now is the
    # target's own family-effective primary key and one row, and neither is sized
    # by anything else the model declares.
    tracemalloc.start()
    try:
        few_kept, few_transient = allocation(_key_derivation_over(FEW, prepared=True))
        many_kept, many_transient = allocation(_key_derivation_over(MANY, prepared=True))
        raw_few = allocation(_key_derivation_over(FEW, prepared=False))[1]
        raw_many = allocation(_key_derivation_over(MANY, prepared=False))[1]
    finally:
        tracemalloc.stop()
    assert few_transient > 0, "a key derivation is not free, or nothing is being measured"
    assert many_transient == few_transient
    assert raw_many == raw_few
    assert few_kept < REPEATS
    assert many_kept < REPEATS


@in_a_child_interpreter
def test_a_flush_allocates_nothing_per_entity() -> None:
    # Settlement reads its target through the Metadata the write already
    # carries, and ordering reads each ranked write's compiled rank, so neither
    # an empty flush nor one settling a write grows with the model.
    tracemalloc.start()
    try:
        settled_few = allocation(_flush_of(FEW, 1))
        settled_many = allocation(_flush_of(MANY, 1))
        empty_few = allocation(_flush_of(FEW, 0))[1]
        empty_many = allocation(_flush_of(MANY, 0))[1]
    finally:
        tracemalloc.stop()
    assert empty_few > 0, "an empty flush is free, or nothing is being measured"
    assert empty_many == empty_few
    assert settled_few[1] > empty_few
    assert settled_many[1] == settled_few[1]
    assert settled_few[0] < REPEATS
    assert settled_many[0] < REPEATS


if __name__ == "__main__":
    serve_one_measurement(sys.argv[1])
