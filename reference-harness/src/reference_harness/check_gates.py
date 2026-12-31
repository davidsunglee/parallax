"""Fail when the repository's verification-command graph breaks the language
testing contract::

    uv run python -m reference_harness.check_gates <repository-root>

`core/spec/language-testing.md` fixes the command grammar, the operation
vocabulary, the two command roles, the scheduling partition, the runtime
declaration, the test-root structure, the declaration order, and the CI
contract. Until something reads the graph and fails on a breach, every one of
those rules is a convention that holds only while each author remembers it. This
is the blocking check §8 requires over the graph.

Every rule is decided from the orchestrator's own dump, from the runner
configuration and test roots the graph itself locates, from the CI workflow, and
from the documents that describe the gates. Nothing is restated here that one of
those already states: a second description of the gates is what §8 forbids, and a
checker that carried its own copy of the recipe list would be one.
"""

from __future__ import annotations

import itertools
import posixpath
import re
import shlex
import sys
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import NamedTuple

import yaml

from reference_harness import ci_workflow, cloud_verdict, runner_config
from reference_harness._shell_commands import invokes_module, simple_commands
from reference_harness.diagnostics import Diagnostic, report_failures
from reference_harness.gate_graph import (
    BLOCKING_OPERATIONS,
    OPERATIONS,
    RUNTIME_CLASSES,
    GateGraph,
    GateGraphError,
    Recipe,
    load_graph,
)
from reference_harness.markdown_read import code_spans

__all__ = [
    "AGENT_GUIDANCE",
    "CI_WORKFLOW",
    "OPERATIONAL_MAP",
    "SUPPORT_DIRECTORY",
    "SURFACES",
    "main",
]

_TOOLING_SCOPES: tuple[str, ...] = ("core", "harness", "infra")
"""The scopes that validate a shared artifact or maintain the repository's own
tooling. Every other scope is a language, discovered under ``languages/``."""

SURFACES: Mapping[str, str] = {
    "unit": "unit",
    "compatibility": "compatibility",
    "api": "api",
    "dialect": "dialect",
    "provider-contract": "provider_contract",
    "distribution": "distribution",
}
"""The six primary semantic surfaces every language scope provides, as the
focused command's qualifier mapped to the directory holding that surface. Both
spellings come from the contract's §3 table rather than from any ecosystem's
naming convention."""

SUPPORT_DIRECTORY = "_support"
"""The one non-surface directory a language scope's test root may hold."""

MERGE_AGGREGATE = "check"
"""§7's merge gate: the aggregate a merge waits on, and the command a reader runs
after a change."""

COMPLETE_AGGREGATE = "check-all"
"""§7's complete aggregate: every class aggregate and every repository-wide
blocking command. Every rule here quantifying over completeness reads this one,
because `check` deliberately omits the classes §7 excludes from it."""


class _Class(NamedTuple):
    """§5's record for one scheduling class."""

    guard: str | None
    """The qualifier of the blocking check confining the class's resource."""

    merge_gate: bool
    """Whether §7 puts the class's aggregate inside `check`, and inside each
    scope's `<scope>-check`."""

    relevance_gated: bool = False
    """Whether §9 lets CI run the class only for relevant changes, through a
    relevance job and an always-run verdict job."""


_SCHEDULING_CLASSES: Mapping[str, _Class] = {
    "db": _Class("database-access", True),
    "dbfree": _Class(None, True),
    "cloud": _Class("cloud-access", False, relevance_gated=True),
    "cost": _Class("instrument-access", False),
}
"""§5's closed scheduling vocabulary, as the blocking check confining each class's
defining resource and whether §7's merge gate composes it.

A class is honest only while the resource that defines it is unreachable by any
other route, and §5 makes that restriction a blocking check of its own. `db` is
defined by the live database, which §5 confines through
`<scope>-check-database-access`, `cloud` by the environment a provider hosts,
confined through `<scope>-check-cloud-access`, and `cost` by the process a
measurement does not share, which §5 confines through
`<scope>-check-instrument-access`; `dbfree` maps to ``None`` because it is
defined by the *absence* of all three, and an absence has no entry point to
confine.

`cost` and `cloud` are the classes outside `check`. §7 excludes them there and
keeps them in `check-all`: `cost` so the command run after every change stays
fast enough to keep being run, and `cloud` because no local run holds what it
needs. `cloud` is also the class §9 lets CI run only for relevant changes,
through a relevance job and an always-run verdict job.

The mapping is closed because §5's vocabulary is. A class in neither position has
no defined membership rule and no resource anything could confine, so it is
reported rather than passed over. Where a guard itself looks — a fixture name, a
set of seams — stays in that guard; this command only requires that one exists
and that a class aggregate runs it."""

VARIANTS_AGGREGATE = "check-variants"
"""§7's aggregate over every scope's build variants, which `check-all` composes
and no merge gate does."""

_VARIANT_DOC_PREFIX = "Variant:"

CI_WORKFLOW = Path(".github/workflows/ci.yml")
"""The workflow whose jobs must cover the required repository check graph."""

OPERATIONAL_MAP = "TESTING.md"
"""Navigation for testing a repository or language target; not a CI inventory."""

AGENT_GUIDANCE = "AGENTS.md"
"""The agent guidance, at the repository root and in every language scope.

It tells an agent which command to run, so a name it cites is answerable to the
graph exactly as a map's or a language spec's is — and naming commands there is
safe only while a rename fails on it. Nothing requires the document to exist:
guidance is not a gate, so a scope without one cites nothing."""

_RECIPE_LINE_RE = re.compile(r"^(?P<name>[A-Za-z_][A-Za-z0-9_-]*)[^:=\n]*:(?!=)", re.MULTILINE)
# A code span citing a command: the orchestrator, one recipe name, and whatever
# arguments follow. A span holding a placeholder rather than a name — the
# `<surface>` of a family of commands — matches nothing and cites nothing.
_CITED_COMMAND_RE = re.compile(r"^just (?P<recipe>[a-z][a-z0-9-]*)(?:\s.*)?$")

# The operation each recognized runner performs, longest spelling first so
# `ruff format --check` is read as `format-check` rather than as `format`. A tool
# absent from this table says nothing about the operation performed with it —
# §7 decides that by what an invocation does, which is why a body running
# `sql_lint` over the corpus is still one `check`. A Cargo subcommand may follow a
# `+toolchain` override and ends at a space, so `cargo test` does not match the
# alias `cargo test-surface`.
_RUNNER_OPERATIONS: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"\bruff format --check\b"), "format-check"),
    (re.compile(r"\bruff format\b"), "format"),
    (re.compile(r"\bcargo (?:\+\S+ )?fmt(?: \S+)* --check(?![\w-])"), "format-check"),
    (re.compile(r"\bcargo (?:\+\S+ )?fmt(?![\w-])"), "format"),
    (re.compile(r"\bprettier (?:\S+ )*--check\b"), "format-check"),
    (re.compile(r"\bprettier (?:\S+ )*--write\b"), "format"),
    (re.compile(r"\bruff check\b"), "lint"),
    (re.compile(r"\beslint\b"), "lint"),
    (re.compile(r"\bmarkdownlint-cli2\b"), "lint"),
    (re.compile(r"\bjscpd\b"), "lint"),
    (re.compile(r"\b(?:based)?pyright\b"), "typecheck"),
    (re.compile(r"\btsc (?:\S+ )*--noEmit\b"), "typecheck"),
    (re.compile(r"\bcargo (?:\+\S+ )?clippy(?![\w-])"), "lint"),
    (re.compile(r"\bpytest\b"), "test"),
    (re.compile(r"\bvitest\b"), "test"),
    (re.compile(r"\bcargo (?:\+\S+ )?(?:llvm-cov (?:\S+ )*)?nextest(?![\w-])"), "test"),
    (re.compile(r"\bcargo (?:\+\S+ )?test(?![\w-])"), "test"),
    (re.compile(r"\buv build\b"), "build"),
    (re.compile(r"\bpip-audit\b"), "audit"),
    (re.compile(r"\bdeptry\b"), "audit"),
    (re.compile(r"\bcargo (?:\+\S+ )?deny(?![\w-])"), "audit"),
    (re.compile(r"\bdiff-cover\b"), "coverage"),
)

# The same table with more spellings of a Cargo operation: behind global options,
# through the repository's own test alias, or under `cargo hack` and
# `cargo llvm-cov`, which run the subcommand they are given. A `test` command is
# read by the narrower table alone, since what counts as its test-runner
# invocation decides its class selection and its build.
_CARGO = r"\bcargo (?:\+\S+ )?(?:(?:--color|--config|-C|-Z) \S+ |-\S+ )*"
_CARGO_WRAPPED = _CARGO + r"(?:(?:hack|llvm-cov) (?:\S+ )*)?"
_NON_TEST_COMMAND_OPERATIONS: tuple[tuple[re.Pattern[str], str], ...] = (
    *_RUNNER_OPERATIONS,
    (re.compile(_CARGO + r"fmt(?: \S+)* --check(?![\w-])"), "format-check"),
    (re.compile(_CARGO + r"fmt(?![\w-])"), "format"),
    (re.compile(_CARGO_WRAPPED + r"clippy(?![\w-])"), "lint"),
    (re.compile(_CARGO_WRAPPED + r"(?:nextest|test)(?![\w-])"), "test"),
    (re.compile(_CARGO + r"xtask test-surface(?![\w-])"), "test"),
    (re.compile(_CARGO + r"deny(?![\w-])"), "audit"),
)

