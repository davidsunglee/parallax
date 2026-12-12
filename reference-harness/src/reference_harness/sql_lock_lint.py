"""Lock consistency for authored Object Query reads, top-level and per step."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any

from sqlglot import exp
from sqlglot.expressions.core import Expr

from .case import Case, Model, load_model_metadata
from .database_binding import PhysicalTable
from .inheritance import Family, resolve_clamped_narrow
from .references import split_reference
from .sql_canonical import NonCanonicalError
from .sql_join_back import join_back_candidate
from .sql_locked_union import (
    candidate_relation,
    enclosures,
    is_candidate_reference,
    join_back_base,
)
from .sql_tables import physical_table_of
from .temporality import temporal_axes


class _ModelReads:
    def __init__(self, model: Model) -> None:
        self.model = model
        self.family = Family(model.entity_defs)
        self.entities = {entity.canonical_name: entity for entity in model.entities}
        self.optimistic = {
            name: bool(temporal_axes(entity.runtime_facts))
            or any(attribute.get("optimisticLocking") for attribute in entity.attributes)
            for name, entity in self.entities.items()
        }
        self.positions: dict[tuple[str, tuple[str, ...] | None], tuple[str, ...]] = {}
        self.hops: dict[tuple[str, tuple[str, ...] | None], tuple[str, ...]] = {}

    def position(self, target: str, narrow: list[str] | None) -> tuple[str, ...]:
        key = (target, None if narrow is None else tuple(narrow))
        if key not in self.positions:
            names = self.family.effective_concrete_set(target)
            if narrow is not None:
                names = resolve_clamped_narrow(self.family, names, narrow)
            self.positions[key] = tuple(self.family.defs.canonical_key(name) for name in names)
        return self.positions[key]

    def hop(self, segment: dict[str, Any]) -> tuple[str, ...]:
        reference = segment["rel"]
        narrow = segment.get("narrowTo")
        key = (reference, None if narrow is None else tuple(narrow))
        if key not in self.hops:
            owner, path = split_reference(reference)
            if owner is None or len(path) != 1:
                raise ValueError(f"unresolved include {reference!r}")
            entity = self.entities[self.family.defs.canonical_key(owner)]
            relationships = [rel for rel in entity.relationship_metadata if rel["name"] == path[0]]
            if len(relationships) != 1:
                raise ValueError(f"unresolved include {reference!r}")
            target = relationships[0]["join"]["target"]["entity"]
            self.hops[key] = self.position(target, narrow)
        return self.hops[key]

    def candidates(self, query: dict[str, Any]) -> frozenset[str]:
        names = set(self.position(query["target"], query.get("narrowTo")))
        for include in query.get("includes", []):
            for segment in include["segments"]:
                names.update(self.hop(segment))
        return frozenset(names)


class LockConsistency:
    """Per-traversal metadata indices for authored Object Query read validation."""

    def __init__(self, compatibility_root: Path) -> None:
        self.root = compatibility_root
        self.models: dict[Path, _ModelReads] = {}

    def read(self, raw: dict[str, Any], step: dict[str, Any], sequence: str) -> ReadLocks | None:
        """The lock expectation of one scenario step's read, if it emits SQL."""
        if sequence not in ("scenario",) or "objectQuery" not in step:
            return None
        # A statementless or refused read emits nothing for this rule to grade.
        if not step.get("statements"):
            return None
        metadata = self._metadata(raw)
        case = Case(Path(""), raw, metadata.model)
        preference = None
        if sequence == "scenario" and isinstance(step.get("uow"), str):
            preference = case.concurrency_mode
        return _read_locks(metadata, case, step["objectQuery"], preference)

    def top_level_read(self, raw: dict[str, Any]) -> ReadLocks | None:
        """The lock expectation of a case's ``when.objectQuery`` graded by ``then.statements``.

        The ``when.uow`` block's presence opens the outer invocation, so an empty
        block participates under the resolved preference; its absence is a
        standalone read, and a read-only invocation resolves no preference.
        """
        when = raw.get("when")
        then = raw.get("then")
        if not isinstance(when, dict) or "objectQuery" not in when:
            return None
        if not isinstance(then, dict) or not then.get("statements"):
            return None
        metadata = self._metadata(raw)
        case = Case(Path(""), raw, metadata.model)
        uow = when.get("uow")
        preference = None
        if isinstance(uow, dict) and uow.get("accessMode") != "read-only":
            preference = case.concurrency_mode
        return _read_locks(metadata, case, when["objectQuery"], preference)

    def _metadata(self, raw: dict[str, Any]) -> _ModelReads:
        model_rel = raw["model"]
        model_path = (self.root / model_rel).resolve()
        if model_path not in self.models:
            self.models[model_path] = _ModelReads(load_model_metadata(self.root, model_rel))
        return self.models[model_path]


