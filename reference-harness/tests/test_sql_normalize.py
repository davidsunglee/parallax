"""Unit tests for the m-sql canonical form: the SQL normalizer (``sql_normalize``)
and the wrapped-``union all`` oracle it calls (``sql_wrapped_union``).

These are Docker-free: ``normalize`` is a pure function, so the canonical-form
rules can be checked without booting a database. They guard the canonical form
of the m-sql read-lock suffix, whose lock-clause keywords sqlglot tokenizes as
``VAR`` (not keyword tokens) — the case that previously escaped lowercasing.
"""

from __future__ import annotations

from dataclasses import replace

import pytest
import sqlglot
from sqlglot import exp

from reference_harness.sql_canonical import NonCanonicalError, sqlglot_dialect
from reference_harness.sql_normalize import is_canonical, normalize
from reference_harness.sql_wrapped_union import (
    WrapFacts,
    WrapOrderKey,
    wrapped_union_source,
)


def test_read_lock_share_suffix_normalizes_to_lowercase() -> None:
    # sqlglot's generator emits the lock-clause keywords uppercase and tokenizes
    # `SHARE`/`OF` as VAR, so they used to survive the keyword-lowercasing pass.
    # m-sql rule 2 lowercases keywords, so the canonical form is fully lowercase.
    canonical = "select t0.id from account t0 where t0.id = ? for share of t0"
    assert normalize("select t0.id from account t0 where t0.id = ? for SHARE OF t0") == canonical
    assert is_canonical(canonical)


def test_read_lock_update_suffix_normalizes_to_lowercase() -> None:
    canonical = "select t0.id from account t0 where t0.id = ? for update of t0"
    assert normalize("select t0.id from account t0 where t0.id = ? for UPDATE OF t0") == canonical
    assert is_canonical(canonical)


def test_null_placement_suffix_normalizes_to_lowercase() -> None:
    # The m-dialect Null Placement suffix has the same hazard as the lock clause:
    # sqlglot tokenizes `NULLS` and `LAST` as VAR (while `FIRST` has its own token
    # type), so without lowercasing them the canonical form would read
    # `NULLS LAST` beside a lowercase `nulls first`.
    for term in ("t0.sku asc nulls first", "t0.sku desc nulls last"):
        canonical = f"select t0.id from orders t0 order by {term}"
        assert normalize(canonical.upper().replace("T0", "t0")) == canonical
        assert is_canonical(canonical)


def test_null_placement_leading_rank_term_normalizes_negation() -> None:
    # MariaDB's `nulls first` compensation on `desc` is a leading `is not null` rank
    # term, which m-sql normalization rewrites to a leading `not` like any other
    # negated null test — so the canonical golden carries `not t0.sku is null`.
    canonical = "select t0.id from orders t0 order by not t0.sku is null, t0.sku desc"
    assert (
        normalize("select t0.id from orders t0 order by t0.sku is not null, t0.sku desc", "mariadb")
        == canonical
    )
    assert is_canonical(canonical, "mariadb")


# --- quoted identifiers (reserved words) are preserved, not stripped ---------
# A reserved-word column must be quoted; the normalizer keeps the quotes (with
# the dialect's quote character) rather than stripping them (Postgres) or
# mangling the backticks (MariaDB), which is what broke before the fix.


@pytest.mark.parametrize(
    "element", ["int", "bigint", "text", "decimal", "uuid", "timestamptz", "double precision"]
)
def test_an_array_parameter_cast_binds_its_brackets_to_the_type(element: str) -> None:
    canonical = f"select t0.id from item t0 where t0.order_id = any(cast(? as {element}[]))"
    assert normalize(canonical.replace("[]", " [ ]")) == canonical
    assert is_canonical(canonical)


def test_an_array_constructor_and_subscript_keep_their_spaced_brackets() -> None:
    canonical = "select t0.id from x t0 where (coalesce(array [ t0.a ], array [ false ])) [ 1 ] = ?"
    assert normalize(
        "select t0.id from x t0 where (coalesce(array[t0.a], array[false]))[1] = ?"
    ) == (canonical)


def test_quoted_reserved_identifier_is_canonical_postgres() -> None:
    canonical = 'select t0.id, t0."order", t0.label from grade t0 where t0."order" > ?'
    assert is_canonical(canonical, "postgres")
    assert normalize(canonical, "postgres") == canonical


def test_quoted_reserved_identifier_is_canonical_mariadb() -> None:
    canonical = "select t0.id, t0.`order`, t0.label from grade t0 where t0.`order` > ?"
    assert is_canonical(canonical, "mariadb")
    assert normalize(canonical, "mariadb") == canonical


def test_quoted_identifier_in_insert_is_canonical() -> None:
    assert is_canonical('insert into grade(id, "order", label) values (?, ?, ?)', "postgres")
    assert is_canonical("insert into grade(id, `order`, label) values (?, ?, ?)", "mariadb")


@pytest.mark.parametrize(
    ("dialect", "canonical"),
    [
        ("postgres", 'insert into "Px.Edge""q"."order"(id, label) values (?, ?)'),
        ("mariadb", 'insert into `Px.Edge"q`.`Tick``Mark`(id, label) values (?, ?)'),
    ],
)
def test_a_quoted_table_keeps_its_doubled_quote_and_binds_tight_to_its_columns(
    dialect: str, canonical: str
) -> None:
    assert normalize(canonical.replace("(id", " (id"), dialect) == canonical
    assert is_canonical(canonical, dialect)


# --- canonical-rule enforcement (m-sql rule 1: t0,t1 aliases + qualified columns;
#     rule 4: parameters as ? binds) ----------------------------------------
# Lowercasing + re-spacing alone is not enough: a lowercase-but-non-canonical
# read must be REJECTED so sql_lint cannot accept it as a fixture.


def test_rejects_non_canonical_table_alias() -> None:
    # alias `o` is not the canonical t0 (rule 1)
    assert not is_canonical("select o.id from orders o")


def test_rejects_out_of_sequence_alias() -> None:
    # a single table must be t0, not t1
    assert not is_canonical("select t1.id from orders t1")


def test_rejects_unqualified_column_in_read() -> None:
    # bare `id` is not alias-qualified (rule 1)
    assert not is_canonical("select id from orders t0")


def test_rejects_inline_predicate_literal() -> None:
    # `42` is a parameter and must be a ? bind (rule 4)
    assert not is_canonical("select t0.id from orders t0 where t0.id = 42")


def test_rejects_inline_in_list_literal() -> None:
    assert not is_canonical("select t0.id from orders t0 where t0.id in (1, 2)")


def test_rejects_inline_between_literal() -> None:
    assert not is_canonical("select t0.id from orders t0 where t0.amt between 1 and 9")


def test_rejects_inline_limit_literal() -> None:
    assert not is_canonical("select t0.id from orders t0 limit 10")


def test_rejects_insert_values_literal() -> None:
    assert not is_canonical("insert into account(id) values (1)")


def test_rejects_insert_values_literal_in_multi_row_insert() -> None:
    assert not is_canonical("insert into account(id) values (?), (2)")


def test_accepts_insert_values_placeholders_in_multi_row_insert() -> None:
    assert is_canonical("insert into account(id, owner) values (?, ?), (?, ?)")


_COLUMN_ARRAY_INSERT = (
    "insert into account(id, owner, balance, opened_at, profile) select * from "
    "unnest(cast(? as bigint[]), cast(? as text[]), cast(? as decimal[]), "
    "cast(? as timestamptz[]), cast(? as jsonb[]))"
)


def test_a_column_array_insert_is_a_normalization_fixed_point() -> None:
    assert is_canonical(_COLUMN_ARRAY_INSERT)
    assert normalize(_COLUMN_ARRAY_INSERT) == _COLUMN_ARRAY_INSERT


def test_a_column_array_insert_normalizes_to_its_tight_lowercase_spelling() -> None:
    spaced = (
        "INSERT INTO account (id, owner, balance, opened_at, profile) SELECT * FROM "
        "UNNEST ( CAST(? AS BIGINT [ ]), CAST(? AS TEXT [ ]), CAST(? AS DECIMAL [ ]), "
        "CAST(? AS TIMESTAMPTZ [ ]), CAST(? AS JSONB [ ]) )"
    )
    assert normalize(spaced) == _COLUMN_ARRAY_INSERT


def test_rejects_a_literal_column_array() -> None:
    assert not is_canonical(
        "insert into account(id, owner) select * from unnest(cast(? as bigint[]), array [ 'x' ])"
    )


# Structural literals are NOT parameters — they are part of the canonical form
# and must stay accepted.


def test_accepts_none_identity_structural_literal() -> None:
    assert is_canonical("select t0.id, t0.name from orders t0 where 1 = 0")


def test_accepts_exists_probe_and_correlated_alias() -> None:
    assert is_canonical(
        "select t0.id from orders t0 where exists "
        "(select 1 from order_item t1 where t1.order_id = t0.id)"
    )


# DML has its own canonical shape: the target table is unaliased and columns
# are bare. The read-only rules (1) MUST NOT be applied to it.


def test_accepts_dml_with_bare_columns() -> None:
    assert is_canonical("update balance set out_z = ? where bal_id = ? and out_z = ?")
    assert is_canonical("insert into balance(bal_id, val) values (?, ?)")


# --- union all (table-per-concrete-subtype abstract-read lowering) -----------
# `union all` over the effective concrete tables is a NEW canonical SQL surface
# (m-sql). It must be a normalization fixed point: each branch's alias scheme and
# column qualification (rule 1) apply PER BRANCH, branch order is preserved, and the
# NULL-placeholder casts + `family_variant` string literals it introduces survive.

