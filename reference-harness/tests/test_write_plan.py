"""The write-grading module's own interface.

The lanes that grade a write end to end — write sequence, conflict, bitemporal,
pk generation, Unit Work Scenario — cover the operations through their own
cases. What this file covers is what only the interface can state: the column
lists an operation reads a rendered statement down to, the object an existing-row
statement addresses, and the pin that the scanner underneath all of them stays
invisible.
"""

from __future__ import annotations

import ast
from pathlib import Path

import pytest

from reference_harness import write_plan
from reference_harness.case import Case, discover_cases, load_model
from reference_harness.case_assertions import CaseFailure
from reference_harness.database_binding import PhysicalTable
from reference_harness.write_plan import (
    OrderFacts,
    SettledObject,
    flush_coverage_reads,
    insert_value_rows,
    order_facts,
    parse_insert_columns,
    parse_set_columns,
    settled_object,
    statement_object,
    uncovered_parts,
    unit_resolving_reads,
    window_instant,
)

_REPO_ROOT = Path(__file__).resolve().parents[2]
COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"

_DIALECTS = ("postgres", "mariadb")


def _a_case() -> Case:
    """Any real case, for the operations that name one in their refusal."""
    return next(
        c
        for c in discover_cases(COMPATIBILITY_ROOT)
        if c.path.stem.startswith("m-storage-layout-022")
    )


# --- the interface itself ----------------------------------------------------


def _module_level_names(path: Path) -> set[str]:
    """Every name a module DECLARES at the top level, imports excluded.

    Read off the source rather than off ``dir()`` so a name the module merely
    imported to implement itself is not counted as something it offers.
    """
    names: set[str] = set()
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            names.add(node.name)
        elif isinstance(node, ast.Assign):
            names.update(t.id for t in node.targets if isinstance(t, ast.Name))
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            names.add(node.target.id)
    return names


def test_write_grading_offers_operations_and_no_lexical_primitive() -> None:
    # Every offered name answers a question a caller of write grading has. The
    # character scanner beneath the statement readers, the write-derivation types,
    # and the sqlglot grammar are how those questions are answered, so a caller
    # that learned them would be learning the implementation instead of the
    # interface — which is what makes them refactorable.
    offered = {
        name for name in _module_level_names(Path(write_plan.__file__)) if not name.startswith("_")
    }
    assert offered == {
        "OPENING_MUTATIONS",
        "ObjectAddress",
        "assert_inheritance_write_routing",
        "assert_keyed_effect",
        "assigns_nothing",
        "assert_write_values",
        "binds_from_stated_start",
        "address_valid_end",
        "classify_write_row",
        "close_address_binds",
        "golden_set_columns",
        "has_temporal_gate",
        "has_version_gate",
        "insert_value_rows",
        "is_existing_row_statement",
        "is_milestone_guard_statement",
        "parse_insert_columns",
        "parse_set_columns",
        "OrderFacts",
        "SettledObject",
        "order_facts",
        "settled_object",
        "flush_coverage_reads",
        "statement_object",
        "tag",
        "uncovered_parts",
        "unit_resolving_reads",
        "version_column",
        "window_instant",
        "write_column_order",
    }


# --- the columns an update assigns -------------------------------------------


def test_the_assigned_columns_are_the_set_clause_in_rendered_order() -> None:
    # Assignment order IS bind order, so the sequence is the answer rather than a
    # set: a caller reading the value bound to one column finds it at that
    # column's own position.
    assert parse_set_columns("update t set a = ?, b = ? where id = ?") == ["a", "b"]


def test_a_statement_assigning_nothing_answers_nothing() -> None:
    # A DELETE and an INSERT assign no columns, and neither is a defect on its own
    # — a settled versioned write reaches a golden DELETE whenever a destructive
    # intent superseded the assignments buffered before it. The absence is
    # therefore the operation's own answer, so no caller needs a second name for
    # "does this statement have a `set` clause at all".
    assert parse_set_columns("delete from t where id = ?") is None
    assert parse_set_columns("insert into t(id, note) values (?, ?)") is None


