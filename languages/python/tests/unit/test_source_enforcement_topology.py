"""What `spec/python.md` §7 records, asserted against the source it names.

§7 records which scope owns what and which reaches cross those scopes — decisions
about the source itself, which is why they are graded by reading source at all.
These assertions carry the part of §7 that import-linter's scope contracts
cannot: the private reaches §7 grants module by module. Each is an inventory of
what §7 grants today, so an entry changes here whenever that grant changes.

The reaches inventoried here are exactly the ones §7 names. A reach §7 does not
name is a §7 decision before it is a code change, and the exact-set form is what
makes that true rather than merely intended: an inventory that tolerates extras
reports a number that moved, while an exact set names the site of whatever is
new and stays red until someone has decided about it.

Every inventory stated over source is a function of the source handed to it, and
is shown on both sides: run over synthetic source carrying the shape it forbids
it names that site, and run over source that merely resembles it it names
nothing.
"""

from __future__ import annotations

from collections.abc import Iterable
from typing import get_type_hints

from parallax.core._execution._read_query import resolve_read_query
from parallax.core._execution._unit_work.preparation import (
    PreparedKeyedInstruction,
    PreparedPredicateInstruction,
    PreparedTargetInstruction,
    prepare_insert,
    prepare_keyed_write,
    prepare_predicate_write,
    prepare_target_write,
)
from parallax.core.internal import sql_gen
from parallax.core.internal.navigate import TemporallyResolvedPredicate
from parallax.core.internal.object_query._resolved import ResolvedObjectQuery
from parallax.core.internal.planned_step.steps import PlannedStep
from parallax.core.internal.read_planning import PlannedEntityQuery
from parallax.core.internal.read_planning import plan as plan_deep_fetch
from parallax.core.internal.sql_gen._compile import compile_read, compile_write_predicate
from parallax.core.internal.sql_gen._write import compile_write_step
from tests._support.repo import PY_ROOT
from tests.unit._source_inventory_support import (
    CONFORMANCE_SRC,
    ENTITY_PACKAGE,
    Import,
    declared_imports,
    production_sources,
    reach,
    sources,
    synthetic_site,
    synthetic_sources,
)

_PRIVATE_SQL_REACH_FENCE = "```carrier-neutral-private-reaches\n"
_CARRIER_NEUTRAL_PRIVATE_SQL_REACHES: dict[tuple[str, str], frozenset[str]] = {
    (
        "parallax.core.internal.read_delivery._read_plan",
        "parallax.core.internal.sql_gen._compile",
    ): frozenset({"compile_read", "CompiledRead", "compile_template", "CompiledTemplate"}),
    (
        "parallax.core.internal.read_delivery._fetch",
        "parallax.core.internal.sql_gen._compile",
    ): frozenset({"CompiledRead"}),
    (
        "parallax.core.internal.read_delivery._page_reader",
        "parallax.core.internal.sql_gen._compile",
    ): frozenset({"CompiledRead"}),
    **{
        (importer, "parallax.core.internal.sql_gen._context"): frozenset({"SQL_GENERATION_FAILED"})
        for importer in (
            "parallax.core._execution._write_lowering",
            "parallax.core.internal.read_delivery._page_reader",
            "parallax.core.internal.read_delivery._row_decoding",
        )
    },
    (
        "parallax.core.internal.read_delivery._row_converter",
        "parallax.core.internal.sql_gen._inheritance",
    ): frozenset({"ReadResultContract"}),
    (
        "parallax.core.internal.read_delivery._read_plan",
        "parallax.core.internal.sql_gen._inheritance",
    ): frozenset({"EMPTY_READ", "EmptyRead"}),
    (
        "parallax.core.internal.read_delivery._row_decoding",
        "parallax.core.internal.sql_gen._inheritance",
    ): frozenset(
        {"FixedRowIdentity", "LiteralRowIdentity", "ReadResultContract", "TaggedRowIdentity"}
    ),
    (
        "parallax.core.internal.read_delivery._read_plan",
        "parallax.core.internal.sql_gen._predicate",
    ): frozenset({"affix_needs_escape"}),
    (
        "parallax.core.internal.read_delivery._read_plan",
        "parallax.core.internal.sql_gen._seek",
    ): frozenset({"continuation_pattern"}),
    (
        "parallax.core._execution._write_lowering",
        "parallax.core.internal.sql_gen._write",
    ): frozenset(
        {
            "GroupedEffectBuilder",
            "InsertStatementBuilder",
            "StepPayload",
            "compile_write_step",
            "non_insert_parameter_ceiling",
        }
    ),
}


