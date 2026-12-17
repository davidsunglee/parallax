"""Docker-free dialect contract suite (m-dialect).

Table-driven over the concrete dialects (one row today: postgres), covering the
`m-dialect` decision catalog: identifier quoting, NULL ordering per direction,
row-limit rendering, optimizer fencing, shared-read-lock application, neutral-scalar column-type
mapping (parametric decimals, bounded strings), the bytes projection shape and
its projection-introduced bind, the structured-document extraction / typed-cast
forms, the infinity sentinel, the
native error-code classification predicates, and the DDL primitives a schema
generator composes statements out of. Pure strategy, no driver I/O.

Dual-marked ``unit`` so the pure strategy is covered by the branch-coverage gate
and runs in the ``dbfree`` class.
"""

from __future__ import annotations

import json
from dataclasses import replace
from importlib.resources import files
from typing import cast

import pytest

from parallax.core.internal.base import (
    BOOLEAN,
    BYTES,
    DATE,
    FLOAT32,
    FLOAT64,
    INT32,
    INT64,
    JSON,
    STRING,
    TIME,
    TIMESTAMP,
    UUID,
    FrozenMap,
    NeutralType,
    Numeric,
    StructuredDocument,
)
from parallax.core.internal.database_binding import PhysicalTable
from parallax.core.internal.dialect import (
    POSTGRES,
    ArrayBind,
    ColumnDdl,
    Dialect,
    DocumentRootCheckDdl,
    ExclusionDdl,
    IndexColumnDdl,
    IntervalCheckDdl,
    PhysicalIndexName,
    RenderedScalarCell,
    ScalarResult,
    SequenceDdl,
    Unsupported,
    decode_bytes_cell,
    scalar_result,
)
from tests._support.repo import REPO_ROOT

DIALECTS: list[Dialect] = [POSTGRES]
IDS = [d.name for d in DIALECTS]