_TPCS_ROOT_UNION = (
    "select t0.id, t0.title, t0.currency, t0.amount_due, "
    "cast(null as decimal(18, 2)) paid_amount, cast(null as varchar(64)) body, "
    "'Invoice' family_variant from invoice t0 "
    "union all "
    "select t0.id, t0.title, t0.currency, cast(null as decimal(18, 2)) amount_due, "
    "t0.paid_amount, cast(null as varchar(64)) body, 'Receipt' family_variant "
    "from receipt t0 "
    "union all "
    "select t0.id, t0.title, cast(null as varchar(3)) currency, "
    "cast(null as decimal(18, 2)) amount_due, cast(null as decimal(18, 2)) paid_amount, "
    "t0.body, 'Memo' family_variant from memo t0"
)


def test_union_all_read_is_a_normalization_fixed_point() -> None:
    # The full three-branch abstract-root golden is already canonical, and
    # normalizing it is idempotent (the fixed-point property sql_lint enforces).
    assert is_canonical(_TPCS_ROOT_UNION, "postgres")
    assert normalize(_TPCS_ROOT_UNION, "postgres") == _TPCS_ROOT_UNION


def test_union_all_alias_scheme_restarts_per_branch() -> None:
    # Each branch independently uses t0; the alias scheme is NOT globalized across
    # branches (which would demand t0, t1, t2 for three branches).
    two_branch = "select t0.id from invoice t0 union all select t0.id from receipt t0"
    assert is_canonical(two_branch, "postgres")


def test_union_all_preserves_all_and_branch_order() -> None:
    # `union all` (not `union`) is preserved — de-duplication would drop rows — and
    # the left-to-right branch order is stable (a normalizer must not reorder arms).
    assert normalize(_TPCS_ROOT_UNION, "postgres").count(" union all ") == 2
    order = [
        _TPCS_ROOT_UNION.index("from invoice"),
        _TPCS_ROOT_UNION.index("from receipt"),
        _TPCS_ROOT_UNION.index("from memo"),
    ]
    assert order == sorted(order)


# --- the wrapped `union all` (an ordered or limited abstract read) -----------
# An abstract read declaring `orderBy` or `limit` wraps the whole union as the derived
# table `u` and applies the tail against that alias (m-sql). That wrap is the ONE shape
# whose outer select is a table-less scope, so each branch keeps restarting its own
# `t0, t1, …` sequence; every other way of reaching a union puts tables in the outer
# scope, and a normalizer that exempted those would be granting an exemption rather
# than applying a rule.

_WRAPPED_UNION = (
    "select u.id, u.title from "
    "(select t0.id, t0.title from invoice t0 "
    "union all "
    "select t0.id, t0.title from memo t0) u order by u.title desc limit ?"
)


def test_wrapped_union_read_is_a_normalization_fixed_point() -> None:
    # The canonical wrap: sole derived source aliased `u`, named projection, tail.
    assert is_canonical(_WRAPPED_UNION, "postgres")
    assert normalize(_WRAPPED_UNION, "postgres") == _WRAPPED_UNION


def test_a_wrapped_unions_branches_are_the_unwrapped_reads_byte_for_byte() -> None:
    # What recognizing the wrap buys: branch scoping survives it, so ordering a read
    # does not renumber the branches the same read unordered already spells.
    bare = "select t0.id, t0.title from invoice t0 union all select t0.id, t0.title from memo t0"
    assert is_canonical(bare, "postgres")
    assert bare in _WRAPPED_UNION


def test_a_wrapped_union_under_another_alias_is_not_canonical() -> None:
    # m-sql names the derived table `u`; another alias is a different statement the
    # goldens must not spell.
    assert not is_canonical(_WRAPPED_UNION.replace(" u ", " x ").replace("u.", "x."), "postgres")


def test_a_wrapped_union_projecting_a_wildcard_is_not_canonical() -> None:
    # The outer select projects the union's own result aliases through; a wildcard
    # names none of them, and qualifying it with the wrap alias does not make `*` one
    # — not even where the union's own branches project a wildcard, so the aliases it
    # answers are spelled `*` too.
    for outer in ("select * from", "select u.* from"):
        assert not is_canonical(_WRAPPED_UNION.replace("select u.id, u.title from", outer, 1))
    starred = "select u.* from (select * from invoice t0 union all select * from memo t0) u limit ?"
    assert not is_canonical(starred, "postgres")


def test_a_wrapped_union_without_a_result_tail_is_not_canonical() -> None:
    # The tail is the only reason to wrap. Without one the canonical form is the bare
    # union, so the wrap is a second spelling of one read.
    tailless = _WRAPPED_UNION.split(" order by ")[0]
    assert not is_canonical(tailless, "postgres")


def test_a_wrapped_union_joined_to_another_table_is_not_canonical() -> None:
    # The outer scope is table-less ONLY in the canonical wrap. A read that takes the
    # union as its sole source and then joins to a table of its own is neither the
    # wrap nor the locking table-per-hierarchy partitioned read (whose sole source is
    # a table and whose derived union is the JOINED relation).
    joined = (
        "select u.id, t0.name from "
        "(select t0.id, t0.title from invoice t0 "
        "union all "
        "select t0.id, t0.title from memo t0) u "
        "join folder t0 on t0.id = u.id order by u.title desc"
    )
    assert not is_canonical(joined, "postgres")


def test_a_wrapped_union_carrying_an_outer_predicate_is_not_canonical() -> None:
    # Only the result-shape tail moves outward; the caller's predicate keeps lowering
    # inside each branch, where that branch's own Table Layout resolves it.
    filtered = _WRAPPED_UNION.replace(" order by ", " where u.id = ? order by ", 1)
    assert not is_canonical(filtered, "postgres")


def test_a_wrapped_plain_union_is_not_canonical() -> None:
    # The wrap does not launder the set operation inside it.
    assert not is_canonical(_WRAPPED_UNION.replace("union all", "union"), "postgres")


# The outer shape m-sql fixes is the whole of what the wrap buys, so the verifier
# grades it rather than accepting any named projection. Every spelling below reaches
# its union under an outer select that a projection-blind recognizer reads as
# canonical, so grading the outer shape is the only thing that refuses it.


@pytest.mark.parametrize(
    "outer",
    [
        pytest.param("select u.id, u.id from", id="duplicated"),
        pytest.param("select u.id from", id="missing"),
        pytest.param("select u.title, u.id from", id="reordered"),
        pytest.param("select 1, u.title from", id="computed"),
        pytest.param("select u.id id, u.title from", id="aliased"),
        pytest.param("select x.id, u.title from", id="foreign-qualifier"),
        pytest.param("select u.id, u.title, u.id from", id="extra"),
    ],
)
def test_a_wrapped_union_projecting_anything_but_the_result_aliases_is_not_canonical(
    outer: str,
) -> None:
    # m-sql: the outer select projects the union's OWN result aliases through, each
    # once and in the union's order. Everything else names cells the union does not
    # answer, or answers a different result shape under a canonical spelling.
    assert not is_canonical(_WRAPPED_UNION.replace("select u.id, u.title from", outer, 1))


def test_a_wrapped_union_expands_a_document_read_pair_over_its_alias() -> None:
    # The one exception: a presence cell carries no result alias, so the branch
    # projects the slot as a single aliased cell and the outer select expands the
    # pair over it. Both halves must name the same alias, in that order.
    paired = (
        "select u.id, not u.payload is null, u.payload from "
        "(select t0.id, t0.payload from publication_book t0 "
        "union all "
        "select t0.id, t0.payload from publication_film t0) u order by u.id asc limit ?"
    )
    assert is_canonical(paired, "postgres")
    assert not is_canonical(paired.replace("not u.payload is null", "not u.id is null", 1))
    assert not is_canonical(
        paired.replace("not u.payload is null, u.payload", "u.payload, not u.payload is null", 1)
    )


def _facts(
    *,
    document_aliases: frozenset[str] = frozenset(),
    order_keys: tuple[WrapOrderKey, ...] = (),
    limit: int | None = None,
    offset: int | None = None,
    binds: tuple[object, ...] | None = None,
    lock_table: str | None = None,
    physical_identity: tuple[tuple[str, str], ...] = (),
    identity_binds: tuple[object, ...] = (),
    branch_order_keys: tuple[tuple[WrapOrderKey, ...], ...] | None = None,
) -> WrapFacts:
    return WrapFacts(
        document_aliases=document_aliases,
        order_keys=order_keys,
        limit=limit,
        offset=offset,
        binds=binds,
        lock_table=lock_table,
        physical_identity=physical_identity,
        identity_binds=identity_binds,
        branch_order_keys=branch_order_keys,
    )


_DOCUMENT_WRAP = (
    "select {outer} from "
    "(select t0.id, t0.payload from publication_book t0 "
    "union all "
    "select t0.id, t0.payload from publication_film t0) u order by u.id asc limit ?"
)

_ID_KEY = (WrapOrderKey(alias="id", descending=False, nulls_first=False, nullable=False),)

_LOCKED_WRAP = (
    "select t0.id, t0.out_z, t0.id parallax_seek_0 from (("
    "select t0.id, t0.out_z, t0.id parallax_seek_0 from history t0 "
    "where t0.id > ? order by t0.id asc limit ?) union all ("
    "select t0.id, t0.out_z, t0.id parallax_seek_0 from history t0 "
    "where t0.id is null order by t0.id asc limit ?)) u "
    "join history t0 on u.id = t0.id and u.out_z = t0.out_z "
    "order by t0.id asc limit ? for share of t0"
)