# A test invocation selecting only the documentation examples, which §7 admits
# beside a language's `dbfree` test-runner invocation because that runner cannot
# reach them.
_DOC_TEST_RE = re.compile(r"\bcargo (?:\+\S+ )?test(?: \S+)* --doc(?![\w-])")

_FEATURE_POWERSET = "--feature-powerset"
"""cargo-hack's option building a package under every combination of its features,
which gives a command a build of its own as a runner's `build_options` do."""

_VALUELESS_BUILD_OPTIONS = frozenset({"--all-features", _FEATURE_POWERSET, "--no-default-features"})

_BUILD_TOOLS = frozenset({"cargo", "uv"})
"""The programs whose invocations build or resolve what a recipe validates."""

_CARGO_RESOLUTION_RE = re.compile(_CARGO + r"(?:fetch|generate-lockfile|metadata|update)(?![\w-])")
"""A Cargo command that prepares a build without making one."""

_AGGREGATE_RANK = 0
_SCHEDULING_TEST_RANK = 1
_VARIANT_RANK = 2
_SURFACE_TEST_RANK = 3
_FOCUSED_TEST_RANK = 4
_EXECUTION_RANK = 5
_MUTATING_RANK = 6


def _module_dir(
    root: Path, language_scopes: Sequence[str], graph: GateGraph, scope: str
) -> Path | None:
    """Where *scope*'s module lives, or ``None`` when the file declares no path
    for it.

    A language scope is a directory under ``languages/`` by construction — that
    is where it was discovered. Any other scope names its own path in an
    assignment named after the scope, which is the file's own declaration rather
    than a convention restated here.
    """
    if scope in language_scopes:
        return root / "languages" / scope
    location = graph.assignments.get(scope)
    return None if location is None else root / location


@dataclass(frozen=True)
class _Repository:
    """The graph together with what the repository layout says about it."""

    root: Path
    graph: GateGraph
    public: tuple[Recipe, ...]
    language_scopes: tuple[str, ...]
    scheduling_classes: tuple[str, ...]
    runners: Mapping[str, runner_config.RunnerConfiguration | None]
    jobs: tuple[ci_workflow.Job, ...] | None
    workflow: ci_workflow.Workflow | None

    @property
    def scopes(self) -> tuple[str, ...]:
        return _TOOLING_SCOPES + self.language_scopes

    def declares(self, name: str) -> bool:
        return any(recipe.name == name for recipe in self.graph.recipes)

    def scope_classes(self, scope: str) -> tuple[str, ...]:
        """The classes *scope* declares, which a build variant only borrows."""
        return _declared_by_owners(recipe for recipe in self.public if recipe.scope == scope)

    def scope_variants(self, scope: str) -> tuple[Recipe, ...]:
        return tuple(
            recipe for recipe in self.public if recipe.scope == scope and recipe.declared_variants
        )

    def runner(self, recipe: Recipe) -> runner_config.RunnerConfiguration | None:
        return None if recipe.scope is None else self.runners.get(recipe.scope)

    def module_dir(self, scope: str) -> Path | None:
        return _module_dir(self.root, self.language_scopes, self.graph, scope)

    def language_dir(self, scope: str) -> Path:
        """Where a language scope lives, which its discovery already fixed."""
        return self.root / "languages" / scope

    def execution_owners(self, name: str) -> tuple[str, ...]:
        """Every command running *name* executes, in run order."""
        return self.graph.resolve(name).execution_owners

    def blocking_owners(self, name: str) -> set[str]:
        """Those execution owners of *name* that carry a verdict. A non-blocking
        one is no gate, so CI neither has to cover it nor owns it twice by
        running it."""
        return {
            owner
            for owner in self.execution_owners(name)
            if self.graph.recipe(owner).operation in BLOCKING_OPERATIONS
        }

    def relative(self, path: Path) -> Path:
        return path.relative_to(self.root)


def _runner_operation(
    command: str, operations: Sequence[tuple[re.Pattern[str], str]]
) -> str | None:
    for pattern, operation in operations:
        if pattern.search(command):
            return operation
    return None


_COMMAND_SEPARATOR_RE = re.compile(r"&&|\|\||[;|&]")


def _runner_operations(line: str, operations: Sequence[tuple[re.Pattern[str], str]]) -> list[str]:
    """The operation of each recognized command *line* runs: a line chaining
    commands runs every one of them."""
    return [
        operation
        for command in _COMMAND_SEPARATOR_RE.split(line)
        if (operation := _runner_operation(command, operations)) is not None
    ]


def _shell_tokens(command: str) -> list[str]:
    """*command* split the way a shell would, so a quoted selection expression
    stays one argument. A command that does not lex falls back to whitespace."""
    try:
        return shlex.split(command)
    except ValueError:
        return command.split()


def _is_scheduling_test(recipe: Recipe) -> bool:
    return (
        recipe.operation == "test"
        and bool(recipe.declared_scheduling_classes)
        and not recipe.declared_variants
    )


def _is_focused_test(recipe: Recipe) -> bool:
    return (
        recipe.operation == "test"
        and not recipe.declared_scheduling_classes
        and not recipe.declared_variants
    )


def _declared_by_owners(recipes: Iterable[Recipe]) -> tuple[str, ...]:
    """Every scheduling class *recipes* declare other than through a variant."""
    declared = {
        scheduling_class
        for recipe in recipes
        if not recipe.declared_variants
        for scheduling_class in recipe.declared_scheduling_classes
    }
    return tuple(sorted(declared))


def _load_repository(root: Path, graph: GateGraph) -> _Repository:
    languages = root / "languages"
    language_scopes = (
        tuple(sorted(entry.name for entry in languages.iterdir() if entry.is_dir()))
        if languages.is_dir()
        else ()
    )
    public = tuple(recipe for recipe in graph.recipes if not recipe.private)
    runners: dict[str, runner_config.RunnerConfiguration | None] = {}
    for scope in _TOOLING_SCOPES + language_scopes:
        directory = _module_dir(root, language_scopes, graph, scope)
        runners[scope] = (
            runner_config.read(directory) if directory is not None and directory.is_dir() else None
        )
    workflow = ci_workflow.read(root / CI_WORKFLOW)
    return _Repository(
        root=root,
        graph=graph,
        public=public,
        language_scopes=language_scopes,
        scheduling_classes=_declared_by_owners(public),
        runners=runners,
        jobs=None if workflow is None else workflow.jobs,
        workflow=workflow,
    )


def _check_names(repository: _Repository) -> Iterator[Diagnostic]:
    """§1's grammar and §2's closed vocabulary, over public commands."""
    known = set(repository.scopes)
    for recipe in repository.public:
        if recipe.operation not in OPERATIONS:
            yield Diagnostic(
                "non-canonical-operation",
                f"`{recipe.name}` performs the operation `{recipe.operation}`, which is "
                f"outside the closed vocabulary ({', '.join(OPERATIONS)})",
            )
        if recipe.scope is not None and recipe.scope not in known:
            yield Diagnostic(
                "unknown-scope",
                f"`{recipe.name}` names the scope `{recipe.scope}`; a scope is one of "
                f"{', '.join(sorted(known))}",
            )


def _section(recipe: Recipe, repository: _Repository) -> int | None:
    """Which top-level section of the file *recipe* belongs in, or ``None`` when
    its scope is not one the file has a section for."""
    if recipe.scope is None:
        return 1 if recipe.operation in BLOCKING_OPERATIONS else 2
    if recipe.scope in _TOOLING_SCOPES:
        return 3 + _TOOLING_SCOPES.index(recipe.scope)
    if recipe.scope in repository.language_scopes:
        return 3 + len(_TOOLING_SCOPES) + repository.language_scopes.index(recipe.scope)
    return None


def _within_section(recipe: Recipe) -> int:
    if recipe.role == "aggregate":
        return _AGGREGATE_RANK
    if _is_scheduling_test(recipe):
        return _SCHEDULING_TEST_RANK
    if recipe.declared_variants:
        return _VARIANT_RANK
    if recipe.operation == "test":
        return _SURFACE_TEST_RANK if recipe.qualifier in SURFACES else _FOCUSED_TEST_RANK
    return _MUTATING_RANK if recipe.operation == "format" else _EXECUTION_RANK


def _source_order(repository: _Repository) -> list[Recipe]:
    """Every public recipe in the order the file declares it."""
    source = repository.graph.source.read_text(encoding="utf-8")
    lines = {
        match.group("name"): source.count("\n", 0, match.start())
        for match in _RECIPE_LINE_RE.finditer(source)
    }
    ordered = [recipe for recipe in repository.public if recipe.name in lines]
    ordered.sort(key=lambda recipe: lines[recipe.name])
    return ordered


