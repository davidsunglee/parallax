"""Parse the normative module-dependency graph and assert it is a legal DAG.

Three modes:

* **DAG check** (default) — validate the graph in ``modules.md``::

      uv run python -m reference_harness.dep_graph_check core/spec/modules.md

* **Coverage gate** (``--coverage``) — the DAG check **plus** assert every
  ``active`` module whose coverage source is ``cases`` has at least one
  compatibility fixture tagged to it, **plus** assert no active module depends on
  a deferred one::

      uv run python -m reference_harness.dep_graph_check --coverage core/spec core/compatibility

* **Profile gate** (``--profile``) — assert every Conformance Slice's tagged
  cases are consistent with its canonical ``describe`` claim embedded in
  ``slices.md`` (one fenced json claim per slice), and that no case carries a
  slice tag with no claim::

      uv run python -m reference_harness.dep_graph_check --profile core/spec core/compatibility

The machine-readable source of truth for the graph is the fenced
```` ```dependency-graph ```` block in ``modules.md``. Each line is an edge
``A --> B`` meaning "A depends on B". Module identifiers are canonical
``m-<slug>`` tokens (grammar ``^m-[a-z0-9]+(-[a-z0-9]+)*$``); the same token form
appears in fixture ``tags``. The DAG check asserts:

* every edge names two well-formed module slugs;
* the graph is a **directed acyclic graph** (no cycles);
* edge direction is **legal** — an edge must not point "upward" against the
  layering (surfaced as the acyclicity property).

The **coverage gate** reads the module catalog table from ``modules.md`` and
asserts each ``active`` / ``cases`` module has fixture coverage, measured against
the ``tags`` of every fixture under ``core/compatibility/`` (cases *and*
benchmarks). ``deferred`` modules and ``contract``-covered modules
(``m-db-port``) are excluded from the gate by construction.
"""

from __future__ import annotations

import json
import re
import sys
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any

import yaml

from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.statements import case_dialects

_FENCE_RE = re.compile(r"```dependency-graph\n(.*?)```", re.DOTALL)
# The canonical module-slug body. Anchored below as the edge/fixture-tag pattern;
# other modules wrap it in word boundaries to extract slugs from prose.
MODULE_SLUG = r"m-[a-z0-9]+(?:-[a-z0-9]+)*"
_EDGE_RE = re.compile(rf"^\s*({MODULE_SLUG})\s*-->\s*({MODULE_SLUG})\s*$")
_MODULE_RE = re.compile(rf"^{MODULE_SLUG}$")  # doubles as the fixture-tag pattern

# The heading under which the module catalog table lives in modules.md, normalized
# to lower case. The coverage gate parses that table (module | summary | status |
# coverage) instead of a separate config file.
_CATALOG_HEADING = "the module catalog"

# The only legal values of the catalog's status/coverage columns. Parsing rejects
# anything else so a typo (`activ`, `case`) or a column-shifting stray pipe can't
# silently drop a module out of the gated set.
_CATALOG_STATUSES = frozenset({"active", "deferred"})
_CATALOG_COVERAGES = frozenset({"cases", "contract"})

# The case shapes the schema `oneOf` keys on, read directly from each case's
# explicit top-level `shape` field (cases are self-describing; no key-sniffing).
_CASE_SHAPES = frozenset(
    {
        "read",
        "writeSequence",
        "scenario",
        "conflict",
        "error",
        "concurrencySuccess",
        "boundary",
        "edit",
        "rejected",
        "evolution",
    }
)

# The shapes whose observable is reached without a database, and which therefore
# carry no golden SQL at all: a rejected case is refused pre-SQL, and an evolution
# case describes two accepted models without executing anything.
_NO_GOLDEN_SHAPES = frozenset({"rejected", "evolution"})

# A slice is selected by a single well-formed slice tag on each included case;
# the canonical describe claims that declare each slice's boundaries live in
# slices.md, one fenced json block per slice.
SLICE_SLUG = r"slice-[a-z0-9][a-z0-9-]*"
_SLICE_TAG_RE = re.compile(rf"^{SLICE_SLUG}$")

# Every fenced json block in slices.md is a canonical slice claim. The shared
# fence pattern (also used by the language-spec validator) tolerates trailing
# whitespace after the ```json marker so the two extractors cannot silently
# diverge; on the real slices.md and fixtures it matches identically.
JSON_FENCE_RE = re.compile(r"```json\s*\n(.*?)```", re.DOTALL)


class DepGraphFailure(Exception):
    pass


def parse_edges(markdown: str) -> list[tuple[str, str]]:
    """Extract the (depends-on) edges from the dependency-graph fenced block."""
    match = _FENCE_RE.search(markdown)
    if not match:
        raise DepGraphFailure("no ```dependency-graph fenced block found in the spec file")
    edges: list[tuple[str, str]] = []
    for lineno, line in enumerate(match.group(1).splitlines(), start=1):
        if not line.strip():
            continue
        edge = _EDGE_RE.match(line)
        if not edge:
            raise DepGraphFailure(
                f"dependency-graph line {lineno} is not a valid 'A --> B' edge: {line!r}"
            )
        edges.append((edge.group(1), edge.group(2)))
    if not edges:
        raise DepGraphFailure("dependency-graph block declares no edges")
    return edges