_ENCODED_LOCKED_WRAP = (
    "select encode(t0.id, ?) id_hex, t0.id parallax_seek_0 from (("
    "select encode(t0.id, ?) id_hex, t0.id parallax_seek_0 from encoded_key t0 "
    "where t0.id > ? order by t0.id asc limit ?) union all ("
    "select encode(t0.id, ?) id_hex, t0.id parallax_seek_0 from encoded_key t0 "
    "where t0.id is null order by t0.id asc limit ?)) u "
    "join encoded_key t0 on u.id_hex = encode(t0.id, ?) "
    "order by t0.id asc limit ? for share of t0"
)


def test_a_locking_wrap_requires_the_complete_outer_physical_identity() -> None:
    # PostgreSQL's two-arm continuation locks only through one outer base-table
    # join: both physical key components must pair the derived aliases with t0,
    # the shared lock must target t0, and the result order/cap remain on the wrap.
    facts = _facts(
        order_keys=(
            WrapOrderKey(
                alias="parallax_seek_0",
                descending=False,
                nulls_first=False,
                nullable=False,
            ),
        ),
        limit=2,
        binds=(1, 2, 2, 2),
        lock_table="history",
        physical_identity=(("id", "id"), ("out_z", "out_z")),
    )
    tree = sqlglot.parse_one(_LOCKED_WRAP, read="postgres")

    assert is_canonical(_LOCKED_WRAP, "postgres")
    assert wrapped_union_source(tree, "postgres", facts) is not None
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(
            sqlglot.parse_one(
                _LOCKED_WRAP.replace(" and u.out_z = t0.out_z", "", 1), read="postgres"
            ),
            "postgres",
            facts,
        )
    assert not is_canonical(_LOCKED_WRAP.replace("for share of t0", "for share of u", 1))


@pytest.mark.parametrize("side", ["left", "right", "full"])
def test_a_locking_wrap_refuses_an_outer_physical_identity_join(side: str) -> None:
    # PostgreSQL's locking relation names only the rows selected by the union arms:
    # an outer join can admit a base or derived row with no identity match, while the
    # canonical unqualified inner join preserves that exact selected-row boundary.
    facts = _facts(
        order_keys=_ID_KEY,
        limit=2,
        binds=(1, 2, 2, 2),
        lock_table="history",
        physical_identity=(("id", "id"), ("out_z", "out_z")),
    )
    sql = _LOCKED_WRAP.replace(" u join history", f" u {side} join history", 1)

    with pytest.raises(NonCanonicalError, match="unqualified inner"):
        wrapped_union_source(sqlglot.parse_one(sql, read="postgres"), "postgres", facts)


def test_a_locking_wrap_admits_an_encoded_physical_identity_projection() -> None:
    # An encoded key's derived alias is deliberately not the base Column spelling:
    # the join must compare it to PostgreSQL's canonical encode(t0.key, ?) form,
    # retaining a lossless equality while making the extra bind explicit.
    facts = _facts(
        order_keys=(
            WrapOrderKey(
                alias="parallax_seek_0",
                descending=False,
                nulls_first=False,
                nullable=False,
            ),
        ),
        limit=2,
        binds=("hex", "hex", b"1", 2, "hex", 2, "hex", 2),
        lock_table="encoded_key",
        physical_identity=(("id_hex", "id"),),
        identity_binds=("hex",),
    )

    assert is_canonical(_ENCODED_LOCKED_WRAP, "postgres")
    assert (
        wrapped_union_source(
            sqlglot.parse_one(_ENCODED_LOCKED_WRAP, read="postgres"),
            "postgres",
            facts,
        )
        is not None
    )
    with pytest.raises(NonCanonicalError, match="outer wrap binds"):
        wrapped_union_source(
            sqlglot.parse_one(_ENCODED_LOCKED_WRAP, read="postgres"),
            "postgres",
            _facts(
                order_keys=facts.order_keys,
                limit=2,
                binds=("hex", "hex", b"1", 2, "hex", 2, "base64", 2),
                lock_table="encoded_key",
                physical_identity=(("id_hex", "id"),),
                identity_binds=("hex",),
            ),
        )


def test_a_presence_pair_is_admitted_only_over_a_named_document_alias() -> None:
    # Which alias holds the Document is a model fact no statement carries. A caller
    # that knows names it, and a pair over a scalar — a shape indistinguishable from
    # the read pair in SQL alone — is refused; a caller that does not know gets the
    # widest reading the statement supports.
    scalar_pair = _DOCUMENT_WRAP.format(outer="not u.id is null, u.id, u.payload")
    tree = sqlglot.parse_one(scalar_pair, read="postgres")
    assert wrapped_union_source(tree, "postgres") is not None
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(
            tree,
            "postgres",
            _facts(
                document_aliases=frozenset({"payload"}), order_keys=_ID_KEY, limit=2, binds=(2,)
            ),
        )


def test_a_named_document_alias_must_carry_its_presence_half() -> None:
    # A projected Document value the outer select does not precede with
    # `not u.<alias> is null` is not readable as a Document at all: m-dialect's paired
    # parser needs both raw cells, so permitting the pair is not enough where the
    # caller knows which alias holds one.
    tree = sqlglot.parse_one(_DOCUMENT_WRAP.format(outer="u.id, u.payload"), read="postgres")
    assert wrapped_union_source(tree, "postgres") is not None
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(
            tree,
            "postgres",
            _facts(
                document_aliases=frozenset({"payload"}), order_keys=_ID_KEY, limit=2, binds=(2,)
            ),
        )
    paired = sqlglot.parse_one(
        _DOCUMENT_WRAP.format(outer="u.id, not u.payload is null, u.payload"), read="postgres"
    )
    assert (
        wrapped_union_source(
            paired,
            "postgres",
            _facts(
                document_aliases=frozenset({"payload"}), order_keys=_ID_KEY, limit=2, binds=(2,)
            ),
        )
        is not None
    )


_EXTRACTION_WRAP = (
    "select u.id, not u.payload is null, u.payload from "
    "(select t0.id, t0.payload from publication_book t0 "
    "union all "
    "select t0.id, t0.payload from publication_film t0) u order by {key} asc limit ?"
)


def test_a_document_extraction_must_be_the_dialects_own_spelling() -> None:
    # m-dialect fixes ONE extraction function per dialect. The other dialect's
    # spelling is a call this statement's own dialect never emits, so a key written
    # with it names no result alias and the wrap is refused.
    assert is_canonical(
        _EXTRACTION_WRAP.format(key="jsonb_extract_path_text(u.payload, ?)"), "postgres"
    )
    assert not is_canonical(_EXTRACTION_WRAP.format(key="json_value(u.payload, ?)"), "postgres")
    assert is_canonical(_EXTRACTION_WRAP.format(key="json_value(u.payload, ?)"), "mariadb")
    assert not is_canonical(
        _EXTRACTION_WRAP.format(key="jsonb_extract_path_text(u.payload, ?)"), "mariadb"
    )


_RANK_WRAP = (
    "select u.id, u.title from "
    "(select t0.id, t0.title from invoice t0 "
    "union all "
    "select t0.id, t0.title from memo t0) u order by {tail}"
)


def test_a_null_placement_rank_term_is_canonical_only_where_the_dialect_needs_one() -> None:
    # MariaDB has no `NULLS FIRST/LAST` syntax and compensates with a leading boolean
    # rank term (m-dialect); Postgres spells the same request as a suffix and never
    # emits a rank term, so one there sorts on a value no Sort Key asks for.
    for tail in ("u.title is null, u.title asc", "not u.title is null, u.title desc"):
        assert is_canonical(_RANK_WRAP.format(tail=tail), "mariadb")
        assert not is_canonical(_RANK_WRAP.format(tail=tail), "postgres")
    # The rank term ranks the key it precedes and nothing else.
    assert not is_canonical(_RANK_WRAP.format(tail="u.title is null, u.id asc"), "mariadb")
    assert not is_canonical(_RANK_WRAP.format(tail="u.title is null"), "mariadb")


@pytest.mark.parametrize(
    "tail",
    [
        pytest.param("u.title is null, u.title desc", id="ranked-last-key-desc"),
        pytest.param("not u.title is null, u.title asc", id="ranked-first-key-asc"),
        pytest.param("u.title is null desc, u.title asc", id="directed-rank-term"),
        pytest.param("u.title is null, u.title", id="undirected-key"),
    ],
)
def test_a_rank_term_that_compensates_no_requested_placement_is_not_canonical(tail: str) -> None:
    # MariaDB emits a rank term ONLY where its native placement differs from the
    # request, and its native placement follows the direction: `<key> is null`
    # compensates an ascending key and `not <key> is null` a descending one
    # (m-dialect). The mirrored pairs therefore compensate a placement nothing asked
    # for, and the compensating form ranks ascending with the direction on the key.
    assert not is_canonical(_RANK_WRAP.format(tail=tail), "mariadb")