def _read_locks(
    metadata: _ModelReads, case: Case, query: dict[str, Any], preference: str | None
) -> ReadLocks:
    try:
        return ReadLocks(metadata, case, metadata.candidates(query), preference)
    except (KeyError, ValueError) as exc:
        return ReadLocks(metadata, case, frozenset(), preference, str(exc))


@dataclass(frozen=True)
class ReadLocks:
    metadata: _ModelReads
    case: Case
    candidates: frozenset[str]
    preference: str | None
    mapping_error: str | None = None

    def _placed(self, dialect: str) -> dict[PhysicalTable, set[str]]:
        """Each candidate Entity under the physical table *dialect*'s case
        binding places its rows in."""
        tables: dict[PhysicalTable, set[str]] = {}
        for name in sorted(self.candidates):
            tables.setdefault(self.case.entity_table(name, dialect), set()).add(name)
        return tables

    def _required(self, tree: Expr, dialect: str) -> tuple[bool, set[PhysicalTable]]:
        if self.mapping_error:
            raise ValueError(self.mapping_error)
        placed = self._placed(dialect)
        tables = _read_tables(
            tree,
            candidate=join_back_candidate(tree, dialect, self.case)
            if isinstance(tree, exp.Select)
            else None,
        )
        names: set[str] = set()
        for table in sorted(tables, key=lambda table: (table.qualifier, table.name)):
            matches = placed.get(table, set())
            if not matches:
                raise ValueError(f"table {table!r} is outside the authored root/includes")
            # TPH variants share a canonical family position and strategy.
            roots = {self.metadata.family.root_of(name) for name in matches}
            if len(roots) != 1:
                raise ValueError(f"table {table!r} maps to competing entities {sorted(matches)}")
            names.update(matches)
        strategies = {
            self.preference is not None
            and (self.preference == "locking" or not self.metadata.optimistic[name])
            for name in names
        }
        if len(strategies) != 1:
            raise ValueError(f"incompatible strategies for {sorted(names)}")
        if len({self.metadata.family.root_of(name) for name in names}) != 1:
            raise ValueError(f"read spans unrelated entity positions {sorted(names)}")
        return strategies.pop(), tables

    def check(self, tree: Expr, text: str, dialect: str) -> str | None:
        """Return a diagnostic for the borrowed, unmodified parse tree, or None."""
        try:
            required, tables = self._required(tree, dialect)
        except ValueError as exc:
            return f"lock consistency: cannot map emitted read unambiguously: {exc}"
        locks = list(tree.find_all(exp.Lock))
        if not required:
            return (
                "lock consistency: forbidden lock on nonparticipating/optimistic read"
                if locks
                else None
            )
        suffix = {"postgres": "for share of t0", "mariadb": "lock in share mode"}[dialect]
        if not locks:
            return f"lock consistency: missing required {suffix!r}"
        expected = exp.Lock(update=False)
        if dialect == "postgres":
            expected.set("expressions", [exp.Table(this=exp.Identifier(this="t0", quoted=False))])
        enclosed = _locked_union(tree)
        if enclosed is not None:
            return _check_locked_union(tree, enclosed, locks, expected, dialect, tables)
        if (
            len(locks) != 1
            or tree.args.get("locks") != [expected]
            or not text.endswith(" " + suffix)
        ):
            return (
                f"lock consistency: expected only outer suffix {suffix!r} "
                "(flavor, target, placement, spelling)"
            )
        return _check_outer_lock(tree, dialect, tables)


def _check_outer_lock(tree: Expr, dialect: str, tables: set[PhysicalTable]) -> str | None:
    """The one outer lock of a read that is not a locking union locks its physical root."""
    if not isinstance(tree, exp.Select):
        return (
            "lock consistency: a UNION read takes the shared lock inside each branch's "
            "lock enclosure, never on the union (m-sql)"
        )
    if tree.args.get("offset"):
        return (
            "lock consistency: a locking select skips no rows with `offset`, because "
            "its lock would cover them; select the page window in an unlocked "
            "candidate relation and join back to t0"
        )
    sources = _direct_tables(tree)
    if dialect == "mariadb" and len(sources) != 1:
        return "lock consistency: MariaDB shared lock must cover only the physical root"
    if not any(table.alias == "t0" and physical_table_of(table) in tables for table in sources):
        return "lock consistency: required lock must target the outer physical root t0"
    return None


def _locked_union(tree: Expr) -> list[tuple[exp.Select, exp.Select]] | None:
    """The lock enclosures and their branches of a locking union read, else ``None``.

    The union is the statement itself, or the derived table ``u`` an ordered one wraps.
    """
    try:
        if isinstance(tree, exp.Union):
            return enclosures(tree)
        source = tree.args.get("from_")
        relation = source.this if isinstance(source, exp.From) else None
        if (
            isinstance(tree, exp.Select)
            and not tree.args.get("joins")
            and isinstance(relation, exp.Subquery)
            and isinstance(relation.this, exp.Union)
        ):
            return enclosures(relation.this)
    except NonCanonicalError:
        return None
    return None


