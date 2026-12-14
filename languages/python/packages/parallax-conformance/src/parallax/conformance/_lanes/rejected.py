from __future__ import annotations

from collections.abc import Mapping
from typing import Final, cast

from parallax.conformance import _case_ingress, case_format, models
from parallax.conformance._mechanism import case_document
from parallax.conformance._mechanism.envelope import UnclassifiedEngineError
from parallax.conformance._mechanism.model_facts import (
    case_binding,
    case_entity,
    default_family_root,
    first_declared_entity,
    gate_read,
    load_case_metamodel,
)
from parallax.conformance.bindings import binding_document
from parallax.core._execution._planning import build_write_preparation
from parallax.core._execution._unit_work import instructions
from parallax.core.internal.base import ParallaxError
from parallax.core.internal.database_binding import BindingError, ResolvedBinding
from parallax.core.internal.metamodel import (
    AttributeLocation,
    EntityLocation,
    MetamodelIssue,
    ModelLocation,
    RelationshipLocation,
)
from parallax.core.internal.metamodel import Metamodel as AcceptedMetamodel
from parallax.core.internal.model_formation import MetamodelValidationError
from parallax.core.internal.object_query import deserialize as deserialize_query
from parallax.core.internal.unit_work import KeyedWriteInstruction
from parallax.descriptor._hub import diagnosed_document
from parallax.postgres import PostgresBinding

__all__ = ["rejected_rule", "run_rejected_case"]


def rejected_rule(failure: ParallaxError, case: case_format.Case) -> str:
    """``failure``'s code where it is a rule the case schema names a rejection
    by: the one point production's codes become ``rejectedRule`` observations.

    Any other refusal grades nothing the case can expect, and fails it.
    """
    if failure.code in case_format.rejected_rules():
        return failure.code
    raise UnclassifiedEngineError(f"{case.path.name}: {failure}") from failure


def _rejected_target(case: case_format.Case, model: AcceptedMetamodel) -> str:
    """The queried/written root a `rejected` case's `when` omits.

    A `rejected` case's `when.write` input carries no explicit handle: the
    model-aware default `m-predicate` "the four-step validation rule" fixes is
    the inheritance family root when the model declares one, else the model's own
    first entity. It is the entity the prepared-write producer checks the payload against. A
    `when.objectQuery` case names its own queried position and reaches none of
    this.

    Reported by CANONICAL spelling: the root arrives here as accepted Metadata,
    so its Identity is already resolved, and spelling it bare would put a
    selection the case never authored back through the ambiguity rule that
    adjudicates an authored one — where a local name two namespaces share
    resolves to nothing and a local name an ownerless sibling also carries
    resolves to that sibling.
    """
    root = default_family_root(model)
    if root is not None:
        return root.identity.canonical
    return first_declared_entity(case)


# The `rejected` shape's schema `oneOf`: exactly one of these keys, never zero
# or more than one (m-case-format).
_REJECTED_WHEN_KINDS: Final[tuple[str, ...]] = ("objectQuery", "model", "write", "binding")


def _rejected_when_kind(case: case_format.Case, when: Mapping[str, object]) -> str:
    """The `rejected` case's single recognized `when` input, enforcing the
    schema's `oneOf` (m-case-format): a caller that reaches the engine without
    schema validation (or a hand-built two-input synthetic case) must not
    silently dispatch on the first recognized key — zero or more than one
    recognized input is a loud, named refusal, mirroring the harness's own
    mirror guard for this rule.
    """
    present = [kind for kind in _REJECTED_WHEN_KINDS if kind in when]
    if len(present) != 1:
        raise UnclassifiedEngineError(
            f"{case.path.name}: a `rejected` case must carry EXACTLY ONE of "
            f"`when.objectQuery` / `when.model` / `when.write` / `when.binding` "
            f"(m-case-format schema "
            f"`oneOf`); found {present!r}"
        )
    return present[0]


def run_rejected_case(case: case_format.Case) -> str | list[dict[str, object]]:
    """Return the pre-SQL refusal the input produces, independent of its oracle.

    Descriptor diagnosis returns one issue for an admitted schema-invalid
    family shape. Only schema-valid models can report multiple formation issues.
    """
    when = case_document.when(case)
    kind = _rejected_when_kind(case, when)
    if kind == "model":
        return _rejected_model(case, cast("Mapping[str, object]", when["model"]))
    model = load_case_metamodel(case)
    if kind == "objectQuery":
        return _rejected_object_query(case, when["objectQuery"], model)
    if kind == "binding":
        return _rejected_binding(case, when["binding"], model)
    return _rejected_write(case, when["write"], model)


def _rejected_object_query(
    case: case_format.Case, authored: object, model: AcceptedMetamodel
) -> str:
    try:
        query = _case_ingress.normalize_case_query(deserialize_query(authored), model)
        gate_read(query, model)
    except ParallaxError as exc:
        return rejected_rule(exc, case)
    raise UnclassifiedEngineError(
        f"{case.path.name}: the model-aware validator accepted an Object Query the case "
        "expects rejected pre-SQL"
    )