def test_a_set_clause_splits_on_the_commas_that_separate_its_assignments() -> None:
    # A document mutation expression may take commas of its own — one N-pair
    # `json_set` on MariaDB — so only a comma at bracket depth zero ends an
    # assignment. Splitting naively would read the expression's own arguments as
    # further SET columns.
    merged = "update t set payload = payload || cast(? as jsonb), version = ? where id = ?"
    assert parse_set_columns(merged) == ["payload", "version"]
    pairs = "update t set payload = json_set(payload, ?, json_extract(?, '$')) where id = ?"
    assert parse_set_columns(pairs) == ["payload"]
    plain = "update t set a = ?, b = ? where id = ?"
    assert parse_set_columns(plain) == ["a", "b"]


def test_a_set_clause_reads_no_syntax_inside_a_quoted_identifier() -> None:
    # A column name is any nonempty string and a dialect quotes one that is reserved
    # or otherwise non-simple, so a comma, a bracket, an `=`, and the word `where`
    # can each sit INSIDE an identifier. A parse that read one as syntax would split
    # a legal one-assignment clause into two, or end the clause early.
    assert parse_set_columns('update t set "payload,archive" = ? where id = ?') == [
        '"payload,archive"'
    ]
    assert parse_set_columns("update t set `a(b` = ?, `c=d` = ? where id = ?") == [
        "`a(b`",
        "`c=d`",
    ]
    assert parse_set_columns('update t set "where" = ?, note = ? where id = ?') == [
        '"where"',
        "note",
    ]
    assert parse_set_columns("update t set note = 'a, b' where id = ?") == ["note"]


def test_an_insert_column_list_reads_no_syntax_inside_a_quoted_identifier() -> None:
    # The same rule one clause family over: a quoted identifier may carry a comma or
    # a bracket, so a raw split would report a one-column INSERT as two columns and a
    # quoted `)` would end the list early.
    case = _a_case()
    assert parse_insert_columns(case, 'insert into t(id, "payload,archive") values (?, ?)') == [
        "id",
        '"payload,archive"',
    ]
    assert parse_insert_columns(case, "insert into t(`a)b`, c) values (?, ?)") == ["`a)b`", "c"]
    # The pk-gen `max` form folds a call into its value list; the column list is
    # still the one that follows the table.
    max_form = 'insert into t(id, note) select coalesce(max(t0."id"), ?) + ?, ? from t t0'
    assert parse_insert_columns(case, max_form) == ["id", "note"]


# --- the rows an insert binds -------------------------------------------------


def test_each_value_tuple_of_an_insert_binds_its_own_row() -> None:
    # Openings sharing one statement bind one tuple each, in order; a call inside a
    # tuple is part of that tuple, and neither a quoted bracket nor a quoted `?` is
    # syntax.
    case = _a_case()
    statement = (
        'insert into t(id, "a)?", doc) values (?, ?, cast(? as jsonb)), (?, ?, cast(? as jsonb))'
    )
    assert insert_value_rows(case, statement, [1, "x", "{}", 2, "y", "[]"]) == [
        [1, "x", "{}"],
        [2, "y", "[]"],
    ]
    assert insert_value_rows(case, "insert into t(id) values (?)", [7]) == [[7]]


def test_an_insert_binding_other_than_its_placeholders_is_refused() -> None:
    case = _a_case()
    with pytest.raises(CaseFailure, match="renders 4 placeholder"):
        insert_value_rows(case, "insert into t(a, b) values (?, ?), (?, ?)", [1, 2, 3])
    with pytest.raises(CaseFailure, match="VALUES tuples"):
        insert_value_rows(case, "update t set a = ?", [1])


_COLUMN_ARRAYS = (
    "insert into t(id, note, doc) select * from "
    "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as jsonb[]))"
)


