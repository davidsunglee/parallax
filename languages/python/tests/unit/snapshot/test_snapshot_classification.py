"""Root classification and the in-band invalid-result surface (m-snapshot-read).

Three seams, in the order a read crosses them. `classify_root` attributes the
issues a Root View carries to its result root, whose requested include tree
reaches them, and settles whether construction covers the root at all. The typed
materializer then publishes each root as itself or as its `InvalidData` record.
Finally a layout twin — one logical model authored twice, differing only in its
root-owned `layout` — proves the whole verdict is layout-independent: the same
stored state classifies identically whether it lives in its own columns or inside
one Structured Column.

Per-row detection lives in `test_snapshot_conversion.py`, propagation through the
Root View in `test_materializer_roots.py`, and the accessors that consume what
publishes here in `test_snapshot_find.py`. A native Column is trusted as its
provider normalized it, so the stored state these Pages reject is carried by
encoded Bytes Columns, document members, and temporal ends.
"""

from __future__ import annotations

import datetime as dt
import pickle
from collections.abc import Sequence
from decimal import Decimal
from types import MappingProxyType
from typing import Any, cast

import pytest

from parallax.conformance import read_models
from parallax.conformance import vo_models as vo
from parallax.core import (
    TABLE_PER_CONCRETE_SUBTYPE,
    AbstractRoot,
    Attr,
    ConcreteSubtype,
    DomainModel,
    Entity,
    Int32,
    attr,
)
from parallax.core.internal.base import INFINITY, SQL_NULL, StructuredDocument, UsageError
from parallax.core.internal.concurrency import ConcurrencyFacet, concurrency_facet_of
from parallax.core.internal.db_port import MappingRow
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    AttributeMetadata,
    EntityIdentity,
    ValueObjectAttributeIdentity,
    ValueObjectIdentity,
)
from parallax.core.internal.planned_step import ObjectKey
from parallax.core.internal.read_delivery import (
    MISSING_STORED_VALUE,
    InvalidData,
    StoredDataIssue,
)
from parallax.core.internal.read_delivery._page import (
    Page,
    PageRows,
    invalid_result_refusal,
    page_rows,
)
from parallax.core.internal.temporal_read import (
    Bitemporal,
    Edge,
    temporal_facet_of,
    valid_time_coverage,
)
from parallax.snapshot import connect
from parallax.snapshot._publication._classify import (
    CONFORMING_ROOT,
    ConformingRoot,
    NonConformingRoot,
    classify_root,
)
from parallax.snapshot._publication._graph_view import GraphView
from tests._support.bindings import TEST_BINDING
from tests._support.db_port import (
    Read,
    ScriptedAdapter,
)
from tests._support.errors import raises_code
from tests._support.root_ownership import own_root
from tests.unit._root_publication_support import each_root
from tests.unit.snapshot._encoded_identity_read import ENCODED_IDENTITY, encoded_identity_page
from tests.unit.snapshot._encoded_page_models import (
    ENCODED_ACCOUNT,
    ENCODED_ORDERS,
    EncodedOrder,
)
from tests.unit.snapshot._layout_twin_columns import COLUMNS_TWIN
from tests.unit.snapshot._layout_twin_columns import LayoutTwinItem as ColumnsItem
from tests.unit.snapshot._layout_twin_document import DOCUMENT_TWIN
from tests.unit.snapshot._layout_twin_document import LayoutTwinItem as DocumentItem
from tests.unit.snapshot._snapshot_page_support import PageFixture, invalid_record

_NAMESPACE = "parallax.compatibility"

_ORDER_ROW: dict[str, object] = {"id": 1, "name": "Ada", "badge_hex": None, "address": None}
_ITEM_ROW: dict[str, object] = {"id": 11, "order_id": 1, "code_hex": "0c"}
_ITEMS = "parallax.compatibility.EncodedOrder.items"
_ITEM_ORDER = "parallax.compatibility.EncodedOrderItem.order"
_ITEM = EntityIdentity(_NAMESPACE, "EncodedOrderItem")


def _classified(root: ConformingRoot | NonConformingRoot) -> NonConformingRoot:
    """The classified verdict ``root`` is, narrowed for the assertions on it."""
    assert isinstance(root, NonConformingRoot), root
    return root


