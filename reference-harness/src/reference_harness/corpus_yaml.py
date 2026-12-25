"""The one YAML reader every compatibility-corpus read goes through.

`m-case-format` fixes the corpus's YAML schema at **YAML 1.2 core**, so a corpus
document's plain scalars resolve to exactly four implicit types — null, boolean,
integer, float — and every other plain scalar is a string. Reading a corpus file
with a host library's own default resolver instead makes the file's meaning a
property of that library: PyYAML resolves the YAML 1.1 types, which additionally
fold ``yes``/``no``/``on``/``off`` into booleans, read ``1_000`` and ``1:30`` as
integers, and turn a bare ``2024-01-01`` into a host date object. Two graders
reading one corpus through two host defaults grade two different documents.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import TYPE_CHECKING, Any

import yaml

from .portable_literal import AuthoredNumber

# The YAML 1.2 core schema's four implicit resolvers, each listed with the first
# characters a matching plain scalar can start with (PyYAML's own resolver-table
# shape). The EMPTY string is one of the null resolver's entries and not a
# character at all: PyYAML looks an empty plain scalar up under the `""` bucket
# (`yaml.resolver.BaseResolver.resolve`), so `key:` resolves to null there and
# nowhere else. Spelling that entry as a character — NUL, say — registers a
# bucket no scalar ever reaches and leaves `key:` a plain string.
_CORE_SCHEMA: tuple[tuple[str, str, tuple[str, ...]], ...] = (
    ("tag:yaml.org,2002:null", r"^(?:null|Null|NULL|~|)$", ("~", "n", "N", "")),
    ("tag:yaml.org,2002:bool", r"^(?:true|True|TRUE|false|False|FALSE)$", ("t", "T", "f", "F")),
    (
        "tag:yaml.org,2002:int",
        r"^(?:[-+]?[0-9]+|0o[0-7]+|0x[0-9a-fA-F]+)$",
        ("-", "+", *"0123456789"),
    ),
    (
        "tag:yaml.org,2002:float",
        r"^(?:[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)(?:[eE][-+]?[0-9]+)?"
        r"|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$",
        ("-", "+", ".", *"0123456789"),
    ),
)


# The schema below lives entirely on the Python side of a load — in the
# resolver table that decides which plain scalars carry a type and in the
# constructors that decide what each one means — and both of PyYAML's parsers
# hand their scalars to those same tables. Which parser scans the text therefore
# changes what a corpus read costs and nothing about what it reads, so the
# loader takes libyaml's when the installed wheel carries it.
if TYPE_CHECKING:
    _SafeLoaderBase = yaml.SafeLoader
else:
    _SafeLoaderBase = yaml.CSafeLoader if yaml.__with_libyaml__ else yaml.SafeLoader


class _CoreSchemaLoader(_SafeLoaderBase):
    """The safe loader reading the YAML 1.2 core schema.

    Both halves are replaced. The implicit RESOLVERS decide which plain scalars
    carry a type at all; the CONSTRUCTORS decide what each resolved scalar means,
    and PyYAML's own are YAML 1.1 there too — its integer constructor reads a
    leading zero as octal, so ``017`` would be ``15`` where the core schema's
    decimal integer is ``17``, and both would still call it an integer.
    """


def _construct_core_int(loader: yaml.SafeLoader, node: yaml.ScalarNode) -> int:
    """A resolved core-schema integer: decimal, or ``0o`` / ``0x`` based."""
    text = str(loader.construct_scalar(node))
    if text[:2].lower() in ("0o", "0x") or text[:3].lower() in ("-0o", "-0x", "+0o", "+0x"):
        return int(text, 0)
    return int(text, 10)


def _construct_core_float(loader: yaml.SafeLoader, node: yaml.ScalarNode) -> float:
    """A resolved core-schema float: a decimal number, an infinity, or a NaN.

    A finite number keeps the digits it was authored with
    (:class:`~reference_harness.portable_literal.AuthoredNumber`): which float a
    number names depends on the width the member declares, which no parser can
    see, so the seam that does see it rounds once from the literal instead of
    twice through this carrier.
    """
    text = str(loader.construct_scalar(node))
    if text.lower().lstrip("-+").startswith(".inf"):
        return float("-inf") if text.startswith("-") else float("inf")
    if text.lower().startswith(".nan"):
        return float("nan")
    return AuthoredNumber(text)


_CoreSchemaLoader.yaml_implicit_resolvers = {}
for _tag, _pattern, _first_characters in _CORE_SCHEMA:
    _compiled = re.compile(_pattern)
    for _first in _first_characters:
        _CoreSchemaLoader.yaml_implicit_resolvers.setdefault(_first, []).append((_tag, _compiled))

_CoreSchemaLoader.add_constructor("tag:yaml.org,2002:int", _construct_core_int)
_CoreSchemaLoader.add_constructor("tag:yaml.org,2002:float", _construct_core_float)


class _UniqueKeyLoader(_CoreSchemaLoader):
    """The core-schema loader refusing a mapping that repeats a key.

    A mapping otherwise keeps the last value a repeated key states, so the
    decoded document cannot show that the text stated two.
    """

    def construct_mapping(self, node: yaml.MappingNode, deep: bool = False) -> dict[Any, Any]:
        mapping = super().construct_mapping(node, deep)
        if len(mapping) == len(node.value):
            return mapping
        seen: set[Any] = set()
        for key_node, _value in node.value:
            key = self.construct_object(key_node, deep=True)
            if key in seen:
                raise yaml.constructor.ConstructorError(
                    None, None, f"duplicate key {key!r}", key_node.start_mark
                )
            seen.add(key)
        return mapping


def load_unique_yaml(text: str) -> Any:
    """Parse one YAML document under the core schema, refusing a repeated key."""
    try:
        return yaml.load(text, Loader=_UniqueKeyLoader)
    except (AttributeError, KeyError) as exc:
        # PyYAML's bool and timestamp constructors assume text their own resolver
        # matched, which an explicit tag does not guarantee.
        raise yaml.constructor.ConstructorError(
            None, None, "an explicit tag does not fit its scalar"
        ) from exc


def load_corpus_yaml(text: str) -> Any:
    """Parse one corpus YAML document under the core schema."""
    return yaml.load(text, Loader=_CoreSchemaLoader)


def read_corpus_yaml(path: Path) -> Any:
    """Parse the corpus YAML document at *path* under the core schema."""
    return load_corpus_yaml(path.read_text(encoding="utf-8"))