def test_row_i_of_a_column_array_insert_is_element_i_of_every_array() -> None:
    # Each array is one column, in column-list order, so a row is read across the
    # arrays at one position; a document element is one row's cell whatever its
    # own JSON shape, including a nested array or a JSON null inside it.
    case = _a_case()
    binds = [[1, 2, 3], ["x", None, "z"], [{"a": None}, ["nested", None], None]]
    assert insert_value_rows(case, _COLUMN_ARRAYS, binds) == [
        [1, "x", {"a": None}],
        [2, None, ["nested", None]],
        [3, "z", None],
    ]
    assert insert_value_rows(case, _COLUMN_ARRAYS, [[], [], []]) == []


@pytest.mark.parametrize(
    ("statement", "binds", "refusal"),
    [
        pytest.param(
            _COLUMN_ARRAYS, [[1, 2], ["x"], [{}, {}]], "unequal lengths", id="unequal-lengths"
        ),
        pytest.param(_COLUMN_ARRAYS, [[1], "x", [{}]], "not an array", id="scalar-bind"),
        pytest.param(_COLUMN_ARRAYS, [[1], ["x"]], "carries 2 bind", id="missing-array"),
        pytest.param(_COLUMN_ARRAYS, [[1], ["x"], [{}], [2]], "carries 4 bind", id="surplus-bind"),
        pytest.param(
            "insert into t(id, note) select * from unnest(cast(? as bigint[]))",
            [[1]],
            "1 column array",
            id="fewer-arrays-than-columns",
        ),
        pytest.param(
            "insert into t(id) select * from unnest(cast(? + ? as bigint[]))",
            [[1], [2]],
            "carries 2 bind",
            id="array-expression",
        ),
        pytest.param(
            f"{_COLUMN_ARRAYS} u", [[1], ["x"], [{}]], "outside the column-array form", id="aliased"
        ),
    ],
)
def test_a_column_array_insert_not_binding_one_equal_length_array_per_column_is_refused(
    statement: str, binds: list[object], refusal: str
) -> None:
    # PostgreSQL pads a shorter `unnest` argument with NULL, which no emitted
    # insert intends, so grading refuses the shape rather than reading the rows
    # the database would happen to store.
    with pytest.raises(CaseFailure, match=refusal):
        insert_value_rows(_a_case(), statement, binds)


# --- which object an existing-row statement addresses ------------------------


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_an_address_is_the_table_the_key_column_and_the_bound_key(dialect: str) -> None:
    address = statement_object(
        "update px.account set balance = ? where id = ? and version = ?", [50, 7, 3], dialect
    )
    assert address is not None
    assert address.names_table(PhysicalTable(("px",), "account"))
    assert address.names_key_column("id")
    # The key's bind is the predicate's FIRST placeholder: every placeholder before
    # it belongs to the `set` clause, and the tag guard, the temporal bounds, and
    # the optimistic gate all follow it.
    assert address.key == 7


@pytest.mark.parametrize(
    ("dialect", "statement"),
    [
        ("postgres", 'update "order" set note = ? where "select" = ? and version = ?'),
        ("mariadb", "update `order` set note = ? where `select` = ? and version = ?"),
    ],
)
def test_an_address_is_read_under_each_dialects_own_quoting(dialect: str, statement: str) -> None:
    # A reserved physical table or column is rendered QUOTED, in the executing
    # dialect's own quote character, so an address matched by text would miss the
    # statement that names exactly the model's own table.
    address = statement_object(statement, ["hi", 4, 1], dialect)
    assert address is not None
    assert address.names_table(PhysicalTable((), "order"))
    assert address.names_key_column("select")
    assert address.key == 4