def _classify(
    fixture: PageFixture, *roots: object, offset: int = 0
) -> list[tuple[ConformingRoot | NonConformingRoot, int]]:
    """Each root's verdict at result ordinal ``offset`` onward, beside the
    number of nodes its publication segment holds."""
    model = model_of(ENCODED_ORDERS)

    def classified(root: GraphView, ordinal: int) -> tuple[ConformingRoot | NonConformingRoot, int]:
        return classify_root(
            root, model, concurrency_facet_of(model), ordinal=offset + ordinal
        ), len(root)

    return each_root(fixture.page(*cast("Any", roots)), model, classified)


def _verdicts(
    fixture: PageFixture, *roots: object, offset: int = 0
) -> list[ConformingRoot | NonConformingRoot]:
    return [verdict for verdict, _nodes in _classify(fixture, *roots, offset=offset)]


# --------------------------------------------------------------------------- #
# Attribution: which roots one issue makes invalid.                            #
# --------------------------------------------------------------------------- #
def test_a_conforming_graph_is_answered_without_walking_or_wrapping() -> None:
    # The common case pays nothing: no issue anywhere means no reachability walk,
    # no excluded node, and no record to unwrap at publication.
    fixture = PageFixture(ENCODED_ORDERS, _ITEMS)
    order = fixture.node("EncodedOrder", _ORDER_ROW)
    fixture.attach(order, _ITEMS, (fixture.node("EncodedOrderItem", _ITEM_ROW),))

    ((verdict, nodes),) = _classify(fixture, order)
    assert verdict is CONFORMING_ROOT
    assert verdict == ConformingRoot(0)
    assert nodes == 2


def test_an_invalid_included_node_invalidates_every_root_that_reaches_it() -> None:
    # Reaching one affected object through several roots repeats its diagnosis in
    # each affected root's record, because classification is root-granular and no
    # root may deliver a pruned or partly published tree.
    fixture = PageFixture(ENCODED_ORDERS, _ITEMS)
    first = fixture.node("EncodedOrder", _ORDER_ROW)
    second = fixture.node("EncodedOrder", {**_ORDER_ROW, "id": 2})
    shared = fixture.node("EncodedOrderItem", {**_ITEM_ROW, "code_hex": "not-hex"})
    fixture.attach(first, _ITEMS, (shared,))
    fixture.attach(second, _ITEMS, (shared,))

    diagnosis = StoredDataIssue(
        "stored-data-leaf-undecodable",
        _ITEM,
        AttributeIdentity(_ITEM, "code"),
        ObjectKey(_ITEM, (("id", 11),)),
        path=(),
        stored_value="not-hex",
    )
    affected = [_classified(root) for root in _verdicts(fixture, first, second)]
    assert [root.issues for root in affected] == [frozenset({diagnosis}), frozenset({diagnosis})]
    assert [root.ordinal for root in affected] == [0, 1]


def test_a_root_reaching_no_issue_stays_conforming_beside_an_invalid_sibling() -> None:
    fixture = PageFixture(ENCODED_ORDERS, _ITEMS)
    clean = fixture.node("EncodedOrder", _ORDER_ROW)
    affected = fixture.node("EncodedOrder", {**_ORDER_ROW, "id": 2})
    fixture.attach(clean, _ITEMS, ())
    fixture.attach(
        affected,
        _ITEMS,
        (
            fixture.node(
                "EncodedOrderItem",
                {**_ITEM_ROW, "id": 12, "order_id": 2, "code_hex": "nope"},
            ),
        ),
    )

    conforming, classified = _verdicts(fixture, clean, affected)
    assert isinstance(conforming, ConformingRoot)
    assert _classified(classified).ordinal == 1


def test_one_invalid_node_reached_twice_from_one_root_carries_one_diagnosis() -> None:
    # A broad view and its narrowed sibling reach the same node, and an object
    # diagnosed once is diagnosed once: the record is a set of facts, not a walk
    # log, so the second path adds nothing.
    fixture = PageFixture(ENCODED_ORDERS, _ITEMS, (_ITEMS, "items[EncodedOrderItem]"))
    order = fixture.node("EncodedOrder", _ORDER_ROW)
    item = fixture.node("EncodedOrderItem", {**_ITEM_ROW, "code_hex": "not-hex"})
    fixture.attach(order, _ITEMS, (item,))
    fixture.attach(order, _ITEMS, (item,), narrowed="items[EncodedOrderItem]")

    (classified,) = _verdicts(fixture, order)
    assert len(_classified(classified).issues) == 1