def _documented_carrier_neutral_private_sql_reaches() -> dict[tuple[str, str], frozenset[str]]:
    language_spec = (PY_ROOT / "spec" / "python.md").read_text(encoding="utf-8")
    _, marker, remainder = language_spec.partition(_PRIVATE_SQL_REACH_FENCE)
    assert marker
    body, closing, _ = remainder.partition("```\n")
    assert closing
    reaches: dict[tuple[str, str], frozenset[str]] = {}
    for row in body.splitlines():
        if not row.strip():
            continue
        module, names_text, importers_text = (cell.strip() for cell in row.split("|"))
        names = frozenset(name.strip() for name in names_text.split(","))
        for importer in importers_text.split(";"):
            reaches[(importer.strip(), module)] = names
    return reaches


def _carrier_neutral_private_sql_reaches_from(
    *, conformance: bool
) -> dict[tuple[str, str], frozenset[str]]:
    return {
        reach: names
        for reach, names in _CARRIER_NEUTRAL_PRIVATE_SQL_REACHES.items()
        if reach[0].startswith("parallax.conformance.") == conformance
    }


def _outside(package: str, imported: Iterable[Import]) -> list[Import]:
    """The imports made by modules outside ``package``: the reaches it receives."""
    return [one for one in imported if not is_within(one.importer, package)]


def is_within(module: str, package: str) -> bool:
    return module == package or module.startswith(f"{package}.")


def test_carrier_neutral_private_sql_reaches_match_the_language_contract() -> None:
    assert _documented_carrier_neutral_private_sql_reaches() == (
        _CARRIER_NEUTRAL_PRIVATE_SQL_REACHES
    )


def test_carrier_neutral_lowering_requires_producer_owned_semantic_products() -> None:
    assert get_type_hints(resolve_read_query)["return"] is ResolvedObjectQuery
    assert get_type_hints(plan_deep_fetch)["query"] is ResolvedObjectQuery
    assert get_type_hints(compile_read)["query"] is PlannedEntityQuery
    assert get_type_hints(compile_write_predicate)["op"] is TemporallyResolvedPredicate
    assert get_type_hints(prepare_insert)["return"] is PreparedKeyedInstruction
    assert get_type_hints(prepare_keyed_write)["return"] is PreparedKeyedInstruction
    assert get_type_hints(prepare_target_write)["return"] is PreparedTargetInstruction
    assert get_type_hints(prepare_predicate_write)["return"] is PreparedPredicateInstruction
    assert get_type_hints(compile_write_step)["step"] == PlannedStep
    assert not {
        "compile_read",
        "compile_write_predicate",
        "compile_write_step",
    }.intersection(sql_gen.__all__)