def transitive_prerequisites(claimed_modules: set[str], edges: list[tuple[str, str]]) -> list[str]:
    """Modules the claim transitively depends on but does not itself claim.

    Walks the depends-on ``edges`` from every claimed module and returns the
    reachable dependencies that fall outside ``claimed_modules``, sorted.
    """
    dependencies: dict[str, set[str]] = {}
    for module, dependency in edges:
        dependencies.setdefault(module, set()).add(dependency)

    reached: set[str] = set()
    pending = list(claimed_modules)
    while pending:
        module = pending.pop()
        for dependency in dependencies.get(module, set()):
            if dependency not in reached:
                reached.add(dependency)
                pending.append(dependency)
    return sorted(reached - claimed_modules)


def _find_cycle(edges: list[tuple[str, str]]) -> list[str] | None:
    """Return a cycle path if the directed graph has one, else None."""
    adjacency: dict[str, list[str]] = {}
    for src, dst in edges:
        adjacency.setdefault(src, []).append(dst)
        adjacency.setdefault(dst, [])

    WHITE, GRAY, BLACK = 0, 1, 2
    color = dict.fromkeys(adjacency, WHITE)
    stack: list[str] = []

    def visit(node: str) -> list[str] | None:
        color[node] = GRAY
        stack.append(node)
        for neighbor in adjacency[node]:
            if color[neighbor] == GRAY:
                idx = stack.index(neighbor)
                return [*stack[idx:], neighbor]
            if color[neighbor] == WHITE:
                cycle = visit(neighbor)
                if cycle:
                    return cycle
        color[node] = BLACK
        stack.pop()
        return None

    for node in sorted(adjacency):
        if color[node] == WHITE:
            cycle = visit(node)
            if cycle:
                return cycle
    return None


def check(markdown: str) -> list[str]:
    """Validate the graph; return a list of error strings (empty == OK)."""
    errors: list[str] = []
    try:
        edges = parse_edges(markdown)
    except DepGraphFailure as exc:
        return [str(exc)]

    for src, dst in edges:
        if not _MODULE_RE.match(src):
            errors.append(f"unrecognized module on left of edge: {src!r}")
        if not _MODULE_RE.match(dst):
            errors.append(f"unrecognized module on right of edge: {dst!r}")
        if src == dst:
            errors.append(f"self-dependency is illegal: {src} --> {dst}")

    cycle = _find_cycle(edges)
    if cycle:
        errors.append("dependency graph is not a DAG; cycle: " + " --> ".join(cycle))

    return errors


# --- catalog + coverage gate ------------------------------------------------


def parse_catalog(modules_markdown: str) -> dict[str, dict[str, str]]:
    """Return ``{module: {"status", "coverage"}}`` from the catalog table.

    The catalog is a markdown table (``module | summary | status | coverage``)
    under the ``## The module catalog`` heading of ``modules.md``. ``status`` is
    ``active`` or ``deferred``; ``coverage`` is ``cases`` or ``contract``.
    """
    table = _section_table(modules_markdown, _CATALOG_HEADING)
    header = [cell.lower() for cell in next(table, [])]
    catalog: dict[str, dict[str, str]] = {}
    for cells in table:
        row = dict(zip(header, cells, strict=False))
        module = row.get("module", "").strip("` ")
        if not _MODULE_RE.match(module):
            continue
        status = row.get("status", "").strip("` ").lower()
        coverage = row.get("coverage", "").strip("` ").lower()
        if status not in _CATALOG_STATUSES:
            raise DepGraphFailure(
                f"module {module} has unknown status {status!r} in the catalog table "
                f"(expected one of {sorted(_CATALOG_STATUSES)})"
            )
        if coverage not in _CATALOG_COVERAGES:
            raise DepGraphFailure(
                f"module {module} has unknown coverage {coverage!r} in the catalog table "
                f"(expected one of {sorted(_CATALOG_COVERAGES)})"
            )
        catalog[module] = {"status": status, "coverage": coverage}
    if not catalog:
        raise DepGraphFailure(
            f"no module catalog table found under the '## {_CATALOG_HEADING}' heading of modules.md"
        )
    return catalog


def _section_table(markdown: str, heading: str) -> Iterator[list[str]]:
    """Each row's stripped cells of the first table under the ``## heading``
    section (matched case-insensitively): the header row first, then every
    non-separator row."""
    in_section = False
    started = False
    for line in markdown.splitlines():
        section = re.match(r"^##\s+(.*?)\s*$", line)
        if section:
            if started:
                return  # the table's own section has ended
            in_section = section.group(1).strip().lower() == heading
            continue
        if not in_section:
            continue
        stripped = line.strip()
        if not stripped.startswith("|"):
            if started:
                return  # a non-table line after the table ends it
            continue
        cells = [cell.strip() for cell in stripped.strip("|").split("|")]
        if started and all(set(cell) <= set("-: ") for cell in cells):
            continue  # separator row
        started = True
        yield cells