def test_a_rank_term_ranks_a_document_resident_key_exactly_as_it_is_ordered() -> None:
    # A key the layout placed inside a Structured Column lowers to the dialect's
    # extraction under its declared cast, and its Null Placement compensation ranks
    # that WHOLE key (m-sql / m-dialect) — so a rank recognizer that saw only a direct
    # column would reject the canonical MariaDB rendering of a Document-resident key.
    extracted = (
        "select u.id, not u.payload is null, u.payload from "
        "(select t0.id, t0.payload from publication_book t0 "
        "union all "
        "select t0.id, t0.payload from publication_film t0) u order by {tail}"
    )
    for key in ("json_value(u.payload, ?)", "cast(json_value(u.payload, ?) as signed)"):
        assert is_canonical(extracted.format(tail=f"{key} is null, {key} asc"), "mariadb")
        assert is_canonical(extracted.format(tail=f"not {key} is null, {key} desc"), "mariadb")
    # The ranked key and the key it precedes are the same key, cast included.
    assert not is_canonical(
        extracted.format(
            tail="json_value(u.payload, ?) is null, cast(json_value(u.payload, ?) as signed) asc"
        ),
        "mariadb",
    )


def test_a_wrapped_union_ordering_key_spells_its_direction() -> None:
    # m-sql fixes the canonical key terms as `<key> asc` / `<key> desc`; leaving the
    # direction to the dialect's default is a second spelling of the ascending term,
    # and the golden SQL must match the canonical one.
    assert is_canonical(_RANK_WRAP.format(tail="u.title asc"), "postgres")
    assert not is_canonical(_RANK_WRAP.format(tail="u.title"), "postgres")
    facts = _facts(order_keys=(_title_key(descending=False, nulls_first=False, nullable=False),))
    tree = sqlglot.parse_one(_RANK_WRAP.format(tail="u.title"), read="postgres")
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(tree, "postgres", facts)


@pytest.mark.parametrize(
    "cap",
    [
        pytest.param("limit 2", id="literal"),
        pytest.param("limit u.id", id="column"),
        pytest.param("limit ? + ?", id="folded-binds"),
        pytest.param("limit random()", id="non-deterministic"),
    ],
)
def test_a_wrapped_unions_cap_is_a_bind_and_nothing_else(cap: str) -> None:
    # m-sql spells the cap `limit ?`: the row count crosses as a bind. A column or a
    # non-deterministic function additionally makes the capped row set depend on the
    # data it caps, so neither is merely a spelling difference.
    assert is_canonical(_RANK_WRAP.format(tail="u.title asc limit ?"), "postgres")
    assert not is_canonical(_RANK_WRAP.format(tail=f"u.title asc {cap}"), "postgres")


# The tail is a rendering of the read's own Sort Keys and cap, and the case runner
# knows both. Grading it against them is what makes an ordering that no authored key
# asks for a refusal rather than merely a well-formed key.

_TITLE_WRAP = (
    "select u.id, u.title from "
    "(select t0.id, t0.title from invoice t0 "
    "union all "
    "select t0.id, t0.title from memo t0) u order by {tail}"
)


def _title_key(*, descending: bool, nulls_first: bool, nullable: bool = True) -> WrapOrderKey:
    return WrapOrderKey(
        alias="title", descending=descending, nulls_first=nulls_first, nullable=nullable
    )


@pytest.mark.parametrize(
    ("descending", "nulls_first", "postgres", "mariadb"),
    [
        pytest.param(False, False, "u.title asc", "u.title is null, u.title asc", id="asc-last"),
        pytest.param(True, False, "u.title desc nulls last", "u.title desc", id="desc-last"),
        pytest.param(False, True, "u.title asc nulls first", "u.title asc", id="asc-first"),
        pytest.param(
            True, True, "u.title desc", "not u.title is null, u.title desc", id="desc-first"
        ),
    ],
)
def test_the_wrap_orders_by_what_the_authored_sort_key_renders_to(
    descending: bool, nulls_first: bool, postgres: str, mariadb: str
) -> None:
    # The m-dialect Null Placement table, applied against the union alias: exactly one
    # dialect compensates per row, and each compensates in its own syntax.
    facts = _facts(order_keys=(_title_key(descending=descending, nulls_first=nulls_first),))
    for dialect, expected in (("postgres", postgres), ("mariadb", mariadb)):
        tree = sqlglot.parse_one(_TITLE_WRAP.format(tail=expected), read=sqlglot_dialect(dialect))
        assert wrapped_union_source(tree, dialect, facts) is not None
    crossed = sqlglot.parse_one(_TITLE_WRAP.format(tail=mariadb), read="postgres")
    if mariadb != postgres:
        with pytest.raises(NonCanonicalError):
            wrapped_union_source(crossed, "postgres", facts)


def test_a_non_nullable_sort_key_takes_the_plain_term_under_either_placement() -> None:
    # Placement is observable only on a nullable key, so both dialects render the
    # plain directed term and neither compensates (m-dialect).
    for nulls_first in (False, True):
        facts = _facts(
            order_keys=(_title_key(descending=False, nulls_first=nulls_first, nullable=False),)
        )
        for dialect in ("postgres", "mariadb"):
            tree = sqlglot.parse_one(
                _TITLE_WRAP.format(tail="u.title asc"), read=sqlglot_dialect(dialect)
            )
            assert wrapped_union_source(tree, dialect, facts) is not None


@pytest.mark.parametrize(
    "tail",
    [
        pytest.param("u.title desc", id="wrong-direction"),
        pytest.param("u.id asc", id="wrong-alias"),
        pytest.param("u.title asc, u.id asc", id="extra-key"),
        pytest.param("jsonb_extract_path_text(u.title, ?)", id="extraction"),
    ],
)
def test_an_ordering_the_read_did_not_author_is_refused(tail: str) -> None:
    # A term that is a legal ordering key in the abstract still sorts on something
    # this read never asked for; the caller holding the query is the only one that can
    # tell the two apart.
    facts = _facts(order_keys=(_title_key(descending=False, nulls_first=False, nullable=False),))
    tree = sqlglot.parse_one(_TITLE_WRAP.format(tail=tail), read="postgres")
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(tree, "postgres", facts)


def test_the_wraps_cap_is_the_one_the_read_authored() -> None:
    # A cap applies to the union's rows and is the other half of the tail the wrap
    # carries, so a golden capping a read that declared no `limit` returns a different
    # result set under a canonical spelling.
    key = (_title_key(descending=False, nulls_first=False, nullable=False),)
    ordered = sqlglot.parse_one(_TITLE_WRAP.format(tail="u.title asc"), read="postgres")
    capped = sqlglot.parse_one(_TITLE_WRAP.format(tail="u.title asc limit ?"), read="postgres")
    assert wrapped_union_source(ordered, "postgres", _facts(order_keys=key)) is not None
    assert (
        wrapped_union_source(capped, "postgres", _facts(order_keys=key, limit=2, binds=(2,)))
        is not None
    )
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(ordered, "postgres", _facts(order_keys=key, limit=2, binds=(2,)))
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(capped, "postgres", _facts(order_keys=key))


def test_the_caps_bind_is_the_row_count_the_read_asked_for() -> None:
    # `limit ?` is the same statement under every cap, so the cap is observable only in
    # the bind. It rides after every branch bind (m-sql), and the row count is the
    # positive integer the Object Query authored (m-object-query).
    key = (_title_key(descending=False, nulls_first=False, nullable=False),)
    capped = sqlglot.parse_one(_TITLE_WRAP.format(tail="u.title asc limit ?"), read="postgres")
    for binds in ((2,), ("filter", 2)):
        assert (
            wrapped_union_source(capped, "postgres", _facts(order_keys=key, limit=2, binds=binds))
            is not None
        )
    for binds in ((3,), (2, 3), ()):
        with pytest.raises(NonCanonicalError):
            wrapped_union_source(capped, "postgres", _facts(order_keys=key, limit=2, binds=binds))


# An unlocked offset page carries its window as the wrap's outer tail: the requested
# root count, then the roots it skips, both bound after every branch bind.


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_an_offset_pages_window_rides_the_unlocked_wraps_tail(dialect: str) -> None:
    paged = _TITLE_WRAP.format(tail="u.title asc limit ? offset ?")
    assert is_canonical(paged, dialect)
    key = (_title_key(descending=False, nulls_first=False, nullable=False),)
    tree = sqlglot.parse_one(paged, read=sqlglot_dialect(dialect))
    facts = _facts(order_keys=key, limit=3, offset=4, binds=("filter", 3, 4))
    assert wrapped_union_source(tree, dialect, facts) is not None


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    "tail",
    [
        pytest.param("u.title asc limit ? offset 2", id="literal-offset"),
        pytest.param("u.title asc offset ?", id="offset-without-cap"),
        pytest.param("u.title asc limit ? offset u.id", id="column-offset"),
    ],
)
def test_a_wrap_skips_only_a_bound_offset_beside_its_cap(dialect: str, tail: str) -> None:
    assert not is_canonical(_TITLE_WRAP.format(tail=tail), dialect)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_the_wraps_offset_and_its_bind_are_the_pages_own(dialect: str) -> None:
    key = (_title_key(descending=False, nulls_first=False, nullable=False),)
    paged = sqlglot.parse_one(
        _TITLE_WRAP.format(tail="u.title asc limit ? offset ?"), read=sqlglot_dialect(dialect)
    )
    capped = sqlglot.parse_one(
        _TITLE_WRAP.format(tail="u.title asc limit ?"), read=sqlglot_dialect(dialect)
    )
    for statement, facts in (
        (paged, _facts(order_keys=key, limit=3, binds=(3, 4))),
        (capped, _facts(order_keys=key, limit=3, offset=4, binds=(3, 4))),
        (paged, _facts(order_keys=key, limit=3, offset=4, binds=(4, 3))),
        (paged, _facts(order_keys=key, limit=3, offset=4, binds=(3, 5))),
    ):
        with pytest.raises(NonCanonicalError):
            wrapped_union_source(statement, dialect, facts)


