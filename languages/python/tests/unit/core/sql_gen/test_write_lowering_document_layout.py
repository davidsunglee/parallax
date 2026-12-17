"""Writes to a Relational Document Layout Entity (m-storage-layout, m-dialect).

Two properties are under test, and they are the write-side halves of the one the
read suite pins. First, every document-resident member the statement touches
reaches the SAME shared Structured Column: an opening statement fills it with one
complete document and a revising one merges only the members it assigns, so an
unassigned key — a model member the step left alone as much as a key a newer
application version wrote — survives, while an assigned occurrence's key takes
its whole subtree and nothing inside the replaced one does. Second, what lands
there is the CODEC's spelling of each value rather than the carrier the write
input happened to hold.

The model is the read suite's own (`_document_layout_support`), so the two
suites' claims are about one declaration seen from both sides.
"""

from __future__ import annotations

import copy
import datetime as dt
from collections.abc import Mapping, Sequence
from typing import Final, cast

import pytest

from parallax.core._execution._unit_work.instructions import (
    PredicateSelection,
    PredicateWriteInstruction,
    WriteInstruction,
)
from parallax.core._execution._write_lowering import lowered
from parallax.core.internal import predicate as predicate_algebra
from parallax.core.internal.base import JSON, FrozenMap, InternalError, retain_document_value
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import ArrayBind, StructuredDocument
from parallax.core.internal.dialect import POSTGRES
from parallax.core.internal.document_codec import _managed as managed
from parallax.core.internal.document_codec import persisted_document_equal
from parallax.core.internal.entity._construction_input import ABSENT
from parallax.core.internal.entity._layout import LayoutCatalog
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    AttributeMetadata,
    Metamodel,
    ValueObjectIdentity,
)
from parallax.core.internal.planned_step import PredecessorRow, StateObservation, VersionObservation
from parallax.core.internal.planned_step.managed_row import predecessor_state
from parallax.core.internal.planned_step.observe import (
    _EntityDocumentRow as _EntityDocumentRowType,  # pyright: ignore[reportPrivateUsage] - comparison spy only
)
from parallax.core.internal.planned_step.steps import (
    NEW_LINEAGE,
    CarriedFrom,
    ChangedFrom,
    ExecutedMembers,
    PlannedInsert,
    RowOrigin,
    WriteRow,
)
from parallax.core.internal.sql_gen import LoweredStatement
from parallax.core.internal.sql_gen._context import SQL_GENERATION_FAILED
from parallax.core.internal.sql_gen._write import InsertStatementBuilder
from parallax.core.internal.unit_work import KeyedWriteInstruction
from parallax.core.internal.write_payload import LayoutPayloadPreparer
from tests._support.bindings import bound_model
from tests._support.corpus import wire_value_deep
from tests._support.errors import raises_code
from tests._support.lowering_probes import lower_instruction
from tests._support.managed_rows import managed_row_of, row_selection_of
from tests.unit._corpus_model_support import model as corpus_model
from tests.unit._document_layout_support import PERSON, columns_model, document_model

DOCUMENT = document_model()
COLUMNS = columns_model()


_LEDGER_DOCUMENT = corpus_model("scalar-collection-lifecycle-layout-twin-document")


def _lower(
    instruction: WriteInstruction | Sequence[KeyedWriteInstruction],
    model: Metamodel = DOCUMENT,
    *,
    concurrency: ConcurrencyPreference = "locking",
    observation: StateObservation | None = None,
) -> list[LoweredStatement]:
    return lower_instruction(instruction, model, concurrency=concurrency, observation=observation)


def _document(statement: LoweredStatement, index: int = -1) -> object:
    return cast("StructuredDocument", statement.binds[index]).document


def _documents(statement: LoweredStatement, index: int = -1) -> list[object]:
    """The documents a multi-row insert's ``json`` column array holds."""
    array = statement.binds[index]
    assert isinstance(array, ArrayBind) and array.element_type == JSON
    return array.values