def gated_modules(catalog: dict[str, dict[str, str]]) -> list[str]:
    """The modules the coverage gate enforces: ``active`` with ``cases`` coverage."""
    return sorted(
        module
        for module, meta in catalog.items()
        if meta["status"] == "active" and meta["coverage"] == "cases"
    )


def _fixture_tags(compatibility_root: Path) -> set[str]:
    """Collect the lower-cased ``tags`` of every fixture under compatibility/.

    Scans both ``cases/`` and ``benchmarks/``. A fixture that does not parse to a
    mapping, or that carries no ``tags``, contributes nothing.
    """
    tags: set[str] = set()
    for subdir in ("cases", "benchmarks"):
        root = compatibility_root / subdir
        if not root.is_dir():
            continue
        for path in sorted(root.glob("**/*.yaml")) + sorted(root.glob("**/*.yml")):
            try:
                doc = read_corpus_yaml(path)
            except yaml.YAMLError:
                continue
            if not isinstance(doc, dict):
                continue
            for tag in doc.get("tags", []):
                if isinstance(tag, str):
                    tags.add(tag.strip().lower())
    return tags


def coverage_errors(modules_markdown: str, compatibility_root: Path) -> list[str]:
    """Assert every ``active`` / ``cases`` module has >=1 fixture tagged to it."""
    try:
        catalog = parse_catalog(modules_markdown)
    except DepGraphFailure as exc:
        return [str(exc)]

    fixture_tags = _fixture_tags(compatibility_root)
    if not fixture_tags:
        return [f"no fixture tags discovered under {compatibility_root}"]

    uncovered = [m for m in gated_modules(catalog) if m.lower() not in fixture_tags]
    return [
        f"active module {module} (coverage: cases) has no fixture tagged to it "
        f"(expected at least one fixture with tag {module!r})"
        for module in uncovered
    ]


def active_deferred_edge_errors(modules_markdown: str) -> list[str]:
    """Assert no ``active`` module depends on a ``deferred`` one (a design rule)."""
    try:
        catalog = parse_catalog(modules_markdown)
        edges = parse_edges(modules_markdown)
    except DepGraphFailure as exc:
        return [str(exc)]

    status = {module: meta["status"] for module, meta in catalog.items()}
    return [
        f"active module {src} depends on deferred module {dst} ({src} --> {dst})"
        for src, dst in edges
        if status.get(src) == "active" and status.get(dst) == "deferred"
    ]


def catalog_graph_consistency_errors(modules_markdown: str) -> list[str]:
    """Assert the catalog table and the DAG name the same set of modules.

    The coverage and active->deferred gates both key off the catalog, so a
    module that is edged but not catalogued would slip past them silently (its
    status resolves to ``None``); a module that is catalogued but never edged is
    an orphan the DAG check cannot see. Requiring the two node sets to match
    closes both holes.
    """
    try:
        catalog = set(parse_catalog(modules_markdown))
        edges = parse_edges(modules_markdown)
    except DepGraphFailure as exc:
        return [str(exc)]

    nodes = {node for edge in edges for node in edge}
    return [
        f"module {module} appears in the DAG but not the catalog table"
        for module in sorted(nodes - catalog)
    ] + [
        f"module {module} is catalogued but never appears in the DAG"
        for module in sorted(catalog - nodes)
    ]


# --- authoritative model-formation manifest -------------------------------


_FORMATION_MANIFEST_HEADERS = (
    "owner",
    "rule set",
    "complete owned issue codes",
    "compiler / facet",
    "required modules",
    "required facets",
)
_ISSUE_CODE_BODY = r"[a-z0-9]+(?:-[a-z0-9]+)*"


def _manifest_list(
    cell: str,
    *,
    item_pattern: str,
    item_kind: str,
    owner: str,
) -> tuple[list[str], list[str]]:
    """Parse an exact comma-separated manifest cell or the literal ``none``."""
    if cell == "none":
        return [], []
    values: list[str] = []
    errors: list[str] = []
    for item in cell.split(","):
        item = item.strip()
        match = re.fullmatch(item_pattern, item)
        if match is None:
            errors.append(
                f"formation manifest owner {owner} has invalid {item_kind} declaration {item!r}"
            )
            continue
        values.append(match.group(1))
    duplicates = sorted({value for value in values if values.count(value) > 1})
    for value in duplicates:
        errors.append(
            f"formation manifest owner {owner} declares {item_kind} {value} more than once"
        )
    return values, errors