def _check_order(repository: _Repository) -> Iterator[Diagnostic]:
    """§7's declaration order, top-level sections first and each section's own
    progression second."""
    previous: tuple[Recipe, int, int] | None = None
    for recipe in _source_order(repository):
        section = _section(recipe, repository)
        if section is None:
            continue
        rank = _within_section(recipe)
        if previous is not None:
            earlier, earlier_section, earlier_rank = previous
            if section < earlier_section:
                yield Diagnostic(
                    "section-order",
                    f"`{recipe.name}` is declared after `{earlier.name}`, which belongs to a "
                    f"later section: the file runs the repository-wide blocking commands, the "
                    f"repository-wide non-blocking ones, then one section per scope",
                )
            elif section == earlier_section and rank < earlier_rank:
                yield Diagnostic(
                    "scope-order",
                    f"`{recipe.name}` is declared after `{earlier.name}`, which belongs later "
                    f"in the same section: a section runs aggregates, scheduling-class test "
                    f"commands, their build variants, the semantic-surface commands, other "
                    f"focused selectors, other execution commands, then mutating helpers",
                )
        previous = (recipe, section, rank)


def _required_aggregates(repository: _Repository) -> tuple[str, ...]:
    """Every command §7 requires to be dependency-only, that the graph declares."""
    required = [
        MERGE_AGGREGATE,
        COMPLETE_AGGREGATE,
        VARIANTS_AGGREGATE,
        *(f"check-{cls}" for cls in repository.scheduling_classes),
    ]
    for scope in repository.scopes:
        required.extend((f"{scope}-check", f"{scope}-check-all", f"{scope}-{VARIANTS_AGGREGATE}"))
        required.extend(f"{scope}-check-{cls}" for cls in repository.scope_classes(scope))
    return tuple(name for name in required if repository.declares(name))


def _check_roles(repository: _Repository) -> Iterator[Diagnostic]:
    """§7's two roles, and the limit on what one execution body may do."""
    dependency_only = set(_required_aggregates(repository))
    for recipe in repository.public:
        if not recipe.body and not recipe.dependencies:
            yield Diagnostic(
                "composes-nothing",
                f"`{recipe.name}` has no command body and no dependency; an aggregate that "
                f"composes nothing gates nothing",
            )
        if recipe.body and recipe.name in dependency_only:
            yield Diagnostic(
                "aggregate-with-body",
                f"`{recipe.name}` composes other commands and carries a command body; an "
                f"aggregate cannot be composed without re-running that body",
            )
        if recipe.role != "execution":
            continue
        operations = (
            _RUNNER_OPERATIONS if recipe.operation == "test" else _NON_TEST_COMMAND_OPERATIONS
        )
        for line in recipe.body:
            for performed in _runner_operations(line, operations):
                if performed != recipe.operation:
                    yield Diagnostic(
                        "inlined-operation",
                        f"`{recipe.name}` performs `{performed}` in `{line.strip()}`, which is "
                        f"an operation its name does not declare",
                    )
        if recipe.operation == "test" and recipe.declared_scheduling_classes:
            yield from _check_class_invocations(repository, recipe)


def _check_class_invocations(repository: _Repository, recipe: Recipe) -> Iterator[Diagnostic]:
    """§7's class owner holds one test-runner invocation, and a language scope's
    `dbfree` owner at most one more running the documentation examples that
    runner cannot reach."""
    tests = [
        command
        for line in recipe.body
        for command in _COMMAND_SEPARATOR_RE.split(line)
        if _runner_operation(command, _RUNNER_OPERATIONS) == "test"
    ]
    examples = [command for command in tests if _DOC_TEST_RE.search(command)]
    runs = len(tests) - len(examples)
    if runs != 1:
        yield Diagnostic(
            "multiple-test-invocations",
            f"`{recipe.name}` {'runs a variant of' if recipe.declared_variants else 'owns'} a "
            f"scheduling class and makes {runs} test-runner invocations; a class is one "
            f"selection, run once",
        )
    if not examples:
        return
    if (
        recipe.scope not in repository.language_scopes
        or recipe.declared_variants
        or recipe.declared_scheduling_classes != {"dbfree"}
    ):
        yield Diagnostic(
            "misplaced-documentation-examples",
            f"`{recipe.name}` runs documentation examples; only a language scope's `dbfree` "
            f"class command may run them beside its test-runner invocation",
        )
    elif len(examples) > 1:
        yield Diagnostic(
            "multiple-documentation-example-invocations",
            f"`{recipe.name}` runs the documentation examples {len(examples)} times; they are "
            f"one selection, run once",
        )


def _check_scheduling(repository: _Repository) -> Iterator[Diagnostic]:
    """§5's partition and §7's composition, read off the declarations rather than
    off the names."""
    graph = repository.graph
    for recipe in repository.public:
        if recipe.declared_variants:
            continue
        declared = recipe.declared_scheduling_classes
        misplaced = [
            scheduling_class
            for scheduling_class in sorted(declared)
            if recipe.name != f"{recipe.scope}-test-{scheduling_class}"
        ]
        for scheduling_class in misplaced:
            owner = f"{recipe.scope}-test-{scheduling_class}"
            yield Diagnostic(
                "misplaced-scheduling-class",
                f"`{recipe.name}` declares the scheduling class `{scheduling_class}`; the "
                f"command owning that class's execution is `{owner}`",
            )
        if declared and not misplaced:
            yield from _check_class_selection(repository, recipe, declared)

    for recipe in repository.public:
        for dependency in recipe.dependencies:
            if _is_focused_test(graph.recipe(dependency)):
                yield Diagnostic(
                    "focused-test-in-aggregate",
                    f"`{recipe.name}` depends on the focused selector `{dependency}`, which "
                    f"cuts across the scheduling partition and would be selected twice",
                )

    for scope in repository.scopes:
        yield from _check_scope_aggregates(repository, scope)

    yield from _check_repository_aggregates(repository)


def _named_class_and_variant(recipe: Recipe) -> tuple[str, str] | None:
    """The class and the variant *recipe*'s name spells, if it follows a class
    of the closed vocabulary with anything."""
    if recipe.operation != "test" or recipe.qualifier is None:
        return None
    for scheduling_class in _SCHEDULING_CLASSES:
        prefix = f"{scheduling_class}-"
        if recipe.qualifier.startswith(prefix):
            return scheduling_class, recipe.qualifier.removeprefix(prefix)
    return None


def _check_variants(repository: _Repository) -> Iterator[Diagnostic]:
    """§7's build variants: what each declares, and the aggregates that run it."""
    for recipe in repository.public:
        if recipe.declared_variants:
            yield from _check_variant(repository, recipe)
        elif (named := _named_class_and_variant(recipe)) is not None:
            yield Diagnostic(
                "undeclared-variant",
                f"`{recipe.name}` names the variant `{named[1]}` of the class `{named[0]}` and "
                f"declares no `variant:{named[1]}`",
            )
    composed = {f"{scope}-{VARIANTS_AGGREGATE}": scope for scope in repository.scopes}
    for name, scope in composed.items():
        if variants := repository.scope_variants(scope):
            yield from _check_composed(repository, name, [recipe.name for recipe in variants])
    if required := [name for name in composed if repository.declares(name)]:
        yield from _check_composed(repository, VARIANTS_AGGREGATE, required)
        if repository.declares(VARIANTS_AGGREGATE):
            yield from _check_composed(repository, COMPLETE_AGGREGATE, [VARIANTS_AGGREGATE])
    yield from _check_variant_composers(repository)
    for scope in repository.scopes:
        yield from _check_build_directories(repository, scope)


def _check_variant(repository: _Repository, recipe: Recipe) -> Iterator[Diagnostic]:
    if recipe.operation == "test":
        yield from _check_test_variant(repository, recipe)
    else:
        yield from _check_non_test_variant(repository, recipe)
    if not (recipe.doc or "").startswith(_VARIANT_DOC_PREFIX):
        yield Diagnostic(
            "unmarked-variant",
            f"`{recipe.name}` has a doc line that does not start `{_VARIANT_DOC_PREFIX}`; the "
            f"command listing is where a reader tells a variant from its base",
        )


def _check_test_variant(repository: _Repository, recipe: Recipe) -> Iterator[Diagnostic]:
    declared = recipe.declared_scheduling_classes
    names = {
        f"{recipe.scope}-test-{scheduling_class}-{variant}"
        for scheduling_class in declared
        for variant in recipe.declared_variants
    }
    if names != {recipe.name}:
        yield Diagnostic(
            "variant-name-mismatch",
            f"`{recipe.name}` declares the variant {', '.join(sorted(recipe.declared_variants))} "
            f"of {', '.join(sorted(declared)) or 'no scheduling class'}; a variant command runs "
            f"one variant of one class and is named `<scope>-test-<class>-<variant>`",
        )
    elif unowned := declared - set(repository.scope_classes(recipe.scope or "")):
        yield Diagnostic(
            "variant-of-unowned-class",
            f"`{recipe.name}` runs a variant of `{', '.join(unowned)}`, a class no command of "
            f"its scope owns",
        )
    else:
        yield from _check_class_selection(repository, recipe, declared)
        yield from _check_variant_build(repository, recipe, declared)


def _check_non_test_variant(repository: _Repository, recipe: Recipe) -> Iterator[Diagnostic]:
    """§7's variant of a base that runs no tests. That it invokes no test runner
    is the role rule's to report, as an operation its name does not declare."""
    for scheduling_class in sorted(recipe.declared_scheduling_classes):
        yield Diagnostic(
            "misplaced-scheduling-class",
            f"`{recipe.name}` declares the scheduling class `{scheduling_class}`; only a test "
            f"variant declares its base's class, and a `{recipe.operation}` has none",
        )
    variants = sorted(recipe.declared_variants)
    base_name = recipe.name.removesuffix(f"-{variants[0]}")
    if len(variants) != 1 or base_name == recipe.name:
        yield Diagnostic(
            "variant-name-mismatch",
            f"`{recipe.name}` declares the variant {', '.join(variants)}; a variant command "
            f"runs one variant of one base and is named `<base>-<variant>`",
        )
        return
    base = _eligible_base(repository, recipe, base_name)
    if base is None:
        yield Diagnostic(
            "variant-without-a-base",
            f"`{recipe.name}` has no base in `{base_name}`; a base is a blocking `"
            f"{recipe.operation}` execution command of the same scope, no variant itself, that "
            f"`{COMPLETE_AGGREGATE}` reaches independently of `{VARIANTS_AGGREGATE}`",
        )
        return
    yield from _check_non_test_variant_build(repository, recipe, base)


