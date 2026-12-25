"""Validate each binding's API conformance partition against its effective claim.

A partition declares where a binding's suite places every claimed case in each
form (`m-api-conformance`). This check reads the declarations alone: that they
place the claimed cases, and that the exercised pairs are the ones the suite owes.
That an `exercised` pair ran and was graded is the suite's own proof.
"""

from __future__ import annotations

import argparse
import sys
from collections import defaultdict
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import yaml
from jsonschema import Draft202012Validator

from reference_harness.case_identity_check import identified_cases, module_ids
from reference_harness.corpus_yaml import load_unique_yaml
from reference_harness.dep_graph_check import DepGraphFailure, claims_case
from reference_harness.diagnostics import Diagnostic, report_failures
from reference_harness.language_spec_validate import (
    BindingManifest,
    CanonicalClaim,
    binding_entrypoints,
    canonical_capabilities,
    canonical_claims,
    effective_capabilities,
    read_binding_manifest,
)
from reference_harness.representation_features import CaseFeatures, UnresolvedFeatureError
from reference_harness.schemas import load_json, retrieving_registry, validator_for

PARTITION_FILE = "api-conformance-partition.yaml"

_SUITE_MODULE = "m-api-conformance"
_SUBJECT = "API conformance partition check"
_CANDIDATES_NAMED = 5


@dataclass(frozen=True)
class _Core:
    """The core contracts every binding's partition is judged against."""

    claims: Mapping[str, CanonicalClaim]
    partition_validator: Draft202012Validator
    cases: Mapping[str, dict[str, Any]]
    features: CaseFeatures


def _read_partition(
    path: Path, validator: Draft202012Validator, issues: list[Diagnostic]
) -> dict[str, dict[str, Any]] | None:
    try:
        document = load_unique_yaml(path.read_text(encoding="utf-8"))
    except (ValueError, yaml.YAMLError) as exc:
        issues.append(Diagnostic("invalid-partition", f"cannot parse the partition: {exc}"))
        return None
    problems = sorted(
        ("/".join(map(str, error.absolute_path)) or "<root>", error.message)
        for error in validator.iter_errors(document)
    )
    issues.extend(
        Diagnostic("invalid-partition", f"at {location}: {message}")
        for location, message in problems
    )
    return None if problems else document


def _pair_issues(
    partition: Mapping[str, Mapping[str, Any]],
    claimed: frozenset[str],
    corpus: Mapping[str, Any],
    manifest: BindingManifest,
) -> Iterator[Diagnostic]:
    for case_id in sorted(claimed - partition.keys()):
        yield Diagnostic("missing-case", f"claimed case {case_id} is not placed")
    for case_id in sorted(partition.keys() - claimed):
        reason = "is outside the effective claim" if case_id in corpus else "is not in the corpus"
        yield Diagnostic("stale-case", f"{case_id} {reason}")
    for case_id, placements in sorted(partition.items()):
        for form, placement in placements.items():
            if (
                isinstance(placement, Mapping)
                and placement["unreachable"] not in manifest.differences
            ):
                yield Diagnostic(
                    "unrecorded-difference",
                    f"{case_id} is unreachable in {form} for {placement['unreachable']!r}, which "
                    "the binding's differences do not record",
                )


def _coverage_issues(
    partition: Mapping[str, Mapping[str, Any]], core: _Core
) -> Iterator[Diagnostic]:
    """What a complete *partition* leaves unproved of the runs its suite owes."""
    features: dict[str, frozenset[str]] = {}
    for case_id in sorted(partition):
        try:
            features[case_id] = core.features.of(case_id)
        except UnresolvedFeatureError as exc:
            yield Diagnostic("unresolved-feature", f"{case_id}: {exc}")
    if len(features) < len(partition):
        return
    api_lane = {
        case_id for case_id in partition if core.cases[case_id].get("lane") == "api-conformance"
    }
    for case_id in sorted(api_lane):
        yield from _unrun_forms(case_id, partition[case_id], bool(features[case_id]))
    yield from _unproved_features(
        {case_id: placed["typed"] for case_id, placed in partition.items()}, features, api_lane
    )


def _unrun_forms(
    case_id: str, placed: Mapping[str, Any], states_an_input: bool
) -> Iterator[Diagnostic]:
    """The runs one API-lane case owes: every reachable form of an input, else any one."""
    unrun = [form for form, placement in placed.items() if placement == "already-covered"]
    if states_an_input:
        for form in unrun:
            yield Diagnostic(
                "unexercised-form",
                f"{case_id} states a query or a write input, so it owes a run in {form}",
            )
    elif unrun and "exercised" not in placed.values():
        yield Diagnostic(
            "unexercised-case", f"{case_id} owes a run in one form: {' or '.join(unrun)}"
        )


def _unproved_features(
    typed: Mapping[str, Any], features: Mapping[str, frozenset[str]], api_lane: set[str]
) -> Iterator[Diagnostic]:
    """Each feature a reachable harness-lane case carries and no Typed run does."""
    proved: set[str] = set()
    for case_id, placement in typed.items():
        if placement == "exercised":
            proved |= features[case_id]
    candidates: defaultdict[str, list[str]] = defaultdict(list)
    for case_id in sorted(typed.keys() - api_lane):
        if typed[case_id] == "already-covered":
            for feature in features[case_id] - proved:
                candidates[feature].append(case_id)
    for feature, case_ids in sorted(candidates.items()):
        named = ", ".join(case_ids[:_CANDIDATES_NAMED])
        rest = len(case_ids) - _CANDIDATES_NAMED
        yield Diagnostic(
            "unproved-feature",
            f"no Typed run carries {feature}; {named}{f' and {rest} more' if rest > 0 else ''} "
            f"{'does' if len(case_ids) == 1 else 'do'}",
        )