def test_an_insert_binds_one_document_at_the_structured_column() -> None:
    (statement,) = _lower(
        KeyedWriteInstruction(
            "insert",
            "Person",
            {
                "id": 1,
                "displayName": "Ada",
                "score": 7,
                "joinedOn": dt.date(2026, 1, 15),
                "address": {"city": "Oslo", "geo": {"country": "NO"}},
                "tags": [{"label": "founder"}],
            },
        )
    )
    assert statement.sql == "insert into px.person(id, payload) values (?, ?)"
    assert statement.binds[0] == 1
    assert _document(statement) == {
        "displayName": "Ada",
        "score": 7,
        "joinedOn": "2026-01-15",
        "address": {"city": "Oslo", "geo": {"country": "NO"}},
        "tags": [{"label": "founder"}],
    }


def test_an_inserts_document_stores_no_key_for_a_member_without_a_value() -> None:
    # A member the row never names and one it sets to `None` both contribute no
    # key, and the `many` occurrence contributes its array either way.
    (statement,) = _lower(
        KeyedWriteInstruction("insert", "Person", {"id": 2, "displayName": None, "tags": []})
    )
    assert _document(statement) == {"tags": []}


def test_an_entity_with_no_document_member_still_binds_the_empty_object() -> None:
    # The Structured Column is `NOT NULL` and every governed row carries a document,
    # so an insert binds it whether or not the Entity has anything to put inside.
    (statement,) = _lower(KeyedWriteInstruction("insert", "Marker", {"id": 3}))
    assert statement.sql == "insert into px.marker(id, payload) values (?, ?)"
    assert _document(statement) == {}


_MERGE: Final = "update px.person set payload = payload || cast(? as jsonb) where id = ?"
_REMOVING_MERGE: Final = (
    "update px.person set payload = (payload - cast(? as text[])) || cast(? as jsonb) where id = ?"
)


def _removed(statement: LoweredStatement) -> list[object]:
    """The keys a revising statement removes before it merges, in order."""
    removed = statement.binds[0]
    return removed.values if isinstance(removed, ArrayBind) else []


def _merged(statement: LoweredStatement) -> dict[str, object]:
    """The one object a revising statement merges into its Structured Column,
    as the driver receives it: a structured document whose Wire projection is
    its own plain mapping, with no override standing in for any part of it."""
    index = 1 if isinstance(statement.binds[0], ArrayBind) else 0
    bound = statement.binds[index]
    assert isinstance(bound, StructuredDocument)
    assert statement.wire_bind_overrides == ()
    assert statement.wire_binds()[index] == wire_value_deep(bound.document)
    return cast("dict[str, object]", bound.document)


def test_an_update_merges_only_the_assigned_members_in_canonical_order() -> None:
    # The ROW lists `score` first; the merged object holds `displayName` first,
    # because canonical logical placement order is the layout's (m-dialect).
    (statement,) = _lower(
        KeyedWriteInstruction("amend", "Person", {"id": 1, "score": 9, "displayName": "Ada"})
    )
    assert statement.sql == _REMOVING_MERGE
    assert _removed(statement) == ["displayName", "score"]
    assert list(_merged(statement).items()) == [("displayName", "Ada"), ("score", 9)]
    assert statement.binds[2:] == (1,)


def test_a_single_member_amendment_merges_the_same_term_as_a_wide_one() -> None:
    (statement,) = _lower(KeyedWriteInstruction("amend", "Person", {"id": 1, "score": 9}))
    assert statement.sql == _REMOVING_MERGE
    assert _removed(statement) == ["score"]
    assert _merged(statement) == {"score": 9}


def test_an_assigned_none_removes_the_key() -> None:
    # A member with no value stores no key, so an assignment of `None` removes
    # the stored one and merges nothing in its place.
    (statement,) = _lower(KeyedWriteInstruction("amend", "Person", {"id": 1, "displayName": None}))
    assert statement.sql == _REMOVING_MERGE
    assert _removed(statement) == ["displayName"]
    assert _merged(statement) == {}


def test_a_predicate_replacement_removes_every_omitted_member_and_empties_a_many() -> None:
    # A completed null removes the member's key and an omitted `many` is the
    # empty array, so the statement touches no key it does not write.
    (statement,) = _lower(
        PredicateWriteInstruction(
            "replace",
            PredicateSelection(
                "Person",
                predicate_algebra.Comparison(
                    op="eq", subject=predicate_algebra.FieldSubject("Person.id"), value=1
                ),
            ),
            row={"score": 9},
        )
    )
    assert statement.sql == _REMOVING_MERGE
    assert _removed(statement) == ["displayName", "score", "joinedOn", "address"]
    assert list(_merged(statement).items()) == [("score", 9), ("tags", ())]
    assert statement.binds[2:] == (1,)