def test_a_quoted_identifier_names_only_what_it_spells() -> None:
    quoted = statement_object('delete from "Px"."Order" where "ID" = ?', [4], "postgres")
    assert quoted is not None
    assert quoted.names_table(PhysicalTable(("Px",), "Order"))
    assert not quoted.names_table(PhysicalTable(("Px",), "order"))
    assert quoted.names_key_column("ID")
    assert not quoted.names_key_column("id")

    bare = statement_object("delete from PX.Account where ID = ?", [4], "postgres")
    assert bare is not None
    assert bare.names_table(PhysicalTable(("px",), "account"))
    assert not bare.names_table(PhysicalTable(("PX",), "account"))
    assert not bare.names_table(PhysicalTable(("px",), "Account"))
    assert bare.names_key_column("id")
    assert not bare.names_key_column("ID")


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_a_delete_addresses_the_key_that_opens_its_predicate(dialect: str) -> None:
    # A DELETE assigns nothing, so no placeholder precedes its predicate and the key
    # is the statement's first bind rather than one counted in from the `set` clause.
    address = statement_object("delete from px.account where id = ?", [7], dialect)
    assert address is not None
    assert address.names_table(PhysicalTable(("px",), "account"))
    assert address.names_key_column("id")
    assert address.key == 7


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_a_placeholder_a_string_literal_spells_binds_no_value(dialect: str) -> None:
    # A `?` inside a string literal binds nothing, so counting the text's question
    # marks would read the key one position past the bind that actually carries it
    # and the statement would address the wrong object.
    address = statement_object("update t set note = 'a ? b', x = ? where id = ?", [4, 7], dialect)
    assert address is not None
    assert address.key == 7


def test_a_where_a_quoted_identifier_spells_opens_no_predicate() -> None:
    # `where` is a legal column name, quoted because it is reserved, so a statement
    # read as text would open the predicate inside the `set` clause and take an
    # assigned value for the key.
    address = statement_object('update t set "where" = ? where id = ?', [4, 7], "postgres")
    assert address is not None
    assert address.key == 7


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_a_statement_that_addresses_no_object_answers_nothing(dialect: str) -> None:
    # An INSERT addresses no existing object, a predicate-less write addresses
    # every row rather than one, and a leading non-equality does not name a key —
    # each is "no address" rather than a refusal, because whether reaching one is a
    # defect belongs to the lane that knows what it expected.
    assert statement_object("insert into t(id) values (?)", [1], dialect) is None
    assert statement_object("delete from t", [], dialect) is None
    assert statement_object("delete from t where id > ?", [1], dialect) is None


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_an_address_needs_a_bind_at_the_position_it_reads(dialect: str) -> None:
    # The golden's binds and its placeholders are authored separately, so a key
    # position past the end of the bind row names no value at all.
    assert statement_object("update t set a = ? where id = ?", [1], dialect) is None


@pytest.mark.parametrize("dialect", _DIALECTS)
def test_a_subquerys_own_predicate_is_not_this_statements_address(dialect: str) -> None:
    # A nested SELECT's `where` is a conjunct of the inner query; reading it as the
    # outer address would report a statement gating on nothing as keyed.
    assert (
        statement_object(
            "update t set a = ? where id in (select id from u where flag = ?)", [1, 2], dialect
        )
        is None
    )


# --- the coverage reads one flush makes --------------------------------------
#
# Counted from the spans `m-unit-work` *Shared coverage acquisition* defines, under
# the corpus ceilings on a span's writes and a statement's parts, never from a
# runtime's planner: consecutive deferred objects of one Write Batch share reads
# in runs of at most 32, whatever their temporal shape.


_NO_ORDER_FACTS = OrderFacts()


def _object(
    key: int,
    entity: str = "Span",
    phase: str = "update",
    region: tuple = (None, None),
    facts: OrderFacts = _NO_ORDER_FACTS,
) -> SettledObject:
    return SettledObject((entity, (repr(key),)), entity, phase, region, facts)


def _deferred(objects: list[SettledObject], parts: dict[int, int]) -> dict:
    """Each of ``objects`` whose key ``parts`` names, mapped to its parts."""
    return {item.key: parts[key] for item in objects if (key := int(item.key[1][0])) in parts}


def _reads(objects: list[SettledObject], parts: dict[int, int]) -> int:
    return flush_coverage_reads(_a_case(), objects, _deferred(objects, parts))


