"""Value-object lookup, typed literals and pre-SQL refusals.

The runner combines these predicate and write rules with other validators'
rules in ``case_runner.ALL_REJECTED_RULES``.
"""

from __future__ import annotations

from typing import Any

from .case import Entity
from .portable_literal import PortableLiteralError, decode

# PredicateNode rules (m-predicate bound-ordering and path/scope resolver MUSTs,
# m-value-object materialization contract clauses 4/5).
BETWEEN_BOUNDS_INVERTED = "between-bounds-inverted"
NULL_CHECK_NON_NULLABLE_MEMBER = "null-check-non-nullable-member"
PATH_UNKNOWN_MEMBER = "path-unknown-member"
PATH_CROSSES_MANY = "path-crosses-many"
PATH_TARGET_KIND_MISMATCH = "path-target-kind-mismatch"
PREDICATE_SUBJECT_OUTSIDE_SCOPE = "predicate-subject-outside-scope"
NEUTRAL_LITERAL_TYPE_MISMATCH = "neutral-literal-type-mismatch"
NEUTRAL_LITERAL_NONCANONICAL = "neutral-literal-noncanonical"
NEUTRAL_LITERAL_OUT_OF_SPACE = "neutral-literal-out-of-space"
STRING_PREDICATE_NON_STRING_MEMBER = "string-predicate-non-string-member"
DEEP_FETCH_VALUE_OBJECT_SEGMENT = "deep-fetch-value-object-segment"
DEEP_FETCH_PAST_BACK_REFERENCE = "deep-fetch-past-back-reference"
FIND_ROOT_VALUE_OBJECT = "find-root-value-object"
SCALAR_COLLECTION_UNQUANTIFIED = "scalar-collection-unquantified"
SORT_KEY_DUPLICATE_ATTRIBUTE = "sort-key-duplicate-attribute"

# Write rules (m-value-object write validation).
WRITE_REQUIRED_ATTRIBUTE_MISSING = "write-required-attribute-missing"
WRITE_REQUIRED_VALUE_OBJECT_MISSING = "write-required-value-object-missing"
WRITE_VALUE_TYPE_MISMATCH = "write-value-type-mismatch"

NEUTRAL_LITERAL_RULES: frozenset[str] = frozenset(
    {NEUTRAL_LITERAL_TYPE_MISMATCH, NEUTRAL_LITERAL_NONCANONICAL, NEUTRAL_LITERAL_OUT_OF_SPACE}
)

REJECTED_RULES: frozenset[str] = frozenset(
    {
        BETWEEN_BOUNDS_INVERTED,
        NULL_CHECK_NON_NULLABLE_MEMBER,
        PATH_UNKNOWN_MEMBER,
        PATH_CROSSES_MANY,
        PATH_TARGET_KIND_MISMATCH,
        PREDICATE_SUBJECT_OUTSIDE_SCOPE,
        NEUTRAL_LITERAL_TYPE_MISMATCH,
        NEUTRAL_LITERAL_NONCANONICAL,
        NEUTRAL_LITERAL_OUT_OF_SPACE,
        STRING_PREDICATE_NON_STRING_MEMBER,
        DEEP_FETCH_VALUE_OBJECT_SEGMENT,
        DEEP_FETCH_PAST_BACK_REFERENCE,
        FIND_ROOT_VALUE_OBJECT,
        SCALAR_COLLECTION_UNQUANTIFIED,
        SORT_KEY_DUPLICATE_ATTRIBUTE,
        WRITE_REQUIRED_ATTRIBUTE_MISSING,
        WRITE_REQUIRED_VALUE_OBJECT_MISSING,
        WRITE_VALUE_TYPE_MISMATCH,
    }
)


class RejectionError(Exception):
    """A pre-SQL refusal with the rule the runner compares to the expected one."""

    def __init__(self, rule: str, detail: str) -> None:
        super().__init__(f"{rule}: {detail}")
        self.rule = rule
        self.detail = detail


def literal_matches_type(value: Any, neutral_type: str | None) -> bool:
    """Whether a literal / document value spells a member of a declared neutral type.

    Used both for a nested comparison's literal (`m-predicate` typed-literal MUST)
    and a write row's scalar leaf (`m-value-object` write validation). A ``null`` is
    always type-acceptable — nullability is a SEPARATE check (required vs optional),
    never a type mismatch.

    The domain is the PORTABLE literal, the spelling a case authors, and membership
    asks whether that literal DECODES to a value of the space (`m-core`,
    `m-document-codec`, `m-case-format` "What decides a bare write row"). Decoding is
    many-to-one where encoding is one-to-one: the document form a value is STORED in
    is its single canonical spelling, while several authored spellings name the same
    value. :mod:`portable_literal` writes out the whole admitted grammar of the
    string-carried spaces, so what is in space is a stated contract rather than
    whatever a host parser happens to take.

    A literal that decodes to no member is out of space: an integer beyond its
    declared width, a number whose magnitude the declared float width cannot hold, a
    decimal the declared precision and scale cannot hold exactly, text with no UTF-8
    encoding, and any spelling outside the portable grammar.

    A type spelling the closed vocabulary does not carry is accepted rather than
    guessed at — such a descriptor never passed schema validation, so refusing it
    here would report a write rule for what is a malformed model.
    """
    if value is None:
        return True
    if neutral_type is None:
        return True
    try:
        decode(value, neutral_type)
    except PortableLiteralError:
        return False
    return True


def decode_typed_literal(value: Any, neutral_type: str | None, subject: str) -> Any:
    """Decode a resolved typed literal or raise its stable surface rule."""
    if neutral_type is None:
        return value
    try:
        return decode(value, neutral_type)
    except PortableLiteralError as exc:
        rule = f"neutral-literal-{exc.reason}"
        if rule not in NEUTRAL_LITERAL_RULES:
            raise AssertionError(f"unknown portable literal reason {exc.reason!r}") from exc
        raise RejectionError(
            rule,
            f"{subject}: literal {value!r} is {exc.reason} for declared type {neutral_type!r}",
        ) from exc


def is_string_member(neutral_type: str | None) -> bool:
    """Whether a declared member has exactly the ``string`` Neutral Type.

    String operators apply by resolved member type in both top-level and nested
    scopes. The Wire carrier is irrelevant: several non-string Neutral Types also
    use a JSON string literal.
    """
    return neutral_type == "string"


def bounds_inverted(lower: Any, upper: Any) -> bool:
    """Whether a range's ``lower`` bound is strictly greater than its ``upper``.

    The operands have already decoded under one resolved declared type. Equal
    bounds name the single-value range and are never inverted.
    """
    try:
        return lower > upper
    except TypeError:
        return False


# --- declared-structure lookups --------------------------------------------


def find_top_value_object(entity: Entity, name: str) -> dict[str, Any] | None:
    """The top-level value object *name* declared on *entity*, else ``None``."""
    for value_object in entity.value_objects:
        if value_object.get("name") == name:
            return value_object
    return None