def test_a_locking_wrap_skips_no_rows() -> None:
    with pytest.raises(NonCanonicalError, match="skips no roots"):
        wrapped_union_source(
            sqlglot.parse_one(
                _LOCKED_WRAP.replace("limit ? for share", "limit ? offset ? for share"),
                read="postgres",
            ),
            "postgres",
        )


def test_an_unwrapped_union_skipping_rows_is_not_canonical() -> None:
    assert not is_canonical(f"{_TPCS_ROOT_UNION} limit ? offset ?", "postgres")


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_wrapped_offset_page_needs_an_order(dialect: str) -> None:
    sql = _TITLE_WRAP.split(" order by ")[0] + " limit ? offset ?"
    assert not is_canonical(sql, dialect)


# Outside a wrap, an offset page binds its offset; the optimizer fence's literal
# `offset 0` stays the one structural offset.


def test_an_offset_page_binds_its_window() -> None:
    sql = "select t0.id from px.account t0 order by t0.id asc limit ? offset ?"
    assert is_canonical(sql, "postgres")
    assert is_canonical(sql, "mariadb")


@pytest.mark.parametrize("offset", [0, 3])
def test_an_inline_offset_literal_is_a_parameter(offset: int) -> None:
    with pytest.raises(NonCanonicalError, match="rule 4"):
        normalize(f"select t0.id from px.account t0 order by t0.id asc limit ? offset {offset}")


def test_the_optimizer_fence_keeps_its_literal_offset() -> None:
    assert is_canonical("select t0.id from (select * from px.account t0 offset 0) p1", "postgres")


# A locking page selects its window in an unlocked candidate relation `p` and joins
# it back to the base row it locks; the candidate is a scope of its own.

_JOIN_BACK_PAGE = (
    "select t0.id, t0.version from "
    "(select t0.id from px.account t0 where t0.owner = ? order by t0.id asc limit ? offset ?) p "
    "join px.account t0 on p.id = t0.id order by t0.id asc {lock}"
)
_LOCK = {"postgres": "for share of t0", "mariadb": "lock in share mode"}


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_join_back_page_restarts_its_candidates_alias_sequence(dialect: str) -> None:
    sql = _JOIN_BACK_PAGE.format(lock=_LOCK[dialect])
    assert normalize(sql, dialect) == sql


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("was", "now"),
    [
        pytest.param(") p join", ") q join", id="candidate-alias"),
        pytest.param("on p.id = t0.id", "on p.id = t0.id or p.id is null", id="identity-join"),
        pytest.param("on p.id = t0.id", "using (id)", id="using-join"),
        pytest.param("join px.account t0", "left join px.account t0", id="outer-join"),
        pytest.param("t0.version from", "p.id from", id="candidate-projection"),
        pytest.param("limit ? offset ?) p", "limit ?) p", id="candidate-without-offset"),
        pytest.param("order by t0.id asc ", "", id="missing-order"),
        pytest.param("order by t0.id asc", "order by t0.id desc", id="different-order"),
        pytest.param("order by t0.id asc", "order by t0.id asc limit ?", id="outer-cap"),
    ],
)
def test_a_malformed_join_back_page_is_not_canonical(dialect: str, was: str, now: str) -> None:
    head, found, tail = _JOIN_BACK_PAGE.format(lock=_LOCK[dialect]).rpartition(was)
    assert found
    assert not is_canonical(head + now + tail, dialect)


def test_an_unlocked_join_back_is_not_canonical() -> None:
    assert not is_canonical(_JOIN_BACK_PAGE.format(lock="").strip(), "postgres")


@pytest.mark.parametrize(
    ("dialect", "extraction", "barrier"),
    [("postgres", "jsonb_extract_path_text", "offset 0"), ("mariadb", "json_value", "limit ?")],
)
def test_a_partitioned_page_candidate_projects_only_identity(
    dialect: str, extraction: str, barrier: str
) -> None:
    def branch(alias: str) -> str:
        return (
            f"select {alias}.id, {alias}.payload from "
            f"(select * from px.account t0 where t0.kind = ? {barrier}) {alias} "
            f"where {extraction}({alias}.payload, ?) = ?"
        )

    candidates = f"{branch('p1')} union all {branch('p2')}"
    sql = (
        "select t0.id, not t0.payload is null, t0.payload from "
        f"(select u.id from ({candidates}) u "
        f"order by {extraction}(u.payload, ?) asc, u.id asc limit ? offset ?) p "
        "join px.account t0 on p.id = t0.id "
        f"order by {extraction}(t0.payload, ?) asc, t0.id asc {_LOCK[dialect]}"
    )
    assert is_canonical(sql, dialect)
    assert not is_canonical(sql.replace("select p2.id", "select p2.owner id"), dialect)


_DOCUMENT_KEY_WRAP = (
    "select u.id, not u.payload is null, u.payload from "
    "(select t0.id, t0.payload from publication_book t0 "
    "union all "
    "select t0.id, t0.payload from publication_film t0) u order by {tail}"
)


def _payload_key(path: tuple[str, ...]) -> tuple[WrapOrderKey, ...]:
    return (
        WrapOrderKey(
            alias="payload",
            descending=False,
            nulls_first=False,
            nullable=False,
            document_path=path,
            neutral_type="string",
        ),
    )


@pytest.mark.parametrize(
    ("dialect", "tail", "binds"),
    [
        pytest.param(
            "postgres",
            "jsonb_extract_path_text(u.payload, ?, ?) asc limit ?",
            ("geo", "country", 2),
            id="postgres-segment-binds",
        ),
        pytest.param(
            "mariadb",
            "json_value(u.payload, ?) asc limit ?",
            ("$.geo.country", 2),
            id="mariadb-path-bind",
        ),
    ],
)
def test_a_document_ordering_keys_path_binds_are_the_authored_path(
    dialect: str, tail: str, binds: tuple[object, ...]
) -> None:
    # The extraction's `?` holes make every path of the same arity the same statement,
    # so only the bind VALUES distinguish ordering by one Document member from ordering
    # by another — and each dialect spells the path its own way (m-dialect).
    tree = sqlglot.parse_one(_DOCUMENT_KEY_WRAP.format(tail=tail), read=sqlglot_dialect(dialect))
    facts = _facts(
        document_aliases=frozenset({"payload"}),
        order_keys=_payload_key(("geo", "country")),
        limit=2,
        binds=binds,
    )
    assert wrapped_union_source(tree, dialect, facts) is not None
    elsewhere = _facts(
        document_aliases=frozenset({"payload"}),
        order_keys=_payload_key(("geo", "region")),
        limit=2,
        binds=binds,
    )
    with pytest.raises(NonCanonicalError):
        wrapped_union_source(tree, dialect, elsewhere)


def test_a_wrapped_union_ordered_by_a_foreign_qualifier_is_not_canonical() -> None:
    # An ordering key names the result alias its contributor was allocated above,
    # taken against the union alias — never a branch's own spelling.
    assert not is_canonical(_WRAPPED_UNION.replace("order by u.title", "order by t0.title", 1))
    assert not is_canonical(_WRAPPED_UNION.replace("order by u.title", "order by u.missing", 1))


# A capped table-per-concrete-subtype read bounds each branch by the read's ordering
# over that branch's own Table and `limit ?` binding the cap plus any offset. The
# result alias here is an internal one, so a branch ordering by it rather than by its
# own physical Column is visible in the text.

_BOUNDED_WRAP = (
    "select u.id, u.parallax_attr_0 from "
    "((select t0.id, t0.title parallax_attr_0 from invoice t0 order by t0.title {direction} "
    "limit ?) union all "
    "(select t0.id, t0.label parallax_attr_0 from memo t0 order by t0.label {direction} "
    "limit ?)) u order by u.parallax_attr_0 {direction} limit ? offset ?"
)


def _bounded_wrap(direction: str = "desc") -> str:
    return _BOUNDED_WRAP.format(direction=direction)


def _label_key(alias: str) -> WrapOrderKey:
    return WrapOrderKey(alias=alias, descending=True, nulls_first=False, nullable=False)


def _bounded_facts(
    *, limit: int | None = 2, offset: int | None = 3, binds: tuple[object, ...] | None = None
) -> WrapFacts:
    return _facts(
        order_keys=(_label_key("parallax_attr_0"),),
        limit=limit,
        offset=offset,
        binds=(5, 5, 2, 3) if binds is None else binds,
        branch_order_keys=((_label_key("title"),), (_label_key("label"),)),
    )


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_capped_union_bounding_each_branch_is_canonical(dialect: str) -> None:
    sql = _bounded_wrap()
    tree = sqlglot.parse_one(sql, read=sqlglot_dialect(dialect))

    assert normalize(sql, dialect) == sql
    assert wrapped_union_source(tree, dialect, _bounded_facts()) is not None


def test_a_bounded_branch_restarts_its_own_alias_sequence() -> None:
    assert not is_canonical(
        _bounded_wrap().replace(
            "t0.label parallax_attr_0 from memo t0", "t1.label parallax_attr_0 from memo t1", 1
        )
    )