def test_assigning_a_one_occurrence_merges_its_whole_subtree_under_its_own_key() -> None:
    # One key, one composite value, and no type test: the author stated a complete
    # `address`, so the statement writes that document rather than reaching inside the
    # stored one. `geo` is not named, and after this write the row does not hold it.
    (statement,) = _lower(
        KeyedWriteInstruction("amend", "Person", {"id": 1, "address": {"city": "Bodo"}})
    )
    assert statement.sql == _REMOVING_MERGE
    assert _merged(statement) == {"address": {"city": "Bodo"}}


def test_assigning_null_to_a_one_occurrence_removes_its_key() -> None:
    (statement,) = _lower(KeyedWriteInstruction("amend", "Person", {"id": 1, "address": None}))
    assert _removed(statement) == ["address"]
    assert _merged(statement) == {}


def test_assigning_a_many_occurrence_replaces_its_array_whole() -> None:
    (statement,) = _lower(
        KeyedWriteInstruction("amend", "Person", {"id": 1, "tags": [{"label": "member"}]})
    )
    assert statement.sql == _MERGE
    assert _merged(statement) == {"tags": ({"label": "member"},)}


def test_a_nullable_one_assignment_removes_its_key_where_a_many_assignment_does_not() -> None:
    # Whether the statement removes before merging follows whether an assigned
    # member may hold no value, not whether this assignment gives it one: a
    # nullable `one` is removed even when it is given a document, and a `many`,
    # always stored, never is.
    (one,) = _lower(
        KeyedWriteInstruction("amend", "Person", {"id": 1, "address": {"city": "Bodo"}})
    )
    (many,) = _lower(KeyedWriteInstruction("amend", "Person", {"id": 1, "tags": []}))
    assert (one.sql, _removed(one)) == (_REMOVING_MERGE, ["address"])
    assert (many.sql, _removed(many)) == (_MERGE, [])


def test_a_nested_occurrence_rides_inside_the_document_its_parent_binds() -> None:
    # A nested occurrence is never independently assignable, so naming one inside an
    # authored `address` contributes a key to the ONE document that member holds
    # rather than a member of its own.
    (statement,) = _lower(
        KeyedWriteInstruction(
            "amend",
            "Person",
            {"id": 1, "address": {"geo": {"country": "NO"}}},
        )
    )
    assert _merged(statement) == {"address": {"geo": {"country": "NO"}}}


def test_a_direct_column_term_precedes_the_version_advance_beside_the_merge() -> None:
    (statement,) = _lower(
        KeyedWriteInstruction("amend", "TagLedger", {"id": 1, "tags": ("c", "c")}),
        _LEDGER_DOCUMENT,
        concurrency="optimistic",
        observation=VersionObservation(observed_version=1),
    )
    assert statement.sql == (
        "update px.tag_ledger set payload = payload || cast(? as jsonb), version = ? "
        "where id = ? and version = ?"
    )
    assert _merged(statement) == {"tags": ("c", "c")}
    assert statement.binds[1:] == (2, 1, 1)


def test_the_columns_twin_of_an_update_assigns_each_member_its_own_column() -> None:
    (statement,) = _lower(
        KeyedWriteInstruction("amend", "Person", {"id": 1, "score": 9, "address": None}),
        COLUMNS,
    )
    assert statement.sql == "update px.person set score = ?, address = ? where id = ?"
    assert statement.binds == (9, None, 1)


def test_a_direct_member_still_assigns_its_own_column() -> None:
    # The primary key is a direct role under either layout, so a delete keyed by it
    # names a Column and never extracts from the document.
    (statement,) = _lower(KeyedWriteInstruction("delete", "Person", {"id": 1}))
    assert statement.sql == "delete from px.person where id = ?"