def _formation_manifest_rows(manifest_markdown: str) -> list[dict[str, str]]:
    """Parse the normative formation manifest table from m-model-formation."""
    table = _section_table(manifest_markdown, "authoritative formation manifest")
    header = [cell.lower() for cell in next(table, [])]
    if header and tuple(header) != _FORMATION_MANIFEST_HEADERS:
        raise DepGraphFailure(
            "formation manifest columns must be exactly: " + ", ".join(_FORMATION_MANIFEST_HEADERS)
        )
    rows: list[dict[str, str]] = []
    for cells in table:
        if len(cells) != len(header):
            raise DepGraphFailure(
                f"formation manifest row has {len(cells)} cells; expected {len(header)}"
            )
        rows.append(dict(zip(header, cells, strict=True)))
    if not rows:
        raise DepGraphFailure(
            "no formation manifest table found under '## Authoritative formation manifest'"
        )
    return rows


def formation_manifest_errors(modules_markdown: str, manifest_markdown: str) -> list[str]:
    """Check every manifest column and its catalog/DAG consistency."""
    try:
        catalog = parse_catalog(modules_markdown)
        edges = set(parse_edges(modules_markdown))
        rows = _formation_manifest_rows(manifest_markdown)
    except DepGraphFailure as exc:
        return [str(exc)]

    errors: list[str] = []
    owners: set[str] = set()
    issue_owners: dict[str, str] = {}
    facet_owners: dict[str, str] = {}
    manifest_entries: list[tuple[str, set[str]]] = []
    metadata_compiler_owners: list[str] = []
    for row in rows:
        owner_match = re.fullmatch(rf"`({MODULE_SLUG})`", row["owner"])
        if owner_match is None:
            errors.append(f"formation manifest row has invalid owner cell {row.get('owner')!r}")
            continue
        owner = owner_match.group(1)
        if owner in owners:
            errors.append(f"formation manifest owner {owner} appears more than once")
        owners.add(owner)
        errors.extend(_manifest_owner_catalog_errors(owner, catalog))
        rule_set_kind, rule_set_errors = _manifest_rule_set(owner, row["rule set"])
        errors.extend(rule_set_errors)
        errors.extend(
            _manifest_issue_code_errors(
                owner, row["complete owned issue codes"], rule_set_kind, issue_owners
            )
        )
        if row["compiler / facet"] == _METADATA_COMPILER_DECLARATION:
            metadata_compiler_owners.append(owner)
        errors.extend(_manifest_compiler_facet_errors(owner, row["compiler / facet"], facet_owners))
        required_facets, requirement_errors = _manifest_requirements(owner, row, catalog, edges)
        errors.extend(requirement_errors)
        manifest_entries.append((owner, required_facets))

    if metadata_compiler_owners != ["m-metamodel"]:
        errors.append(
            "formation manifest must declare exactly one mandatory Metadata Compiler owned by "
            "m-metamodel"
        )

    errors.extend(_required_facet_errors(manifest_entries, facet_owners))
    return errors


def _required_facet_errors(
    manifest_entries: Sequence[tuple[str, set[str]]], facet_owners: Mapping[str, str]
) -> list[str]:
    """Every required facet is declared, and by the module it is named for."""
    errors: list[str] = []
    for owner, required_facets in manifest_entries:
        for facet_owner in sorted(required_facets):
            declaring_owner = facet_owners.get(facet_owner)
            if declaring_owner is None:
                errors.append(
                    f"formation manifest owner {owner} requires undeclared facet {facet_owner}"
                )
            elif declaring_owner != facet_owner:
                errors.append(
                    f"formation manifest owner {owner} requires facet {facet_owner}, but it is "
                    f"declared by {declaring_owner}"
                )
    return errors


_FIXED_RESOLVER_DECLARATION = "fixed resolver, not a supplied Rule Set"
_METADATA_COMPILER_DECLARATION = "mandatory Metadata Compiler; no facet"


def _manifest_owner_catalog_errors(
    owner: str, catalog: Mapping[str, Mapping[str, str]]
) -> list[str]:
    if owner not in catalog:
        return [f"formation manifest owner {owner} is absent from the module catalog"]
    if catalog[owner]["status"] != "active":
        return [f"formation manifest owner {owner} is not active in the module catalog"]
    return []


def _manifest_rule_set(owner: str, rule_set: str) -> tuple[str, list[str]]:
    errors: list[str] = []
    rule_set_kind = "none" if rule_set == "none" or rule_set.startswith("none; ") else rule_set
    if rule_set_kind not in {"required", "none", _FIXED_RESOLVER_DECLARATION}:
        errors.append(
            f"formation manifest owner {owner} has invalid Rule Set declaration {rule_set!r}"
        )
    if rule_set_kind == _FIXED_RESOLVER_DECLARATION and owner != "m-metamodel":
        errors.append(
            f"formation manifest owner {owner} declares the fixed resolver owned by m-metamodel"
        )
    return rule_set_kind, errors