@pytest.mark.parametrize(
    ("parts", "reads"),
    [
        ([1, 1], 1),
        ([1] * 32, 1),
        ([1] * 33, 2),
        ([2] * 32, 1),
        ([33, 33, 1], 2),
        ([0, 65, 0, 1], 2),
        ([64], 1),
        ([65], 2),
        ([0, 0], 0),
    ],
    ids=[
        "two-one-part-share-one",
        "thirty-two-fill-one-span",
        "the-thirty-third-starts-another",
        "sixty-four-parts-fit-one-read",
        "a-split-member-spans-two-reads",
        "covered-members-add-no-read",
        "sixty-four-parts-alone",
        "sixty-five-parts-alone",
        "all-covered",
    ],
)
def test_a_span_owes_one_read_per_sixty_four_parts_it_holds(parts: list[int], reads: int) -> None:
    objects = [_object(key) for key in range(len(parts))]
    assert _reads(objects, dict(enumerate(parts))) == reads


@pytest.mark.parametrize(
    ("objects", "reads"),
    [
        ([_object(1), _object(2, entity="Other"), _object(3)], 2),
        ([_object(1), _object(3), _object(2, entity="Other")], 2),
        ([_object(1), _object(9), _object(3)], 2),
        ([_object(1), _object(3, phase="delete"), _object(2, phase="delete")], 2),
        ([_object(1), _object(9, phase="delete"), _object(3)], 1),
        ([_object(1), _object(0, entity=""), _object(3)], 2),
    ],
    ids=[
        "another-entity-between-leaves-the-run-whole",
        "another-entity-after-the-run",
        "a-planned-write-between-ends-the-run",
        "another-kind-starts-another-batch",
        "another-kind-between-leaves-the-run-whole",
        "a-predicate-write-between-ends-the-run",
    ],
)
def test_a_run_holds_the_deferred_writes_of_one_batch(
    objects: list[SettledObject], reads: int
) -> None:
    assert _reads(objects, {1: 1, 2: 1, 3: 1}) == reads


_NON_TEMPORAL_HOLDER = OrderFacts(non_temporal=True, holds_references=True)
_REFERENCING = OrderFacts(holds_references=True)
_UNIQUE = OrderFacts(unique_keys=frozenset({"span_code"}))


@pytest.mark.parametrize(
    "objects",
    [
        [
            _object(1, facts=_REFERENCING),
            _object(2, "Parent", "insert", facts=_NON_TEMPORAL_HOLDER),
            _object(3, facts=_REFERENCING),
        ],
        [
            _object(1, phase="delete", facts=_UNIQUE),
            _object(2, phase="delete", facts=_UNIQUE),
            _object(9, facts=_UNIQUE),
            _object(3, phase="delete", facts=_UNIQUE),
        ],
    ],
    ids=["after-a-non-temporal-insertion", "after-a-unique-key-release"],
)
def test_a_count_an_unmodelled_reason_could_change_is_refused(
    objects: list[SettledObject],
) -> None:
    with pytest.raises(CaseFailure, match="does not decide their batches"):
        _reads(objects, {1: 1, 2: 1, 3: 1})


def test_a_reason_that_cannot_split_a_run_leaves_the_count_decided() -> None:
    # Object 3 may follow object 2's insertion, which comes after object 1's
    # batch, but object 3 shares no reads with anything after it.
    objects = [
        _object(1, facts=_REFERENCING),
        _object(4, facts=_REFERENCING),
        _object(2, "Parent", "insert", facts=_NON_TEMPORAL_HOLDER),
        _object(3, "Other", facts=_REFERENCING),
    ]
    assert _reads(objects, {1: 1, 4: 1, 3: 1}) == 2


def test_the_facts_an_order_reads_come_from_the_model() -> None:
    model = load_model(COMPATIBILITY_ROOT, "models/write-order.yaml")
    assert order_facts(model.entity("parallax.compatibility.Product")) == OrderFacts(
        non_temporal=True, holds_references=False, unique_keys=frozenset({"product_sku"})
    )
    assert order_facts(model.entity("parallax.compatibility.Cart")) == OrderFacts(
        non_temporal=False, holds_references=True, unique_keys=frozenset()
    )


def test_an_object_composed_after_another_beside_a_possible_span_is_refused() -> None:
    objects = [_object(1), _object(2), _object(1)]
    with pytest.raises(CaseFailure, match="written again after another object"):
        _reads(objects, {1: 1, 2: 1})