def test_the_ordinal_offset_positions_a_record_in_the_published_result() -> None:
    fixture = PageFixture(ENCODED_ORDERS)
    order = fixture.node("EncodedOrder", {**_ORDER_ROW, "badge_hex": "not-hex"})

    (classified,) = _verdicts(fixture, order, offset=4)
    assert _classified(classified).ordinal == 4


def test_a_root_whose_key_never_decoded_locates_itself_by_ordinal_alone() -> None:
    page = encoded_identity_page((None, "0e", SQL_NULL))
    (classified,) = each_root(
        cast("Any", page),
        ENCODED_IDENTITY,
        lambda root, ordinal: classify_root(
            root, ENCODED_IDENTITY, concurrency_facet_of(ENCODED_IDENTITY), ordinal=3 + ordinal
        ),
    )
    root = _classified(classified)
    assert (root.ordinal, root.object_key, root.version, root.edge, root.node) == (
        3,
        None,
        None,
        None,
        None,
    )
    assert [issue.code for issue in root.issues] == ["stored-data-primary-key-null"]


# --------------------------------------------------------------------------- #
# The construction scope narrows with the classification.                      #
# --------------------------------------------------------------------------- #
def test_a_non_hydrating_root_leaves_its_own_subtree_out_of_construction() -> None:
    fixture = PageFixture(ENCODED_ORDERS, _ITEM_ORDER, _ITEMS)
    order = fixture.node("EncodedOrder", _ORDER_ROW)
    item = fixture.node("EncodedOrderItem", {**_ITEM_ROW, "code_hex": "not-hex"})
    # A loaded-null view reaches nothing and so attributes nothing, which is the
    # relationship value distinct from an empty to-many and from an unloaded relationship.
    fixture.attach(item, _ITEM_ORDER, None)
    fixture.attach(order, _ITEMS, (item,))

    ((verdict, nodes),) = _classify(fixture, order)
    assert nodes == 2
    assert _classified(verdict).node is None


def test_a_node_a_conforming_root_also_reaches_stays_in_construction() -> None:
    # Exclusion follows publication, not blame: the shared item is constructible
    # and the conforming root needs it, so only the nodes no publishable root
    # reaches are left out.
    fixture = PageFixture(ENCODED_ORDERS, _ITEMS)
    clean = fixture.node("EncodedOrder", _ORDER_ROW)
    affected = fixture.node("EncodedOrder", {**_ORDER_ROW, "id": 2})
    shared = fixture.node("EncodedOrderItem", _ITEM_ROW)
    broken = fixture.node("EncodedOrderItem", {**_ITEM_ROW, "id": 12, "code_hex": "not-hex"})
    fixture.attach(clean, _ITEMS, (shared,))
    fixture.attach(affected, _ITEMS, (shared, broken))

    (conforming, clean_nodes), (classified, affected_nodes) = _classify(fixture, clean, affected)
    assert (conforming, clean_nodes) == (CONFORMING_ROOT, 2)
    assert (_classified(classified).node, affected_nodes) == (None, 3)
    published, invalid = fixture.materialize(clean, affected)
    order = cast("EncodedOrder", published)
    assert order.id == 1
    assert len(order.items) == 1
    assert invalid_record(invalid).data is None


# --------------------------------------------------------------------------- #
# Publication: what a classified root delivers.                                #
# --------------------------------------------------------------------------- #
def _customer(row: dict[str, object]) -> InvalidData[object]:
    document = StructuredDocument(cast("Any", row["address"]))
    port = ScriptedAdapter(Read(rows=[{**row, "address": document}]))
    database = own_root(
        connect(port, vo.CUSTOMER_MODEL, binding=TEST_BINDING)
    ).using_database_login()
    return invalid_record(database.find(vo.Customer.where(vo.Customer.id == 1)).checked().result())