def _check_binding(
    entrypoint: Path, core: _Core, issues: list[Diagnostic], *, structure_only: bool
) -> str:
    """Add one binding's defects to *issues* and return what holds without any."""
    language = entrypoint.stem
    manifest = read_binding_manifest(entrypoint.read_text(encoding="utf-8"), entrypoint, issues)
    capabilities = (
        canonical_capabilities(manifest.slice, core.claims, issues)
        if manifest is not None
        else None
    )
    if manifest is None or capabilities is None:
        return ""
    effective = effective_capabilities(manifest, capabilities, core.cases.values(), issues)
    if effective is None or issues:
        return ""
    path = entrypoint.parents[1] / PARTITION_FILE
    if _SUITE_MODULE not in effective["modules"]:
        if path.exists():
            issues.append(
                Diagnostic(
                    "unclaimed-suite", f"{path} exists, but {language} does not claim the suite"
                )
            )
        return f"{language} does not claim the suite"
    if not path.is_file():
        issues.append(
            Diagnostic("missing-partition", f"{language} claims the suite without {path}")
        )
        return ""
    partition = _read_partition(path, core.partition_validator, issues)
    if partition is None:
        return ""
    claimed = frozenset(
        case_id for case_id, document in core.cases.items() if claims_case(effective, document)
    )
    issues.extend(_pair_issues(partition, claimed, core.cases, manifest))
    if not issues and not structure_only:
        issues.extend(_coverage_issues(partition, core))
    return f"{language} places {len(claimed)} claimed case(s)"


def _read_core(core: Path) -> _Core | None:
    """Read the core contracts under *core*, reporting a corpus no claim can be read against."""
    corpus_errors: list[str] = []
    compatibility = core / "compatibility"
    modules = module_ids(compatibility, corpus_errors)
    cases = (
        {
            name.case_id: document
            for name, _path, document in identified_cases(compatibility, modules, corpus_errors)
        }
        if modules
        else {}
    )
    if corpus_errors:
        report_failures(
            _SUBJECT, str(compatibility), [Diagnostic("corpus", error) for error in corpus_errors]
        )
        return None
    schemas = core / "schemas"
    registry = retrieving_registry(schemas)
    return _Core(
        claims=canonical_claims(
            (core / "spec" / "slices.md").read_text(encoding="utf-8"),
            load_json(schemas / "conformance-adapter.schema.json"),
            registry,
        ),
        partition_validator=validator_for(
            load_json(schemas / "api-conformance-partition.schema.json"), registry
        ),
        cases=cases,
        features=CaseFeatures(compatibility, cases),
    )


def _check_bindings(root: Path, entrypoints: list[Path], *, structure_only: bool) -> int:
    core = _read_core(root / "core")
    if core is None:
        return 1
    status = 0
    for entrypoint in entrypoints:
        issues: list[Diagnostic] = []
        verdict = ""
        if entrypoint.is_file():
            verdict = _check_binding(entrypoint, core, issues, structure_only=structure_only)
        else:
            issues.append(Diagnostic("missing-binding", f"no language binding at {entrypoint}"))
        if issues:
            report_failures(_SUBJECT, str(entrypoint), issues)
            status = 1
        else:
            print(f"API conformance partition OK: {verdict}")
    return status


def _arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="python -m reference_harness.api_conformance_partition_check",
        description="Validate the API conformance partition each binding commits.",
    )
    parser.add_argument("root", type=Path, metavar="repository-root")
    parser.add_argument("--binding", metavar="LANGUAGE", help="check this language's binding alone")
    parser.add_argument(
        "--structure-only",
        action="store_true",
        help="check where cases are placed without the runs a suite owes",
    )
    return parser.parse_args(argv)


def _selected_entrypoints(languages: Path, binding: str | None) -> list[Path]:
    entrypoints = binding_entrypoints(languages)
    if binding is None:
        return entrypoints
    return [entrypoint for entrypoint in entrypoints if entrypoint.stem == binding]


def main(argv: list[str]) -> int:
    """Check the partitions of the repository that *argv* names.

    Exit codes: 0 — every selected binding claiming the suite places exactly its
    claimed cases and, unless ``--structure-only`` leaves it unjudged, exercises what
    it owes, or help was printed; 1 — a partition or an input it is judged against is
    invalid; 2 — usage error, including a path or a binding that does not exist.
    """
    try:
        arguments = _arguments(argv)
    except SystemExit as exit_:
        return 2 if exit_.code else 0
    root: Path = arguments.root
    for required in (
        root / "languages",
        root / "core" / "compatibility" / "cases",
        root / "core" / "schemas",
        root / "core" / "spec",
    ):
        if not required.is_dir():
            print(f"not a directory: {required}", file=sys.stderr)
            return 2
    entrypoints = _selected_entrypoints(root / "languages", arguments.binding)
    if arguments.binding is not None and not entrypoints:
        print(f"no language target: {arguments.binding}", file=sys.stderr)
        return 2
    try:
        return _check_bindings(root, entrypoints, structure_only=arguments.structure_only)
    except (DepGraphFailure, OSError, ValueError) as exc:
        print(f"{_SUBJECT} FAILED: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
