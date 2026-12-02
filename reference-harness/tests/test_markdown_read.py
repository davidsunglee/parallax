"""The body a heading owns, as the prose-vocabulary checks read it."""

from __future__ import annotations

from reference_harness.markdown_read import Table, heading_section, tables

_DOCUMENT = """\
# Title

Preamble.

## Rejected cases

- `rule-one` — first.

### Model rules

Nested body.

## Rejected cases, again

Later body.
"""


def test_heading_section_is_the_first_matching_heading_up_to_the_next_heading() -> None:
    assert heading_section(_DOCUMENT, "Rejected cases") == "\n\n- `rule-one` — first.\n\n"


def test_heading_section_runs_to_the_end_of_the_document_after_the_last_heading() -> None:
    assert heading_section(_DOCUMENT, "again") == "\n\nLater body.\n"


def test_heading_section_is_absent_when_no_heading_contains_the_marker() -> None:
    assert heading_section(_DOCUMENT, "Preamble") is None


_TABLES = """\
Lead-in | with a pipe.

| Name | Meaning |
|---|:---:|
| `one` | first \\| escaped |
| `two` |
Trailing prose.

| Not | a table |
| still not |

| Solo |
| --- |
"""


def test_tables_reads_each_header_and_its_rows_until_the_first_non_row_line() -> None:
    assert tables(_TABLES) == [
        Table(header=("Name", "Meaning"), rows=(("`one`", "first | escaped"), ("`two`",))),
        Table(header=("Solo",), rows=()),
    ]
