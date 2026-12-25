"""Validate case IDs and primary module tags against the module catalog."""

from __future__ import annotations

import re
import sys
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any, NamedTuple

from reference_harness.corpus_yaml import read_corpus_yaml
from reference_harness.dep_graph_check import MODULE_SLUG, DepGraphFailure, parse_catalog


class CaseName(NamedTuple):
    module: str
    sequence: str
    slug: str

    @property
    def case_id(self) -> str:
        return f"{self.module}-{self.sequence}"


def parse_case_name(stem: str, modules: frozenset[str]) -> CaseName | None:
    for module in sorted(modules, key=len, reverse=True):
        if not stem.startswith(f"{module}-"):
            continue
        sequence, _, slug = stem[len(module) + 1 :].partition("-")
        if re.fullmatch(r"[0-9]{3}", sequence) and slug:
            return CaseName(module, sequence, slug)
    return None


def mapping_document(path: Path, kind: str, errors: list[str]) -> dict[str, Any] | None:
    """Read one corpus document, recording rather than raising a parse failure."""
    try:
        document = read_corpus_yaml(path)
    except Exception as exc:
        errors.append(f"{path.name}: cannot parse {kind}: {exc}")
        return None
    if not isinstance(document, dict):
        errors.append(f"{path.name}: {kind} is not a mapping")
        return None
    return document


def module_ids(compatibility_root: Path, errors: list[str]) -> frozenset[str]:
    """The canonical module catalog, or an empty set with the reason recorded."""
    modules_path = compatibility_root.parent / "spec" / "modules.md"
    try:
        markdown = modules_path.read_text(encoding="utf-8")
        return frozenset(parse_catalog(markdown))
    except (OSError, DepGraphFailure) as exc:
        errors.append(f"cannot read the canonical module catalog {modules_path}: {exc}")
        return frozenset()


def check_case_module_tag(
    path: Path,
    case: Mapping[str, Any],
    filename_module: str,
    modules: frozenset[str],
    errors: list[str],
) -> None:
    tags = case.get("tags")
    module_tag = (
        next((tag for tag in tags if isinstance(tag, str) and re.fullmatch(MODULE_SLUG, tag)), None)
        if isinstance(tags, list)
        else None
    )
    if module_tag is not None and module_tag not in modules:
        errors.append(
            f"{path.name}: first module tag {module_tag!r} is not in the canonical module catalog"
        )
    elif module_tag != filename_module:
        errors.append(
            f"{path.name}: filename module {filename_module!r} does not match first "
            f"module tag {module_tag!r}"
        )


def identified_cases(
    compatibility_root: Path, modules: frozenset[str], errors: list[str]
) -> Iterator[tuple[CaseName, Path, dict[str, Any]]]:
    """Each readable case under its parsed name.

    A malformed name, a repeated case ID and an unreadable document are recorded
    in *errors*; a case that repeats an ID is still yielded.
    """
    cases = compatibility_root / "cases"
    seen: dict[str, Path] = {}
    for path in sorted(cases.rglob("*.y*ml")):
        name = parse_case_name(path.stem, modules)
        if name is None or path.suffix != ".yaml":
            errors.append(f"{path.name}: expected <catalog-module>-NNN-<slug>.yaml")
            continue
        previous = seen.setdefault(name.case_id, path)
        if previous != path:
            errors.append(f"duplicate case ID {name.case_id}: {previous} and {path}")
        document = mapping_document(path, "compatibility case", errors)
        if document is not None:
            yield name, path, document


def check(compatibility_root: Path) -> list[str]:
    errors: list[str] = []
    modules = module_ids(compatibility_root, errors)
    if not modules:
        return errors
    for name, path, document in identified_cases(compatibility_root, modules, errors):
        check_case_module_tag(path, document, name.module, modules, errors)
    return errors


def main(argv: list[str]) -> int:
    if len(argv) != 1 or not (Path(argv[0]) / "cases").is_dir():
        print(
            "usage: python -m reference_harness.case_identity_check <core/compatibility>",
            file=sys.stderr,
        )
        return 2
    errors = check(Path(argv[0]))
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
