"""Check SQL syntax and bind counts, plus normalization and locks for golden SQL."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

import sqlglot
from sqlglot import exp
from sqlglot.expressions.core import Expr

from ._sql_placeholders import placeholder_count
from .corpus_yaml import read_corpus_yaml
from .sql_canonical import sqlglot_dialect
from .sql_lock_lint import LockConsistency, ReadLocks
from .sql_normalize import normalize
from .statements import statement_groups


def lint_tree(compatibility_root: Path) -> list[str]:
    compatibility_root = compatibility_root.resolve()
    errors: list[str] = []
    locks = LockConsistency(compatibility_root)
    cases_dir = compatibility_root / "cases"

    for case_path in sorted(cases_dir.glob("**/*.y*ml")):
        case = read_corpus_yaml(case_path)
        if not isinstance(case, dict):
            continue
        name = case_path.name
        for group in statement_groups(case):
            read_locks = None
            if group.member == "statements":
                read_locks = (
                    locks.top_level_read(case)
                    if group.owner is case.get("then")
                    else locks.read(case, group.owner)
                )
                _lint_reference_sql(
                    group.owner.get("referenceSql"),
                    group.entries,
                    f"{group.path}.referenceSql",
                    name,
                    errors,
                )
            missing_reference = (
                group.owner is case.get("then")
                and case.get("shape") == "read"
                and case.get("lane", "harness") == "harness"
                and "referenceSql" not in group.owner
            )
            _lint_golden(
                group.entries,
                group.location,
                name,
                errors,
                read_locks=read_locks,
                unreferenced_read=case.get("when") if missing_reference else None,
            )
    return errors


def _first_golden_dialect(entries: Any) -> str:
    """The first dialect declared in *entries*' golden ``sql`` maps (or postgres)."""
    if isinstance(entries, list):
        for entry in entries:
            sql = entry.get("sql") if isinstance(entry, dict) else None
            if isinstance(sql, dict) and sql:
                return next(iter(sql))
    return "postgres"


def _lint_reference_sql(
    reference: Any, entries: Any, where: str, name: str, errors: list[str]
) -> None:
    """Parse one top-level or scenario-read naive SQL oracle."""
    if isinstance(reference, str):
        # A plain-string referenceSql is dialect-neutral naive SQL; parse with the
        # first declared golden dialect (or postgres) just to confirm it is valid.
        dialect = _first_golden_dialect(entries)
        try:
            sqlglot.parse_one(reference, read=sqlglot_dialect(dialect))
        except Exception as exc:  # noqa: BLE001
            errors.append(f"case {name}: {where} does not parse: {exc}")
    elif isinstance(reference, dict):
        # A dialect-keyed referenceSql (the structured-document extraction, whose
        # naive spelling itself diverges) — parse EACH dialect's text under its own
        # dialect.
        for dialect, text in reference.items():
            if not isinstance(text, str):
                continue
            try:
                sqlglot.parse_one(text, read=sqlglot_dialect(dialect))
            except Exception as exc:  # noqa: BLE001
                errors.append(f"case {name}: {where}.{dialect} does not parse: {exc}")


def _lint_golden(
    entries: Any,
    where: str,
    name: str,
    errors: list[str],
    *,
    read_locks: ReadLocks | None = None,
    unreferenced_read: dict[str, Any] | None = None,
) -> None:
    """Check syntax and bind counts for all entries and canonical form for golden SQL."""
    if not isinstance(entries, list):
        return
    for index, entry in enumerate(entries):
        if not isinstance(entry, dict):
            continue
        binds = entry.get("binds", [])
        for dialect, text, canonical_required in _entry_texts(entry.get("sql")):
            label = f"{where}[{index}]"
            if canonical_required:
                label += f".{dialect}"
            _lint_statement(
                f"case {name}: {label}",
                text,
                dialect,
                canonical_required=canonical_required,
                bind_count=_bind_count(binds, dialect),
                errors=errors,
                read_locks=read_locks,
                unreferenced_read=unreferenced_read,
            )


def _entry_texts(sql: Any) -> list[tuple[str, str, bool]]:
    """Each ``(dialect, text, canonical_required)`` one entry's ``sql`` states.

    A naive entry's sql is a plain string (parse-only); a golden entry's is a
    dialect-keyed map, each text of which must be canonical.
    """
    if isinstance(sql, str):
        return [("postgres", sql, False)]
    if isinstance(sql, dict):
        return [(d, t, True) for d, t in sql.items() if isinstance(t, str)]
    return []


def _bind_count(binds: Any, dialect: str) -> int:
    """How many binds an entry supplies *dialect*'s statement.

    A dialect-keyed binds map carries a per-dialect list (Postgres per-segment JSON
    keys vs a MariaDB single '$.a.b' path bind), so the ? count is checked against
    THIS dialect's binds; a flat list is shared.
    """
    if isinstance(binds, dict):
        dialect_binds = binds.get(dialect, [])
        return len(dialect_binds) if isinstance(dialect_binds, list) else 0
    return len(binds) if isinstance(binds, list) else 0


def _requires_reference(when: dict[str, Any], tree: Expr) -> bool:
    query = when.get("objectQuery", {})
    if "page" in when or query.get("includes"):
        return True
    if any("history" not in choice for choice in query.get("temporal", {}).values()):
        return True
    if tree.find(exp.Join, exp.Exists, exp.ArrayContainsAll):
        return True
    return any(where.find(exp.Select) is not None for where in tree.find_all(exp.Where))


def _lint_statement(
    subject: str,
    text: str,
    dialect: str,
    *,
    canonical_required: bool,
    bind_count: int,
    errors: list[str],
    read_locks: ReadLocks | None = None,
    unreferenced_read: dict[str, Any] | None = None,
) -> None:
    """One statement text parses, is canonical where required, and carries one
    ``?`` placeholder per bind."""
    try:
        tree = sqlglot.parse_one(text, read=sqlglot_dialect(dialect))
    except Exception as exc:  # noqa: BLE001 - report parse errors as lint
        errors.append(f"{subject} does not parse: {exc}")
        return
    if unreferenced_read is not None and _requires_reference(unreferenced_read, tree):
        errors.append(f"{subject} requires then.referenceSql for a non-trivial read")
    if read_locks is not None:
        failure = read_locks.check(tree, text, dialect)
        if failure:
            errors.append(f"{subject} {failure}")
    if canonical_required:
        try:
            canonical = normalize(text, dialect)
        except Exception as exc:  # noqa: BLE001
            errors.append(f"{subject} could not be normalized: {exc}")
            return
        if canonical != text:
            errors.append(
                f"{subject} is not canonical.\n"
                f"      stored:     {text!r}\n"
                f"      normalized: {canonical!r}"
            )
    placeholders = placeholder_count(text, dialect)
    if placeholders != bind_count:
        errors.append(f"{subject} has {placeholders} ? placeholder(s) but {bind_count} bind(s)")


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print(
            "usage: python -m reference_harness.sql_lint <core/compatibility>",
            file=sys.stderr,
        )
        return 2
    compatibility_root = Path(argv[0])
    if not compatibility_root.is_dir():
        print(f"not a directory: {compatibility_root}", file=sys.stderr)
        return 2

    errors = lint_tree(compatibility_root)
    if errors:
        print(f"sql lint FAILED ({len(errors)} problem(s)):", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1
    print("sql lint OK: all golden SQL is canonical and all SQL parses")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