def _eligible_base(repository: _Repository, variant: Recipe, name: str) -> Recipe | None:
    if not repository.declares(name) or name not in _reached_without_variants(repository):
        return None
    base = repository.graph.recipe(name)
    eligible = (
        base.role == "execution"
        and base.operation in BLOCKING_OPERATIONS
        and (base.scope, base.operation) == (variant.scope, variant.operation)
        and not base.declared_variants
    )
    return base if eligible else None


def _reached_without_variants(repository: _Repository) -> set[str]:
    """Everything the complete aggregate reaches by a path that does not pass
    through the variants aggregate."""
    reached: set[str] = set()
    pending = [COMPLETE_AGGREGATE] if repository.declares(COMPLETE_AGGREGATE) else []
    while pending:
        name = pending.pop()
        if name not in reached and name != VARIANTS_AGGREGATE:
            reached.add(name)
            pending.extend(repository.graph.recipe(name).dependencies)
    return reached


def _check_non_test_variant_build(
    repository: _Repository, recipe: Recipe, base: Recipe
) -> Iterator[Diagnostic]:
    config = repository.runner(recipe)
    options = frozenset({_FEATURE_POWERSET})
    if config is not None:
        options |= config.profile.build_options
    of_base = {
        build for run in _build_invocations(repository, base) for build in _passed(run, options)
    }
    runs = _build_invocations(repository, recipe)
    if not runs or any(of_base.issuperset(_passed(run, options)) for run in runs):
        yield Diagnostic(
            "variant-of-no-build",
            f"`{recipe.name}` builds what its base `{base.name}` builds; each invocation of a "
            f"variant changes the build or the resolution through {', '.join(sorted(options))}",
        )


_MODULE_DIRECTORY = "$(pwd)"
"""How a body spells the directory its opening ``cd`` entered."""

_ASSIGNMENT_RE = re.compile(r"[A-Za-z_]\w*=")
_VARIABLE_RE = re.compile(r"\$(?:\{(\w+)\}|(\w+))")


def _build_invocations(repository: _Repository, recipe: Recipe) -> list[list[str]]:
    """The words of each build *recipe* makes, with the shell variables its line
    assigned substituted. A command recognized as another operation is left out,
    since the role rule reports it."""
    invocations: list[list[str]] = []
    for line in recipe.body:
        variables = {"PWD": _MODULE_DIRECTORY}
        for command in _COMMAND_SEPARATOR_RE.split(repository.graph.expand(line)):
            tokens = [_substitute(token, variables) for token in _shell_tokens(command)]
            if all(_ASSIGNMENT_RE.match(token) for token in tokens):
                for name, _, value in (token.partition("=") for token in tokens):
                    variables[name] = value
            elif (
                not _BUILD_TOOLS.isdisjoint(tokens)
                and _runner_operation(command, _NON_TEST_COMMAND_OPERATIONS)
                in (None, recipe.operation)
                and not _CARGO_RESOLUTION_RE.search(command)
            ):
                invocations.append(tokens)
    return invocations


def _substitute(token: str, variables: Mapping[str, str]) -> str:
    return _VARIABLE_RE.sub(
        lambda match: variables.get(match.group(1) or match.group(2), match.group(0)), token
    )


def _passed(tokens: Sequence[str], options: frozenset[str]) -> list[tuple[str, str]]:
    """Each of *options* that *tokens* give, with its value, attached or not."""
    passed: list[tuple[str, str]] = []
    for token, following in itertools.pairwise([*tokens, ""]):
        option, attached, value = token.partition("=")
        if option in options:
            valueless = option in _VALUELESS_BUILD_OPTIONS
            passed.append((option, value if attached or valueless else following))
    return passed


def _check_variant_build(
    repository: _Repository, recipe: Recipe, declared: frozenset[str]
) -> Iterator[Diagnostic]:
    """A variant that builds what its class command builds runs part of the class
    again, and the tests that only its own build compiles run nowhere."""
    config = repository.runner(recipe)
    if config is None:
        return
    options = config.profile.build_options
    owners = [repository.graph.recipe(f"{recipe.scope}-test-{cls}") for cls in declared]
    of_classes = {build for owner in owners for build in _builds(repository, owner, options)}
    if _builds(repository, recipe, options) <= of_classes:
        yield Diagnostic(
            "variant-of-no-build",
            f"`{recipe.name}` builds what the command owning its class builds; a variant "
            f"changes the build or the resolution through "
            f"{', '.join(sorted(options)) or 'an option, and its runner has none'}",
        )


def _builds(repository: _Repository, recipe: Recipe, options: frozenset[str]) -> set[str]:
    """Each of *options* that *recipe*'s test invocations pass, with what follows
    it."""
    return {
        build
        for tokens in _test_invocations(repository, recipe)
        for build in _built(tokens, options)
    }


def _built(tokens: Sequence[str], options: frozenset[str]) -> set[str]:
    return {
        f"{token} {argument}"
        for token, argument in itertools.pairwise([*tokens, ""])
        if token.partition("=")[0] in options
    }


def _check_build_directories(repository: _Repository, scope: str) -> Iterator[Diagnostic]:
    """§7's build directory of its own, where the runner's toolchain has one to
    share: no two of a scope's class commands and variants may name the same, and
    a variant that runs no tests shares none with any command of the scope."""
    config = repository.runners.get(scope)
    if config is None or (placed := config.profile.build_directory) is None:
        return
    owners = {
        _build_directory(repository, recipe, placed): f"the {placed.variable} of `{recipe.name}`"
        for recipe in repository.public
        if recipe.scope == scope and _is_scheduling_test(recipe)
    }
    owners[placed.default] = "the default one"
    for recipe in repository.scope_variants(scope):
        if recipe.operation != "test":
            continue
        directory = _build_directory(repository, recipe, placed)
        if directory in owners:
            yield _shared_build_directory(recipe, owners[directory])
        owners.setdefault(directory, f"the {placed.variable} of `{recipe.name}`")
    yield from _check_non_test_build_directories(repository, scope, placed)


def _check_non_test_build_directories(
    repository: _Repository, scope: str, placed: runner_config.BuildDirectory
) -> Iterator[Diagnostic]:
    """Every other command's directories are taken before any of these variants'
    are."""

    def is_judged(recipe: Recipe) -> bool:
        return bool(recipe.declared_variants) and recipe.operation != "test"

    taken = {placed.default: "the default one"}
    for recipe in sorted((r for r in repository.public if r.scope == scope), key=is_judged):
        directories = {
            directory
            for run in _build_invocations(repository, recipe)
            if placed.tool in run
            for directory in _directories_of(run, placed)
        }
        if is_judged(recipe):
            for directory in sorted(directories & taken.keys()):
                yield _shared_build_directory(recipe, taken[directory])
        for directory in directories:
            taken.setdefault(directory, f"the {placed.variable} of `{recipe.name}`")


def _shared_build_directory(recipe: Recipe, owner: str) -> Diagnostic:
    return Diagnostic(
        "shared-build-directory",
        f"`{recipe.name}` builds into {owner}; a variant has a build "
        f"directory of its own, since each build would otherwise replace the other's",
    )


def _directories_of(tokens: Sequence[str], placed: runner_config.BuildDirectory) -> set[str]:
    """Every directory a build writes, relative to the module it runs in, in one
    spelling whichever the recipe uses."""
    named = dict(_passed(tokens, frozenset({placed.variable, placed.option})))
    directory = named.get(placed.option) or named.get(placed.variable) or placed.default
    directory = posixpath.normpath(directory.removeprefix(f"{_MODULE_DIRECTORY}/"))
    return {directory} | {
        posixpath.join(directory, nested)
        for subcommand, nested in placed.nested.items()
        if subcommand in tokens
    }


def _build_directory(
    repository: _Repository, recipe: Recipe, placed: runner_config.BuildDirectory
) -> str:
    """The directory *recipe*'s test invocation builds into, relative to the module
    it runs in, in one spelling whichever the recipe uses."""
    assignment = f"{placed.variable}="
    assigned = (
        token.removeprefix(assignment).removeprefix(f"{_MODULE_DIRECTORY}/")
        for tokens in _test_invocations(repository, recipe)
        for token in tokens
        if token.startswith(assignment)
    )
    return posixpath.normpath(next(assigned, placed.default))


def _check_composed(
    repository: _Repository, aggregate: str, required: Sequence[str]
) -> Iterator[Diagnostic]:
    if not repository.declares(aggregate):
        yield Diagnostic(
            "missing-aggregate",
            f"the graph exposes no `{aggregate}` aggregate over {', '.join(required)}",
        )
        return
    reached = {recipe.name for recipe in repository.graph.closure(aggregate)}
    for name in required:
        if name not in reached:
            yield Diagnostic(
                "incomplete-aggregate",
                f"`{aggregate}` does not compose `{name}`, so it gates less than its name claims",
            )