def test_a_destruction_superseding_its_objects_assignment_settles_as_a_removal() -> None:
    # An amendment then a termination of one region is one termination, so the
    # object leaves the update batch and the next object's run.
    march = ("2024-03-01T00:00:00.000000Z", "2024-09-01T00:00:00.000000Z")
    objects = [
        _object(1, region=march),
        _object(1, phase="delete", region=march),
        _object(2, region=march),
    ]
    assert _reads(objects, {1: 1, 2: 1}) == 2


def test_one_region_spelled_two_ways_is_one_region() -> None:
    def written(key: int, mutation: str, region: tuple) -> SettledObject:
        return settled_object(("Span", (repr(key),)), mutation, region)

    objects = [
        written(1, "amendUntil", ("2024-03-01T00:00:00Z", "2024-09-01T00:00:00Z")),
        written(1, "terminateUntil", ("2024-03-01T00:00:00.000Z", "2024-09-01T00:00:00.000000Z")),
        written(2, "amendUntil", ("2024-03-01T00:00:00Z", "2024-09-01T00:00:00Z")),
    ]
    assert _reads(objects, {1: 1, 2: 1}) == 2


def test_an_object_assigned_and_destroyed_over_other_regions_beside_a_span_is_refused() -> None:
    objects = [
        _object(1, region=("2024-03-01T00:00:00.000000Z", "2024-05-01T00:00:00.000000Z")),
        _object(1, phase="delete", region=("2024-07-01T00:00:00.000000Z", None)),
        _object(2),
    ]
    with pytest.raises(CaseFailure, match="assigned and destroyed over different regions"):
        _reads(objects, {1: 1, 2: 1})


def test_uncovered_parts_are_the_requested_union_less_what_is_held() -> None:
    jan, mar, may, jul, sep = (
        window_instant(f"2024-{month:02d}-01T00:00:00+00:00") for month in (1, 3, 5, 7, 9)
    )
    open_end = window_instant(None)
    assert uncovered_parts([(jan, open_end)], [(jan, mar)]) == 1
    assert uncovered_parts([(jan, open_end)], [(mar, may)]) == 2
    assert uncovered_parts([(jan, sep)], [(mar, may), (jul, sep)]) == 2
    assert uncovered_parts([(jan, mar), (may, jul)], []) == 2
    assert uncovered_parts([(jan, may), (mar, jul)], [(jan, jul)]) == 0


# --- what a unit's target writes owe -----------------------------------------


def _target_unit(model: str, concurrency: str) -> Case:
    return Case(
        path=Path("synthetic.yaml"),
        raw={"when": {"uow": {"concurrency": concurrency}}},
        model=load_model(COMPATIBILITY_ROOT, model),
    )


def _targets(entity: str, keys: range, **window: str) -> list[dict]:
    return [
        {
            "mutation": "amendUntil",
            "target": True,
            "entity": entity,
            "rows": [{"id": key, "value": "1.00"}],
            "ifTxStart": "2024-01-01T00:00:00.000000Z",
            **window,
        }
        for key in keys
    ]


@pytest.mark.parametrize(("objects", "reads"), [(1, 1), (2, 1), (32, 1), (33, 2)])
def test_a_units_bitemporal_target_writes_share_their_coverage_reads(
    objects: int, reads: int
) -> None:
    case = _target_unit("models/position.yaml", "optimistic")
    entries = _targets(
        "parallax.compatibility.Position",
        range(1, objects + 1),
        validFrom="2024-03-01T00:00:00.000000Z",
        until="2024-09-01T00:00:00.000000Z",
    )
    assert unit_resolving_reads(case, entries) == reads