# Production reaches into `parallax.core.internal.entity` from outside the package.
#
# The enforcement unit is the scope, not a package's `__all__`, so a granted
# `parallax.core.internal.entity` edge reaches its private modules too (`python.md` §7).
# The accepted set is therefore an inventory rather than a gate, and the
# inventory is keyed by REACHING module: §7 grants the reach to named modules,
# so another module importing an already-accepted name is a new reach and a new
# §7 decision, not a use of an existing one. Every shipped distribution's
# imports are read, the runtime's own included, so a reach no lifecycle makes
# is inventoried exactly as one Snapshot makes.
#
# `_layout` and `_construction_input` are the entries here that are DECLARED
# scopes rather than private modules of the frontend: §7 gives each a row of its
# own so a runtime laying values out from stored rows can take the member
# layouts and the absence sentinel a positional row spells without the frontend's
# closure. They still appear below because the inventory reads source text, and
# every reach into an underscored module of this package is a decision worth
# spelling. `_expressions` is the same: the typed Object Query names the
# authoring vocabulary it accepts and the authored state it carries, in
# annotations, and the read policy dispatches on that authored state. The
# Include carrier exposes no path of its own, so each Include consumer — the
# typed Object Query and Snapshot's read and view inspection — reads it through
# `authored_include_path`. The read policy and the Typed predicate-write ingress
# reach `_authored_resolver` for the Typed adapter they supply, Snapshot's read
# reaches it to bind a requested projection position, and the model selection's
# projections borrow `_model`'s class index that adapter resolves Python member
# names through.
ACCEPTED_PRIVATE_ENTITY_REACHES: dict[tuple[str, str], frozenset[str]] = {
    ("parallax.core._execution._transaction._attempt", "_layout"): frozenset(
        {"CatalogedModel", "EntityLayout"}
    ),
    ("parallax.core._execution._page_origins", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core._execution._planning", "_layout"): frozenset(
        {"CatalogedModel", "EntityLayout"}
    ),
    ("parallax.core._execution._planning", "_model"): frozenset({"class_index", "model_of"}),
    ("parallax.core._execution._publication", "_layout"): frozenset({"CatalogedModel"}),
    ("parallax.core._execution._publication", "_model"): frozenset({"ClassIndex"}),
    ("parallax.core._execution._read_pipeline", "_authored_resolver"): frozenset(
        {"typed_query_interpretation"}
    ),
    ("parallax.core._execution._read_pipeline", "_expressions"): frozenset({"AuthoredQuery"}),
    ("parallax.core._execution._retention", "_construction_input"): frozenset({"ABSENT"}),
    ("parallax.core._execution._retention", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core.internal.object_query._fluent", "_entity"): frozenset({"Entity"}),
    ("parallax.core.internal.object_query._fluent", "_expressions"): frozenset(
        {"AuthoredPredicate", "AuthoredQuery", "IncludePath", "SortKey", "authored_include_path"}
    ),
    ("parallax.core.internal.read_delivery._convert", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core.internal.read_delivery._page._judgement", "_construction_input"): frozenset(
        {"ABSENT"}
    ),
    ("parallax.core.internal.read_delivery._page._judgement", "_layout"): frozenset(
        {"EntityLayout"}
    ),
    ("parallax.core.internal.read_delivery._page._rows", "_construction_input"): frozenset(
        {"ABSENT"}
    ),
    ("parallax.core.internal.read_delivery._page._rows", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core.internal.read_delivery._page._views", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core.internal.read_delivery._acquired_rows", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.core.internal.read_delivery._read_plan", "_layout"): frozenset({"CatalogedModel"}),
    ("parallax.core.internal.read_delivery._row_converter", "_layout"): frozenset(
        {"CatalogedModel"}
    ),
    ("parallax.descriptor._hub", "_model"): frozenset({"DomainModel", "model_of"}),
    ("parallax.evolution._domain_models", "_model"): frozenset({"DomainModel", "model_of"}),
    ("parallax.snapshot._inspection", "_expressions"): frozenset(
        {"AuthoredIncludePath", "AuthoredIncludeSegment", "authored_include_path"}
    ),
    ("parallax.snapshot._inspection", "_declaration"): frozenset(
        {"declaration_of", "is_entity_class", "wire_names_of"}
    ),
    ("parallax.snapshot._inspection", "_entity"): frozenset(
        {"DetachedLifecycleState", "attach_lifecycle_state"}
    ),
    ("parallax.snapshot._handle._wire_projection", "_authored_resolver"): frozenset(
        {"include_path_node"}
    ),
    ("parallax.snapshot._handle._wire_projection", "_expressions"): frozenset(
        {"authored_include_path"}
    ),
    ("parallax.snapshot._handle._typed_writes", "_authored_resolver"): frozenset(
        {"typed_predicate_interpretation"}
    ),
    ("parallax.snapshot._handle._typed_writes", "_declaration"): frozenset({"declaration_of"}),
    ("parallax.snapshot._publication._graph_view", "_errors"): frozenset(
        {"ENTITY_GRAPH_INVALID_MEMBER"}
    ),
    ("parallax.snapshot._publication._graph_view", "_layout"): frozenset({"EntityLayout"}),
    ("parallax.snapshot._publication._wire", "_layout"): frozenset({"CatalogedModel"}),
    ("parallax.snapshot._publication._wire", "_declaration"): frozenset({"wire_names_of"}),
    ("parallax.snapshot._publication._wire", "_entity"): frozenset(
        {"CHANGE_RECORD_SLOT", "ChangeRecord"}
    ),
    ("parallax.snapshot._publication._wire", "_graph_construction"): frozenset(
        {"require_correspondence"}
    ),
    ("parallax.snapshot._publication._wire", "_instance_state"): frozenset(
        {
            "declared_values",
            "is_published",
            "named_state_value",
            "plan_of",
            "relationship",
        }
    ),
}


def _private_entity_reaches(imported: Iterable[Import]) -> dict[tuple[str, str], set[str]]:
    reached: dict[tuple[str, str], set[str]] = {}
    for one in imported:
        prefix, _, submodule = one.source.rpartition(".")
        if prefix != ENTITY_PACKAGE or not submodule.startswith("_"):
            continue
        reached.setdefault((one.importer, submodule), set()).add(one.name)
    return reached


def _entity_package_imports(imported: Iterable[Import]) -> list[str]:
    """Every import binding a private module of the package whole, which reaches
    it without importing a name from it and so without appearing above."""
    return [one.site for one in imported if reach(one)[1].startswith(f"{ENTITY_PACKAGE}._")]


def test_production_private_entity_reaches_are_exactly_the_accepted_seams() -> None:
    imported = _outside(ENTITY_PACKAGE, declared_imports(production_sources()))
    assert _private_entity_reaches(imported) == {
        reach: set(names) for reach, names in ACCEPTED_PRIVATE_ENTITY_REACHES.items()
    }
    assert _entity_package_imports(imported) == []


def test_the_entity_reach_inventory_names_a_new_reach_and_passes_the_public_door() -> None:
    imported = list(
        declared_imports(
            synthetic_sources(
                {
                    "parallax.core.internal.read_delivery._new": (
                        "from parallax.core.internal.entity._model import model_of\n"
                        "import parallax.core.internal.entity._declaration\n"
                        "from ..entity._construction_input import UNLOADED\n"
                        "from parallax.core.internal.entity import _instance_state\n"
                    ),
                    "parallax.core._execution._new": (
                        "from parallax.core.internal.entity._declaration import declaration_of\n"
                    ),
                    "parallax.snapshot._handle._resembling": (
                        "from parallax.core.internal.entity import model_of, row_codec_of\n"
                        "import parallax.core.internal.entity\n"
                        "from parallax.snapshot._inspection import declaration_of\n"
                        "from parallax.core.internal.entity_records._model import model_of\n"
                        "from ...core.internal.entity import row_codec_of\n"
                    ),
                }
            )
        )
    )
    assert _private_entity_reaches(imported) == {
        ("parallax.core.internal.read_delivery._new", "_model"): {"model_of"},
        ("parallax.core.internal.read_delivery._new", "_construction_input"): {"UNLOADED"},
        ("parallax.core._execution._new", "_declaration"): {"declaration_of"},
    }
    assert _entity_package_imports(imported) == [
        synthetic_site("parallax.core.internal.read_delivery._new", 2),
        synthetic_site("parallax.core.internal.read_delivery._new", 4),
    ]


def _private_sql_gen_reaches(imported: Iterable[Import]) -> dict[tuple[str, str], set[str]]:
    reached: dict[tuple[str, str], set[str]] = {}
    for one in imported:
        source, name = reach(one)
        if not source.startswith("parallax.core.internal.sql_gen._"):
            continue
        reached.setdefault((one.importer, source), set()).add(name)
    return reached


def test_production_private_sql_gen_reaches_are_exactly_the_carrier_neutral_block() -> None:
    imported = _outside("parallax.core.internal.sql_gen", declared_imports(production_sources()))
    assert _private_sql_gen_reaches(imported) == {
        reach: set(names)
        for reach, names in _carrier_neutral_private_sql_reaches_from(conformance=False).items()
    }


def test_the_sql_gen_reach_inventory_names_a_new_reach_and_passes_the_public_door() -> None:
    imported = declared_imports(
        synthetic_sources(
            {
                "parallax.core.internal.read_delivery._new": (
                    "from parallax.core.internal.sql_gen._predicate import compile_predicate\n"
                    "import parallax.core.internal.sql_gen._seek\n"
                ),
                "parallax.core._execution._new": (
                    "from parallax.core.internal.sql_gen import _compile\n"
                ),
                "parallax.snapshot._handle._resembling": (
                    "from parallax.core.internal.sql_gen import LoweredStatement\n"
                    "import parallax.core.internal.sql_gen\n"
                    "from parallax.core.sql_generation._compile import compile_read\n"
                ),
            }
        )
    )
    assert _private_sql_gen_reaches(imported) == {
        (
            "parallax.core.internal.read_delivery._new",
            "parallax.core.internal.sql_gen._predicate",
        ): {"compile_predicate"},
        ("parallax.core.internal.read_delivery._new", "parallax.core.internal.sql_gen._seek"): {
            "parallax.core.internal.sql_gen._seek"
        },
        ("parallax.core._execution._new", "parallax.core.internal.sql_gen._compile"): {
            "parallax.core.internal.sql_gen._compile"
        },
    }


# Production reaches into the execution lifecycle's private modules.
#
# The lifecycle package exports its vocabulary, while the activity openers and
# the installed-lifecycle handle every runtime opens activities through, and the
# pool-observation registry a root owns, stay in private modules. Who reaches
# them is therefore a topology decision rather than a use of the package's
# interface: execution opens roots, attempts, reads, connection brackets, and
# the calls a Flush executes; read delivery opens the Database Calls and
# Stream Batches it executes; and Snapshot's Wire editable-data copy refuses
# re-entry before it reads a node, its write verbs entering the attempt's doors,
# which refuse it. The application seams — the Provider and Handler protocols,
# the built-in Providers, the pool observer, the root value and the refusal
# codes — are published by the `parallax.core` root rather than the vocabulary,
# so the root and Snapshot's composition read them from their defining modules,
# and the read representation a read or stream reports is an alias the
# vocabulary does not publish. Keyed by reaching module and private module, so
# another importer is a new §7 decision.
ACCEPTED_PRIVATE_LIFECYCLE_REACHES: frozenset[tuple[str, str]] = frozenset(
    {
        *(
            ("parallax.core", f"parallax.core.execution_lifecycle.{module}")
            for module in (
                "_activity",
                "_errors",
                "_events",
                "_fanout",
                "_logging",
                "_pool_observation",
            )
        ),
        *(
            (f"parallax.core._execution.{module}", "parallax.core.execution_lifecycle._activity")
            for module in (
                "_connection_lifecycle",
                "_keyed_writes",
                "_read_pipeline",
                "_root",
                "_scope",
                "_transaction._attempt",
                "_transaction._runner",
                "_write_step_executor",
            )
        ),
        ("parallax.core._execution._root", "parallax.core.execution_lifecycle._pool_observation"),
        *(
            (
                f"parallax.core.internal.read_delivery.{module}",
                "parallax.core.execution_lifecycle._activity",
            )
            for module in ("_fetch", "_page_reader", "_stream")
        ),
        *(
            (f"parallax.core.{module}", "parallax.core.execution_lifecycle._events")
            for module in (
                "_execution._read_pipeline",
                "_execution._transaction._attempt",
                "internal.read_delivery._publication",
                "internal.read_delivery._stream",
            )
        ),
        ("parallax.snapshot._handle._database", "parallax.core.execution_lifecycle._activity"),
        ("parallax.snapshot._handle._read", "parallax.core.execution_lifecycle._events"),
        ("parallax.snapshot._handle._wire_writes", "parallax.core.execution_lifecycle._activity"),
    }
)

_LIFECYCLE_PACKAGE = "parallax.core.execution_lifecycle"


def _private_lifecycle_reaches(imported: Iterable[Import]) -> set[tuple[str, str]]:
    reached: set[tuple[str, str]] = set()
    for one in imported:
        source, _ = reach(one)
        if source.startswith(f"{_LIFECYCLE_PACKAGE}._"):
            reached.add((one.importer, source))
    return reached


def test_production_private_lifecycle_reaches_are_exactly_the_accepted_seams() -> None:
    imported = _outside(_LIFECYCLE_PACKAGE, declared_imports(production_sources()))
    assert _private_lifecycle_reaches(imported) == ACCEPTED_PRIVATE_LIFECYCLE_REACHES


def test_the_lifecycle_reach_inventory_names_a_new_reach_and_passes_the_public_door() -> None:
    imported = declared_imports(
        synthetic_sources(
            {
                "parallax.core.internal.read_delivery._new": (
                    "from parallax.core.execution_lifecycle._activity import ReadActivity\n"
                    "import parallax.core.execution_lifecycle._events\n"
                ),
                "parallax.core._execution._new": (
                    "from parallax.core.execution_lifecycle import _pool_observation\n"
                ),
                "parallax.core._execution._resembling": (
                    "from parallax.core.execution_lifecycle import ResultRepresentation\n"
                    "import parallax.core.execution_lifecycle\n"
                    "from parallax.core.execution_lifecycles._activity import INERT\n"
                ),
            }
        )
    )
    assert _private_lifecycle_reaches(imported) == {
        (
            "parallax.core.internal.read_delivery._new",
            "parallax.core.execution_lifecycle._activity",
        ),
        ("parallax.core.internal.read_delivery._new", "parallax.core.execution_lifecycle._events"),
        ("parallax.core._execution._new", "parallax.core.execution_lifecycle._pool_observation"),
    }


# The conformance adapter's reaches into shipped-distribution privates.
#
# The adapter drives production through supported entry points; what remains
# below is the residue that has no supported entry point to drive, and each entry
# is a `python.md` §7 decision rather than an import someone wrote.
#
# `model_of` is an accepted private seam of production's own
# (`ACCEPTED_PRIVATE_ENTITY_REACHES` above names it for the composition root),
# whose contract calls it a first-party runtime seam rather than developer
# surface: it exists so a separately distributed frontend can read the accepted
# model out of a Domain Model, which is what these two modules do.
# `parallax.core.internal.object_query._fluent` is the typed Object Query surface,
# deliberately absent from its own package interface so no execution module can
# reach the Entity frontend through it; a caller that WANTS the typed surface
# names the module, exactly as the snapshot handle does.
#
# The descriptor record graph is NOT here: the adapter composes corpus models
# through the public `domain_model_from_*` doors and reads the accepted model's
# own vocabulary, so no descriptor RECORD is reached at all. The tree reaches two
# `parallax.descriptor` private names. `_type_spelling` is reached for the
# opposite reason: a described evolution's Neutral Type fact is spelled in the
# corpus exactly as a model descriptor spells it, which is `m-descriptor`'s own
# contract. Naming its formatter is what keeps the corpus spelling ONE rule; the
# alternative — a second formatter beside the encoder, or widening the
# descriptor's developer surface to serve a dev-only consumer — would put the same
# contract in two places. `_hub.diagnosed_document` is the public diagnosis with
# the model it forms in place of `None`: the rejected lane resolves a case binding
# against that model, so an inline model forms once, without widening the public
# diagnosis to return a model only the lane uses.
#
# `read_projection` is one of the second-frontend fixture's two additions: it
# drives the production Page reader, which converts every row against the
# prepared model's own layouts, so it takes the prepared selection's read
# projection — the accepted model, the layout catalog paired with it, and the
# graph construction derived over both — exactly as the source under test holds
# them, rather than reading any half separately or deriving a second catalog
# beside the selection's.
#
# That fixture is a SECOND managed value lifecycle, so it merges and constructs
# for itself rather than driving the Snapshot materializer's own private drive.
# It reaches no row walk of its own, because there is none to reach: the merge
# laid each node's member row out against the model-owned member layout the
# writer reads it against, so the row crosses `populate` by reference and the
# fixture names only the public door it goes through.
#
# Keyed by REACHING module for the same reason the snapshot inventory is.
ACCEPTED_CONFORMANCE_PRIVATE_REACHES: dict[tuple[str, str], frozenset[str]] = {
    ("parallax.conformance.case_format", "parallax.core.internal.wire._json"): frozenset(
        {"authored_number"}
    ),
    # The workload digest hashes those authored numbers, so it serializes them
    # through the one writer that keeps the meaning each was authored with.
    ("parallax.conformance.workloads", "parallax.core.internal.wire._json"): frozenset(
        {"dump_document"}
    ),
    **_carrier_neutral_private_sql_reaches_from(conformance=True),
    # The second-frontend fixture plans and reads a Page through production's
    # read plan and Page reader, outside any Database Call scope, and publishes it
    # itself through the Root View and refusal Snapshot publication uses, so the
    # stored-data judgement it grades is the production one.
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core.internal.read_delivery._read_plan",
    ): frozenset({"ReadPlanCache"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core.internal.read_delivery._page_reader",
    ): frozenset({"PageReadContext", "read_page"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core.execution_lifecycle._activity",
    ): frozenset({"INERT"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core.internal.read_delivery._page",
    ): frozenset({"Page"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.snapshot._publication._root_publication",
    ): frozenset({"publish_roots", "require_publishable"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.snapshot._publication._graph_view",
    ): frozenset({"GraphView"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core._execution._read_query",
    ): frozenset({"resolve_read_query"}),
    (
        "parallax.conformance._mechanism.model_facts",
        "parallax.core._execution._read_query",
    ): frozenset({"resolve_read_query"}),
    ("parallax.conformance._wire_submission", "parallax.snapshot._publication._wire"): frozenset(
        {"wire_insertion_of", "read_evidence_of"}
    ),
    # The conformance-only runtime names the scenario and snapshot lanes drive the
    # production planner, write preparation, and source-pin check through, read
    # from the modules that own them, the attempt lifetime a simulated
    # transaction's unit of work runs over, the dry lowering simulated step
    # execution lowers each span through, and the family-variant key a Wire node
    # is spelled with.
    ("parallax.conformance._lanes.scenario", "parallax.core._execution._planning"): frozenset(
        {"build_write_planner", "build_write_preparation"}
    ),
    **{
        (lane, "parallax.core._execution._planning"): frozenset({"build_write_preparation"})
        for lane in ("parallax.conformance._lanes.rejected", "parallax.conformance._lanes.snapshot")
    },
    (
        "parallax.conformance._lanes.scenario",
        "parallax.core._execution._transaction._lifetime",
    ): frozenset({"TxnAttemptLifetime"}),
    # The implied-conflict check admits the excess-row invariant failure beside
    # the shortfall a case implies, and the facade exports no InternalError code.
    (
        "parallax.conformance._lanes.scenario",
        "parallax.core._execution._unit_work.effects",
    ): frozenset({"CARDINALITY_CORRUPTION"}),
    (
        "parallax.conformance._simulated_write_steps",
        "parallax.core._execution._write_lowering",
    ): frozenset({"stream_physical"}),
    ("parallax.conformance._wire_submission", "parallax.core._execution._keyed_writes"): frozenset(
        {"validate_source_pin"}
    ),
    ("parallax.conformance._lanes.snapshot", "parallax.core._execution._keyed_writes"): frozenset(
        {"validate_source_pin"}
    ),
    # The unit of work's implementation leaves the case lanes build writes
    # through: the instruction vocabulary, the family preparation entries case
    # ingress adapts each instruction to, their payloads, and their prepared
    # forms. The facade exports none of them, so each lane names the private
    # owner.
    **{
        (lane, "parallax.core._execution._unit_work"): frozenset({"instructions"})
        for lane in (
            "parallax.conformance._wire_submission",
            "parallax.conformance._lanes.rejected",
        )
    },
    (
        "parallax.conformance._case_ingress",
        "parallax.core._execution._unit_work.instructions",
    ): frozenset({"INSERT_MUTATIONS", "REPLACE_MUTATIONS", "WriteInstruction"}),
    (
        "parallax.conformance._case_ingress",
        "parallax.core._execution._unit_work.preparation",
    ): frozenset(
        {
            "WIRE",
            "CompletePayload",
            "EntityPreparation",
            "PartialPayload",
            "PreparedKeyedInstruction",
            "PreparedPredicateInstruction",
            "PreparedTargetInstruction",
            "TargetRevisionArguments",
            "WritePreparation",
            "prepare_insert",
            "prepare_keyed_write",
            "prepare_predicate_write",
            "prepare_target_write",
            "resolve_target",
        }
    ),
    (
        "parallax.conformance._lanes.scenario",
        "parallax.core._execution._unit_work.preparation",
    ): frozenset(
        {
            "PreparedKeyedInstruction",
            "PreparedPredicateInstruction",
            "PreparedTargetInstruction",
            "PreparedInstruction",
            "WritePreparation",
        }
    ),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core._execution._publication",
    ): frozenset({"read_projection"}),
    (
        "parallax.conformance.foreign_lifecycle_source",
        "parallax.core.internal.entity._authored_resolver",
    ): frozenset({"object_query_node"}),
    # A measurement consumer may retain class-backed publication types only after
    # this catalog proves both their complete accepted model and their canonical
    # Object Query equal the fixture-owned descriptor forms. The Typed export
    # under the serving model is the only path that can perform the latter
    # without duplicating fluent clause state, resolution, or serialization rules.
    (
        "parallax.conformance.workloads",
        "parallax.core.internal.entity._authored_resolver",
    ): frozenset({"object_query_node"}),
    ("parallax.conformance.models", "parallax.core.internal.entity._model"): frozenset(
        {"model_of"}
    ),
    # Case ingress decodes stored state through the codec's one authored-document
    # traversal (`m-document-codec`), the compiled plan Unit Work and Entity
    # editing already share, and reads its refusal. A declared axis end's
    # converter is chosen by its canonical ScalarDefinition, so the end is
    # recognized by definition identity rather than by its diagnostic path.
    (
        "parallax.conformance._case_ingress",
        "parallax.core.internal.document_codec._plan",
    ): frozenset({"AuthoringPlan", "AuthoringRefusal"}),
    (
        "parallax.conformance.evolution_wire",
        "parallax.descriptor._type_spelling",
    ): frozenset({"format_type_spelling"}),
    ("parallax.conformance._lanes.rejected", "parallax.descriptor._hub"): frozenset(
        {"diagnosed_document"}
    ),
    # The harness's own driver sessions execute through the SHIPPED scoped
    # execution and get the SHIPPED per-connection setup, so a statement the
    # harness runs directly is decoded, classified, and demarcated exactly as an
    # application's own would be. The alternative is a second implementation of
    # the codecs, the error translation, and the transaction outcomes inside the
    # harness — which would grade the adapter against a database nobody runs.
    # What is NOT reached is the runtime: a session the harness may cancel or
    # tear down must be one nothing else can be handed, so the controlled
    # adapter beside this reach is the harness's own.
    (
        "parallax.conformance._postgres_control",
        "parallax.postgres._connection",
    ): frozenset({"DirectLease", "PostgresConnection", "initialize_connection"}),
}


def _conformance_private_reaches(imported: Iterable[Import]) -> dict[tuple[str, str], set[str]]:
    """Every name imported from an underscored module of a SHIPPED distribution,
    keyed by ``(importer, imported module)``.

    A module counts as private when any dotted segment after the distribution's
    top package starts with an underscore, so both
    ``parallax.core.internal.object_query._fluent`` and a future ``parallax.core._x.y``
    are seen, however `reach` reads the import as reaching it.
    """
    reached: dict[tuple[str, str], set[str]] = {}
    for one in imported:
        source, name = reach(one)
        if not source.startswith("parallax.") or source.startswith("parallax.conformance"):
            continue
        if not any(part.startswith("_") for part in source.split(".")[1:]):
            continue
        reached.setdefault((one.importer, source), set()).add(name)
    return reached


def test_conformance_private_production_reaches_are_exactly_the_accepted_seams() -> None:
    assert _conformance_private_reaches(declared_imports(sources(CONFORMANCE_SRC))) == {
        reach: set(names) for reach, names in ACCEPTED_CONFORMANCE_PRIVATE_REACHES.items()
    }


def test_the_conformance_reach_inventory_names_a_new_reach_and_passes_the_supported_doors() -> None:
    imported = declared_imports(
        synthetic_sources(
            {
                "parallax.conformance.probe": (
                    "from parallax.core.internal.storage_layout._rules import RuleSet\n"
                    "from parallax.core._formation_profile import PROFILE\n"
                    "from parallax.core.internal.storage_layout import StorageLayoutFacet\n"
                    "from parallax.conformance._corpus import load\n"
                    "import parallax.snapshot\n"
                    "from parallax.core.internal.object_query import _fluent\n"
                )
            }
        )
    )
    assert _conformance_private_reaches(imported) == {
        ("parallax.conformance.probe", "parallax.core.internal.storage_layout._rules"): {"RuleSet"},
        ("parallax.conformance.probe", "parallax.core._formation_profile"): {"PROFILE"},
        ("parallax.conformance.probe", "parallax.core.internal.object_query._fluent"): {
            "parallax.core.internal.object_query._fluent"
        },
    }