def _variant_composers(repository: _Repository) -> Mapping[str, tuple[str, ...]]:
    """The only commands §7 lets compose each variant and each variants
    aggregate."""
    composers: dict[str, tuple[str, ...]] = {VARIANTS_AGGREGATE: (COMPLETE_AGGREGATE,)}
    for scope in repository.scopes:
        aggregate = f"{scope}-{VARIANTS_AGGREGATE}"
        composers[aggregate] = (VARIANTS_AGGREGATE, f"{scope}-check-all")
        composers.update((recipe.name, (aggregate,)) for recipe in repository.scope_variants(scope))
    return composers


def _check_variant_composers(repository: _Repository) -> Iterator[Diagnostic]:
    """Judged at each edge, so a variant reached through another command is
    reported where the composition leaves the variants."""
    composers = _variant_composers(repository)
    aggregates = {VARIANTS_AGGREGATE, *(f"{s}-{VARIANTS_AGGREGATE}" for s in repository.scopes)}
    for recipe in repository.graph.recipes:
        for dependency in recipe.dependencies:
            allowed = composers.get(dependency)
            if allowed is not None and recipe.name not in allowed:
                yield Diagnostic(
                    "misplaced-variant",
                    f"`{recipe.name}` composes `{dependency}`, which only "
                    f"{' and '.join(f'`{name}`' for name in allowed)} may compose",
                )
            elif allowed is None and recipe.name in aggregates:
                yield Diagnostic(
                    "foreign-test-in-aggregate",
                    f"`{recipe.name}` composes `{dependency}`; a variants aggregate composes "
                    f"build variants and nothing else",
                )


def _check_scope_aggregates(repository: _Repository, scope: str) -> Iterator[Diagnostic]:
    """§7's scope level: a merge gate, and one aggregate per class that runs that
    class's owner and no other class's."""
    graph = repository.graph
    classes = repository.scope_classes(scope)
    if scope in repository.language_scopes and not repository.declares(f"{scope}-check"):
        yield Diagnostic(
            "missing-aggregate",
            f"`{scope}` exposes no `{scope}-check` aggregate; a language scope has a merge "
            f"gate of its own, and nothing else in the graph provides it",
        )
    for scheduling_class in classes:
        aggregate = f"{scope}-check-{scheduling_class}"
        if not repository.declares(aggregate):
            yield Diagnostic(
                "missing-aggregate",
                f"`{scope}` declares the scheduling class `{scheduling_class}` but exposes "
                f"no `{aggregate}` aggregate for it",
            )
            continue
        reached = {recipe.name for recipe in graph.closure(aggregate)}
        owner = f"{scope}-test-{scheduling_class}"
        if owner not in reached:
            yield Diagnostic(
                "incomplete-aggregate",
                f"`{aggregate}` does not compose `{owner}`, so the class it names is not "
                f"what it runs",
            )
        for other in classes:
            foreign = f"{scope}-test-{other}"
            if other != scheduling_class and foreign in reached:
                yield Diagnostic(
                    "foreign-test-in-aggregate",
                    f"`{aggregate}` composes `{foreign}`, which belongs to the "
                    f"`{other}` class; class selections must stay disjoint",
                )
    yield from _check_scheduling_guard(repository, scope, classes)
    yield from _check_scope_merge_gate(repository, scope, classes)


def _check_scope_merge_gate(
    repository: _Repository, scope: str, classes: Sequence[str]
) -> Iterator[Diagnostic]:
    """§7's top level, one level down: a language scope's `<scope>-check` is its
    merge gate, composing the classes and coverage `check` composes and none of
    the classes it excludes, composed by no repository-wide aggregate, and
    `<scope>-check-all` completes it where it omits a class the scope declares.

    Both are read through the closure, as the top level is: §7 fixes what each
    must reach, not the shape of the composition reaching it. Which
    repository-wide commands a merge gate repeats is not readable from the graph,
    so it is not judged here.
    """
    merge = f"{scope}-check"
    if scope not in repository.language_scopes or not repository.declares(merge):
        return
    yield from _check_language_gates_composed_by_repository(repository, scope)
    reached = {recipe.name for recipe in repository.graph.closure(merge)}
    known = [cls for cls in classes if cls in _SCHEDULING_CLASSES]
    for scheduling_class in known:
        aggregate = f"{scope}-check-{scheduling_class}"
        if (
            _SCHEDULING_CLASSES[scheduling_class].merge_gate
            and repository.declares(aggregate)
            and aggregate not in reached
        ):
            yield Diagnostic(
                "incomplete-merge-gate",
                f"`{merge}` does not compose `{aggregate}`; §7 excludes only the classes "
                f"it names, and `{scheduling_class}` is not one of them",
            )
    yield from _check_merge_gate_runs(repository, scope)
    omitted = [cls for cls in known if not _SCHEDULING_CLASSES[cls].merge_gate]
    if repository.scope_variants(scope):
        omitted.append("variants")
    if omitted:
        yield from _check_scope_complete_aggregate(repository, scope, omitted)


def _check_language_gates_composed_by_repository(
    repository: _Repository, scope: str
) -> Iterator[Diagnostic]:
    """Judged at each edge leaving the repository-wide recipes, so a gate reached
    through a scoped recipe is found and each composition is reported once."""
    graph = repository.graph
    gates = {f"{scope}-check", f"{scope}-check-all"}
    for recipe in graph.recipes:
        if recipe.scope is not None:
            continue
        for dependency in recipe.dependencies:
            if graph.recipe(dependency).scope is None:
                continue
            if dependency in gates:
                composed, path = [dependency], ""
            else:
                reached = {step.name for step in graph.closure(dependency)}
                composed, path = sorted(gates & reached), f" through `{dependency}`"
            for gate in composed:
                yield Diagnostic(
                    "language-gate-in-repository-aggregate",
                    f"`{recipe.name}` composes `{gate}`{path}; a repository aggregate reaches "
                    f"a language's classes through its class aggregates, never through its gates",
                )


def _check_merge_gate_runs(
    repository: _Repository, scope: str | None = None
) -> Iterator[Diagnostic]:
    """Check execution owners as well as class names: a gate can reach a class's
    work directly, and coverage and graph checks can live outside all classes."""
    merge = MERGE_AGGREGATE if scope is None else f"{scope}-check"
    runs = repository.blocking_owners(merge)
    variants = {recipe.name for recipe in repository.public if recipe.declared_variants}
    excluded = set(variants)
    if leaked := runs & variants:
        yield Diagnostic(
            "variant-in-merge-gate",
            f"`{merge}` runs {', '.join(sorted(leaked))}; §7 excludes build variants from a "
            f"merge gate",
        )
    for scheduling_class in repository.scheduling_classes:
        aggregate = f"check-{scheduling_class}"
        known = _SCHEDULING_CLASSES.get(scheduling_class)
        if known is None or known.merge_gate or not repository.declares(aggregate):
            continue
        owners = repository.blocking_owners(aggregate)
        excluded.update(owners)
        if leaked := runs & owners:
            yield Diagnostic(
                "excluded-class-in-merge-gate",
                f"`{merge}` runs {', '.join(sorted(leaked))}, which the `{scheduling_class}` "
                f"class owns; §7 excludes that class from a merge gate",
            )

    if scope is None:
        required = repository.blocking_owners(COMPLETE_AGGREGATE) - excluded
        if not _runs_graph_check(repository, runs):
            yield Diagnostic(
                "missing-graph-check",
                f"`{merge}` must run the blocking graph check (§8)",
            )
    elif repository.declares(MERGE_AGGREGATE):
        required = {
            owner
            for owner in repository.blocking_owners(MERGE_AGGREGATE)
            if (recipe := repository.graph.recipe(owner)).scope == scope
            and recipe.operation == "coverage"
        }
    else:
        return
    for missing in sorted(required - runs):
        yield Diagnostic(
            "incomplete-merge-gate",
            f"`{merge}` does not run `{missing}`, a required blocking command",
        )


def _runs_graph_check(repository: _Repository, owners: set[str]) -> bool:
    return any(
        invokes_module(words, "reference_harness.check_gates")
        for owner in owners
        if (recipe := repository.graph.recipe(owner)).operation == "check"
        for line in recipe.body
        for words in simple_commands(line)
    )


def _check_scope_complete_aggregate(
    repository: _Repository, scope: str, omitted: Sequence[str]
) -> Iterator[Diagnostic]:
    merge, complete = f"{scope}-check", f"{scope}-check-all"
    if not repository.declares(complete):
        yield Diagnostic(
            "missing-aggregate",
            f"`{scope}` declares {', '.join(omitted)}, which `{merge}` omits, but exposes no "
            f"`{complete}` aggregate composing them with its merge gate",
        )
        return
    completed = {recipe.name for recipe in repository.graph.closure(complete)}
    for name in (merge, *(f"{scope}-check-{cls}" for cls in omitted)):
        if repository.declares(name) and name not in completed:
            yield Diagnostic(
                "incomplete-aggregate",
                f"`{complete}` does not compose `{name}`, so the scope's complete aggregate "
                f"gates less than its name claims",
            )