def _manifest_issue_code_errors(
    owner: str, cell: str, rule_set_kind: str, issue_owners: dict[str, str]
) -> list[str]:
    """Check an owner's Issue Codes, claiming each unclaimed one in *issue_owners*."""
    issue_codes, errors = _manifest_list(
        cell,
        item_pattern=rf"`({_ISSUE_CODE_BODY})`",
        item_kind="Issue Code",
        owner=owner,
    )
    if rule_set_kind == "none" and issue_codes:
        errors.append(
            f"formation manifest owner {owner} has no Rule Set but declares owned Issue Codes"
        )
    expected_issue_prefix = owner.removeprefix("m-") + "-"
    for issue_code in issue_codes:
        if not issue_code.startswith(expected_issue_prefix):
            errors.append(f"formation manifest Issue Code {issue_code} is not owned by {owner}")
        previous_owner = issue_owners.setdefault(issue_code, owner)
        if previous_owner != owner:
            errors.append(
                f"formation manifest Issue Code {issue_code} is owned by both "
                f"{previous_owner} and {owner}"
            )
    return errors


def _manifest_compiler_facet_errors(
    owner: str, compiler_facet: str, facet_owners: dict[str, str]
) -> list[str]:
    """Check a compiler/facet cell, claiming a declared facet key in *facet_owners*."""
    if compiler_facet == _METADATA_COMPILER_DECLARATION:
        if owner != "m-metamodel":
            return [
                f"formation manifest owner {owner} declares the Metadata Compiler owned by "
                "m-metamodel"
            ]
        return []
    if compiler_facet == "none" or compiler_facet.startswith("none; "):
        return []
    facet_match = re.fullmatch(
        rf"`([A-Z][A-Za-z0-9]*Facet)` under `FacetKey\(({MODULE_SLUG})\)`",
        compiler_facet,
    )
    if facet_match is None:
        return [
            f"formation manifest owner {owner} has invalid compiler/facet declaration "
            f"{compiler_facet!r}"
        ]
    errors: list[str] = []
    declared_facet_owner = facet_match.group(2)
    if declared_facet_owner != owner:
        errors.append(
            f"formation manifest owner {owner} declares facet key owned by {declared_facet_owner}"
        )
    previous_owner = facet_owners.setdefault(declared_facet_owner, owner)
    if previous_owner != owner:
        errors.append(
            f"formation manifest facet {declared_facet_owner} is declared by both "
            f"{previous_owner} and {owner}"
        )
    return errors


def _manifest_requirements(
    owner: str,
    row: Mapping[str, str],
    catalog: Mapping[str, Mapping[str, str]],
    edges: set[tuple[str, str]],
) -> tuple[set[str], list[str]]:
    """Return an owner's required facets and the errors in its requirement cells."""
    required_module_values, errors = _manifest_list(
        row["required modules"],
        item_pattern=rf"`({MODULE_SLUG})`",
        item_kind="required module",
        owner=owner,
    )
    required_modules = set(required_module_values)
    for dependency in sorted(required_modules):
        if dependency not in catalog:
            errors.append(
                f"formation manifest required module {dependency} is absent from the catalog"
            )
        if (owner, dependency) not in edges:
            errors.append(
                f"formation manifest requires missing direct edge {owner} --> {dependency}"
            )

    required_facet_values, cell_errors = _manifest_list(
        row["required facets"],
        item_pattern=rf"`FacetKey\(({MODULE_SLUG})\)`",
        item_kind="required facet",
        owner=owner,
    )
    errors.extend(cell_errors)
    required_facets = set(required_facet_values)
    for facet_owner in sorted(required_facets - required_modules):
        errors.append(
            f"formation manifest owner {owner} requires facet {facet_owner} "
            f"without requiring its module"
        )
    return required_facets, errors


# --- profile (conformance-slice) consistency gate --------------------------


def parse_profile_envelopes(claim_markdown: str) -> dict[str, dict]:
    """Return ``{slice_tag: describe_envelope}`` for every claim in ``slices.md``.

    Every fenced ```` ```json ```` block in ``slices.md`` is a canonical slice
    ``describe`` claim — the single source of truth for one Conformance Slice.
    A claim is keyed by its ``capabilities.caseTags.include``, which MUST be
    exactly one well-formed ``slice-*`` tag; two claims MUST NOT name the same
    slice tag.
    """
    blocks = JSON_FENCE_RE.findall(claim_markdown)
    if not blocks:
        raise DepGraphFailure("no ```json slice claim found in slices.md")
    claims: dict[str, dict] = {}
    for index, block in enumerate(blocks, start=1):
        try:
            claim = json.loads(block)
        except json.JSONDecodeError as exc:
            raise DepGraphFailure(f"slice claim #{index} is not valid JSON: {exc}") from exc
        capabilities = claim.get("capabilities")
        if not isinstance(capabilities, dict):
            raise DepGraphFailure(f"slice claim #{index} has no 'capabilities' object")
        case_tags = capabilities.get("caseTags")
        include = case_tags.get("include") if isinstance(case_tags, dict) else None
        if (
            not isinstance(include, list)
            or len(include) != 1
            or not isinstance(include[0], str)
            or not _SLICE_TAG_RE.match(include[0])
        ):
            raise DepGraphFailure(
                f"slice claim #{index}: caseTags.include must be exactly one "
                f"well-formed slice tag (^slice-…$), got {include!r}"
            )
        slice_tag = include[0]
        if slice_tag in claims:
            raise DepGraphFailure(f"two slice claims name the same tag {slice_tag!r}")
        claims[slice_tag] = claim
    return claims


