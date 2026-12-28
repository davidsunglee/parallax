"""Write inputs the corpus rejects, refused by the public surface.

An incomplete document is refused while its instance is constructed, and every other
input by the verb it is given to, with the case's own rule and before any write.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from decimal import Decimal
from typing import Any, cast

import pytest
from pydantic import ValidationError

from parallax.conformance.class_models import MODELS
from parallax.conformance.forms import Form
from parallax.conformance.read_models import (
    Balance,
    ScalarThing,
)
from parallax.conformance.story_models import Account, Position, Wallet
from parallax.conformance.vo_models import (
    ContactAddress,
    ContactGeo,
    ContactPoint,
    Destination,
    Shipment,
)
from parallax.core import ObjectQuery
from parallax.core._execution._unit_work import instructions
from parallax.core._execution._unit_work.preparation import WIRE
from parallax.core.internal.base import UsageError
from parallax.core.internal.entity import DomainModel
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.metamodel import CompiledEntity
from parallax.core.internal.unit_work import (
    KeyedWriteInstruction,
)
from parallax.snapshot import TxnContext
from tests._support.api_trials import pairs_driven_by, trials
from tests._support.case_corpus import case as corpus_case
from tests._support.corpus import case_document, same_wire_value
from tests._support.errors import raises_code
from tests._support.query_probes import authored_target
from tests._support.write_preparation import prepare_instruction, write_preparation_of
from tests.api._scenario_trace import TracedDatabase, reset_for
from tests.api._typed_write_runner import write_keyed, write_where


def _case_model_stem(case_id: str) -> str:
    """The `MODELS` key the case's own `model` reference names."""
    model_ref = str(case_document(corpus_case(case_id))["model"])
    return model_ref.removeprefix("models/").removesuffix(".yaml")


# The Contact/Shipment value-object write-input rejects, and the Wallet
# replacement omitting a required member, that the corpus grades over a raw
# document. The class grammar carries
# nullability on the annotation alone, so a declared-non-nullable member is a
# required Python field and the same defect is refused one step earlier, at
# construction — the representation-specific rejection the declarations binding sanctions for a
# shape only one grammar can spell. Each entry names the member the corpus case
# omits, so the two stay pinned to the same defect.
#
# Both halves of that sentence are graded, because they discharge DIFFERENT
# obligations and a regression in either must fail:
#
#   `test_the_class_grammar_refuses_the_corpus_incomplete_document` discharges
#   `declarations.md` "grammar-level failures stay representation-specific — the
#   descriptor rejects through its ingestion phases, Python through class
#   creation — so a shape only one grammar can spell, or can reject before the
#   shared seam, carries no equivalence obligation": it pins WHERE the Python
#   representation refuses (class creation) and that the refusal names the very
#   member the corpus omits, which is the only reason this file may stop short
#   of driving `tx.insert` or `tx.replace_where` for these six.
#
#   `test_the_declared_structure_classifies_the_corpus_rule` discharges
#   m-case-format.md "Rejected cases": "The harness (and every language
#   implementation) resolves the input against the queried entity's DECLARED
#   value-object structure and asserts the refusal happens pre-SQL with EXACTLY
#   the named rule; a run that accepts the input, or rejects it with a different
#   rule, fails." Reaching that seam needs a raw document, which is what the
#   corpus's own `when.write` is — so the case's document is walked against the
#   declared structure the ENTITY CLASSES compose (never the corpus descriptor,
#   whose own walk `tests/compatibility/test_rejected_sweep.py` already grades),
#   and the classified rule is compared to `then.rejectedRule` exactly.
INCOMPLETE_DOCUMENT_BUILDERS: dict[str, tuple[str, Callable[[], object]]] = {
    "m-value-object-039": (
        "street",
        lambda: ContactAddress(
            city="Oslo", geo=ContactGeo(country="NO", point=ContactPoint(lat=59.9, lon=10.7))
        ),
    ),
    "m-value-object-040": ("country", lambda: ContactGeo(point=ContactPoint(lat=59.9, lon=10.7))),
    "m-value-object-041": ("lat", lambda: ContactPoint(lon=5.3)),
    "m-value-object-042": (
        "geo",
        lambda: ContactAddress(street="3 Harbour Rd", city="Oslo"),
    ),
    "m-value-object-044": ("destination", lambda: Shipment(id=5, name="Express")),
    "m-predicate-write-055": ("balance", lambda: Wallet(id=1, owner="Ada")),
}


def _rejected_write_target(domain_model: DomainModel) -> CompiledEntity:
    """The Entity a rejected `when.write` resolves against (`rejected._rejected_target`'s
    own convention): these models declare no family, so it is the model's one Entity —
    unpacking fails loudly if that ever stops holding."""
    (entity,) = model_of(domain_model).entities
    return entity