def _test_invocations(repository: _Repository, recipe: Recipe) -> list[list[str]]:
    """The words of each line of *recipe* that runs tests. A body preserves its
    source spelling, so the file's own assignments are applied first."""
    return [
        _shell_tokens(repository.graph.expand(line))
        for line in recipe.body
        if "test" in _runner_operations(line, _RUNNER_OPERATIONS)
    ]


def _selections(
    repository: _Repository, recipe: Recipe, profile: runner_config.RunnerProfile
) -> frozenset[str]:
    """What *recipe*'s test invocations give the runner's own selection flag.

    Only that argument is read, and only after the runner is named: a path, an
    option, or a coverage threshold that happens to spell a class name is not a
    selection, and what launches the runner may have a flag of the same
    spelling.
    """
    return frozenset(
        argument
        for tokens in _test_invocations(repository, recipe)
        if profile.runner in tokens
        for flag, argument in itertools.pairwise(tokens[tokens.index(profile.runner) :])
        if flag == profile.selection_flag
    )


def _check_class_selection(
    repository: _Repository, recipe: Recipe, declared: frozenset[str]
) -> Iterator[Diagnostic]:
    """§7's class owner — the command holding one test-runner invocation *for
    that class* — and §5's disjoint and collectively complete selections: what
    the command runs must be the class it declares. The selection is therefore
    the class's name alone: an expression over names, or an option that discards
    the partition the configuration draws, can select another class's tests.

    Counting a class owner's test-runner invocations says the selection is made
    once; it says nothing about which selection. A command naming one class and
    selecting another leaves its own class unrun and another class run twice,
    and both aggregates still pass.
    """
    config = repository.runner(recipe)
    if config is None:
        return
    selected = _selections(repository, recipe, config.profile)
    if selected != declared:
        yield Diagnostic(
            "scheduling-recipe-selection",
            f"`{recipe.name}` selects {', '.join(sorted(selected)) or 'no scheduling class'} "
            f"rather than exactly {', '.join(sorted(declared))}; a command declaring a class "
            f"runs that class's tests and no others",
        )
    passed = {token for tokens in _test_invocations(repository, recipe) for token in tokens}
    for override in sorted(config.profile.selection_overrides & passed):
        yield Diagnostic(
            "scheduling-recipe-selection",
            f"`{recipe.name}` passes `{override}`, which discards the partition that keeps "
            f"its class's tests apart from every other's",
        )


def _check_scheduling_guard(
    repository: _Repository, scope: str, classes: Sequence[str]
) -> Iterator[Diagnostic]:
    """§5's closing requirement: the class declared is one the contract defines,
    and the resource defining it is confined by a blocking check that one of the
    scope's own class aggregates runs."""
    reachable: set[str] = set()
    for scheduling_class in classes:
        aggregate = f"{scope}-check-{scheduling_class}"
        if repository.declares(aggregate):
            reachable.update(recipe.name for recipe in repository.graph.closure(aggregate))
    for scheduling_class in classes:
        if scheduling_class not in _SCHEDULING_CLASSES:
            yield Diagnostic(
                "unknown-scheduling-class",
                f"`{scope}` declares the scheduling class `{scheduling_class}`, which is "
                f"outside §5's closed vocabulary ({', '.join(sorted(_SCHEDULING_CLASSES))}); a "
                f"class named elsewhere has no membership rule and no defining resource for a "
                f"blocking check to confine",
            )
            continue
        qualifier = _SCHEDULING_CLASSES[scheduling_class].guard
        if qualifier is None:
            continue
        guard = f"{scope}-check-{qualifier}"
        if guard not in reachable:
            yield Diagnostic(
                "missing-scheduling-guard",
                f"`{scope}` declares the scheduling class `{scheduling_class}` but no class "
                f"aggregate runs `{guard}`; a class whose defining resource is reachable by "
                f"another route understates what its tests need",
            )


def _check_repository_aggregates(repository: _Repository) -> Iterator[Diagnostic]:
    """§7's repository level: one aggregate per class over the scopes, and one
    complete aggregate over the classes."""
    yield from _check_class_aggregates(repository)
    for name in (MERGE_AGGREGATE, COMPLETE_AGGREGATE):
        if not repository.declares(name):
            yield Diagnostic(
                "missing-aggregate",
                f"the repository exposes no `{name}` aggregate over its scheduling classes",
            )
            return
    yield from _check_top_level_aggregates(repository)
    yield from _check_merge_gate_runs(repository)
    yield from _check_class_aggregate_overlap(repository)


def _check_class_aggregates(repository: _Repository) -> Iterator[Diagnostic]:
    graph = repository.graph
    missing = [
        scheduling_class
        for scheduling_class in repository.scheduling_classes
        if not repository.declares(f"check-{scheduling_class}")
    ]
    for scheduling_class in missing:
        yield Diagnostic(
            "missing-aggregate",
            f"the repository declares the scheduling class `{scheduling_class}` but no "
            f"`check-{scheduling_class}` aggregate over the scopes that run it",
        )
    composed = {
        scheduling_class: set(graph.recipe(f"check-{scheduling_class}").dependencies)
        for scheduling_class in repository.scheduling_classes
        if scheduling_class not in missing
    }
    for scope in repository.scopes:
        yield from _check_scope_class_ownership(repository, scope, composed)


def _check_scope_class_ownership(
    repository: _Repository, scope: str, composed: Mapping[str, set[str]]
) -> Iterator[Diagnostic]:
    classes = repository.scope_classes(scope)
    for scheduling_class in classes:
        aggregate = f"{scope}-check-{scheduling_class}"
        if (
            scheduling_class in composed
            and repository.declares(aggregate)
            and aggregate not in composed[scheduling_class]
        ):
            yield Diagnostic(
                "incomplete-aggregate",
                f"`check-{scheduling_class}` does not compose `{aggregate}`, so it gates "
                f"less than its name claims",
            )
    # A scope with no class of its own belongs to exactly one class aggregate:
    # omitted it is ungated, and composed twice it runs once per CI lane.
    if classes or not repository.declares(f"{scope}-check"):
        return
    carriers = [
        scheduling_class
        for scheduling_class, dependencies in composed.items()
        if f"{scope}-check" in dependencies
    ]
    if len(carriers) != 1:
        yield Diagnostic(
            "ambiguous-class-ownership",
            f"`{scope}-check` declares no scheduling class and is composed by "
            f"{len(carriers)} class aggregate(s); exactly one must run it",
        )


def _check_top_level_aggregates(repository: _Repository) -> Iterator[Diagnostic]:
    # Both are read through the closure rather than the direct dependencies: §7
    # fixes what each must reach, not the shape of the composition reaching it,
    # and the complete aggregate reaches most of its classes through the merge
    # gate it composes.
    complete = {recipe.name for recipe in repository.graph.closure(COMPLETE_AGGREGATE)}
    merge = {recipe.name for recipe in repository.graph.closure(MERGE_AGGREGATE)}
    for scheduling_class in repository.scheduling_classes:
        aggregate = f"check-{scheduling_class}"
        if not repository.declares(aggregate):
            continue
        if aggregate not in complete:
            yield Diagnostic(
                "incomplete-aggregate",
                f"`{COMPLETE_AGGREGATE}` does not compose `{aggregate}`, so the complete "
                f"aggregate omits the `{scheduling_class}` class",
            )
        gates_merge = _SCHEDULING_CLASSES[scheduling_class].merge_gate
        if gates_merge and aggregate not in merge:
            yield Diagnostic(
                "incomplete-merge-gate",
                f"`{MERGE_AGGREGATE}` does not compose `{aggregate}`; §7 excludes only the "
                f"classes it names, and `{scheduling_class}` is not one of them",
            )
        if not gates_merge and aggregate in merge:
            yield Diagnostic(
                "excluded-class-in-merge-gate",
                f"`{MERGE_AGGREGATE}` composes `{aggregate}`, which §7 excludes from it; the "
                f"merge gate is what a reader runs after every change",
            )


def _check_class_aggregate_overlap(repository: _Repository) -> Iterator[Diagnostic]:
    owners: dict[str, set[str]] = {}
    for scheduling_class in repository.scheduling_classes:
        aggregate = f"check-{scheduling_class}"
        if repository.declares(aggregate):
            owners[scheduling_class] = set(repository.execution_owners(aggregate))
    for first, second in _pairs(sorted(owners)):
        shared = owners[first] & owners[second]
        if shared:
            yield Diagnostic(
                "overlapping-class-aggregates",
                f"`check-{first}` and `check-{second}` both run {', '.join(sorted(shared))}; "
                f"the class aggregates run as separate jobs, so a shared owner runs twice",
            )


def _check_gate_ownership(repository: _Repository) -> Iterator[Diagnostic]:
    """§5's "every logical gate has exactly one execution owner inside a complete
    aggregate", read from the complete aggregate outwards.

    The class aggregates decide which gates run *together*; only the repository's
    own complete aggregate decides which gates run *at all*. A blocking command
    it never reaches is a verdict nobody asks for, and every other rule here
    still passes over it.

    Two kinds of command are legitimately outside it, both by the contract's own
    reckoning: a non-blocking operation belongs to no gate (§2, §7), and a
    focused selector cuts across the scheduling partition, so §3 requires it to
    be no aggregate's dependency.
    """
    if not repository.declares(COMPLETE_AGGREGATE):
        return
    owned = set(repository.execution_owners(COMPLETE_AGGREGATE))
    for recipe in repository.public:
        if recipe.role != "execution" or recipe.name in owned:
            continue
        if recipe.operation not in BLOCKING_OPERATIONS or _is_focused_test(recipe):
            continue
        yield Diagnostic(
            "unowned-gate",
            f"`{recipe.name}` performs a blocking `{recipe.operation}` that "
            f"`{COMPLETE_AGGREGATE}` never runs; "
            f"a gate outside the complete aggregate passes only while someone remembers to "
            f"invoke it",
        )