def test_a_columns_layout_twin_writes_the_same_members_to_their_own_columns() -> None:
    # The contrast that makes the claim above a layout decision rather than a
    # rewrite: the same instruction over the same members emits a column per member.
    (statement,) = _lower(
        KeyedWriteInstruction("insert", "Person", {"id": 1, "displayName": "Ada", "tags": []}),
        COLUMNS,
    )
    assert statement.sql == "insert into px.person(id, display_name, tags) values (?, ?, ?)"


_DOCUMENT_ROWS: Final = (
    "insert into px.person(id, payload) select * from unnest(cast(? as bigint[]), cast(? as "
    "jsonb[]))"
)


def test_same_membered_rows_collapse_into_one_multi_row_insert() -> None:
    # The collapse the shared shape below admits: one column list and one
    # document array holding each row's own complete document.
    (statement,) = _lower(
        [
            KeyedWriteInstruction("insert", "Person", {"id": 1, "displayName": "Ada"}),
            KeyedWriteInstruction("insert", "Person", {"id": 2, "displayName": "Bo"}),
        ]
    )
    assert statement.sql == _DOCUMENT_ROWS
    assert _documents(statement) == [
        {"displayName": "Ada", "tags": []},
        {"displayName": "Bo", "tags": []},
    ]


def test_a_refused_entry_leaves_every_appended_document_bound_as_it_was() -> None:
    # Each entry's complete document binds whole and uncopied, and an entry
    # refused for its width binds neither its key cell nor its document.
    payloads = LayoutPayloadPreparer(bound_model(DOCUMENT))
    entries = tuple(
        WriteRow(
            row=managed_row_of(
                DOCUMENT,
                {
                    AttributeIdentity(PERSON, "id"): key,
                    AttributeIdentity(PERSON, "displayName"): name,
                },
            ),
            origin=NEW_LINEAGE,
        )
        for key, name in ((1, "Ada"), (2, "Bo"), (3, "Cy"))
    )
    first, second, third = (payloads.row(PERSON, entry) for entry in entries)
    builder = InsertStatementBuilder(first.slots, first.values, bound_model(DOCUMENT), POSTGRES)
    builder.append(second.values)

    with raises_code(InternalError, SQL_GENERATION_FAILED, match="inconsistent row widths"):
        builder.append(third.values[:1])

    statement = builder.finish()
    assert statement == lowered(
        PlannedInsert(entity=PERSON, entries=entries[:2]),
        payloads,
        bound_model(DOCUMENT),
        POSTGRES,
    )
    assert statement.sql == _DOCUMENT_ROWS
    documents = _documents(statement)
    assert len(documents) == 2
    assert documents[0] is first.values[1]
    assert documents[1] is second.values[1]


def test_two_rows_naming_different_document_members_do_not_share_one_statement() -> None:
    # Both rows select the same two columns — the Structured Column is NOT NULL and
    # binds on every insert — so under this layout the column list alone no longer
    # separates them. The Document Path is what does, and it must: every entry of
    # one Planned Insert has the same canonical member set (m-unit-work), so a run
    # answered same-shaped here would be one the Planned Insert refuses.
    first, second = _lower(
        [
            KeyedWriteInstruction("insert", "Person", {"id": 1, "displayName": "Ada"}),
            KeyedWriteInstruction("insert", "Person", {"id": 2, "score": 7}),
        ]
    )
    assert first.sql == second.sql == "insert into px.person(id, payload) values (?, ?)"


def test_an_unnamed_many_occurrence_shares_a_statement_with_one_that_names_it() -> None:
    # The contrast with the split above: these two rows do NOT name different
    # members. Absence and the empty array are one logical zero state, so a row that
    # never mentions `tags` has said it holds none, and both rows write the same
    # document at the same column. Membership is what one Planned Insert's entries
    # must share, so a row whose zero state stayed implicit would fail that rule over
    # a statement it is byte-identical in.
    (statement,) = _lower(
        [
            KeyedWriteInstruction("insert", "Person", {"id": 1, "displayName": "Ada", "tags": []}),
            KeyedWriteInstruction("insert", "Person", {"id": 2, "displayName": "Bo"}),
        ]
    )
    assert statement.sql == _DOCUMENT_ROWS
    assert _documents(statement) == [
        {"displayName": "Ada", "tags": []},
        {"displayName": "Bo", "tags": []},
    ]