@pytest.mark.parametrize(
    "case_id", sorted(INCOMPLETE_DOCUMENT_BUILDERS), ids=sorted(INCOMPLETE_DOCUMENT_BUILDERS)
)
def test_the_class_grammar_refuses_the_corpus_incomplete_document(case_id: str) -> None:
    member, build = INCOMPLETE_DOCUMENT_BUILDERS[case_id]
    with pytest.raises(ValidationError, match=member):
        build()


@pytest.mark.parametrize(
    "case_id", sorted(INCOMPLETE_DOCUMENT_BUILDERS), ids=sorted(INCOMPLETE_DOCUMENT_BUILDERS)
)
def test_the_declared_structure_classifies_the_corpus_rule(case_id: str) -> None:
    case = corpus_case(case_id)
    expected_rule = case_document(case)["then"]["rejectedRule"]
    domain_model = MODELS[_case_model_stem(case_id)]
    model = model_of(domain_model)
    target = _rejected_write_target(domain_model)
    authored = cast("Mapping[str, object]", case_document(case)["when"]["write"])
    instruction = (
        instructions.deserialize(authored)
        if "target" in authored
        else KeyedWriteInstruction("insert", target.identity.canonical, authored)
    )
    with pytest.raises(UsageError) as exc_info:
        prepare_instruction(instruction, write_preparation_of(model), WIRE)
    assert exc_info.value.code == expected_rule


def test_a_complete_document_still_constructs() -> None:
    # The counterpart of the refusals above: every required member supplied is
    # accepted, so the rejections are about absence and nothing else.
    assert (
        Shipment(
            id=5, name="Express", destination=Destination(street="1 Main St", city="Oslo")
        ).destination.city
        == "Oslo"
    )


# --------------------------------------------------------------------------- #
# Refused writes, through the shipped adapter: each public verb refuses the      #
# input the corpus's own rejected lane grades with the case's own rule, and no   #
# statement of its own reaches the database.                                    #
# --------------------------------------------------------------------------- #
REFUSED_TARGETS: dict[str, ObjectQuery[Any, Any]] = {
    "m-predicate-write-047": Account.where(Account.balance < Decimal("200.00")),
    "m-predicate-write-048": Balance.where(Balance.acct_num == "A-1"),
    "m-predicate-write-049": Position.where(Position.acct_num == "A-1"),
    "m-unit-work-069": ScalarThing.where(ScalarThing.id == 1),
}


def _wire_target_amendment(tx: TxnContext, write: Mapping[str, Any]) -> object:
    return tx.wire.amend_if(write["entity"], write["row"], version=write["ifVersion"])


REFUSED_WIRE_WRITES: dict[str, Callable[[TxnContext, Mapping[str, Any]], object]] = {
    "m-pk-gen-024": lambda tx, write: tx.wire.amend(
        tx.wire.find(Account.where(Account.id == write["row"]["id"])).result(), write["row"]
    ),
    "m-unit-work-096": _wire_target_amendment,
    "m-unit-work-098": _wire_target_amendment,
    "m-unit-work-099": lambda tx, write: tx.wire.insert("Account", write),
}

# The keyed amendments naming no revision: the value each amends is one a read of
# the writing transaction published.
_ARRANGING_READS = {"m-pk-gen-024": 1, "m-unit-work-067": 1}

_REFUSAL_DRIVER = "test_refused_writes.py::test_the_public_write_refuses_the_corpus_input"


@pytest.mark.parametrize(
    ("case_id", "form"),
    trials(_REFUSAL_DRIVER, lambda exercise: exercise.case_id, lambda exercise: exercise.form),
)
def test_the_public_write_refuses_the_corpus_input(
    case_id: str, form: Form, profile_run: Any
) -> None:
    case = corpus_case(case_id)
    model = reset_for(case, profile_run)
    db = TracedDatabase(profile_run.port, model)
    document = case_document(case)
    write = document["when"]["write"]

    def refused(tx: TxnContext) -> object:
        if form == "wire":
            return REFUSED_WIRE_WRITES[case_id](tx, write)
        if "target" not in write:
            return write_keyed(tx, model, write)
        query = REFUSED_TARGETS[case_id]
        assert same_wire_value(authored_target(query), write["target"])
        return write_where(tx, model, write, query)

    with raises_code(UsageError, document["then"]["rejectedRule"]):
        db.transact(refused)
    assert not db.observation.writes
    assert db.observation.database_calls == _ARRANGING_READS.get(case_id, 0)


def test_every_refused_write_is_driven() -> None:
    stated = {(case_id, "typed") for case_id in REFUSED_TARGETS}
    stated |= {(case_id, "wire") for case_id in REFUSED_WIRE_WRITES}
    assert stated <= pairs_driven_by(_REFUSAL_DRIVER)