def _pairs(values: Sequence[str]) -> Iterator[tuple[str, str]]:
    for index, first in enumerate(values):
        for second in values[index + 1 :]:
            yield (first, second)


def _check_runtime(repository: _Repository) -> Iterator[Diagnostic]:
    """§6's declared runtime class, and the derivation an aggregate cannot
    understate."""
    for recipe in repository.public:
        declared = [
            value.removeprefix("runtime:")
            for value in recipe.metadata
            if value.startswith("runtime:")
        ]
        unknown = [value for value in declared if value not in RUNTIME_CLASSES]
        if unknown:
            yield Diagnostic(
                "unknown-runtime-class",
                f"`{recipe.name}` declares the runtime class {', '.join(unknown)}; a runtime "
                f"class is one of {', '.join(RUNTIME_CLASSES)}",
            )
        elif not declared and recipe.role == "execution":
            yield Diagnostic(
                "missing-runtime-class",
                f"`{recipe.name}` declares no runtime class; a reader cannot tell what running "
                f"it costs without running it",
            )
        if len(declared) > 1:
            yield Diagnostic(
                "ambiguous-runtime-class",
                f"`{recipe.name}` declares {len(declared)} runtime classes "
                f"({', '.join(declared)}); a command costs one thing",
            )
        effective = repository.graph.resolve(recipe.name).understated_runtime_class
        if effective is not None:
            yield Diagnostic(
                "understated-runtime-class",
                f"`{recipe.name}` declares {', '.join(sorted(recipe.declared_runtime_classes))} "
                f"but its closure is `{effective}`; a prerequisite costs what it costs",
            )


def _check_runner_config(repository: _Repository) -> Iterator[Diagnostic]:
    """§5's mechanical enforcement, in the one place the runner reads it."""
    for scope in repository.scopes:
        classes = repository.scope_classes(scope)
        if not classes:
            continue
        module_dir = repository.module_dir(scope)
        if module_dir is None or not module_dir.is_dir():
            yield Diagnostic(
                "unresolvable-scope-directory",
                f"`{scope}` runs tests but the file declares no directory for it; a scope "
                f"outside `languages/` names its path in an assignment called `{scope}`",
            )
            continue
        config = repository.runners.get(scope)
        if config is None:
            known = ", ".join(profile.runner for profile in runner_config.PROFILES)
            yield Diagnostic(
                "missing-runner-configuration",
                f"`{scope}` declares a scheduling partition but {module_dir.name} holds no "
                f"readable configuration for any runner this check reads ({known})",
            )
            continue
        for scheduling_class in classes:
            if scheduling_class not in config.catalog:
                yield Diagnostic(
                    "missing-class-catalog",
                    f"`{scope}` selects the scheduling class `{scheduling_class}` but its "
                    f"runner catalog does not declare it",
                )
        if not config.rejects_unknown_classes:
            yield Diagnostic(
                "permissive-markers",
                f"`{scope}`'s runner does not enable {config.profile.strictness_flag}, so a "
                f"misspelled scheduling class silently selects nothing",
            )


def _test_root(repository: _Repository, scope: str) -> Path | None:
    """The one test root *scope*'s runner configuration declares, or ``None``
    when it declares none, several, or one outside the scope's own directory."""
    config = repository.runners.get(scope)
    if config is None or len(config.test_paths) != 1:
        return None
    language_dir = repository.language_dir(scope)
    test_root = language_dir / config.test_paths[0]
    if not test_root.resolve().is_relative_to(language_dir.resolve()):
        return None
    return test_root


def _check_layout(repository: _Repository) -> Iterator[Diagnostic]:
    """§3's six surfaces and §4's closed test root, for every language scope."""
    for scope in repository.language_scopes:
        test_root = _test_root(repository, scope)
        config = repository.runners.get(scope)
        if test_root is None or config is None or not test_root.is_dir():
            yield Diagnostic(
                "ambiguous-test-root",
                f"`{scope}` declares no single test root, so the closed-entry rule has "
                f"nothing to apply to",
            )
            continue
        for qualifier, directory in SURFACES.items():
            if not (test_root / directory).is_dir():
                yield Diagnostic(
                    "missing-surface-directory",
                    f"`{scope}` has no `{directory}/` under {test_root.name}/; every language "
                    f"scope provides all six primary semantic surfaces",
                )
            recipe_name = f"{scope}-test-{qualifier}"
            if not repository.declares(recipe_name):
                yield Diagnostic(
                    "missing-surface-recipe",
                    f"`{scope}` exposes no `{recipe_name}` command for its {directory}/ surface",
                )
                continue
            yield from _check_surface_selection(repository, recipe_name, directory)
        for entry in sorted(test_root.iterdir()):
            if entry.name.startswith((".", "__")):
                continue
            if entry.is_dir() and entry.name in (*SURFACES.values(), SUPPORT_DIRECTORY):
                continue
            if entry.is_file() and entry.name in config.profile.root_files:
                continue
            yield Diagnostic(
                "unexpected-test-root-entry",
                f"`{scope}` holds `{entry.name}` at the root of {test_root.name}/; the root "
                f"holds the surface directories, {SUPPORT_DIRECTORY}/, and the files "
                f"{config.profile.runner} requires",
            )


def _check_surface_selection(
    repository: _Repository, recipe_name: str, directory: str
) -> Iterator[Diagnostic]:
    recipe = repository.graph.recipe(recipe_name)
    segments = {
        segment
        for line in recipe.body
        for token in repository.graph.expand(line).split()
        for segment in token.split("/")
    }
    selected = segments & set(SURFACES.values())
    if selected != {directory}:
        yield Diagnostic(
            "surface-recipe-selection",
            f"`{recipe_name}` selects {', '.join(sorted(selected)) or 'no surface'} rather "
            f"than exactly {directory}/",
        )


def _check_ci(repository: _Repository) -> Iterator[Diagnostic]:
    """§9: the same interface as local verification, covering the same graph."""
    if repository.jobs is None:
        yield Diagnostic(
            "missing-ci-workflow",
            f"{CI_WORKFLOW} does not exist, so no job list can be compared with the graph",
        )
        return

    covered: set[str] = set()
    ownership: dict[str, set[str]] = {}
    for job in repository.jobs:
        resolved = [name for name in job.invoked if repository.declares(name)]
        yield from _check_ci_job(repository, job, resolved)
        owners = {owner for name in resolved for owner in repository.blocking_owners(name)}
        if owners:
            ownership[job.identifier] = owners
        covered |= owners

    for first, second in _pairs(sorted(ownership)):
        shared = ownership[first] & ownership[second]
        if shared:
            yield Diagnostic(
                "ci-duplicate-ownership",
                f"jobs `{first}` and `{second}` both run {', '.join(sorted(shared))}; a matrix "
                f"expands one job, and anything else is a gate owned twice",
            )

    if not repository.declares(COMPLETE_AGGREGATE):
        return
    for missing in sorted(repository.blocking_owners(COMPLETE_AGGREGATE) - covered):
        yield Diagnostic(
            "ci-uncovered-gate",
            f"no job runs `{missing}`; the union of jobs covers the complete required check "
            f"graph even when CI parallelizes it",
        )


def _check_ci_job(
    repository: _Repository, job: ci_workflow.Job, resolved: Sequence[str]
) -> Iterator[Diagnostic]:
    """One job invokes, by its own identifier, only commands the graph declares,
    and embeds no gate of its own; ``resolved`` is what it invokes that the graph
    declares."""
    for command in job.commands:
        for performed in _runner_operations(command, _NON_TEST_COMMAND_OPERATIONS):
            yield Diagnostic(
                "ci-embedded-gate",
                f"job `{job.identifier}` runs `{command.strip()}`, embedding a "
                f"`{performed}` gate a canonical command already owns",
            )
    unknown = [name for name in job.invoked if not repository.declares(name)]
    for name in unknown:
        yield Diagnostic(
            "ci-unknown-recipe",
            f"job `{job.identifier}` invokes `just {name}`, which the graph does not declare",
        )
    if resolved and job.identifier not in resolved:
        yield Diagnostic(
            "ci-job-name-mismatch",
            f"job `{job.identifier}` runs {', '.join(sorted(set(resolved)))}; a job's "
            f"identifier matches the command it executes",
        )
    elif not resolved and repository.declares(job.identifier):
        yield Diagnostic(
            "ci-missing-invocation",
            f"job `{job.identifier}` names a command but does not invoke it; the primary "
            f"verification step invokes that command directly",
        )


_RELEVANT_OUTPUT = "relevant"
"""The output a relevance job answers with: ``true`` or ``false``."""

_VERDICT_MODULE = "reference_harness.cloud_verdict"
"""The supervisor a verdict job runs."""

_EVENT_CONDITION_RE = re.compile(r"^github\.event_name\s*==\s*'([a-z_]+)'$")
_ORDINARY_TRIGGERS = frozenset({"push", "pull_request"})