def test_the_columns_layout_twin_shares_a_statement_the_same_way() -> None:
    # The zero state is the model's, not the layout's: under `Columns` the occurrence
    # holds a Column of its own, and an insert binds `[]` there whether the row named
    # it or not — so the same two rows share one statement here too.
    (statement,) = _lower(
        [
            KeyedWriteInstruction("insert", "Person", {"id": 1, "displayName": "Ada", "tags": []}),
            KeyedWriteInstruction("insert", "Person", {"id": 2, "displayName": "Bo"}),
        ],
        COLUMNS,
    )
    assert statement.sql == (
        "insert into px.person(id, display_name, tags) select * from "
        "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as jsonb[]))"
    )
    assert _documents(statement) == [(), ()]


# --------------------------------------------------------------------------- #
# A successor's Structured Column: patched from the predecessor's own retained #
# document rather than re-encoded from the members this model declares.        #
# --------------------------------------------------------------------------- #
_STORED: Final[dict[str, object]] = {
    "displayName": "Ada",
    "score": 7,
    "charterCode": "NB-118",
    "address": {"city": "Oslo", "geo": {"country": "NO"}, "sealNumber": "S-4021"},
    "tags": [{"label": "founder"}],
}
"""One stored document carrying two keys `_document_layout_support` declares
nowhere — `charterCode` at the root and `sealNumber` inside the `address`
occurrence — which is what a newer version of an application writing this table
leaves behind."""


_DECODED: Final[dict[str, object]] = {
    "id": 1,
    "displayName": "Ada",
    "score": 7,
    "address": {"city": "Oslo", "geo": {"country": "NO"}, "sealNumber": "S-4021"},
    "tags": [{"label": "founder"}],
}
"""The members a MATERIALIZING resolve observes over `_STORED`: its fan-out reads
each member through the codec, so an occurrence answers with the stored subtree as
it is, unknown keys included, while a key no member declares reaches no member at
all (`m-document-codec`)."""


_SELECTION = LayoutCatalog(DOCUMENT).entity(PERSON).member_selection


def _identity_maps(
    predecessor: PredecessorRow,
) -> tuple[dict[AttributeIdentity, object], dict[ValueObjectIdentity, object]]:
    state = predecessor_state(row_selection_of(DOCUMENT, PERSON), predecessor)
    return dict(state.attributes), dict(state.value_objects)


def _successor_maps(
    predecessor: PredecessorRow, changes: Mapping[str, object]
) -> tuple[dict[AttributeIdentity, object], dict[ValueObjectIdentity, object], ExecutedMembers]:
    """A changed successor's complete row as temporal expansion composes one:
    the predecessor's own cells, with ``changes`` executed over them as authored
    values, and the members it executes."""
    attributes, value_objects = _identity_maps(predecessor)
    executed: set[AttributeIdentity | ValueObjectIdentity] = set()
    for name, value in changes.items():
        binding = _SELECTION.binding(name)
        assert binding is not None
        executed.add(binding.identity)
        if isinstance(binding, AttributeMetadata):
            attributes[binding.identity] = value
        else:
            value_objects[binding.identity] = retain_document_value(value)
    return attributes, value_objects, tuple(executed)


def _opened(
    attributes: Mapping[AttributeIdentity, object],
    value_objects: Mapping[ValueObjectIdentity, object],
    origin: RowOrigin,
    executed: ExecutedMembers = (),
) -> object:
    row = managed_row_of(DOCUMENT, attributes, value_objects)
    step = PlannedInsert(
        entity=PERSON, entries=(WriteRow(row=row, origin=origin, executed=executed),)
    )
    return _document(
        lowered(
            step,
            LayoutPayloadPreparer(bound_model(DOCUMENT)),
            bound_model(DOCUMENT),
            POSTGRES,
        )
    )


def _successor(
    changes: Mapping[str, object],
    *,
    document: object | None,
    origin: type[CarriedFrom] | type[ChangedFrom] | None,
    observed: Mapping[str, object] = _DECODED,
) -> object:
    """The Structured Column one opened row binds, given the milestone it succeeds
    and the members it changed."""
    predecessor = PredecessorRow(observed, document=document)
    attributes, value_objects, executed = _successor_maps(predecessor, changes)
    return _opened(
        attributes,
        value_objects,
        NEW_LINEAGE if origin is None else origin(predecessor),
        () if origin is None else executed,
    )