def test_a_hydratable_root_publishes_its_collapsed_value_beside_its_issues() -> None:
    # `street` is declared required and the stored document omits it, which the
    # normative absence collapse already answers with a null. Nothing is
    # invented, so the whole root hydrates and the violation still travels.
    published = _customer({"id": 1, "name": "Ada", "address": {"city": "Berlin"}})
    hydrated = cast("vo.Customer", published.data)
    assert hydrated.id == 1
    assert hydrated.address is not None
    assert hydrated.address.street is None
    assert hydrated.address.city == "Berlin"
    assert {(issue.code, issue.member) for issue in published.issues} == {
        (
            "stored-data-required-member-absent",
            ValueObjectAttributeIdentity(
                ValueObjectIdentity(EntityIdentity(_NAMESPACE, "Customer"), ("address",)), "street"
            ),
        )
    }
    assert published.object_key == ObjectKey(EntityIdentity(_NAMESPACE, "Customer"), (("id", 1),))
    assert published.ordinal == 0
    assert published.version is None
    assert published.edge is None


def test_a_non_hydrating_root_publishes_no_data() -> None:
    # A stored leaf outside its declared type leaves no conforming value, so the
    # root carries its diagnosis and nothing else.
    published = _customer({"id": 1, "name": "Ada", "address": {"street": "1 Main", "city": 7}})
    assert published.data is None
    assert {issue.code for issue in published.issues} == {"stored-data-leaf-undecodable"}
    assert published.object_key == ObjectKey(EntityIdentity(_NAMESPACE, "Customer"), (("id", 1),))


def _balance(row: dict[str, object], *, uncarrying: tuple[str, ...] = ()) -> InvalidData[object]:
    fixture = PageFixture(read_models.BALANCE_MODEL)
    root = fixture.node("Balance", row, uncarrying=uncarrying)
    return invalid_record(fixture.materialize(root)[0])


def test_a_temporal_root_locates_itself_by_the_milestone_it_decoded() -> None:
    # The temporal locator is the milestone this state was read at, so a caller
    # holding the record can name the exact row the diagnosis is about. A
    # versioned root would carry `version` here instead; the two never coexist.
    opened = dt.datetime(2024, 1, 1, tzinfo=dt.UTC)
    published = _balance(
        {
            "bal_id": 1,
            "acct_num": "A-1",
            "val": Decimal("1.00"),
            "in_z": opened,
            "out_z": "not-an-instant",
        }
    )
    assert published.data is None
    assert published.version is None
    assert published.edge is not None
    assert published.edge.tx_time == opened


def test_a_temporal_root_whose_milestone_was_not_carried_locates_no_edge() -> None:
    # The locator is a decoded fact or nothing: a milestone the row never carried
    # is not manufactured to fill the field.
    published = _balance(
        {
            "bal_id": 1,
            "acct_num": "A-1",
            "val": Decimal("1.00"),
            "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
            "out_z": None,
        },
        uncarrying=("in_z",),
    )
    assert published.edge is None
    assert {issue.code for issue in published.issues} == {"stored-data-attribute-null"}


def test_a_versioned_root_whose_version_was_not_carried_locates_no_version() -> None:
    fixture = PageFixture(ENCODED_ACCOUNT)
    root = fixture.node(
        "EncodedAccount", {"id": 1, "token_hex": "not-hex", "version": 3}, uncarrying=("version",)
    )
    published = invalid_record(fixture.materialize(root)[0])
    assert published.version is None
    assert published.edge is None


class OwnedAppliance(
    Entity, namespace="parallax.ownership", inheritance=AbstractRoot(TABLE_PER_CONCRETE_SUBTYPE)
):
    id: Attr[int] = attr(primary_key=True)
    name: Attr[str] = attr(max_length=32)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)


class OwnedFridge(
    OwnedAppliance,
    table="owned_fridge",
    namespace="parallax.ownership",
    inheritance=ConcreteSubtype,
):
    serial: Attr[bytes | None]


@pytest.mark.parametrize("form", ["typed", "wire"])
@pytest.mark.parametrize("atomic", [False, True], ids=["streamed", "atomic"])
def test_an_inherited_versioned_root_locates_itself_by_the_version_its_abstract_root_declares(
    form: str, atomic: bool
) -> None:
    fixture = PageFixture(DomainModel(OwnedAppliance, OwnedFridge))
    root = fixture.node(
        "OwnedFridge", {"id": 2, "name": "Chill", "version": 3, "serial_hex": "not-hex"}
    )
    (published,) = (
        fixture.materialize(root, atomic=atomic)
        if form == "typed"
        else fixture.materialize_wire(root, atomic=atomic)
    )
    record = invalid_record(published)
    assert record.version == 3
    assert record.object_key == ObjectKey(
        EntityIdentity("parallax.ownership", "OwnedFridge"), (("id", 2),)
    )