def parse_profile_claims(claim_markdown: str) -> dict[str, dict]:
    """Return ``{slice_tag: capabilities}`` for every claim in ``slices.md``."""
    return {
        slice_tag: envelope["capabilities"]
        for slice_tag, envelope in parse_profile_envelopes(claim_markdown).items()
    }


def _case_shape(doc: dict) -> str | None:
    """Read the explicit ``shape`` discriminator, validated against the enum.

    Cases are self-describing: the top-level ``shape`` field names one of the eleven
    shapes the schema ``oneOf`` keys on. This reads it directly instead of sniffing
    which keys happen to be present, and returns ``None`` if the field is missing or
    names no known shape.
    """
    shape = doc.get("shape")
    return shape if shape in _CASE_SHAPES else None


def _entries_have_postgres(entries: object) -> bool:
    """Whether any golden statement entry in *entries* carries a ``postgres`` sql text."""
    if not isinstance(entries, list):
        return False
    for entry in entries:
        if not isinstance(entry, dict):
            continue
        sql = entry.get("sql")
        if isinstance(sql, dict) and "postgres" in sql:
            return True
    return False


def _has_postgres_golden(doc: dict, shape: str) -> bool:
    """Whether a case carries Postgres golden SQL, shape-aware.

    read / writeSequence carry golden SQL at ``then.statements``; a conflict
    carries it only per attempt, a scenario only per step, and an error/read-lock
    choreography per concurrency-round node. A case satisfies the gate when *some*
    Postgres golden is present in the statement entries where its shape puts it.
    """
    raw_when = doc.get("when")
    when = raw_when if isinstance(raw_when, dict) else {}
    raw_then = doc.get("then")
    then = raw_then if isinstance(raw_then, dict) else {}

    if shape not in _GOLDEN_STEP_SEQUENCES and _entries_have_postgres(then.get("statements")):
        return True
    return any(
        _entries_have_postgres(step.get("statements")) for step in _golden_steps(when, shape)
    )


# The `when` step sequence each shape carries per-step golden SQL in.
_GOLDEN_STEP_SEQUENCES = {"scenario": "scenario", "conflict": "attempts"}


def _golden_steps(when: dict, shape: str) -> Iterator[dict]:
    """Each step carrying its own golden SQL: every concurrency-round node, then
    each step of the shape's own step sequence."""
    concurrency = when.get("concurrency")
    rounds = concurrency.get("rounds", []) if isinstance(concurrency, dict) else []
    for rnd in rounds:
        if not isinstance(rnd, dict):
            continue
        for node in ("A", "B"):
            step = rnd.get(node)
            if isinstance(step, dict):
                yield step
    sequence = _GOLDEN_STEP_SEQUENCES.get(shape)
    steps = when.get(sequence, []) if sequence is not None else []
    for step in steps or []:
        if isinstance(step, dict):
            yield step


def load_cases(compatibility_root: Path) -> list[tuple[Path, dict]]:
    """Load (path, doc) for every ``cases/`` fixture.

    Benchmarks are intentionally ignored — a slice is a subset of ``cases/``.
    """
    cases_dir = compatibility_root / "cases"
    loaded: list[tuple[Path, dict]] = []
    if not cases_dir.is_dir():
        return loaded
    paths = sorted(cases_dir.glob("**/*.yaml")) + sorted(cases_dir.glob("**/*.yml"))
    for path in sorted(set(paths)):
        try:
            doc = read_corpus_yaml(path)
        except yaml.YAMLError:
            continue
        if not isinstance(doc, dict):
            continue
        loaded.append((path, doc))
    return loaded


def claims_case(capabilities: Mapping[str, Any], doc: dict) -> bool:
    """Whether a claim's dialect, shape, module and tag filters all admit *doc*."""
    tags = set(_string_tags(doc))
    dialects = case_dialects(doc)
    case_tags = capabilities.get("caseTags", {})
    include = case_tags.get("include")
    return (
        (dialects is None or not dialects.isdisjoint(capabilities["dialects"]))
        and doc.get("shape") in capabilities["caseShapes"]
        and {tag for tag in tags if _MODULE_RE.match(tag)} <= set(capabilities["modules"])
        and (include is None or not tags.isdisjoint(include))
        and tags.isdisjoint(case_tags.get("exclude", []))
    )