def test_an_assigned_one_replaces_its_subtree_while_the_root_carries_forward() -> None:
    # The unit of replacement is the assigned occurrence, not the row. `address` was
    # authored complete, so the omitted `geo` and the undeclared `sealNumber` inside
    # it are both gone — while `charterCode`, which sits OUTSIDE it and was never
    # mentioned, rides forward with the rest of the retained document.
    successor = _successor({"address": {"city": "Alta"}}, document=_STORED, origin=ChangedFrom)
    assert successor == {
        "displayName": "Ada",
        "score": 7,
        "charterCode": "NB-118",
        "address": {"city": "Alta"},
        "tags": [{"label": "founder"}],
    }


def test_a_carried_successor_binds_the_retained_document_itself() -> None:
    # A Bitemporal head or tail carries its predecessor's state unchanged, so it has
    # nothing to patch and the document it binds is the one the closed row held.
    retained = retain_document_value(_STORED)
    assert _successor({}, document=retained, origin=CarriedFrom) is retained


def test_a_successor_whose_observation_retained_no_document_composes_from_members() -> None:
    # Without a retained document there is nothing to preserve, so the row's own
    # complete member set composes the document exactly as a new lineage's does.
    assert _successor({"score": 8}, document=None, origin=ChangedFrom) == _successor(
        {"score": 8}, document=None, origin=None
    )


# --------------------------------------------------------------------------- #
# Patches over a trusted positional predecessor: shared cells, identity only. #
# --------------------------------------------------------------------------- #
_POSITIONAL: Final[tuple[object, ...]] = (
    1,
    "Ada",
    7,
    ABSENT,
    ("Oslo", ("NO",)),
    (("founder",), ("member",)),
)
_STORED_ROW: Final[dict[str, object]] = {
    "displayName": "Ada",
    "score": 7,
    "charterCode": "NB-118",
    "address": {"city": "Oslo", "geo": {"country": "NO"}, "sealNumber": "S-4021"},
    "tags": [{"label": "founder"}, {"label": "member"}],
}
_CHANGES: Final[tuple[tuple[str, object], ...]] = (
    ("displayName", "Dagny"),
    ("score", 7),
    ("score", 8),
    ("joinedOn", dt.date(2026, 1, 15)),
    ("joinedOn", None),
    ("address", {"city": "Oslo", "geo": {"country": "NO"}}),
    ("address", None),
    ("tags", ({"label": "founder"}, {"label": "member"})),
    ("tags", ()),
)


def _positional_predecessor(document: object) -> PredecessorRow:
    return PredecessorRow.over_row(_SELECTION, _POSITIONAL, document, ABSENT)


def test_a_successor_patches_exactly_the_resident_members_it_executes() -> None:
    # Every combination of changes, equal restatements included, over both a
    # trusted positional predecessor and a caller-supplied mapping: what an
    # executed member assigns replaces what it names, and everything else is
    # the retained document as stored.
    for selected in range(1 << len(_CHANGES)):
        _assert_patches_follow_execution(
            dict(change for index, change in enumerate(_CHANGES) if selected & (1 << index))
        )


def _assert_patches_follow_execution(changes: Mapping[str, object]) -> None:
    expected: dict[str, object] = dict(_STORED_ROW)
    for name, value in changes.items():
        if value is None:
            expected.pop(name, None)
        else:
            expected[name] = value.isoformat() if isinstance(value, dt.date) else value
    for predecessor in (
        _positional_predecessor(_STORED_ROW),
        PredecessorRow(
            {"id": 1, "displayName": "Ada", "score": 7, "address": {"city": "Oslo"}, "tags": ()},
            document=_STORED_ROW,
        ),
    ):
        attributes, value_objects, executed = _successor_maps(predecessor, changes)
        origin = ChangedFrom(predecessor) if executed else CarriedFrom(predecessor)
        opened = _opened(attributes, value_objects, origin, executed)
        assert persisted_document_equal(opened, expected), changes