def test_a_capped_union_leaving_a_branch_unbounded_is_refused() -> None:
    # A statement alone cannot tell an unbounded table-per-concrete-subtype union from
    # a variant-partitioned one, which bounds no branch; the read's facts can.
    sql = (
        "select u.id, u.parallax_attr_0 from "
        "(select t0.id, t0.title parallax_attr_0 from invoice t0 union all "
        "select t0.id, t0.label parallax_attr_0 from memo t0) u "
        "order by u.parallax_attr_0 desc limit ? offset ?"
    )
    tree = sqlglot.parse_one(sql, read="postgres")

    assert wrapped_union_source(tree, "postgres") is not None
    with pytest.raises(NonCanonicalError, match="bounds each branch"):
        wrapped_union_source(tree, "postgres", _bounded_facts(binds=(2, 3)))


def test_a_branch_bound_omitting_the_offset_is_refused() -> None:
    tree = sqlglot.parse_one(_bounded_wrap(), read="postgres")

    with pytest.raises(NonCanonicalError, match="branch 0 ends its binds"):
        wrapped_union_source(tree, "postgres", _bounded_facts(binds=(2, 2, 2, 3)))


def test_a_branch_ordered_by_the_result_alias_is_refused() -> None:
    sql = _bounded_wrap().replace("order by t0.title desc", "order by t0.parallax_attr_0 desc", 1)
    tree = sqlglot.parse_one(sql, read="postgres")

    assert not is_canonical(sql)
    with pytest.raises(NonCanonicalError, match="branch 0"):
        wrapped_union_source(tree, "postgres", _bounded_facts())


def test_a_branch_ordered_by_another_branchs_column_is_refused_by_the_reads_facts() -> None:
    sql = _bounded_wrap().replace("order by t0.label desc", "order by t0.title desc", 1)
    tree = sqlglot.parse_one(
        sql.replace("t0.label parallax_attr_0", "t0.title parallax_attr_0", 1), read="postgres"
    )

    with pytest.raises(NonCanonicalError, match="branch 1's `order by` term 0"):
        wrapped_union_source(tree, "postgres", _bounded_facts())


def test_an_uncapped_read_bounds_no_branch() -> None:
    sql = _bounded_wrap().removesuffix(" limit ? offset ?")
    tree = sqlglot.parse_one(sql, read="postgres")

    assert not is_canonical(sql)
    with pytest.raises(NonCanonicalError, match="uncapped read bounds no branch"):
        wrapped_union_source(
            tree, "postgres", _bounded_facts(limit=None, offset=None, binds=(5, 5))
        )


@pytest.mark.parametrize(
    ("was", "now"),
    [
        pytest.param("desc limit ?) union", "desc limit ? offset ?) union", id="branch-offset"),
        pytest.param("desc limit ?) union", "desc) union", id="parenthesized-without-bound"),
        pytest.param(
            "union all (select t0.id, t0.label parallax_attr_0 from memo t0 order by t0.label "
            "desc limit ?)",
            "union all select t0.id, t0.label parallax_attr_0 from memo t0",
            id="one-branch-unbounded",
        ),
        pytest.param("order by t0.title desc", "order by t0.title asc", id="reversed-branch"),
        pytest.param(
            "order by t0.title desc", "order by t0.title desc, t0.id asc", id="extra-branch-term"
        ),
        pytest.param("order by t0.title desc ", "", id="unordered-branch"),
    ],
)
def test_a_malformed_branch_bound_is_not_canonical(was: str, now: str) -> None:
    sql = _bounded_wrap()
    assert was in sql
    assert not is_canonical(sql.replace(was, now, 1))


def test_a_bare_union_bounds_no_branch() -> None:
    bare = (
        "(select t0.id from invoice t0 order by t0.id asc limit ?) union all "
        "(select t0.id from memo t0 order by t0.id asc limit ?)"
    )
    assert not is_canonical(bare)
    assert not is_canonical("select t0.id from invoice t0 union all (select t0.id from memo t0)")


@pytest.mark.parametrize(
    ("dialect", "extraction", "binds"),
    [
        pytest.param(
            "postgres", "jsonb_extract_path_text({}.payload, ?)", ("title", 3), id="postgres"
        ),
        pytest.param("mariadb", "json_value({}.payload, ?)", ("$.title", 3), id="mariadb"),
    ],
)
def test_a_bounded_branch_extracts_its_document_key_from_its_own_structured_column(
    dialect: str, extraction: str, binds: tuple[object, ...]
) -> None:
    def branch(table: str) -> str:
        return (
            f"(select t0.id, t0.payload from {table} t0 "
            f"order by {extraction.format('t0')} desc limit ?)"
        )

    sql = (
        "select u.id, not u.payload is null, u.payload from "
        f"({branch('publication_book')} union all {branch('publication_film')}) u "
        f"order by {extraction.format('u')} desc limit ?"
    )
    key = WrapOrderKey(
        alias="payload",
        descending=True,
        nulls_first=False,
        nullable=False,
        document_path=("title",),
        neutral_type="string",
    )
    facts = _facts(
        document_aliases=frozenset({"payload"}),
        order_keys=(key,),
        limit=3,
        binds=(*binds, *binds, binds[0], 3),
        branch_order_keys=((key,), (key,)),
    )
    tree = sqlglot.parse_one(sql, read=sqlglot_dialect(dialect))

    assert normalize(sql, dialect) == sql
    assert wrapped_union_source(tree, dialect, facts) is not None
    assert not is_canonical(
        sql.replace(extraction.format("t0"), extraction.format("u"), 1), dialect
    )
    with pytest.raises(NonCanonicalError, match="branch 1 ends its binds"):
        wrapped_union_source(
            tree, dialect, replace(facts, binds=(*binds, "detail", 3, binds[0], 3))
        )


@pytest.mark.parametrize(
    "tail",
    [
        pytest.param("order by 1", id="ordinal"),
        pytest.param("order by ?", id="bind"),
        pytest.param("order by 'title'", id="constant"),
        pytest.param("order by random()", id="foreign-function"),
        pytest.param("order by upper(u.title)", id="folded-alias"),
        pytest.param("order by u.id + u.title", id="two-aliases"),
        pytest.param("order by cast(u.title as varchar(64))", id="cast-without-extraction"),
    ],
)
def test_a_wrapped_union_ordered_by_anything_but_an_alias_key_is_not_canonical(tail: str) -> None:
    # m-sql fixes the whole key, not just its qualifier: an ordering key is the result
    # alias, or the document extraction over it under its declared cast. A key naming
    # no alias sorts on something the union does not answer, and one folding an alias
    # sorts on a value no member has.
    assert not is_canonical(_WRAPPED_UNION.replace("order by u.title desc", tail, 1), "postgres")


def test_a_wrapped_union_ordered_by_an_extraction_over_the_alias_is_canonical() -> None:
    # The positive twin: a key over a Structured Column member lowers to the same
    # extraction a predicate over it does — under the same declared cast, in each
    # dialect's own spelling — taken against the union alias.
    extracted = (
        "select u.id, u.payload from "
        "(select t0.id, t0.payload from publication_book t0 "
        "union all "
        "select t0.id, t0.payload from publication_film t0) u "
        "order by {key} desc"
    )
    assert is_canonical(extracted.format(key="jsonb_extract_path_text(u.payload, ?)"), "postgres")
    assert is_canonical(
        extracted.format(key="cast(jsonb_extract_path_text(u.payload, ?) as decimal(18, 2))"),
        "postgres",
    )
    assert is_canonical(extracted.format(key="json_value(u.payload, ?)"), "mariadb")


def test_a_malformed_wrapper_is_refused_rather_than_scored_as_one_select() -> None:
    # Declining a malformed wrapper is not the same as refusing it: a declined wrapper
    # keeps its branches in the outer scope, where a globally numbered `t0, t1, …`
    # sequence satisfies rule 1 and the statement is accepted outright.
    globally_numbered = (
        "select x.id, x.title from "
        "(select t0.id, t0.title from invoice t0 "
        "union all "
        "select t1.id, t1.title from memo t1) x order by x.title desc limit ?"
    )
    assert not is_canonical(globally_numbered, "postgres")


def test_an_unwrapped_union_carrying_a_result_tail_is_not_canonical() -> None:
    # The wrap exists BECAUSE a `union all` has no clause tail of its own, so a tail
    # hung directly on the set operation is the shape the wrap replaces.
    bare = "select t0.id from invoice t0 union all select t0.id from memo t0"
    assert is_canonical(bare, "postgres")
    assert not is_canonical(f"{bare} order by id", "postgres")
    assert not is_canonical(f"{bare} limit ?", "postgres")


# --- only `union all` is a canonical set operation ----------------------------
# `union all` is the ONLY canonical m-sql set operation (the TPCS abstract-read
# lowering). A plain `union` silently DE-DUPLICATES rows — changing the read's
# semantics — and `intersect` / `except` are never emitted; all three are non-canonical
# and MUST be rejected, or a golden that used the wrong set op would slip past the lint.
# Reproduce-then-green: before the fix `_canonical_select_scopes` walked any
# `SetOperation`, so these were wrongly accepted as canonical.


def test_plain_union_is_not_canonical() -> None:
    # Same branches as the canonical golden but a de-duplicating `union` (not `union all`).
    plain = "select t0.id from invoice t0 union select t0.id from receipt t0"
    assert not is_canonical(plain, "postgres")


def test_intersect_and_except_are_not_canonical() -> None:
    assert not is_canonical("select t0.id from invoice t0 intersect select t0.id from receipt t0")
    assert not is_canonical("select t0.id from invoice t0 except select t0.id from receipt t0")


def test_union_all_remains_canonical() -> None:
    # The positive twin: `union all` stays a canonical fixed point.
    assert is_canonical("select t0.id from invoice t0 union all select t0.id from receipt t0")