def _claim_errors(slice_tag: str, capabilities: dict, cases: list[tuple[Path, dict]]) -> list[str]:
    """One slice's forward/reverse consistency errors (empty == consistent)."""
    errors: list[str] = []
    claim_modules = {m for m in capabilities.get("modules", []) if isinstance(m, str)}
    claim_shapes = {s for s in capabilities.get("caseShapes", []) if isinstance(s, str)}
    case_tags = capabilities.get("caseTags", {})
    claim_exclude = {t for t in case_tags.get("exclude", []) if isinstance(t, str)}

    tagged = [(path, doc, tags) for path, doc in cases if slice_tag in (tags := _string_tags(doc))]

    # forward: every claimed module is carried by at least one tagged case.
    covered_modules = {tag for _path, _doc, tags in tagged for tag in tags if _MODULE_RE.match(tag)}
    for module in sorted(claim_modules):
        if module not in covered_modules:
            errors.append(
                f"[{slice_tag}] slice claims module {module!r} but no tagged case carries it"
            )

    # reverse: every tagged case stays inside the claim.
    for path, doc, tags in tagged:
        errors.extend(
            _tagged_case_errors(
                f"[{slice_tag}] {path.name}",
                doc,
                tags,
                modules=claim_modules,
                shapes=claim_shapes,
                exclude=claim_exclude,
            )
        )

    return errors


def _string_tags(doc: dict) -> list[str]:
    return [tag for tag in doc.get("tags", []) if isinstance(tag, str)]


def _tagged_case_errors(
    name: str,
    doc: dict,
    tags: list[str],
    *,
    modules: set[str],
    shapes: set[str],
    exclude: set[str],
) -> list[str]:
    """One tagged case's drift outside its slice claim."""
    errors: list[str] = []
    shape = _case_shape(doc)
    if shape is None:
        errors.append(f"{name}: tagged case has no recognizable shape")
    elif shape not in shapes:
        errors.append(
            f"{name}: shape {shape!r} is outside the slice claim (allowed: {sorted(shapes)})"
        )

    for tag in tags:
        if _MODULE_RE.match(tag) and tag not in modules:
            errors.append(f"{name}: carries module tag {tag!r} not in the slice claim")

    # An api-conformance-lane case (every boundary and edit case, plus the
    # read-lock matrix reads) is NOT executed by the harness, so it need not carry a
    # Postgres golden — its observable is proven by the language's API
    # Conformance Suite. A `rejected` case asserts a pre-SQL refusal (it never
    # reaches SQL), and an `evolution` case asserts a pure description of two
    # accepted models, so neither reaches a database and neither carries a
    # golden. A state-graded scenario states the rows its writes leave rather
    # than the statements that leave them, so it carries none either, and a read
    # of a position with no concrete subtype states that it issues none. Every
    # other harness-lane case must carry one.
    then = doc.get("then")
    if (
        shape is not None
        and shape not in _NO_GOLDEN_SHAPES
        and doc.get("lane") != "api-conformance"
        and doc.get("grading") != "state"
        and not (shape == "read" and isinstance(then, dict) and then.get("statements") == [])
        and not _has_postgres_golden(doc, shape)
    ):
        errors.append(f"{name}: tagged case has no Postgres golden SQL")

    if exclude:
        offending = sorted(set(tags) & exclude)
        if offending:
            errors.append(f"{name}: carries excluded slice tag(s) {offending}")
    return errors


def profile_errors(
    claim_markdown: str,
    compatibility_root: Path,
    cases: list[tuple[Path, dict]] | None = None,
) -> list[str]:
    """Assert every slice's tagged cases are consistent with its claim.

    Parse the declared claims (one fenced json block per slice in ``slices.md``),
    scan ``cases/``, diff, and return one error per inconsistency (empty ==
    consistent). Per claim the gate checks both directions:

    * **forward (completeness)** — every module the claim lists has at least one
      tagged case carrying that module tag;
    * **reverse (no drift), per tagged case** — its shape is in the claim's
      ``caseShapes``; every module slug tag on it is in the claim's ``modules``; it
      carries a Postgres golden (shape-aware); and if the claim lists
      ``caseTags.exclude``, the case carries none of those tags.

    Additionally, a case carrying a ``slice-*`` tag with **no** claim in
    ``slices.md`` is an error — a slice cannot exist as tags alone.
    """
    try:
        claims = parse_profile_claims(claim_markdown)
    except DepGraphFailure as exc:
        return [str(exc)]
    loaded = cases if cases is not None else load_cases(compatibility_root)
    return _profile_errors_from(claims, loaded)


def _profile_errors_from(claims: dict[str, dict], cases: list[tuple[Path, dict]]) -> list[str]:
    """The profile checks over already-parsed claims and already-loaded cases."""
    errors: list[str] = []

    for path, doc in cases:
        for tag in doc.get("tags", []):
            if isinstance(tag, str) and _SLICE_TAG_RE.match(tag) and tag not in claims:
                errors.append(f"{path.name}: carries slice tag {tag!r} with no claim in slices.md")

    for slice_tag, capabilities in claims.items():
        errors += _claim_errors(slice_tag, capabilities, cases)

    return errors