def test_lowering_a_changed_successor_compares_no_values(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # A changed successor's patches come from identity alone: lowering calls no
    # equality between mapping carriers and no codec comparison.
    def compared(*_args: object, **_kwargs: object) -> object:
        raise AssertionError("lowering compared a successor's values")

    predecessor = _positional_predecessor(_STORED_ROW)
    attributes, value_objects, executed = _successor_maps(
        predecessor, {"score": 8, "address": {"city": "Alta"}}
    )
    monkeypatch.setattr(FrozenMap, "__eq__", compared)
    monkeypatch.setattr(_EntityDocumentRowType, "__eq__", compared)
    monkeypatch.setattr(managed, "_structurally_equal", compared)
    monkeypatch.setattr(managed, "_canonical_member", compared)
    monkeypatch.setattr(managed, "classify_effective_change", compared)
    opened = _opened(attributes, value_objects, ChangedFrom(predecessor), executed)
    monkeypatch.undo()
    assert opened == {
        **_STORED_ROW,
        "score": 8,
        "address": {"city": "Alta"},
    }


def test_lowering_leaves_the_retained_document_as_it_found_it() -> None:
    stored = copy.deepcopy(_STORED_ROW)
    predecessor = _positional_predecessor(stored)
    attributes, value_objects, executed = _successor_maps(
        predecessor, {"score": 8, "tags": [{"label": "member"}], "address": None}
    )
    _opened(attributes, value_objects, ChangedFrom(predecessor), executed)
    _opened(*_identity_maps(predecessor), CarriedFrom(predecessor))
    assert stored == _STORED_ROW
    assert predecessor.document is stored


def test_a_successor_leaves_an_occurrence_its_predecessor_omits_omitted() -> None:
    # The predecessor's state holds the nullable `address` as absent, never as a
    # present null, so the successor neither binds the absence marker nor
    # reconstructs the untouched missing path as a null one.
    stored = {name: value for name, value in _STORED.items() if name != "address"}
    observed = {name: value for name, value in _DECODED.items() if name != "address"}

    successor = _successor({"score": 21}, document=stored, origin=ChangedFrom, observed=observed)

    assert successor == {**stored, "score": 21}


def test_an_occurrence_assigned_null_stores_no_key_as_an_omitted_one_does() -> None:
    stored = {name: value for name, value in _STORED.items() if name != "address"}
    observed = {name: value for name, value in _DECODED.items() if name != "address"}

    assigned = _successor({"address": None}, document=stored, origin=ChangedFrom, observed=observed)

    assert assigned == stored


def _columns_successor(changes: Mapping[str, object]) -> LoweredStatement:
    """The Columns twin's changed successor of a predecessor omitting
    `address`, lowered."""
    observed = {name: value for name, value in _DECODED.items() if name != "address"}
    predecessor = PredecessorRow(observed)
    selection = row_selection_of(COLUMNS, PERSON)
    attributes: dict[AttributeIdentity, object] = {}
    value_objects: dict[ValueObjectIdentity, object] = {}
    for name, value in changes.items():
        binding = selection.members.binding(name)
        if isinstance(binding, AttributeMetadata):
            attributes[binding.identity] = value
        elif binding is not None:
            value_objects[binding.identity] = value
    assigned = managed_row_of(COLUMNS, attributes, value_objects, entity=PERSON)
    row = predecessor_state(selection, predecessor).with_members_of(assigned)
    executed = (*attributes, *value_objects)
    step = PlannedInsert(
        entity=PERSON,
        entries=(WriteRow(row=row, origin=ChangedFrom(predecessor), executed=executed),),
    )
    return lowered(
        step,
        LayoutPayloadPreparer(bound_model(COLUMNS)),
        bound_model(COLUMNS),
        POSTGRES,
    )


def test_a_columns_successor_states_no_column_for_an_occurrence_its_predecessor_omits() -> None:
    omitted = _columns_successor({"score": 21})
    nulled = _columns_successor({"score": 21, "address": None})

    assert omitted.sql == "insert into px.person(id, display_name, score, tags) values (?, ?, ?, ?)"
    assert ABSENT not in omitted.binds
    assert nulled.sql == (
        "insert into px.person(id, display_name, score, address, tags) values (?, ?, ?, ?, ?)"
    )
    assert nulled.binds[3] is None