def test_nested_plain_union_inside_union_all_is_not_canonical() -> None:
    # A single non-`union all` arm anywhere in the tree taints the whole statement.
    mixed = (
        "select t0.id from invoice t0 union all "
        "select t0.id from receipt t0 union "
        "select t0.id from memo t0"
    )
    assert not is_canonical(mixed, "postgres")


# --- MariaDB `union all` + `char` NULL-placeholder casts ----------------------
# The TPCS abstract-read goldens run on BOTH dialects. MariaDB's CAST target grammar
# accepts `varchar(n)` but rejects bare `varchar`, and `char` serves every string
# placeholder, so a bounded-string placeholder casts to `char(n)` (m-dialect);
# `decimal(p, s)` is identical on both. The MariaDB golden must be a
# normalization fixed point under the `mariadb` dialect.
_TPCS_ROOT_UNION_MARIADB = (
    "select t0.id, t0.title, t0.currency, t0.amount_due, "
    "cast(null as decimal(18, 2)) paid_amount, cast(null as char(64)) body, "
    "'Invoice' family_variant from invoice t0 "
    "union all "
    "select t0.id, t0.title, t0.currency, cast(null as decimal(18, 2)) amount_due, "
    "t0.paid_amount, cast(null as char(64)) body, 'Receipt' family_variant "
    "from receipt t0 "
    "union all "
    "select t0.id, t0.title, cast(null as char(3)) currency, "
    "cast(null as decimal(18, 2)) amount_due, cast(null as decimal(18, 2)) paid_amount, "
    "t0.body, 'Memo' family_variant from memo t0"
)


def test_mariadb_union_all_char_cast_is_a_fixed_point() -> None:
    assert is_canonical(_TPCS_ROOT_UNION_MARIADB, "mariadb")
    assert normalize(_TPCS_ROOT_UNION_MARIADB, "mariadb") == _TPCS_ROOT_UNION_MARIADB


def test_mariadb_varchar_cast_normalizes_to_char() -> None:
    # A MariaDB golden authored with `varchar` is NOT a fixed point: sqlglot's mysql
    # dialect renders the CAST target as `char`, so lint would reject the `varchar`
    # spelling — the mechanism that keeps the MariaDB goldens honest.
    authored = "select cast(null as varchar(3)) currency, t0.id from memo t0"
    expected = "select cast(null as char(3)) currency, t0.id from memo t0"
    assert normalize(authored, "mariadb") == expected
    assert not is_canonical(authored, "mariadb")


def test_union_all_rejects_non_canonical_branch_alias() -> None:
    # A bad alias in ONE branch fails the whole statement (rule 1, per branch).
    bad = "select o.id from invoice o union all select t0.id from receipt t0"
    assert not is_canonical(bad, "postgres")


def test_union_all_rejects_unqualified_column_in_a_branch() -> None:
    bad = "select id from invoice t0 union all select t0.id from receipt t0"
    assert not is_canonical(bad, "postgres")


def test_union_all_rejects_inline_literal_in_a_branch() -> None:
    # A parameter literal in any branch must be a ? bind (rule 4).
    bad = "select t0.id from invoice t0 where t0.id = 5 union all select t0.id from receipt t0"
    assert not is_canonical(bad, "postgres")


# --- string literals + NULL-placeholder casts (the union-all projection) -----
# String literals (the `family_variant` branch literal) and cast(null as <type>)
# NULL placeholders appear in canonical m-sql only via the TPCS lowering. The
# literal keeps its single quotes and case; a parametrized type binds its length
# list tight (`decimal(18, 2)`, not `decimal (18, 2)`).


def test_string_literal_is_requoted_and_case_preserved() -> None:
    canonical = "select 'Invoice' family_variant from invoice t0"
    assert is_canonical(canonical, "postgres")
    # sqlglot strips the surrounding quotes on re-tokenize; the normalizer re-wraps
    # them, and the literal's case is not lowered.
    assert normalize("select 'Invoice' AS family_variant from invoice t0", "postgres") == canonical


def test_null_placeholder_cast_binds_type_params_tight() -> None:
    canonical = "select cast(null as decimal(18, 2)) amount_due, t0.id from invoice t0"
    assert is_canonical(canonical, "postgres")
    # `numeric` canonicalizes to `decimal`, and the length list renders tight to the
    # type name rather than with an interposed space.
    assert (
        normalize(
            "select cast(null as numeric(18,2)) amount_due, t0.id from invoice t0", "postgres"
        )
        == canonical
    )


# --- flat grouped `OR` of per-branch correlated EXISTS (m-sql rule 1) ---------
# A table-per-concrete-subtype polymorphic semi-join lowers to a grouped `OR` of one
# correlated `EXISTS` per concrete branch (m-navigate / m-sql; the corpus witness is
# m-inheritance-070). The canonical form is the FLAT left-deep spine `a or b or c`
# with the branch tables numbered `t1, t2, t3` in a single source-order sequence
# (continuing the outer `t0`). A right-nested fold `a or (b or c)` is NOT a second
# canonical form — it normalizes to the flat spine.

_FLAT_GROUPED_OR = (
    "select t0.id, t0.name from folder t0 where "
    "(exists (select 1 from invoice t1 where t1.folder_id = t0.id) "
    "or exists (select 1 from memo t2 where t2.folder_id = t0.id) "
    "or exists (select 1 from receipt t3 where t3.folder_id = t0.id))"
)

_FOLDED_GROUPED_OR = (
    "select t0.id, t0.name from folder t0 where "
    "(exists (select 1 from invoice t1 where t1.folder_id = t0.id) "
    "or (exists (select 1 from memo t2 where t2.folder_id = t0.id) "
    "or exists (select 1 from receipt t3 where t3.folder_id = t0.id)))"
)


def test_flat_grouped_or_exists_is_a_normalization_fixed_point() -> None:
    # The flat three-branch grouped `OR` is canonical: it is the golden form of
    # m-inheritance-070, and normalizing it is idempotent.
    assert is_canonical(_FLAT_GROUPED_OR, "postgres")
    assert normalize(_FLAT_GROUPED_OR, "postgres") == _FLAT_GROUPED_OR


def test_folded_grouped_or_normalizes_to_the_flat_form() -> None:
    # The right-nested fold `a or (b or c)` — the shape a contributor previously had
    # to hand-author so the branch tables numbered in source order — is now
    # non-canonical and normalizes to the single flat canonical form. This is the
    # reassociation (m-sql rule 1) that removes the need for the fold.
    assert not is_canonical(_FOLDED_GROUPED_OR, "postgres")
    assert normalize(_FOLDED_GROUPED_OR, "postgres") == _FLAT_GROUPED_OR


def test_grouped_or_uses_a_single_global_source_order_alias_sequence() -> None:
    # Scheme (A): the branch tables continue the outer `t0` in ONE global sequence
    # (`t1, t2, t3`), they do NOT restart per subquery. A per-subquery-restart
    # spelling (every branch `t1`) is rejected — the sibling tables are not in
    # source order `t1, t2, t3`.
    per_branch_restart = (
        "select t0.id, t0.name from folder t0 where "
        "(exists (select 1 from invoice t1 where t1.folder_id = t0.id) "
        "or exists (select 1 from memo t1 where t1.folder_id = t0.id) "
        "or exists (select 1 from receipt t1 where t1.folder_id = t0.id))"
    )
    assert not is_canonical(per_branch_restart, "postgres")


def test_flat_grouped_or_rejects_out_of_source_order_branch_aliases() -> None:
    # The branches must number in the order they are written; a scrambled sequence
    # (memo `t1` before invoice `t2`, though invoice is written first) is rejected.
    scrambled = (
        "select t0.id, t0.name from folder t0 where "
        "(exists (select 1 from invoice t2 where t2.folder_id = t0.id) "
        "or exists (select 1 from memo t1 where t1.folder_id = t0.id))"
    )
    assert not is_canonical(scrambled, "postgres")


def test_sibling_correlated_exists_number_globally_t1_t2() -> None:
    # Two independent (ANDed) correlated `EXISTS` in one predicate — the existing
    # value-object shape (m-value-object-018) — alias `t1` and `t2` in one global
    # sequence, not `t1`/`t1`. This is the convention scheme (A) preserves.
    canonical = (
        "select t0.id from customer t0 where "
        "exists (select 1 from phone t1 where t1.customer_id = t0.id and t1.kind = ?) "
        "and exists (select 1 from phone t2 where t2.customer_id = t0.id and t2.kind = ?)"
    )
    assert is_canonical(canonical, "postgres")
    per_branch_restart = (
        "select t0.id from customer t0 where "
        "exists (select 1 from phone t1 where t1.customer_id = t0.id and t1.kind = ?) "
        "and exists (select 1 from phone t1 where t1.customer_id = t0.id and t1.kind = ?)"
    )
    assert not is_canonical(per_branch_restart, "postgres")


def test_reassociation_preserves_precedence_significant_parentheses() -> None:
    # Reassociation only flattens SAME-connector chains. A parenthesis over a
    # DIFFERENT connector is precedence-significant and MUST survive, so a mixed
    # `and (… or …)` predicate is left untouched (a fixed point).
    mixed = "select t0.id from orders t0 where t0.a = ? and (t0.b = ? or t0.c = ?)"
    assert is_canonical(mixed, "postgres")
    assert normalize(mixed, "postgres") == mixed