def run_dag_check(spec_path: Path) -> int:
    markdown = spec_path.read_text(encoding="utf-8")
    errors = check(markdown)
    if errors:
        print(
            f"dependency-graph check FAILED ({len(errors)} problem(s)):",
            file=sys.stderr,
        )
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1

    edges = parse_edges(markdown)
    modules = sorted({m for edge in edges for m in edge})
    print(
        f"dependency-graph OK: DAG with legal directions "
        f"({len(modules)} modules, {len(edges)} edges)"
    )
    return 0


def run_coverage(spec_dir: Path, compatibility_root: Path) -> int:
    graph_path = spec_dir / "modules.md"
    if not graph_path.is_file():
        print(f"not a file: {graph_path}", file=sys.stderr)
        return 2
    if not compatibility_root.is_dir():
        print(f"not a directory: {compatibility_root}", file=sys.stderr)
        return 2

    # The coverage gate runs ON TOP OF the DAG check.
    dag_rc = run_dag_check(graph_path)

    modules_markdown = graph_path.read_text(encoding="utf-8")
    errors = catalog_graph_consistency_errors(modules_markdown)
    errors += coverage_errors(modules_markdown, compatibility_root)
    errors += active_deferred_edge_errors(modules_markdown)
    manifest_path = spec_dir / "m-model-formation.md"
    if not manifest_path.is_file():
        errors.append(f"not a file: {manifest_path}")
    else:
        errors += formation_manifest_errors(
            modules_markdown, manifest_path.read_text(encoding="utf-8")
        )
    # A catalog parse failure surfaces from each gate; collapse the repeats.
    errors = list(dict.fromkeys(errors))
    if errors:
        print(
            f"coverage gate FAILED ({len(errors)} problem(s)):",
            file=sys.stderr,
        )
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1 if dag_rc == 0 else dag_rc

    catalog = parse_catalog(modules_markdown)
    gated = gated_modules(catalog)
    print(
        f"coverage gate OK: every active/cases module is covered "
        f"({len(gated)} of {len(catalog)} catalog module(s)); "
        f"no active module depends on a deferred one; formation manifest matches catalog and DAG"
    )
    return dag_rc


def run_profile(spec_dir: Path, compatibility_root: Path) -> int:
    claim_path = spec_dir / "slices.md"
    if not claim_path.is_file():
        print(f"not a file: {claim_path}", file=sys.stderr)
        return 2
    if not compatibility_root.is_dir():
        print(f"not a directory: {compatibility_root}", file=sys.stderr)
        return 2

    claim_markdown = claim_path.read_text(encoding="utf-8")
    claims: dict[str, dict] = {}
    cases: list[tuple[Path, dict]] = []
    try:
        claims = parse_profile_claims(claim_markdown)
    except DepGraphFailure as exc:
        errors = [str(exc)]
    else:
        cases = load_cases(compatibility_root)
        errors = _profile_errors_from(claims, cases)
    if errors:
        print(
            f"profile gate FAILED ({len(errors)} inconsistency(ies)):",
            file=sys.stderr,
        )
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1

    counts = {
        slice_tag: sum(
            1
            for _path, doc in cases
            if slice_tag in [t for t in doc.get("tags", []) if isinstance(t, str)]
        )
        for slice_tag in claims
    }
    summary = ", ".join(f"{tag!r}: {count} tagged case(s)" for tag, count in counts.items())
    print(f"profile gate OK: every slice is consistent with its claim ({summary})")
    return 0


def main(argv: list[str]) -> int:
    if argv and argv[0] == "--coverage":
        rest = argv[1:]
        if len(rest) != 2:
            print(
                "usage: python -m reference_harness.dep_graph_check --coverage "
                "<spec-dir> <compatibility-dir>",
                file=sys.stderr,
            )
            return 2
        return run_coverage(Path(rest[0]), Path(rest[1]))

    if argv and argv[0] == "--profile":
        rest = argv[1:]
        if len(rest) != 2:
            print(
                "usage: python -m reference_harness.dep_graph_check --profile "
                "<spec-dir> <compatibility-dir>",
                file=sys.stderr,
            )
            return 2
        return run_profile(Path(rest[0]), Path(rest[1]))

    if len(argv) != 1:
        print(
            "usage: python -m reference_harness.dep_graph_check "
            "<modules.md>\n"
            "   or: python -m reference_harness.dep_graph_check --coverage "
            "<spec-dir> <compatibility-dir>\n"
            "   or: python -m reference_harness.dep_graph_check --profile "
            "<spec-dir> <compatibility-dir>",
            file=sys.stderr,
        )
        return 2
    spec_path = Path(argv[0])
    if not spec_path.is_file():
        print(f"not a file: {spec_path}", file=sys.stderr)
        return 2
    return run_dag_check(spec_path)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