def _check_locked_union(
    tree: Expr,
    enclosed: list[tuple[exp.Select, exp.Select]],
    locks: list[exp.Lock],
    expected: exp.Lock,
    dialect: str,
    tables: set[PhysicalTable],
) -> str | None:
    """Each branch locks its own rows inside its enclosure, and nothing else locks.

    m-sql *Locking union read*: neither dialect locks a union, so every branch's
    select ends with the shared-row lock on its own ``t0``, and an unlocked candidate
    relation selects a capped read's window, which each branch joins back to.
    """
    branches = [branch for _, branch in enclosed]
    if len(locks) != len(branches) or any(
        branch.args.get("locks") != [expected] for branch in branches
    ):
        return (
            "lock consistency: a locking union takes the shared lock once inside each "
            "branch's enclosure and nowhere else (m-sql)"
        )
    candidate = candidate_relation(tree)
    for index, branch in enumerate(branches):
        if branch.args.get("offset") or branch.args.get("limit"):
            return (
                f"lock consistency: branch {index} caps the rows it locks; a capped locking "
                "union selects its window in the unlocked candidate relation `p` (m-sql)"
            )
        joined_back = join_back_base(branch) is not None
        if joined_back is not (candidate is not None):
            return (
                f"lock consistency: branch {index} must "
                f"{'join back to' if candidate is not None else 'read its rows without'} "
                "the candidate relation `p` the statement declares (m-sql)"
            )
        sources = [
            table for table in _direct_tables(branch) if not is_candidate_reference(table, tree)
        ]
        if dialect == "mariadb" and len(sources) != 1:
            return "lock consistency: MariaDB shared lock must cover only the branch's own Table"
        if not any(table.alias == "t0" and physical_table_of(table) in tables for table in sources):
            return f"lock consistency: branch {index} must lock its own physical Table as t0"
    return None


def _direct_tables(select: exp.Select) -> list[exp.Table]:
    source = select.args.get("from_")
    nodes = [source.this] if source is not None else []
    nodes.extend(join.this for join in select.args.get("joins", []))
    return [node for node in nodes if isinstance(node, exp.Table)]


def _read_tables(
    tree: Expr, *, branch: bool = False, candidate: exp.Select | None = None
) -> set[PhysicalTable]:
    """The physical tables one emitted read selects from.

    A ``union all`` branch may read its variant's tag-filtered partition of a
    shared table through a derived table, as a table-per-hierarchy document read does,
    and a locking offset page reads its window through an unlocked candidate relation
    it joins back to the same physical root.
    """
    if isinstance(tree, exp.Subquery):
        return _read_tables(tree.this, branch=branch)
    declared = candidate_relation(tree) if tree.parent is None else None
    if declared is not None:
        return _declared_candidate_tables(tree, declared)
    if isinstance(tree, exp.Union) and not tree.args.get("distinct"):
        return _read_tables(tree.this, branch=True) | _read_tables(tree.expression, branch=True)
    if isinstance(tree, exp.Select):
        source = tree.args.get("from_")
        base = join_back_base(tree)
        if base is not None:
            return {physical_table_of(base)}
        if source is not None and isinstance(source.this, exp.Table):
            return {physical_table_of(source.this)}
        if source is not None and isinstance(source.this, exp.Subquery):
            inner = source.this.this
            if branch and isinstance(inner, exp.Select) and not tree.args.get("joins"):
                return _read_tables(inner)
            derived = candidate or (inner if isinstance(inner, exp.Union) else None)
            if derived is not None:
                return _derived_root_tables(tree, derived)
    raise ValueError(f"unsupported read source {tree.key!r}")


def _declared_candidate_tables(tree: Expr, declared: exp.Select) -> set[PhysicalTable]:
    """The Tables a capped locking union reads, which its candidate relation repeats."""
    body = tree.copy()
    body.set("with_", None)
    tables = _read_tables(body)
    if _read_tables(declared) != tables:
        raise ValueError("a candidate relation reads other Tables than its branches lock")
    return tables


def _derived_root_tables(select: exp.Select, derived: Expr) -> set[PhysicalTable]:
    """The tables a derived relation reads, which any base row it joins back to repeats.

    A locking offset page always joins its candidate relation back to its root; a
    wrapped union joins back only where it locks.
    """
    tables = _read_tables(derived)
    joined = {physical_table_of(table) for table in _direct_tables(select)}
    if (joined or isinstance(derived, exp.Select)) and joined != tables:
        raise ValueError("a derived read joins back to a different physical root")
    return tables
