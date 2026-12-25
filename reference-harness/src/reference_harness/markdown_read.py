"""Read declared facts out of Markdown prose.

A document that carries a machine-checked declaration has to be read the way a
human reads it, not the way a line-oriented pattern happens to. Markdown wraps
freely, and prose in this repository is wrapped by convention, so a rule that
consumes one physical line silently stops seeing whatever a later edit pushes
onto the next one — passing rather than failing. These readers work in the units
Markdown actually has: an inline code span, a whole list item, the body under a
heading, the anchor a heading is linked by, and a pipe table.

The module is neutral: it knows nothing about what the facts mean, so tooling
that checks a spec and tooling that checks a command graph can share it.
"""

from __future__ import annotations

import re
from collections.abc import Iterator
from dataclasses import dataclass

__all__ = [
    "CODE_SPAN_RE",
    "Table",
    "code_spans",
    "heading_anchors",
    "heading_section",
    "list_items",
    "tables",
]

CODE_SPAN_RE = re.compile(r"`([^`\n]+)`")
"""One inline code span's content. A span does not span lines, so a citation
broken across a wrap is not a citation."""

_LIST_MARKER_RE = re.compile(r"(?P<indent>[ \t]*)[-*+][ \t]+")

_HEADING_RE = re.compile(r"^#{1,6}\s+.*$", re.MULTILINE)

_ANCHORED_HEADING_RE = re.compile(r" {0,3}#{1,6}[ \t]+(?P<text>.+?)(?:[ \t]+#+)?[ \t]*")

_FENCE_LINE_RE = re.compile(r" {0,3}(?P<fence>`{3,}|~{3,})(?P<info>.*)")

_COMMENT_BLOCK_RE = re.compile(r" {0,3}<!--")

# Markup a heading's anchor leaves out. Each alternation takes a code span first,
# because what looks like markup inside one is text.
_LINK_OR_COMMENT_RE = re.compile(
    r"(?P<code>`[^`]+`)|<!--.*?-->|\[(?P<text>[^\]]*)\](?:\([^)]*\)|\[[^\]]*\])"
)
_UNDERSCORE_EMPHASIS_RE = re.compile(
    r"(?P<code>`[^`]+`)|(?<!\w)(?P<mark>_{1,3})(?=\S)(?P<text>.+?)(?<=\S)(?P=mark)(?!\w)"
)

_UNESCAPED_PIPE_RE = re.compile(r"(?<!\\)\|")

_SEPARATOR_CELL_RE = re.compile(r":?-{3,}:?")


@dataclass(frozen=True, slots=True)
class Table:
    """One pipe table: its header cells and each body row's cells, stripped."""

    header: tuple[str, ...]
    rows: tuple[tuple[str, ...], ...]


def code_spans(text: str) -> frozenset[str]:
    """Every distinct inline code span in *text*."""
    return frozenset(CODE_SPAN_RE.findall(text))


def heading_section(markdown: str, heading_contains: str) -> str | None:
    """The body under the first heading whose line contains *heading_contains*,
    or ``None`` when no heading does.

    The body ends at the next heading of any level, so a subsection closes its
    parent's body. Any line opening with one to six ``#`` and whitespace counts
    as a heading, including one inside a fenced block.
    """
    headings = list(_HEADING_RE.finditer(markdown))
    for index, heading in enumerate(headings):
        if heading_contains in heading.group(0):
            end = headings[index + 1].start() if index + 1 < len(headings) else len(markdown)
            return markdown[heading.end() : end]
    return None


def _rendered_lines(markdown: str) -> Iterator[str]:
    """The lines outside every fenced block and every comment that opens a line."""
    opening = ""
    commented = False
    for line in markdown.splitlines():
        if commented or (not opening and _COMMENT_BLOCK_RE.match(line)):
            commented = "-->" not in line
            continue
        fence = _FENCE_LINE_RE.fullmatch(line)
        if not opening:
            if fence is None:
                yield line
            else:
                opening = fence["fence"]
        elif fence is not None and fence["fence"].startswith(opening) and not fence["info"].strip():
            opening = ""


def heading_anchors(markdown: str) -> frozenset[str]:
    """The fragment GitHub links each rendered heading by.

    A repeated heading's later fragments carry its count, as ``notes-1``.
    """
    anchors: set[str] = set()
    for line in _rendered_lines(markdown):
        heading = _ANCHORED_HEADING_RE.fullmatch(line)
        if heading is None:
            continue
        text = heading["text"]
        for markup in (_LINK_OR_COMMENT_RE, _UNDERSCORE_EMPHASIS_RE):
            text = markup.sub(r"\g<code>\g<text>", text)
        base = anchor = re.sub(r"[^\w\- ]", "", text.strip().lower()).replace(" ", "-")
        repeats = 0
        while anchor in anchors:
            repeats += 1
            anchor = f"{base}-{repeats}"
        anchors.add(anchor)
    return frozenset(anchors)


def list_items(text: str) -> list[str]:
    """Every list item in *text*, each returned as one logical line.

    An item runs from its bullet to the first blank line or the first line
    indented no further than the bullet, and its continuation lines are joined
    with single spaces. A nested item is an item of its own, in source order.
    """
    items: list[str] = []
    body: list[str] = []
    indent = 0
    for line in text.splitlines():
        marker = _LIST_MARKER_RE.match(line)
        if marker is not None:
            if body:
                items.append(" ".join(body))
            body = [line[marker.end() :].strip()]
            indent = len(marker.group("indent"))
            continue
        if body and line.strip() and len(line) - len(line.lstrip()) > indent:
            body.append(line.strip())
            continue
        if body:
            items.append(" ".join(body))
            body = []
    if body:
        items.append(" ".join(body))
    return items


def _table_cells(line: str) -> tuple[str, ...] | None:
    stripped = line.strip()
    if not stripped.startswith("|"):
        return None
    content = stripped[1:-1] if stripped.endswith("|") else stripped[1:]
    return tuple(cell.replace(r"\|", "|").strip() for cell in _UNESCAPED_PIPE_RE.split(content))


def tables(text: str) -> list[Table]:
    """Every pipe table in *text*, in source order.

    A table is a header row followed by a separator row of the same width; its
    body runs until the first line that is not a table row.
    """
    found: list[Table] = []
    lines = text.splitlines()
    index = 0
    while index + 1 < len(lines):
        header = _table_cells(lines[index])
        separator = _table_cells(lines[index + 1])
        if (
            header is None
            or separator is None
            or len(separator) != len(header)
            or not all(_SEPARATOR_CELL_RE.fullmatch(cell.replace(" ", "")) for cell in separator)
        ):
            index += 1
            continue
        rows: list[tuple[str, ...]] = []
        index += 2
        while index < len(lines) and (row := _table_cells(lines[index])) is not None:
            rows.append(row)
            index += 1
        found.append(Table(header=header, rows=tuple(rows)))
    return found