def test_reassociation_flattens_a_nested_and_chain() -> None:
    # `and` is associative too: a right-nested `a and (b and c)` normalizes to the
    # flat left-deep spine, matching how a flat `a and b and c` is stored.
    folded = "select t0.id from orders t0 where t0.a = ? and (t0.b = ? and t0.c = ?)"
    flat = "select t0.id from orders t0 where t0.a = ? and t0.b = ? and t0.c = ?"
    assert not is_canonical(folded, "postgres")
    assert normalize(folded, "postgres") == flat
    assert is_canonical(flat, "postgres")


@pytest.mark.parametrize(
    ("correct", "stale"),
    [
        ("select t0.id", "select u.id"),
        ("t0.out_z, t0.id parallax_seek_0", "u.out_z, t0.id parallax_seek_0"),
        ("t0.id parallax_seek_0 from ((", "u.parallax_seek_0 from (("),
        (
            "order by t0.id asc limit ? for share",
            "order by u.parallax_seek_0 asc limit ? for share",
        ),
    ],
)
def test_locking_continuations_refuse_stale_derived_state(correct: str, stale: str) -> None:
    assert not is_canonical(_LOCKED_WRAP.replace(correct, stale, 1), "postgres")


def test_locking_projection_encoding_binds_precede_the_arms() -> None:
    facts = _facts(
        order_keys=(WrapOrderKey("parallax_seek_0", False, False, False),),
        limit=2,
        binds=("base64", "hex", b"1", 2, "hex", 2, "hex", 2),
        lock_table="encoded_key",
        physical_identity=(("id_hex", "id"),),
        identity_binds=("hex",),
    )
    tree = sqlglot.parse_one(_ENCODED_LOCKED_WRAP, read="postgres")
    assert isinstance(tree, exp.Select)
    with pytest.raises(NonCanonicalError, match="outer locking projection binds"):
        wrapped_union_source(tree, "postgres", facts)


def test_locking_document_projection_keeps_coordinate_paths_and_bind_order() -> None:
    coordinate = "cast(jsonb_extract_path_text(t0.payload, ?) as bigint)"
    sql = _LOCKED_WRAP.replace(
        "t0.out_z, t0.id parallax_seek_0",
        "t0.out_z, not t0.payload is null, t0.payload, "
        f"t0.id parallax_seek_0, {coordinate} parallax_seek_1",
    ).replace("order by t0.id asc", f"order by t0.id asc, {coordinate} asc")
    facts = _facts(
        document_aliases=frozenset({"payload"}),
        order_keys=(
            WrapOrderKey("parallax_seek_0", False, False, False),
            WrapOrderKey("parallax_seek_1", False, False, False, ("score",), "int64"),
        ),
        limit=2,
        binds=("score", "score", 1, "score", 2, "score", "score", 2, "score", 2),
        lock_table="history",
        physical_identity=(("id", "id"), ("out_z", "out_z")),
    )
    tree = sqlglot.parse_one(sql, read="postgres")
    assert isinstance(tree, exp.Select)
    assert wrapped_union_source(tree, "postgres", facts) is not None
    assert is_canonical(sql)
    for stale in (
        sql.replace("not t0.payload is null, t0.payload", "not u.payload is null, u.payload", 1),
        sql.replace(coordinate, coordinate.replace("t0.payload", "u.payload"), 1),
    ):
        assert not is_canonical(stale)


def test_locking_projection_resolves_a_partitioned_arm_to_its_physical_table() -> None:
    arm = (
        "select p1.id, p1.out_z from (select * from history t1 where t1.kind = ?) p1 "
        "union all select p2.id, p2.out_z "
        "from (select * from history t2 where t2.kind = ?) p2"
    )
    sql = _LOCKED_WRAP.replace(
        "select t0.id, t0.out_z, t0.id parallax_seek_0 from history t0",
        f"select u.id, u.out_z, u.id parallax_seek_0 from ({arm}) u",
    )
    # Each partition keeps its own derived scope; the enclosing locking query
    # still returns the physical row's cells rather than those derived values.
    tree = sqlglot.parse_one(sql, read="postgres")
    assert isinstance(tree, exp.Select)
    outer = tree.args["from_"].this.this
    for branch in (outer.this, outer.expression):
        branch_select = branch.this
        for column in branch_select.args["where"].find_all(exp.Column):
            column.set("table", exp.to_identifier("u"))
        for column in branch_select.args["order"].find_all(exp.Column):
            column.set("table", exp.to_identifier("u"))
    assert wrapped_union_source(tree, "postgres") is not None


def test_locking_projection_preserves_an_encoded_alias_from_a_derived_arm() -> None:
    arm = (
        "select u.id_hex, u.id parallax_seek_0 from "
        "(select encode(t1.id, ?) id_hex, t1.id from encoded_key t1) u"
    )
    sql = _ENCODED_LOCKED_WRAP.replace(
        "select encode(t0.id, ?) id_hex, t0.id parallax_seek_0 from encoded_key t0", arm
    )
    tree = sqlglot.parse_one(sql, read="postgres")
    assert isinstance(tree, exp.Select)
    union = tree.args["from_"].this.this
    for branch in (union.this, union.expression):
        for clause in ("where", "order"):
            for column in branch.this.args[clause].find_all(exp.Column):
                column.set("table", exp.to_identifier("u"))
    assert wrapped_union_source(tree, "postgres") is not None


# A locking union read encloses each branch with its own lock; a capped one selects its
# window in the unlocked candidate relation `p` each branch joins back to.

_ENCLOSURE_LOCK = {"postgres": "for share of t0", "mariadb": "lock in share mode"}


def _vessel_branch(variant: str, table: str, source: str, dialect: str) -> str:
    null = "int" if dialect == "postgres" else "signed"
    cells = (
        f"t0.id, t0.name, t0.cargo_tons, cast(null as {null}) seats"
        if variant == "Barge"
        else f"t0.id, t0.name, cast(null as {null}) cargo_tons, t0.seats"
    )
    return f"select {cells}, '{variant}' family_variant from {source.format(table=table)}"


def _locking_union(dialect: str, source: str) -> str:
    lock = _ENCLOSURE_LOCK[dialect]
    return " union all ".join(
        f"select * from ({_vessel_branch(variant, table, source, dialect)} {lock}) p{index}"
        for index, (variant, table) in enumerate(
            (("Barge", "px.vessel_barge"), ("Ferry", "px.vessel_ferry")), 1
        )
    )


def _capped_locking_union(dialect: str) -> str:
    bounded = " union all ".join(
        f"({_vessel_branch(variant, table, '{table} t0', dialect)} order by t0.name asc limit ?)"
        for variant, table in (("Barge", "px.vessel_barge"), ("Ferry", "px.vessel_ferry"))
    )
    joined = "p join {table} t0 on p.id = t0.id and p.family_variant = '{variant}'"
    lock = _ENCLOSURE_LOCK[dialect]
    body = " union all ".join(
        "select * from ("
        f"{_vessel_branch(variant, table, joined.replace('{variant}', variant), dialect)} "
        f"{lock}) p{index}"
        for index, (variant, table) in enumerate(
            (("Barge", "px.vessel_barge"), ("Ferry", "px.vessel_ferry")), 1
        )
    )
    return (
        f"with p as (select u.id, u.family_variant from ({bounded}) u "
        "order by u.name asc limit ?) "
        f"select u.id, u.name, u.cargo_tons, u.seats, u.family_variant from ({body}) u "
        "order by u.name asc"
    )


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_union_read_is_a_normalization_fixed_point(dialect: str) -> None:
    uncapped = _locking_union(dialect, "{table} t0 where t0.id < ?")
    capped = _capped_locking_union(dialect)
    assert normalize(uncapped, dialect) == uncapped
    assert normalize(capped, dialect) == capped


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("was", "now"),
    [
        pytest.param(") p2", ") p3", id="enclosure-alias"),
        pytest.param("with p as", "with q as", id="candidate-name"),
        pytest.param("and p.family_variant = 'Ferry'", "", id="variant-unmatched"),
        pytest.param("p.family_variant = 'Ferry'", "p.family_variant = 'Barge'", id="sibling"),
        pytest.param("p.family_variant = 'Ferry'", "p.family_variant = ?", id="variant-bind"),
        pytest.param("p join px.vessel_ferry t0", "p left join px.vessel_ferry t0", id="outer"),
        pytest.param("p join px.vessel_ferry t0", "p join px.vessel_ferry t1", id="base-alias"),
        pytest.param(
            "and p.family_variant = 'Ferry'",
            "and p.family_variant = 'Ferry' where t0.id < ?",
            id="join-back-predicate",
        ),
        pytest.param(
            "px.vessel_ferry t0 order by t0.name asc",
            "px.vessel_ferry t0 order by u.name asc",
            id="candidate-branch-ordered-by-result-alias",
        ),
        pytest.param(
            "px.vessel_ferry t0 order by t0.name asc limit ?)",
            "px.vessel_ferry t0 order by t0.name asc limit ? offset ?)",
            id="candidate-branch-offset",
        ),
    ],
)
def test_a_malformed_capped_locking_union_is_not_canonical(
    dialect: str, was: str, now: str
) -> None:
    head, found, tail = _capped_locking_union(dialect).rpartition(was)
    assert found
    assert not is_canonical(head + now + tail, dialect)


def test_a_union_enclosing_only_some_branches_is_not_canonical() -> None:
    sql = _locking_union("postgres", "{table} t0")
    second = sql.index(" union all ") + len(" union all ")
    enclosed = sql[second:]
    bare = enclosed.removeprefix("select * from (").removesuffix(" for share of t0) p2")
    assert bare != enclosed
    assert not is_canonical(sql[:second] + bare, "postgres")