class _NamedVersions:
    """A Concurrency Facet naming one version Attribute for every Entity,
    recording each ask; classification asks it nothing else."""

    def __init__(self, attribute: AttributeIdentity) -> None:
        self._attribute = attribute
        self.asked: list[EntityIdentity] = []

    def version_attribute(self, entity: EntityIdentity) -> AttributeIdentity:
        self.asked.append(entity)
        return self._attribute


def test_an_inherited_record_reads_its_key_at_the_layout_and_its_version_where_the_seam_names(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # `DepositRate` inherits its key from the root `Rate`. The record reads the
    # key's name and value at the layout's key position, never by discovering
    # the key among declarations, and reads a version exactly where the
    # supplied seam names one — here the key Attribute itself, so the answer is
    # visibly the seam's rather than a declared version's.
    fixture = PageFixture(read_models.RATE_MODEL)
    root = fixture.node(
        "DepositRate",
        {
            "id": 7,
            "amount": Decimal("1.00"),
            "grade": "A",
            "from_z": dt.datetime(2024, 2, 1, tzinfo=dt.UTC),
            "thru_z": "not-an-instant",
            "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
            "out_z": INFINITY,
        },
    )
    layout = fixture.layout_for("DepositRate")
    versions = _NamedVersions(cast("AttributeIdentity", layout.members[layout.primary_key[0]]))
    model = model_of(read_models.RATE_MODEL)

    def undiscoverable(_attribute: object) -> object:
        raise AssertionError("classification discovered the key among declarations")

    def classified(view: GraphView, ordinal: int) -> ConformingRoot | NonConformingRoot:
        monkeypatch.setattr(AttributeMetadata, "primary_key", property(undiscoverable))
        return classify_root(view, model, cast("ConcurrencyFacet", versions), ordinal=ordinal)

    (verdict,) = each_root(fixture.page(root), model, classified)

    record = _classified(verdict)
    assert record.object_key == ObjectKey(layout.concrete, (("id", 7),))
    assert record.version == 7
    assert versions.asked == [layout.concrete]
    assert record.edge == Edge(
        tx_time=dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
        valid_time=dt.datetime(2024, 2, 1, tzinfo=dt.UTC),
    )


_RATE_FROM = dt.datetime(2024, 2, 1, tzinfo=dt.UTC)


def _deposit_rate_page(valid_end: object) -> tuple[Page, Bitemporal]:
    fixture = PageFixture(read_models.RATE_MODEL)
    root = fixture.node(
        "DepositRate",
        {
            "id": 7,
            "amount": Decimal("1.00"),
            "grade": "A",
            "from_z": _RATE_FROM,
            "thru_z": valid_end,
            "in_z": dt.datetime(2024, 1, 1, tzinfo=dt.UTC),
            "out_z": INFINITY,
        },
    )
    model = model_of(read_models.RATE_MODEL)
    shape = temporal_facet_of(model).shape(fixture.layout_for("DepositRate").concrete)
    assert isinstance(shape, Bitemporal)
    return fixture.page(root), shape


@pytest.mark.parametrize(
    "valid_end", [dt.datetime(2024, 6, 1, tzinfo=dt.UTC), INFINITY], ids=["finite", "open"]
)
def test_an_inherited_roots_coverage_reads_its_judged_valid_time_cells(valid_end: object) -> None:
    page, shape = _deposit_rate_page(valid_end)
    rows = page_rows(page)

    coverage = valid_time_coverage(shape, rows, rows.roots[0])

    assert shape.valid_time.end_attribute.entity == EntityIdentity(_NAMESPACE, "Rate")
    assert coverage is not None
    assert coverage.start is _RATE_FROM
    assert coverage.end is valid_end
    assert valid_time_coverage(shape, rows, rows.roots[0]) is not coverage


def test_an_inherited_roots_rejected_valid_time_end_has_no_coverage() -> None:
    page, shape = _deposit_rate_page("not-an-instant")
    rows = page_rows(page)

    with raises_code(
        UsageError, "temporal-read-invalid", match=r"Rate\.validEnd: .*interval endpoint"
    ):
        valid_time_coverage(shape, rows, rows.roots[0])


def test_classification_locates_a_root_without_reading_its_axis_ends(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def refuse(*_arguments: object) -> object:
        raise AssertionError("an edge read an axis end")

    page, _shape = _deposit_rate_page("not-an-instant")
    monkeypatch.setattr(PageRows, "axis_end", refuse)
    model = model_of(read_models.RATE_MODEL)

    (verdict,) = each_root(
        page,
        model,
        lambda root, ordinal: classify_root(
            root, model, concurrency_facet_of(model), ordinal=ordinal
        ),
    )

    assert _classified(verdict).edge == Edge(
        tx_time=dt.datetime(2024, 1, 1, tzinfo=dt.UTC), valid_time=_RATE_FROM
    )


def test_a_loaded_to_one_view_carries_attribution_to_its_parent() -> None:
    # A to-one relationship value is a lone allocation index rather than a tuple, and reaching an
    # invalid node through one invalidates its holder exactly as a to-many does.
    fixture = PageFixture(ENCODED_ORDERS, _ITEM_ORDER, _ITEMS)
    order = fixture.node("EncodedOrder", _ORDER_ROW)
    item = fixture.node("EncodedOrderItem", {**_ITEM_ROW, "code_hex": "not-hex"})
    fixture.attach(item, _ITEM_ORDER, order)
    fixture.attach(order, _ITEMS, (item,))

    published = invalid_record(fixture.materialize(item)[0])
    assert published.data is None
    assert published.object_key == ObjectKey(_ITEM, (("id", 11),))


# --------------------------------------------------------------------------- #
# The layout twin: one logical model, two descriptors, one verdict.            #
# --------------------------------------------------------------------------- #
def _published(
    model: DomainModel, query: object, rows: Sequence[Sequence[MappingRow]]
) -> InvalidData[Any]:
    """One twin member's published record for a scripted two-level read."""
    database = own_root(
        connect(
            ScriptedAdapter(*(Read(rows=result) for result in rows)), model, binding=TEST_BINDING
        )
    ).using_database_login()
    record = database.find(cast("Any", query)).checked().result()
    assert isinstance(record, InvalidData), model
    return cast("InvalidData[Any]", record)


def _twin_records(
    profile: object, child_profile: object
) -> tuple[InvalidData[Any], InvalidData[Any]]:
    """The published record of one logical read, under each layout in turn.

    The two members author the same members, tables, and Entity names, so the
    only thing that differs is where the stored state physically lives: its own
    columns here, one Structured Column there.
    """
    return (
        _published(
            COLUMNS_TWIN,
            ColumnsItem.where(ColumnsItem.id == 1).include(ColumnsItem.children),
            (
                [{"id": 1, "profile": StructuredDocument(cast("Any", profile))}],
                [
                    {
                        "id": 11,
                        "item_id": 1,
                        "profile": StructuredDocument(cast("Any", child_profile)),
                    }
                ],
            ),
        ),
        _published(
            DOCUMENT_TWIN,
            DocumentItem.where(DocumentItem.id == 1).include(DocumentItem.children),
            (
                [{"id": 1, "payload": StructuredDocument({"profile": cast("Any", profile)})}],
                [
                    {
                        "id": 11,
                        "item_id": 1,
                        "payload": StructuredDocument({"profile": cast("Any", child_profile)}),
                    }
                ],
            ),
        ),
    )


def _profile_values(profile: Any) -> tuple[object, ...] | None:
    return None if profile is None else (profile.street, profile.city)


def _hydrated(data: object) -> tuple[object, ...] | None:
    """A hydrated twin root as declared member values and graph shape alone.

    The two members declare distinct classes, so their roots are never equal to
    each other however faithfully both hydrated. This is the projection of a root
    that carries exactly what Storage Layout may not change — every declared
    value, and the children the requested include tree reached.
    """
    if data is None:
        return None
    root = cast("Any", data)
    return (
        root.id,
        _profile_values(root.profile),
        tuple((child.id, child.item_id, _profile_values(child.profile)) for child in root.children),
    )


def _comparable(record: InvalidData[Any]) -> tuple[object, ...]:
    """Everything about a record that Storage Layout may not change."""
    return (
        record.issues,
        _hydrated(record.data),
        record.object_key,
        record.version,
        record.edge,
        record.ordinal,
    )


_TWIN_ITEM = EntityIdentity(_NAMESPACE, "LayoutTwinItem")
_TWIN_CHILD = EntityIdentity(_NAMESPACE, "LayoutTwinChild")
_ROOT_KEY = ObjectKey(_TWIN_ITEM, (("id", 1),))
_CHILD_KEY = ObjectKey(_TWIN_CHILD, (("id", 11),))


@pytest.mark.parametrize(
    ("profile", "child_profile", "expected"),
    [
        (
            {"city": "Berlin"},
            {"street": "1 Main", "city": None},
            StoredDataIssue(
                "stored-data-required-member-absent",
                _TWIN_ITEM,
                ValueObjectAttributeIdentity(
                    ValueObjectIdentity(_TWIN_ITEM, ("profile",)), "street"
                ),
                _ROOT_KEY,
                path=("profile", "street"),
                stored_value=MISSING_STORED_VALUE,
            ),
        ),
        (
            {"street": "1 Main", "city": None},
            {"city": "Berlin"},
            StoredDataIssue(
                "stored-data-required-member-absent",
                _TWIN_CHILD,
                ValueObjectAttributeIdentity(
                    ValueObjectIdentity(_TWIN_CHILD, ("profile",)), "street"
                ),
                _CHILD_KEY,
                path=("profile", "street"),
                stored_value=MISSING_STORED_VALUE,
            ),
        ),
        (
            {"street": "1 Main", "city": 7},
            {"street": "2 Main", "city": None},
            StoredDataIssue(
                "stored-data-leaf-undecodable",
                _TWIN_ITEM,
                ValueObjectAttributeIdentity(ValueObjectIdentity(_TWIN_ITEM, ("profile",)), "city"),
                _ROOT_KEY,
                path=("profile", "city"),
                stored_value=7,
            ),
        ),
        (
            {"street": "1 Main", "city": None},
            {"street": "2 Main", "city": 7},
            StoredDataIssue(
                "stored-data-leaf-undecodable",
                _TWIN_CHILD,
                ValueObjectAttributeIdentity(
                    ValueObjectIdentity(_TWIN_CHILD, ("profile",)), "city"
                ),
                _CHILD_KEY,
                path=("profile", "city"),
                stored_value=7,
            ),
        ),
    ],
    ids=["hydratable-root", "hydratable-child", "non-hydrating-root", "non-hydrating-child"],
)
def test_a_layout_twin_classifies_one_stored_state_identically(
    profile: object, child_profile: object, expected: StoredDataIssue
) -> None:
    # The invariant the twin exists for: the diagnosis, the object it names,
    # whether the root hydrated, and every declared value and child it hydrated
    # are the same whether that state lived in its own column or inside a
    # Structured Column. Only the physical SQL differs.
    hydrates = expected.code != "stored-data-leaf-undecodable"
    columns, document = _twin_records(profile, child_profile)
    assert _comparable(columns) == _comparable(document)
    assert columns.issues == frozenset({expected})
    # The record always locates the RESULT root, while its diagnosis locates the
    # object the violation was found on — the child, where the child carried it.
    assert columns.object_key == _ROOT_KEY
    assert (columns.data is not None) is hydrates


# --------------------------------------------------------------------------- #
# Evidence at the public seam: shared once, compared structurally, never shown. #
# --------------------------------------------------------------------------- #
def _issue(**overrides: Any) -> StoredDataIssue:
    """One diagnosis, spelled the way classification publishes one."""
    fields: dict[str, Any] = {
        "code": "stored-data-many-wrong-kind",
        "entity": EntityIdentity(_NAMESPACE, "Customer"),
        "member": ValueObjectIdentity(EntityIdentity(_NAMESPACE, "Customer"), ("address",)),
        "object_key": ObjectKey(EntityIdentity(_NAMESPACE, "Customer"), (("id", 1),)),
        "path": ("address", "phones"),
        "stored_value": MappingProxyType({"type": "home", "number": "555"}),
    }
    return StoredDataIssue(**(fields | overrides))


def test_classification_shares_the_one_frozen_evidence_rather_than_copying_it() -> None:
    # Conversion freezes a judged value where it judges it, and every seam above
    # carries that same object: attribution adds the root's Object Key and
    # nothing else. A further copy surviving anywhere along that chain would
    # double what a large rejected document costs and give two structurally
    # equal values no `is` can tell apart.
    fixture = PageFixture(vo.CUSTOMER_MODEL)
    node = fixture.node("Customer", {"id": 1, "name": "Ada", "address": {"city": "Berlin"}})
    (root,) = fixture.observed_roots(node)
    (converted,) = root.issues[0]
    record = invalid_record(fixture.materialize(node)[0])
    (published,) = record.issues
    assert published.stored_value is converted.stored_value
    refusal = invalid_result_refusal((record,), edition="edition")
    (reported,) = next(iter(refusal.invalid_data)).issues
    assert reported.stored_value is converted.stored_value


def test_one_occurrence_reached_twice_collapses_while_a_second_place_does_not() -> None:
    # What the frozenset is for, now that two more fields decide membership.
    # Reaching one occurrence again is the same diagnosis and collapses; the same
    # defect at another path, or a different value at this one, is a second fact
    # about the stored document and stays one.
    assert len({_issue(), _issue()}) == 1
    assert len({_issue(), _issue(path=("address", "geo"))}) == 2
    assert len({_issue(), _issue(stored_value=MappingProxyType({"type": "work"}))}) == 2


def test_structured_evidence_hashes_the_way_it_compares() -> None:
    # A read-only mapping compares by member rather than by member order and is
    # itself unhashable, so a hash inherited from the field tuple would either
    # refuse the issue outright or disagree with equality — and an issue whose
    # hash disagrees with its equality silently fails to collapse in a frozenset.
    reordered = _issue(stored_value=MappingProxyType({"number": "555", "type": "home"}))
    assert reordered == _issue()
    assert hash(reordered) == hash(_issue())
    assert len({_issue(), reordered}) == 1

    # An array of objects carries the same requirement one level down: the
    # sequence's own order is part of the value while each element's member
    # order is not, so the hash has to descend rather than stop at the array.
    listed = _issue(stored_value=(MappingProxyType({"type": "home", "number": "555"}),))
    listed_reordered = _issue(stored_value=(MappingProxyType({"number": "555", "type": "home"}),))
    assert listed == listed_reordered
    assert hash(listed) == hash(listed_reordered)
    assert len({listed, listed_reordered, _issue()}) == 2


def test_a_hashed_issue_pickles_the_way_an_unhashed_equal_one_does() -> None:
    # The cache behind that hash is process-local: text hashing is seeded per
    # interpreter, so what one process cached is not what an equal issue
    # computes in another. Publication hashes every issue into a frozenset, so
    # a cache that travelled would always travel — and would arrive
    # contradicting the equality it exists to agree with, leaving a restored
    # issue missing from a set built where it was read. Structured evidence is
    # a read-only mapping and pickles nowhere, so the shapes that cross this
    # boundary are the scalar, array, and marker ones.
    hashed = _issue(stored_value=("555", MISSING_STORED_VALUE))
    hash(hashed)
    assert pickle.dumps(hashed) == pickle.dumps(_issue(stored_value=("555", MISSING_STORED_VALUE)))

    restored = cast("StoredDataIssue", pickle.loads(pickle.dumps(hashed)))
    assert restored == hashed
    assert len({restored, hashed}) == 1


def test_evidence_is_reachable_only_by_asking_for_it() -> None:
    # A diagnostic value with no authority is also a value nothing prints: it
    # must not reach a log line, an exception message, or a debugger's rendering
    # of the record that carries it merely because something formatted the
    # diagnosis around it.
    record = _customer({"id": 1, "name": "Ada", "address": {"city": "Berlin"}})
    (issue,) = record.issues
    assert issue.stored_value is MISSING_STORED_VALUE
    assert "MISSING_STORED_VALUE" not in repr(issue)
    assert "stored_value" not in repr(issue)
    assert "MISSING_STORED_VALUE" not in repr(record)
    assert "MISSING_STORED_VALUE" not in str(invalid_result_refusal((record,), edition="edition"))