def _issue_location(location: ModelLocation) -> dict[str, str]:
    match location:
        case EntityLocation(entity):
            return {"entity": entity.canonical}
        case AttributeLocation(attribute):
            return {"attribute": f"{attribute.entity.canonical}.{attribute.name}"}
        case RelationshipLocation(relationship):
            return {"relationship": f"{relationship.source_entity.canonical}.{relationship.name}"}
        case _:
            raise UnclassifiedEngineError(f"unsupported formation issue location: {location!r}")


def _rejected_model(
    case: case_format.Case, inline_model: Mapping[str, object]
) -> str | list[dict[str, object]]:
    try:
        diagnosis = diagnosed_document(inline_model)
    except MetamodelValidationError as exc:
        admitted = case_format.rejected_issue_codes()
        if any(issue.code not in admitted for issue in exc.issues):
            raise UnclassifiedEngineError(
                f"{case.path.name}: unsupported issue report: {exc}"
            ) from exc
        return [
            {
                "code": issue.code,
                "location": _issue_location(issue.location),
                "related": [_issue_location(location) for location in issue.related],
            }
            for issue in exc.issues
        ]
    except ParallaxError as exc:
        return rejected_rule(exc, case)
    if isinstance(diagnosis, MetamodelIssue):
        return diagnosis.code
    try:
        ResolvedBinding(models.accepted_model_of(diagnosis), case_binding(case))
    except BindingError as exc:
        return _single_binding_issue(case, exc)
    raise UnclassifiedEngineError(
        f"{case.path.name}: the model-aware validator accepted an inline model the case "
        "expects rejected pre-SQL"
    )


def _rejected_binding(case: case_format.Case, bindings: object, model: AcceptedMetamodel) -> str:
    """Read the case's PostgreSQL binding document and resolve it against the
    case model, grading the one binding issue either phase refuses it with."""
    documents = cast("Mapping[str, object]", bindings) if isinstance(bindings, Mapping) else None
    if documents is None or "postgres" not in documents:
        raise UnclassifiedEngineError(
            f"{case.path.name}: a rejected `when.binding` names the postgres binding this "
            "implementation reads"
        )
    try:
        binding = PostgresBinding.from_document(binding_document(documents, "postgres"))
        ResolvedBinding(model, binding)
    except BindingError as exc:
        return _single_binding_issue(case, exc)
    raise UnclassifiedEngineError(
        f"{case.path.name}: the binding was read and resolved, but the case expects it "
        "rejected pre-SQL"
    )


def _single_binding_issue(case: case_format.Case, refusal: BindingError) -> str:
    codes = tuple(issue.code for issue in refusal.issues)
    if len(codes) != 1:
        raise UnclassifiedEngineError(
            f"{case.path.name}: the binding produced {len(codes)} issues {codes!r}; a "
            "rejected case must isolate exactly one rule"
        ) from refusal
    return codes[0]


def _rejected_write(case: case_format.Case, raw_write: object, model: AcceptedMetamodel) -> str:
    """Adapt the one `when.write` input to its instruction, then grade it
    through the single case-format preparation every form shares."""
    if not isinstance(raw_write, Mapping):
        raise UnclassifiedEngineError(
            f"{case.path.name}: a rejected `when.write` is a predicate-selected, keyed, or "
            f"target instruction, or a bare neutral write row — all objects, whose members "
            f"decide which; a {type(raw_write).__name__} carries none (m-case-format Rejected "
            f"cases)"
        )
    try:
        instruction = _rejected_instruction(case, cast("Mapping[str, object]", raw_write), model)
        _case_ingress.prepare_case_write(
            _case_ingress.normalize_case_write(instruction, model), build_write_preparation(model)
        )
    except ParallaxError as exc:
        return rejected_rule(exc, case)
    raise UnclassifiedEngineError(
        f"{case.path.name}: the model-aware validator accepted a write the case expects "
        "rejected pre-SQL"
    )


def _rejected_instruction(
    case: case_format.Case, authored: Mapping[str, object], model: AcceptedMetamodel
) -> instructions.WriteInstruction:
    """The instruction a rejected `when.write` puts under test.

    A `target` or a singular `row` names a write-instruction document,
    deserialized whole through the serde's own discriminator: `target` a
    predicate-selected instruction, whose replacement's `row` stays its payload;
    otherwise a stated revision a target instruction, else a keyed one. Anything
    else is the bare neutral write row (①), which names no handle: it is resolved
    against the model's default entity (:func:`_rejected_target`) and wrapped as a
    keyed insert, its flush-time `observedVersion` context set aside.
    """
    if "target" in authored or "row" in authored:
        return instructions.deserialize(authored)
    target = case_entity(model, _rejected_target(case, model))
    durable_row = {name: value for name, value in authored.items() if name != "observedVersion"}
    return KeyedWriteInstruction("insert", target.identity.canonical, durable_row)