def _relevance_gated_jobs(repository: _Repository, scheduling_class: str) -> list[ci_workflow.Job]:
    """Every job running a gate *scheduling_class*'s aggregate owns."""
    owners = set(repository.execution_owners(f"check-{scheduling_class}"))
    assert repository.jobs is not None
    return [
        job
        for job in repository.jobs
        if any(
            repository.declares(name) and owners & set(repository.execution_owners(name))
            for name in job.invoked
        )
    ]


def _check_class_job(
    job: ci_workflow.Job, relevance: str, verdict: str, workflow: ci_workflow.Workflow
) -> Iterator[Diagnostic]:
    gate = rf"needs\.{re.escape(relevance)}\.outputs\.{_RELEVANT_OUTPUT}\s*==\s*'true'"
    if relevance not in job.needs or not re.fullmatch(gate, (job.condition or "").strip()):
        yield Diagnostic(
            "ungated-class-job",
            f"job `{job.identifier}` must need `{relevance}` and run only when its "
            f"`{_RELEVANT_OUTPUT}` output says so",
        )
    if verdict in job.needs:
        yield Diagnostic(
            "verdict-dependency",
            f"job `{job.identifier}` needs `{verdict}`; the class job and its verdict must "
            f"not depend on each other",
        )
    try:
        cloud_verdict.expected_cells(workflow, job.identifier)
    except cloud_verdict.CellDeclarationError as refused:
        yield Diagnostic("undeclared-cells", f"{refused}; the verdict names cells from it")


def _check_verdict_job(
    job: ci_workflow.Job, relevance: str, class_jobs: Sequence[str]
) -> Iterator[Diagnostic]:
    if job.needs != (relevance,) or job.condition != "always()":
        yield Diagnostic(
            "verdict-dependency",
            f"job `{job.identifier}` must need `{relevance}` alone and run `if: always()`; a "
            f"verdict waiting on the class job waits as long as its runner never arrives",
        )
    supervised = {
        argument
        for command in job.commands
        for tokens in simple_commands(command)
        if invokes_module(tokens, _VERDICT_MODULE)
        for flag, argument in itertools.pairwise(tokens)
        if flag == "--job"
    }
    if supervised != set(class_jobs):
        yield Diagnostic(
            "unsupervised-class-job",
            f"job `{job.identifier}` must run `{_VERDICT_MODULE}` over "
            f"{', '.join(f'`{name}`' for name in class_jobs)}",
        )


def _event_conditioned(condition: str | None, *, scheduled_database: bool = False) -> bool:
    if condition is None:
        return False
    allowed = _ORDINARY_TRIGGERS | ({"schedule"} if scheduled_database else set())
    return all(
        (match := _EVENT_CONDITION_RE.fullmatch(part.strip())) is not None
        and match.group(1) in allowed
        for part in condition.split("||")
    )


def _scheduled_database_path(repository: _Repository) -> set[str]:
    assert repository.workflow is not None
    by_identifier = {job.identifier: job for job in repository.workflow.jobs}
    pending = [job.identifier for job in _relevance_gated_jobs(repository, "db")]
    path: set[str] = set()
    while pending:
        identifier = pending.pop()
        if identifier not in path:
            path.add(identifier)
            job = by_identifier.get(identifier)
            if job is not None:
                pending.extend(job.needs)
    return path


def _check_relevance_gating(repository: _Repository) -> Iterator[Diagnostic]:
    """§9's relevance-gated classes: a relevance job, the class job gated on it,
    and an always-run verdict job depending on neither the class job nor the
    other way round. Extra triggers run that path alone, except explicitly
    selected scheduled database compatibility work."""
    workflow = repository.workflow
    if workflow is None:
        return
    by_identifier = {job.identifier: job for job in workflow.jobs}
    path: set[str] = set()
    for scheduling_class in repository.scheduling_classes:
        record = _SCHEDULING_CLASSES.get(scheduling_class)
        if record is None or not record.relevance_gated:
            continue
        relevance, verdict = f"{scheduling_class}-relevance", f"{scheduling_class}-verdict"
        class_jobs = _relevance_gated_jobs(repository, scheduling_class)
        path |= {relevance, verdict, *(job.identifier for job in class_jobs)}
        relevance_job = by_identifier.get(relevance)
        if relevance_job is None or _RELEVANT_OUTPUT not in relevance_job.outputs:
            yield Diagnostic(
                "missing-relevance-job",
                f"`{scheduling_class}` runs only for relevant changes, so a job `{relevance}` "
                f"must answer with a `{_RELEVANT_OUTPUT}` output",
            )
        for job in class_jobs:
            yield from _check_class_job(job, relevance, verdict, workflow)
        verdict_job = by_identifier.get(verdict)
        if verdict_job is None:
            yield Diagnostic(
                "missing-verdict-job",
                f"`{scheduling_class}` runs only for relevant changes, so an always-run job "
                f"`{verdict}` must be its required status",
            )
        else:
            yield from _check_verdict_job(
                verdict_job, relevance, [job.identifier for job in class_jobs]
            )
    if not path or workflow.triggers <= _ORDINARY_TRIGGERS:
        return
    database_path = _scheduled_database_path(repository)
    for job in workflow.jobs:
        if job.identifier not in path and not _event_conditioned(
            job.condition, scheduled_database=job.identifier in database_path
        ):
            yield Diagnostic(
                "unconditioned-job",
                f"job `{job.identifier}` runs on every trigger; the workflow also triggers "
                f"for relevance-gated work; other jobs explicitly select push/pull-request "
                f"events, or scheduled database compatibility work",
            )


def _operational_maps(repository: _Repository) -> dict[str | None, Path]:
    """Each operational map and the scope it speaks for. The repository's own map
    speaks for every scope, so a scoped job is answerable to two of them."""
    maps: dict[str | None, Path] = {None: repository.root / OPERATIONAL_MAP}
    for scope in repository.language_scopes:
        maps[scope] = repository.language_dir(scope) / OPERATIONAL_MAP
    return maps


def _language_specs(repository: _Repository) -> list[Path]:
    """Binding pages may cite commands without duplicating the command catalog."""
    return [
        spec
        for scope in repository.language_scopes
        for spec in sorted((repository.language_dir(scope) / "spec").glob("*.md"))
    ]


def _agent_guidance(repository: _Repository) -> list[Path]:
    """Each agent-guidance document that exists, over the audiences the
    operational maps have."""
    candidates = [repository.root / AGENT_GUIDANCE] + [
        repository.language_dir(scope) / AGENT_GUIDANCE for scope in repository.language_scopes
    ]
    return [path for path in candidates if path.is_file()]


def _check_cited_commands(
    repository: _Repository, path: Path, spans: frozenset[str]
) -> Iterator[Diagnostic]:
    """Every command a document cites must resolve in the graph."""
    for span in sorted(spans):
        match = _CITED_COMMAND_RE.match(span)
        if match is None or repository.declares(match.group("recipe")):
            continue
        yield Diagnostic(
            "doc-unknown-command",
            f"{repository.relative(path)} cites `{span}`, which the graph does not declare",
        )


def _check_documentation(repository: _Repository) -> Iterator[Diagnostic]:
    for scope, path in _operational_maps(repository).items():
        if not path.is_file():
            subject = "the repository" if scope is None else f"`{scope}`"
            yield Diagnostic(
                "doc-missing-operational-map",
                f"{subject} has no {repository.relative(path)}; a scope whose commands nothing "
                f"maps is navigable only by reading the orchestrator's own file",
            )
            continue
        yield from _check_cited_commands(
            repository, path, code_spans(path.read_text(encoding="utf-8"))
        )
    for document in _language_specs(repository) + _agent_guidance(repository):
        yield from _check_cited_commands(
            repository, document, code_spans(document.read_text(encoding="utf-8"))
        )


_RULES = (
    _check_names,
    _check_order,
    _check_roles,
    _check_scheduling,
    _check_variants,
    _check_gate_ownership,
    _check_runtime,
    _check_runner_config,
    _check_layout,
    _check_ci,
    _check_relevance_gating,
    _check_documentation,
)


def _audit(root: Path, graph: GateGraph) -> list[Diagnostic]:
    """Every way *graph* and the repository at *root* break the contract.

    *graph* is resolved by the caller, which also reports where it came from
    when the audit fails.
    """
    repository = _load_repository(root, graph)
    return [finding for rule in _RULES for finding in rule(repository)]


def _usage() -> str:
    return "usage: python -m reference_harness.check_gates <repository-root>"


def main(argv: list[str]) -> int:
    """Audit the repository rooted at the single argument.

    Exit codes: 0 — the graph conforms; 1 — it breaks the contract, or could not
    be resolved; 2 — usage error.
    """
    if len(argv) != 1:
        print(_usage(), file=sys.stderr)
        return 2
    root = Path(argv[0]).resolve()
    if not root.is_dir():
        print(f"not a directory: {root}", file=sys.stderr)
        return 2

    try:
        graph = load_graph(root)
        findings = _audit(root, graph)
    except (GateGraphError, OSError, ValueError, yaml.YAMLError) as exc:
        print(f"gate check FAILED: {exc}", file=sys.stderr)
        return 1

    if findings:
        report_failures(
            "gate check",
            f"the command graph at {graph.source} breaks core/spec/language-testing.md",
            findings,
        )
        return 1

    public = sum(1 for recipe in graph.recipes if not recipe.private)
    print(f"gate check OK: {public} public command(s) conform")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