@pytest.mark.parametrize("concurrency", ["optimistic", "locking"])
def test_a_units_target_amendment_assigning_nothing_owes_no_reads_and_ends_no_run(
    concurrency: str,
) -> None:
    # Of 33 target writes, the one assigning nothing is dropped before it
    # acquires or settles anything, so the other 32 fill one span.
    case = _target_unit("models/position.yaml", concurrency)
    entries = _targets(
        "parallax.compatibility.Position",
        range(1, 34),
        validFrom="2024-03-01T00:00:00.000000Z",
        until="2024-09-01T00:00:00.000000Z",
    )
    entries[1]["rows"] = [{"id": 2}]
    acquisitions = 32 if concurrency == "locking" else 0
    assert unit_resolving_reads(case, entries, acquired_start=lambda entry: None) == (
        acquisitions + 1
    )


@pytest.mark.parametrize(
    ("concurrency", "objects", "reads"),
    [("optimistic", 2, 1), ("optimistic", 33, 2), ("locking", 2, 2)],
    ids=["two-share-one-read", "the-thirty-third-starts-another", "locking-reads-at-the-call"],
)
def test_a_units_transaction_time_only_target_writes_share_their_current_row_reads(
    concurrency: str, objects: int, reads: int
) -> None:
    # Each object's one part is its current row; under Locking each call
    # acquires that row, so the flush reads nothing more.
    case = _target_unit("models/balance.yaml", concurrency)
    entries = _targets("parallax.compatibility.Balance", range(1, objects + 1))
    for entry in entries:
        entry["mutation"] = "amend"
    assert unit_resolving_reads(case, entries) == reads


@pytest.mark.parametrize(
    ("concurrency", "mutations", "reads"),
    [
        ("optimistic", ["terminate", "terminate"], 0),
        ("optimistic", ["amend", "terminate"], 1),
        ("locking", ["terminate", "terminate"], 2),
    ],
    ids=["unread-terminations", "an-amendment-reads-its-row", "locking-reads-at-the-call"],
)
def test_a_units_transaction_time_only_terminations_need_no_row_under_optimistic(
    concurrency: str, mutations: list[str], reads: int
) -> None:
    # A termination needs nothing of its current row but the key and start its
    # caller states; an object only amended still reads it.
    case = _target_unit("models/balance.yaml", concurrency)
    entries = _targets("parallax.compatibility.Balance", range(1, 3))
    for entry, mutation in zip(entries, mutations, strict=True):
        entry["mutation"] = mutation
        if mutation == "terminate":
            entry["rows"] = [{"id": entry["rows"][0]["id"]}]
    assert unit_resolving_reads(case, entries) == reads


def test_a_termination_superseding_an_amendment_of_its_object_reads_nothing() -> None:
    case = _target_unit("models/balance.yaml", "optimistic")
    (amendment,) = _targets("parallax.compatibility.Balance", range(1, 2))
    amendment["mutation"] = "amend"
    termination = {**amendment, "mutation": "terminate", "rows": [{"id": 1}]}
    assert unit_resolving_reads(case, [amendment, termination]) == 0


def test_a_units_bitemporal_terminations_still_read_their_window() -> None:
    case = _target_unit("models/position.yaml", "optimistic")
    entries = _targets(
        "parallax.compatibility.Position",
        range(1, 3),
        validFrom="2024-03-01T00:00:00.000000Z",
    )
    for entry in entries:
        entry["mutation"] = "terminate"
        entry["rows"] = [{"id": entry["rows"][0]["id"]}]
    assert unit_resolving_reads(case, entries) == 1


def test_held_target_windows_join_the_span_and_read_nothing() -> None:
    case = _target_unit("models/position.yaml", "locking")
    entries = _targets(
        "parallax.compatibility.Position",
        range(1, 4),
        validFrom="2024-03-01T00:00:00.000000Z",
        until="2024-09-01T00:00:00.000000Z",
    )
    held = {
        1: ("2024-01-01T00:00:00.000000Z", "infinity"),
        2: ("2024-01-01T00:00:00.000000Z", "2024-06-01T00:00:00.000000Z"),
        3: ("2024-01-01T00:00:00.000000Z", "infinity"),
    }

    def acquired(entry: dict) -> tuple[str, str]:
        return held[entry["rows"][0]["id"]]

    # Three acquisitions, and one shared read for the one object they leave
    # uncovered.
    assert unit_resolving_reads(case, entries, acquired_start=acquired) == 3 + 1