def test_packaged_reserved_words_match_normative_source() -> None:
    source = (REPO_ROOT / "core/schemas/dialect-reserved-words.json").read_bytes()
    packaged = (
        files("parallax.core.internal.dialect").joinpath("dialect-reserved-words.json").read_bytes()
    )
    assert packaged == source, "Run: uv run python tools/sync_reserved_words.py"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_reserved_words_match_normative_source(dialect: Dialect) -> None:
    source = json.loads((REPO_ROOT / "core/schemas/dialect-reserved-words.json").read_bytes())
    assert dialect.reserved == frozenset(source[dialect.name])


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_identifier_quoting(dialect: Dialect) -> None:
    assert dialect.quote("owner") == "owner"  # simple lowercase: unquoted
    assert dialect.quote("order") == '"order"'  # reserved: quoted
    assert dialect.quote("MixedCase") == '"MixedCase"'  # non-simple: quoted
    assert dialect.quote("constraint") == '"constraint"'
    assert dialect.quote("position") == "position"
    assert dialect.qualified("t0", "constraint") == 't0."constraint"'
    assert dialect.qualified("t0", "id") == "t0.id"
    assert dialect.qualified("t0", "order") == 't0."order"'


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_quoting_doubles_an_embedded_quote_character(dialect: Dialect) -> None:
    assert dialect.quote('say "hi"') == '"say ""hi"""'
    assert dialect.quote('"') == '""""'


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_a_table_renders_each_component_quoted_alone(dialect: Dialect) -> None:
    assert dialect.render_table(PhysicalTable(("px",), "account")) == "px.account"
    assert dialect.render_table(PhysicalTable(("legacy.crm",), "Customer")) == (
        '"legacy.crm"."Customer"'
    )
    assert dialect.render_table(PhysicalTable(("px",), "order")) == 'px."order"'
    assert dialect.render_table(PhysicalTable(("px",), 'a"b')) == 'px."a""b"'


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_an_identifier_is_refused_only_when_the_database_cannot_hold_it(dialect: Dialect) -> None:
    limit = dialect.max_identifier_bytes
    assert dialect.identifier_issue("account") is None
    assert dialect.identifier_issue("a" * limit) is None
    assert dialect.identifier_issue("é" * (limit // 2)) is None
    assert dialect.identifier_issue("") is not None
    assert dialect.identifier_issue("a\x00b") is not None
    assert dialect.identifier_issue("a" * (limit + 1)) is not None
    assert dialect.identifier_issue("é" * (limit // 2 + 1)) is not None


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_index_names_are_unique_per_schema(dialect: Dialect) -> None:
    assert dialect.index_name_scope == "qualifier"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_null_ordering_per_direction_and_placement(dialect: Dialect) -> None:
    assert dialect.null_order("t0.c", "asc", "last") == "t0.c asc"
    assert dialect.null_order("t0.c", "desc", "last") == "t0.c desc nulls last"
    assert dialect.null_order("t0.c", "asc", "first") == "t0.c asc nulls first"
    assert dialect.null_order("t0.c", "desc", "first") == "t0.c desc"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_row_limit_and_shared_lock(dialect: Dialect) -> None:
    assert dialect.limit_clause() == "limit ?"
    assert dialect.offset_clause() == "offset ?"
    assert dialect.optimizer_fence() == ("offset 0", [])
    assert dialect.shared_lock_suffix("t0") == "for share of t0"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_column_type_mapping(dialect: Dialect) -> None:
    assert dialect.column_type(INT64, None) == "bigint"
    assert dialect.column_type(INT32, None) == "integer"
    assert dialect.column_type(BOOLEAN, None) == "boolean"
    assert dialect.column_type(TIMESTAMP, None) == "timestamptz"
    assert dialect.column_type(JSON, None) == "jsonb"
    assert dialect.column_type(UUID, None) == "uuid"
    assert dialect.column_type(BYTES, None) == "bytea"
    assert dialect.column_type(FLOAT32, None) == "real"
    assert dialect.column_type(FLOAT64, None) == "double precision"
    assert dialect.column_type(DATE, None) == "date"
    assert dialect.column_type(TIME, None) == "time"
    assert dialect.column_type(STRING, 64) == "varchar(64)"
    assert dialect.column_type(STRING, None) == "text"
    assert dialect.column_type(Numeric(18, 2), None) == "numeric(18, 2)"


@pytest.mark.parametrize(
    ("neutral_type", "max_length", "spelling"),
    [
        (BOOLEAN, None, "boolean"),
        (INT32, None, "int"),
        (INT64, None, "bigint"),
        (FLOAT32, None, "real"),
        (FLOAT64, None, "double precision"),
        (Numeric(18, 2), None, "decimal(18, 2)"),
        (STRING, 64, "varchar(64)"),
        (STRING, None, "text"),
        (BYTES, None, "bytea"),
        (DATE, None, "date"),
        (TIME, None, "time"),
        (TIMESTAMP, None, "timestamptz"),
        (UUID, None, "uuid"),
        (JSON, None, "jsonb"),
    ],
)
def test_null_cast_spells_every_declared_column_type(
    neutral_type: NeutralType, max_length: int | None, spelling: str
) -> None:
    assert POSTGRES.null_cast(neutral_type, max_length) == spelling


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_bytes_projection_shape(dialect: Dialect) -> None:
    encoded = dialect.render_scalar("t0", "payload", BYTES)
    assert encoded == RenderedScalarCell(
        "encode(t0.payload, ?) payload_hex",
        "encode(t0.payload, ?)",
        ("hex",),
        "payload_hex",
        ScalarResult("payload_hex", True),
    )
    plain = dialect.render_scalar("t0", "name", STRING)
    assert plain == RenderedScalarCell(
        "t0.name", "t0.name", (), "name", ScalarResult("name", False)
    )


@pytest.mark.parametrize(
    ("cell", "octets"),
    [("", b""), ("0a1b", b"\x0a\x1b"), ("0A1B", b"\x0a\x1b"), ("0a1B", b"\x0a\x1b")],
)
def test_a_bytes_cell_decodes_in_either_case(cell: str, octets: bytes) -> None:
    assert decode_bytes_cell(cell) == octets


@pytest.mark.parametrize("cell", ["0a 1b", "0a1", "0a1g", "\u0660\u0661", b"\x0a\x1b", 7])
def test_a_cell_spelling_no_octets_comes_back_as_it_arrived(cell: object) -> None:
    assert decode_bytes_cell(cell) is cell


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_an_output_alias_renames_the_cell_and_keeps_its_scalar_result(dialect: Dialect) -> None:
    # A union alias changes the SQL name a select addresses the cell by, never
    # the value's encoding or the key it publishes under.
    encoded = dialect.render_scalar("t0", "payload", BYTES, output_alias="parallax_attr_0")
    assert (encoded.select_sql, encoded.output_alias) == (
        "encode(t0.payload, ?) parallax_attr_0",
        "parallax_attr_0",
    )
    assert encoded.scalar_result == scalar_result("payload", BYTES)
    renamed = dialect.render_scalar("t0", "name", STRING, output_alias="parallax_attr_1")
    assert (renamed.select_sql, renamed.expression_sql) == ("t0.name parallax_attr_1", "t0.name")
    assert dialect.render_scalar("t0", "name", STRING, output_alias="name").select_sql == "t0.name"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_a_document_cell_reads_null_as_no_document(dialect: Dialect) -> None:
    assert dialect.parse_owned_document_read(None) is None
    assert dialect.parse_owned_document_read({"a": 1}) == StructuredDocument({"a": 1})
    with pytest.raises(ValueError, match="portable JSON value"):
        dialect.parse_owned_document_read(object())


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_nested_extraction_spells_its_path_and_casts(dialect: Dialect) -> None:
    assert dialect.nested_extract("t0.address", ("geo", "country")) == (
        "t0.address -> 'geo' ->> 'country'",
        [],
    )
    # The document reference is rendered by the CALLER, so the same helper serves a
    # write's unaliased bare-column form (m-sql rule 1) with no second code path.
    assert dialect.nested_extract("address", ("city",)) == ("address ->> 'city'", [])
    assert dialect.nested_extract("t0.address", ("o'brien",))[0] == "t0.address ->> 'o''brien'"
    assert dialect.nested_cast("EXT", STRING) == "EXT"  # text compares directly
    assert dialect.nested_cast("EXT", INT64) == "cast(EXT as bigint)"
    assert dialect.nested_cast("EXT", FLOAT64) == "cast(EXT as double precision)"
    assert dialect.nested_cast("EXT", Numeric(18, 2)) == "cast(EXT as decimal(18, 2))"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_array_guard_reaches_its_array_by_literal_path(dialect: Dialect) -> None:
    fragment, binds = dialect.array_guard("t0.profile", ("shipping", "rates"))
    assert fragment == (
        "case when jsonb_typeof(t0.profile -> 'shipping' -> 'rates') = ? "
        "then t0.profile -> 'shipping' -> 'rates' else cast(? as jsonb) end"
    )
    assert binds == ["array", "[]"]


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_array_guard_fragment_top_level_many_needs_no_path_descent(dialect: Dialect) -> None:
    fragment, binds = dialect.array_guard("t0.tags", ())
    assert fragment == "case when jsonb_typeof(t0.tags) = ? then t0.tags else cast(? as jsonb) end"
    assert binds == ["array", "[]"]


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_containment_tests_the_unguarded_array(dialect: Dialect) -> None:
    assert dialect.containment("t0.address", ("phones",)) == (
        "t0.address -> 'phones' @> cast(? as jsonb)",
        [],
    )
    assert dialect.containment("t0.tags", ()) == ("t0.tags @> cast(? as jsonb)", [])


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_object_presence_is_two_valued(dialect: Dialect) -> None:
    assert dialect.object_presence("t0.address", ("geo",)) == (
        "coalesce(jsonb_typeof(t0.address -> 'geo') = ?, false)",
        ["object"],
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_document_mutation_merges_every_assigned_member_as_one_object_bind(
    dialect: Dialect,
) -> None:
    # m-dialect *Document mutation-expression form*: the term is the same for
    # every assignment count, and the members cross as one structured document
    # in canonical placement order.
    one, one_binds = dialect.document_mutation("payload", {"displayName": "Solveig"}, ())
    members: dict[str, object] = {
        "displayName": "Solveig",
        "score": 7,
        "active": True,
        "address": {"city": "Oslo"},
        "tags": [],
    }
    many, many_binds = dialect.document_mutation("t0.payload", members, ())
    assert one == "payload || cast(? as jsonb)"
    assert many == "t0.payload || cast(? as jsonb)"
    assert one_binds == [StructuredDocument({"displayName": "Solveig"})]
    (bound,) = many_binds
    assert isinstance(bound, StructuredDocument)
    assert list(cast("dict[str, object]", bound.document).items()) == list(members.items())


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_document_mutation_removes_the_named_keys_before_merging(dialect: Dialect) -> None:
    expression, binds = dialect.document_mutation(
        "payload", {"displayName": "Solveig"}, ("note", "displayName")
    )
    assert expression == "(payload - cast(? as text[])) || cast(? as jsonb)"
    assert binds == [
        ArrayBind(STRING, ["note", "displayName"]),
        StructuredDocument({"displayName": "Solveig"}),
    ]
    _, (_removed, empty) = dialect.document_mutation("payload", {}, ("note",))
    assert empty == StructuredDocument({})


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_document_mutation_binds_the_members_and_their_values_as_handed_over(
    dialect: Dialect,
) -> None:
    frozen_object = FrozenMap({"city": "Oslo"})
    members: dict[str, object] = {"address": frozen_object}
    _, (bound,) = dialect.document_mutation("payload", members, ())
    assert isinstance(bound, StructuredDocument)
    assert bound.document is members
    assert cast("dict[str, object]", bound.document)["address"] is frozen_object


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_sourced_document_mutation_merges_its_source_and_binds_nothing(dialect: Dialect) -> None:
    assert (
        dialect.sourced_document_mutation("t.payload", "v.c4", removes=False) == "t.payload || v.c4"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_sourced_document_mutation_removes_under_one_array_bind(dialect: Dialect) -> None:
    assert (
        dialect.sourced_document_mutation("t.payload", "v.c4", removes=True)
        == "(t.payload - cast(? as text[])) || v.c4"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_error_classification(dialect: Dialect) -> None:
    assert dialect.classify("23505") == "uniqueViolation"
    assert dialect.classify("23514") == "constraintViolation"
    assert dialect.classify("23P01") == "constraintViolation"
    assert dialect.classify("40P01") == "deadlock"
    assert dialect.classify("40001") == "deadlock"
    assert dialect.classify("55P03") == "lockWaitTimeout"
    assert dialect.classify("00000") is None


# --- DDL primitives -----------------------------------------------------------


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_identifier_byte_limit_is_declared(dialect: Dialect) -> None:
    assert dialect.max_identifier_bytes == 63


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_bind_parameter_limit_is_declared(dialect: Dialect) -> None:
    assert dialect.max_bind_parameters == 65_535


@pytest.mark.parametrize("limit", [0, -1, True, 1.0, "65535"], ids=repr)
def test_bind_parameter_limit_is_a_positive_integer(limit: object) -> None:
    with pytest.raises(ValueError, match="bind parameter limit is a positive integer"):
        replace(POSTGRES, max_bind_parameters=limit)


def test_one_bind_parameter_is_a_limit() -> None:
    assert replace(POSTGRES, max_bind_parameters=1).max_bind_parameters == 1


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_renders_columns_then_the_inline_key(dialect: Dialect) -> None:
    statement = dialect.create_table(
        "widget",
        [ColumnDdl("id", "bigint", False), ColumnDdl("label", "varchar(8)", True)],
        ["id"],
    )
    assert (
        statement == "create table widget (id bigint not null, label varchar(8), primary key (id))"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_names_each_interval_check_after_the_key(dialect: Dialect) -> None:
    statement = dialect.create_table(
        "span",
        [ColumnDdl("id", "bigint", False), ColumnDdl("in_z", "timestamptz", False)],
        ["id"],
        [
            IntervalCheckDdl("pxc_valid_span_1", "from_z", "thru_z"),
            IntervalCheckDdl("pxc_tx_span_2", "in_z", "out_z"),
        ],
    )
    assert statement == (
        "create table span (id bigint not null, in_z timestamptz not null, primary key (id), "
        "constraint pxc_valid_span_1 check (from_z < thru_z), "
        "constraint pxc_tx_span_2 check (in_z < out_z))"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_checks_a_document_root_is_an_object(dialect: Dialect) -> None:
    statement = dialect.create_table(
        '"Person"',
        [ColumnDdl("id", "bigint", False), ColumnDdl('"order"', "jsonb", False)],
        ["id"],
        [DocumentRootCheckDdl("pxc_doc_person_1", '"order"')],
    )
    assert statement == (
        'create table "Person" (id bigint not null, "order" jsonb not null, primary key (id), '
        """constraint pxc_doc_person_1 check (jsonb_typeof("order") = 'object'))"""
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_spells_each_check_by_its_kind_in_the_callers_order(
    dialect: Dialect,
) -> None:
    checks = [
        IntervalCheckDdl("pxc_valid_span_1", "from_z", "thru_z"),
        IntervalCheckDdl("pxc_tx_span_2", "in_z", "out_z"),
        DocumentRootCheckDdl("pxc_doc_span_3", "payload"),
    ]
    clauses = {
        "pxc_valid_span_1": "constraint pxc_valid_span_1 check (from_z < thru_z)",
        "pxc_tx_span_2": "constraint pxc_tx_span_2 check (in_z < out_z)",
        "pxc_doc_span_3": "constraint pxc_doc_span_3 check (jsonb_typeof(payload) = 'object')",
    }
    for ordered in (checks, checks[::-1]):
        statement = dialect.create_table("span", [ColumnDdl("id", "bigint", False)], [], ordered)
        assert statement == (
            "create table span (id bigint not null, "
            + ", ".join(clauses[check.name] for check in ordered)
            + ")"
        )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_names_a_temporal_key_and_excludes_overlap_last(dialect: Dialect) -> None:
    statement = dialect.create_table(
        "span",
        [ColumnDdl("id", "bigint", False)],
        ["id", "out_z", "thru_z"],
        [
            IntervalCheckDdl("pxc_tx_span_2", "in_z", "out_z"),
            DocumentRootCheckDdl("pxc_doc_span_5", "payload"),
        ],
        primary_key_name="pxc_pk_span_3",
        exclusion=ExclusionDdl(
            "pxc_excl_span_4", ("id",), (("from_z", "thru_z"), ("in_z", "out_z"))
        ),
    )
    assert statement == (
        "create table span (id bigint not null, "
        "constraint pxc_pk_span_3 primary key (id, out_z, thru_z), "
        "constraint pxc_tx_span_2 check (in_z < out_z), "
        "constraint pxc_doc_span_5 check (jsonb_typeof(payload) = 'object'), "
        "constraint pxc_excl_span_4 exclude using gist "
        "(id with =, tstzrange(from_z, thru_z) with &&, tstzrange(in_z, out_z) with &&))"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_the_exclusion_prerequisite_is_installed_only_where_absent(dialect: Dialect) -> None:
    assert dialect.create_extension("btree_gist") == "create extension if not exists btree_gist"


def test_only_an_exclusion_violation_reports_the_exclusion_kind() -> None:
    assert POSTGRES.reports_exclusion_violation("23P01")
    for other in ("23514", "23505", "55P03", "40001", None):
        assert not POSTGRES.reports_exclusion_violation(other)
    assert POSTGRES.classify("23P01") == "constraintViolation"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_table_of_a_keyless_model_emits_no_key_clause(dialect: Dialect) -> None:
    statement = dialect.create_table("widget", [ColumnDdl("label", "varchar(8)", True)], [])
    assert statement == "create table widget (label varchar(8))"


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_add_column_carries_the_same_column_clause(dialect: Dialect) -> None:
    assert (
        dialect.add_column("widget", ColumnDdl("label", "varchar(8)", False))
        == "alter table widget add column label varchar(8) not null"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_restate_column_spells_each_moved_fact_as_its_own_action(dialect: Dialect) -> None:
    # Postgres factors a type change and a relaxed `not null` into two actions of
    # one statement, which is why the primitive receives the whole change rather
    # than one clause at a time. The type action is the same spelling whichever
    # way the domain moved: the seam renders a target domain and never judges it,
    # since which restatements are legal is `m-schema-delta`'s question.
    narrower = ColumnDdl("label", "varchar(8)", False)
    assert dialect.restate_column("widget", narrower, ColumnDdl("label", "text", False)) == (
        "alter table widget alter column label type text"
    )
    assert dialect.restate_column("widget", narrower, ColumnDdl("label", "varchar(8)", True)) == (
        "alter table widget alter column label drop not null"
    )
    assert dialect.restate_column("widget", narrower, ColumnDdl("label", "text", True)) == (
        "alter table widget alter column label type text, alter column label drop not null"
    )
    assert dialect.restate_column(
        "widget", ColumnDdl("label", "varchar(64)", True), ColumnDdl("label", "varchar(32)", True)
    ) == ("alter table widget alter column label type varchar(32)")


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_create_index_spells_uniqueness_and_component_order(dialect: Dialect) -> None:
    name = PhysicalIndexName("pxi_widget_label_0")
    components = [
        IndexColumnDdl("label", STRING, 8),
        IndexColumnDdl("id", INT64, None),
    ]
    assert dialect.create_index("widget", name, components, unique=False) == (
        "create index pxi_widget_label_0 on widget (label, id)"
    )
    assert dialect.create_index("widget", name, components, unique=True) == (
        "create unique index pxi_widget_label_0 on widget (label, id)"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_postgres_indexes_an_unbounded_string(dialect: Dialect) -> None:
    # The refusal case exists for a dialect that needs a key length; Postgres has
    # no such requirement, so it answers with a statement for every component.
    statement = dialect.create_index(
        "widget",
        PhysicalIndexName("pxi_widget_note_0"),
        [IndexColumnDdl("note", STRING, None)],
        unique=False,
    )
    assert not isinstance(statement, Unsupported)


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_drop_index_names_the_index_in_its_tables_schema(dialect: Dialect) -> None:
    widget = PhysicalTable(("tenant_acme",), "widget")
    assert dialect.drop_index(widget, PhysicalIndexName("pxi_widget_label_0")) == (
        "drop index tenant_acme.pxi_widget_label_0"
    )
    quoted = PhysicalTable(("Tenant.Acme",), "widget")
    assert dialect.drop_index(quoted, PhysicalIndexName("order")) == (
        'drop index "Tenant.Acme"."order"'
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_ddl_identifiers_are_quoted_by_the_same_rule_as_every_other(dialect: Dialect) -> None:
    # A DDL primitive receives already-quoted table and column strings, so the one
    # identifier it quotes itself is the Index name it is handed as a value.
    assert (
        dialect.create_index(
            "widget", PhysicalIndexName("order"), [IndexColumnDdl("label", STRING, 8)], unique=False
        )
        == 'create index "order" on widget (label)'
    )


def test_a_physical_index_name_is_a_nonempty_identifier() -> None:
    # The value validates nothing else: a name read back off a driver diagnostic
    # is as legitimate as a generated one, and the byte limit is the generating
    # rule's concern rather than this value's.
    assert PhysicalIndexName("widget_pkey").value == "widget_pkey"
    with pytest.raises(ValueError, match="nonempty identifier"):
        PhysicalIndexName("")


_SEQUENCE = SequenceDdl(data_type="bigint", increment=20, minimum=1, maximum=1000, start=1)


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_alter_sequence_restates_only_the_settings_that_moved(dialect: Dialect) -> None:
    assert dialect.alter_sequence(
        "px.ids", _SEQUENCE, replace(_SEQUENCE, increment=10, start=900)
    ) == ("alter sequence px.ids increment by 10")
    assert dialect.alter_sequence("px.ids", _SEQUENCE, SequenceDdl("integer", 20, -5, 99, 1)) == (
        "alter sequence px.ids as integer minvalue -5 maxvalue 99"
    )


@pytest.mark.parametrize("dialect", DIALECTS, ids=IDS)
def test_position_sequence_moves_forward_past_every_table_and_the_reserved_block(
    dialect: Dialect,
) -> None:
    assert dialect.position_sequence(
        'px."it\'s"', _SEQUENCE, [("px.a", "id"), ("px_eu.b", '"key"')], reserved_increment=50
    ) == (
        "select case when t0.next_key > 1000 then pg_catalog.setval('px.\"it''s\"', 1000, true) "
        "else pg_catalog.setval('px.\"it''s\"', cast(t0.next_key as bigint), false) end "
        "from (select greatest((select case when t1.is_called then "
        'cast(t1.last_value as numeric) + 50 else t1.last_value end from px."it\'s" t1), '
        "(select cast(max(t2.id) as numeric) + 1 from px.a t2), "
        '(select cast(max(t3."key") as numeric) + 1 from px_eu.b t3)) next_key) t0'
    )


def test_a_dialect_without_native_sequences_refuses_every_sequence_statement() -> None:
    sequenceless = replace(POSTGRES, name="sequenceless", sequence_bounds=None)
    assert isinstance(sequenceless.alter_sequence("px.ids", _SEQUENCE, _SEQUENCE), Unsupported)
    assert isinstance(sequenceless.drop_sequence("px.ids"), Unsupported)
    assert isinstance(
        sequenceless.position_sequence("px.ids", _SEQUENCE, [], reserved_increment=1),
        Unsupported,
    )
    assert POSTGRES.drop_sequence("px.ids") == "drop sequence px.ids"
