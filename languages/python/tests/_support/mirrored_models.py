"""The corpus models the class frontend mirrors, each as one Domain Model.

Every model here composes exactly the classes of one corpus model, so the
descriptor no-drift guard can compare the accepted Metamodel a class family
forms against the one that model's YAML forms. Most are the installed
``parallax.conformance`` package's own ``MODELS``, so the API-suite's execution
and this proof measure the same composition rather than a second one over a
second copy of the same classes — a redundancy the guard gains nothing from,
not a composition a class could not join.
Families without a corresponding conformance story live here, where the
descriptor guard and database-backed API proofs can share them.

``UNMIRRORED`` names every corpus model this module does *not* mirror, with the
reason, so the pair partitions the corpus exactly and a new model cannot be
silently left out of the equivalence proof.

This module deliberately does **not** use ``from __future__ import annotations``:
the engine reads the live ``Attr[T]`` / ``Rel[T]`` annotation objects, so a
scalar attribute's neutral type is inferred from ``T``.
"""

from collections.abc import Mapping
from decimal import Decimal
from types import MappingProxyType

from parallax.conformance.class_models import MODELS
from parallax.conformance.document_layout_models import (
    DOCUMENT_LAYOUT_MODEL,
    Beacon,
    Charter,
    Traveler,
    TravelerAddress,
    TravelerGeo,
    Trip,
)
from parallax.conformance.key_sequence_models import (
    PK_KEY_SEQUENCE_MODEL,
    PK_SEQUENCE_MODEL,
    Badge,
    KeySequencePass,
    Ticket,
)
from parallax.conformance.read_models import (
    BALANCE_MODEL,
    PAYMENT_MODEL,
    Balance,
    Passport,
    Person,
)
from parallax.conformance.story_models import ACCOUNT_MODEL, Account
from parallax.conformance.value_type_models import (
    DOCUMENT_CODEC_MODEL,
    WRITABLE_SCALARS_MODEL,
    Sample,
    SampleEntry,
    SampleOrigin,
    SampleProfile,
    WritableScalar,
)
from parallax.conformance.vo_models import BRANCH_MODEL, Branch, Contact
from parallax.core import (
    AbstractRoot,
    Attr,
    ConcreteSubtype,
    Document,
    DomainModel,
    Entity,
    Int32,
    TablePerHierarchy,
    attr,
    index,
)

_NS = "parallax.compatibility"

__all__ = [
    "ACCOUNT_MODEL",
    "BALANCE_MODEL",
    "BRANCH_MODEL",
    "DOCUMENT_CODEC_MODEL",
    "DOCUMENT_LAYOUT_MODEL",
    "MIRRORED",
    "PAYMENT_MODEL",
    "PK_KEY_SEQUENCE_MODEL",
    "PK_SEQUENCE_MODEL",
    "TAXPAYER_MODEL",
    "UNMIRRORED",
    "VERSIONED_PAYMENT_DOCUMENT_MODEL",
    "WRITABLE_SCALARS_MODEL",
    "Account",
    "Badge",
    "Balance",
    "Beacon",
    "Branch",
    "Charter",
    "Contact",
    "DocumentVersionedCardPayment",
    "KeySequencePass",
    "Passport",
    "Person",
    "Sample",
    "SampleEntry",
    "SampleOrigin",
    "SampleProfile",
    "Taxpayer",
    "Ticket",
    "Traveler",
    "TravelerAddress",
    "TravelerGeo",
    "Trip",
    "WritableScalar",
]


class Taxpayer(
    Entity,
    table="taxpayer",
    namespace=_NS,
    indices=(index("taxpayer_tax_id", "tax_id", unique=True),),
):
    """Mirror of ``models/taxpayer.yaml``: the canonical name ``taxID`` is not
    reachable from any Python member name by the snake -> camel conversion, so
    ``name=`` authors it. ``column=`` is spelled out because ``taxID`` derives
    the mechanical default ``tax_i_d``, while the model stores the attribute as
    the acronym-friendly ``tax_id``."""

    id: Attr[int] = attr(primary_key=True)
    tax_id: Attr[str] = attr(name="taxID", column="tax_id", max_length=32)
    name: Attr[str] = attr(max_length=64)


TAXPAYER_MODEL = DomainModel(Taxpayer)


class DocumentVersionedPayment(
    Entity,
    name="VersionedPayment",
    table="versioned_payment_document",
    namespace=_NS,
    layout=Document(),
    inheritance=AbstractRoot(TablePerHierarchy(tag_column="kind")),
):
    id: Attr[int] = attr(primary_key=True)
    version: Attr[int] = attr(type=Int32, optimistic_locking=True)


class DocumentVersionedCardPayment(
    DocumentVersionedPayment,
    name="VersionedCardPayment",
    namespace=_NS,
    inheritance=ConcreteSubtype(tag_value="versioned-card"),
):
    detail: Attr[str] = attr(max_length=64)


class DocumentVersionedCashPayment(
    DocumentVersionedPayment,
    name="VersionedCashPayment",
    namespace=_NS,
    inheritance=ConcreteSubtype(tag_value="versioned-cash"),
):
    detail: Attr[Decimal] = attr(precision=18, scale=2)


VERSIONED_PAYMENT_DOCUMENT_MODEL = DomainModel(
    DocumentVersionedPayment, DocumentVersionedCardPayment, DocumentVersionedCashPayment
)


MIRRORED: list[tuple[str, DomainModel]] = [
    *MODELS.items(),
    ("taxpayer", TAXPAYER_MODEL),
    ("versioned-payment-document", VERSIONED_PAYMENT_DOCUMENT_MODEL),
]
"""Corpus model stem -> the Domain Model the idiomatic classes for it compose into."""

_PROVISIONING_ONLY = (
    "provisioning-only model: it establishes stored state for read cases that execute "
    "through the mirrored reader model beside it, and no developer surface connects with it"
)

_EVOLUTION_ENDPOINT = (
    "endpoint-only model: it exists as one end of a described evolution, a pure comparison of "
    "two accepted models that no developer surface builds or executes, and it varies exactly "
    "one declaration of a shape the mirrored families already carry"
)
"""Why an evolution endpoint pair is unmirrored, shared by every one of them."""

_BINDING_RELEASE = (
    "endpoint-only model: one release of a model whose binding changes between releases, an "
    "end of a described evolution no developer surface builds or executes; the binding "
    "publication API stories declare their releases in classes of their own"
)

_MIRRORED_TWIN = (
    "no mirror authored; this Document twin's Columns twin is mirrored, and the twin-layout "
    "gate compares the two logical models directly"
)

_SHARED_COVERAGE_TWIN = (
    "no mirror authored; its two Bitemporal Entities repeat the attribute shape of the "
    "mirrored `position` declaration, and its Document arm the root-owned layout "
    "`write-transparency-layout-twin-document` already proves"
)

UNMIRRORED: Mapping[str, str] = MappingProxyType(
    {
        "appliance": (
            "no mirror authored; its declaration is the mirrored `rate` family's "
            "table-per-concrete-subtype shape plus the root-owned optimistic-lock version "
            "`account` already proves"
        ),
        "binding-fleet": (
            "no mirror authored; its allocator shared by a tableless table-per-concrete-subtype "
            "root and a standalone Entity is a placement fixture the binding resolution and "
            "relocation cases read, and its declarations repeat constructs the mirrored "
            "`rate` and `pk-sequence` families prove"
        ),
        "binding-identifiers": (
            "no mirror authored; its two plain Entities are ordinary declarations whose only "
            "subject is the identifiers a case binding gives them, which the placement API "
            "stories declare in classes of their own"
        ),
        "binding-ledgers": (
            "no mirror authored; its two independent ledgers declaring one table name are a "
            "placement fixture only a case binding can place, which the binding cases read "
            "and write directly"
        ),
        "binding-release-v1": _BINDING_RELEASE,
        "binding-release-v2": _BINDING_RELEASE,
        "binding-release-v3": _BINDING_RELEASE,
        "binding-temporal-ledgers": (
            "no mirror authored; its two Transaction-Time owners declaring one table name are "
            "a provisioning fixture only a case binding can place, and its declarations "
            "repeat the mirrored `balance` family's"
        ),
        "buffered-sequence-scalar": (
            "no mirror authored; its one Bitemporal Entity is the mirrored buffered-sequence "
            "twin's `SequenceSpan` without its Value Object"
        ),
        "bytes-cell": (
            "no mirror authored; its one `bytes` Attribute is the mapping the mirrored "
            "`scalars` family already declares, and what it adds is a stored value that "
            "spells hexadecimal letters"
        ),
        "composed-beast-document-provisioning": _PROVISIONING_ONLY,
        "composed-beast-provisioning": _PROVISIONING_ONLY,
        "logbook-provisioning": (
            "provisioning-only model: it establishes the stored state `logbook-reader` "
            "reads, and no developer surface connects with it"
        ),
        "logbook-reader": (
            "no mirror authored; its Transaction-Time Entity with one `One` Value Object "
            "repeats the mirrored `balance` and `customer` declarations, and only the run "
            "sweep reads it, over stored state its provisioning model writes"
        ),
        "buffered-sequence-layout-twin-document": _MIRRORED_TWIN,
        "document-layout-nested-many": (
            "no mirror authored; its nested one/one/many declaration is exercised by the "
            "focused predicate-write runtime model and gives the independent compatibility "
            "oracle the same recursive refusal witness"
        ),
        "document-layout-restored-member": (
            "no mirror authored; its Transaction-Time document root with a nested "
            "`many` is the layout payload preparer's restored-member fixture, which "
            "reads the declaration itself"
        ),
        "evolution-added-value-object-v1": _EVOLUTION_ENDPOINT,
        "evolution-added-value-object-v2": _EVOLUTION_ENDPOINT,
        "evolution-attribute-column-v1": _EVOLUTION_ENDPOINT,
        "evolution-attribute-column-v2": _EVOLUTION_ENDPOINT,
        "evolution-attribute-type-v1": _EVOLUTION_ENDPOINT,
        "evolution-attribute-type-v2": _EVOLUTION_ENDPOINT,
        "evolution-bitemporality-v1": _EVOLUTION_ENDPOINT,
        "evolution-bitemporality-v2": _EVOLUTION_ENDPOINT,
        "evolution-branch-move-v1": _EVOLUTION_ENDPOINT,
        "evolution-branch-move-v2": _EVOLUTION_ENDPOINT,
        "evolution-collection-members-v1": _EVOLUTION_ENDPOINT,
        "evolution-collection-members-v2": _EVOLUTION_ENDPOINT,
        "evolution-collection-tables-v1": _EVOLUTION_ENDPOINT,
        "evolution-collection-tables-v2": _EVOLUTION_ENDPOINT,
        "evolution-concrete-subtype-tables-v1": _EVOLUTION_ENDPOINT,
        "evolution-concrete-subtype-tables-v2": _EVOLUTION_ENDPOINT,
        "evolution-crossing-family-v1": _EVOLUTION_ENDPOINT,
        "evolution-crossing-family-v2": _EVOLUTION_ENDPOINT,
        "evolution-declaration-insertion-v1": _EVOLUTION_ENDPOINT,
        "evolution-declaration-insertion-v2": _EVOLUTION_ENDPOINT,
        "evolution-declaration-order-v1": _EVOLUTION_ENDPOINT,
        "evolution-declaration-order-v2": _EVOLUTION_ENDPOINT,
        "evolution-departing-domain-v1": _EVOLUTION_ENDPOINT,
        "evolution-departing-domain-v2": _EVOLUTION_ENDPOINT,
        "evolution-departing-shape-v1": _EVOLUTION_ENDPOINT,
        "evolution-departing-shape-v2": _EVOLUTION_ENDPOINT,
        "evolution-document-members-v1": _EVOLUTION_ENDPOINT,
        "evolution-document-members-v2": _EVOLUTION_ENDPOINT,
        "evolution-entity-v1": _EVOLUTION_ENDPOINT,
        "evolution-entity-v2": _EVOLUTION_ENDPOINT,
        "evolution-hierarchy-v1": _EVOLUTION_ENDPOINT,
        "evolution-hierarchy-v2": _EVOLUTION_ENDPOINT,
        "evolution-index-collapse-v1": _EVOLUTION_ENDPOINT,
        "evolution-index-collapse-v2": _EVOLUTION_ENDPOINT,
        "evolution-index-components-v1": _EVOLUTION_ENDPOINT,
        "evolution-index-components-v2": _EVOLUTION_ENDPOINT,
        "evolution-index-name-v1": _EVOLUTION_ENDPOINT,
        "evolution-index-name-v2": _EVOLUTION_ENDPOINT,
        "evolution-index-uniqueness-v1": _EVOLUTION_ENDPOINT,
        "evolution-index-uniqueness-v2": _EVOLUTION_ENDPOINT,
        "evolution-index-v1": _EVOLUTION_ENDPOINT,
        "evolution-index-v2": _EVOLUTION_ENDPOINT,
        "evolution-indexed-addition-v1": _EVOLUTION_ENDPOINT,
        "evolution-indexed-addition-v2": _EVOLUTION_ENDPOINT,
        "evolution-inherited-column-v1": _EVOLUTION_ENDPOINT,
        "evolution-inherited-column-v2": _EVOLUTION_ENDPOINT,
        "evolution-inherited-multiplicity-v1": _EVOLUTION_ENDPOINT,
        "evolution-inherited-multiplicity-v2": _EVOLUTION_ENDPOINT,
        "evolution-interposed-subtype-v1": _EVOLUTION_ENDPOINT,
        "evolution-interposed-subtype-v2": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-consumer-v2": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-initial-v2": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-join-v1": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-join-v2": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-members-v1": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-retired-v2": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-settings-v1": _EVOLUTION_ENDPOINT,
        "evolution-key-sequence-settings-v2": _EVOLUTION_ENDPOINT,
        "evolution-nullability-v1": _EVOLUTION_ENDPOINT,
        "evolution-nullability-v2": _EVOLUTION_ENDPOINT,
        "evolution-nullable-member-v1": _EVOLUTION_ENDPOINT,
        "evolution-nullable-member-v2": _EVOLUTION_ENDPOINT,
        "evolution-optimistic-locking-v1": _EVOLUTION_ENDPOINT,
        "evolution-optimistic-locking-v2": _EVOLUTION_ENDPOINT,
        "evolution-persistence-v1": _EVOLUTION_ENDPOINT,
        "evolution-persistence-v2": _EVOLUTION_ENDPOINT,
        "evolution-position-role-v1": _EVOLUTION_ENDPOINT,
        "evolution-position-role-v2": _EVOLUTION_ENDPOINT,
        "evolution-primary-key-v1": _EVOLUTION_ENDPOINT,
        "evolution-primary-key-v2": _EVOLUTION_ENDPOINT,
        "evolution-read-only-v1": _EVOLUTION_ENDPOINT,
        "evolution-read-only-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-cardinality-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-cardinality-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-dependency-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-dependency-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-form-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-form-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-join-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-join-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-ordering-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-ordering-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-reverse-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-reverse-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-target-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-target-v2": _EVOLUTION_ENDPOINT,
        "evolution-relationship-v1": _EVOLUTION_ENDPOINT,
        "evolution-relationship-v2": _EVOLUTION_ENDPOINT,
        "evolution-rename-v1": _EVOLUTION_ENDPOINT,
        "evolution-rename-v2": _EVOLUTION_ENDPOINT,
        "evolution-required-member-v1": _EVOLUTION_ENDPOINT,
        "evolution-required-member-v2": _EVOLUTION_ENDPOINT,
        "evolution-rowless-branch-v1": _EVOLUTION_ENDPOINT,
        "evolution-rowless-branch-v2": _EVOLUTION_ENDPOINT,
        "evolution-rowless-collection-v1": _EVOLUTION_ENDPOINT,
        "evolution-rowless-collection-v2": _EVOLUTION_ENDPOINT,
        "evolution-rowless-domain-v1": _EVOLUTION_ENDPOINT,
        "evolution-rowless-domain-v2": _EVOLUTION_ENDPOINT,
        "evolution-rowless-member-v1": _EVOLUTION_ENDPOINT,
        "evolution-rowless-member-v2": _EVOLUTION_ENDPOINT,
        "evolution-long-names-v1": (
            "endpoint-only model: it exists as one end of a described evolution, which is a "
            "pure comparison of two accepted models that no developer surface builds or "
            "executes, and its subject is the LENGTH of the names a generator derives rather "
            "than any declaration the mirrored families do not already carry"
        ),
        "evolution-rowless-position-v1": _EVOLUTION_ENDPOINT,
        "evolution-rowless-position-v2": _EVOLUTION_ENDPOINT,
        "evolution-scalar-multiplicity-v1": _EVOLUTION_ENDPOINT,
        "evolution-scalar-multiplicity-v2": _EVOLUTION_ENDPOINT,
        "evolution-sealed-domain-v1": _EVOLUTION_ENDPOINT,
        "evolution-sealed-domain-v2": _EVOLUTION_ENDPOINT,
        "evolution-storage-container-v1": _EVOLUTION_ENDPOINT,
        "evolution-storage-container-v2": _EVOLUTION_ENDPOINT,
        "evolution-storage-layout-v1": _EVOLUTION_ENDPOINT,
        "evolution-storage-layout-v2": _EVOLUTION_ENDPOINT,
        "evolution-string-bound-v1": _EVOLUTION_ENDPOINT,
        "evolution-string-bound-v2": _EVOLUTION_ENDPOINT,
        "evolution-temporal-v2": _EVOLUTION_ENDPOINT,
        "evolution-temporality-index-v1": _EVOLUTION_ENDPOINT,
        "evolution-temporality-index-v2": _EVOLUTION_ENDPOINT,
        "evolution-temporal-container-v1": _EVOLUTION_ENDPOINT,
        "evolution-temporal-container-v2": _EVOLUTION_ENDPOINT,
        "evolution-temporality-v1": _EVOLUTION_ENDPOINT,
        "evolution-temporality-v2": _EVOLUTION_ENDPOINT,
        "evolution-unbounded-index-v1": _EVOLUTION_ENDPOINT,
        "evolution-unbounded-index-v2": _EVOLUTION_ENDPOINT,
        "evolution-unbounded-indices-v1": _EVOLUTION_ENDPOINT,
        "evolution-unbounded-indices-v2": _EVOLUTION_ENDPOINT,
        "evolution-value-object-v1": _EVOLUTION_ENDPOINT,
        "evolution-value-object-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-column-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-column-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-member-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-member-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-multiplicity-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-multiplicity-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-nested-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-nested-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-nullability-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-nullability-v2": _EVOLUTION_ENDPOINT,
        "evolution-vo-value-v1": _EVOLUTION_ENDPOINT,
        "evolution-vo-value-v2": _EVOLUTION_ENDPOINT,
        "evolution-widened-domain-v1": _EVOLUTION_ENDPOINT,
        "evolution-widened-domain-v2": _EVOLUTION_ENDPOINT,
        "evolution-widget-v1": (
            "endpoint-only model: it exists as one end of a described evolution, which is a "
            "pure comparison of two accepted models that no developer surface builds or "
            "executes, and its declarations are the mirrored `wallet` family's key, bounded "
            "String, and authored non-unique index"
        ),
        "error-cases": (
            "behavioral-only model: it exists to provoke the m-db-error classes, and its only "
            "declaration beyond `account`'s is a non-primary-key unique index, which the "
            "mirrored `person` family already carries"
        ),
        "grade": (
            "no mirror authored; its subject is a reserved word appearing as a physical column "
            "name, which is SQL generation rather than declaration -- the `column=` override it "
            "needs is already proven by the mirrored `position`"
        ),
        "keeper": (
            "no mirror authored; its two families repeat the mirrored `rate` "
            "table-per-concrete-subtype and `payment` table-per-hierarchy declarations, and "
            "its to-one reverses the `reverseOf` shape `orders` already proves"
        ),
        "lease": (
            "no mirror authored; its subject is a mixed-temporality chain, and per-class base "
            "selection means the chain adds no construct the mirrored `balance` and `orders` "
            "do not already carry"
        ),
        "ledger": (
            "no mirror authored; it is the mirrored `balance`'s declaration shape -- a "
            "transaction-time-only entity with column overrides -- with different names"
        ),
        "member-column-defaults": (
            "no mirror authored; its ASCII default-column vectors are covered directly by "
            "the declaration frontend, descriptor serde/export, and compile-sweep "
            "contract tests"
        ),
        "materialization-key-compatibility": (
            "portable compatibility-only model whose overlap and qualified-identity behavior "
            "is exercised directly by the compile sweep and generic descriptor adapter"
        ),
        "materialization-stress-columns": (
            "measurement-only Columns twin: the runtime realization is exercised by the "
            "materialization cost suite, while the descriptor twin gate proves its logical "
            "equivalence to the Document twin"
        ),
        "materialization-stress-document": (
            "measurement-only Document twin: the runtime realization is exercised by the "
            "materialization cost suite, while the descriptor twin gate proves its logical "
            "equivalence to the Columns twin"
        ),
        "orders-versioned": (
            "no mirror authored; it composes the mirrored `orders`' relationship declarations "
            "with the mirrored `account`'s optimistic-lock version, adding no declaration construct"
        ),
        "quote": (
            "no mirror authored; it is the mirrored `rate`'s table-per-concrete-subtype family "
            "with a transaction-time-only root axis in place of the bitemporal pair"
        ),
        "reading": (
            "no mirror authored; it is the mirrored `payment`'s table-per-hierarchy family with "
            "a transaction-time-only root axis and a subtype that declares no local member"
        ),
        "scalar-collection-lifecycle-layout-twin-document": _MIRRORED_TWIN,
        "shared-local-name": (
            "portable compatibility-only model: it exists to make one local Entity name "
            "ambiguous in a reference position, and its declarations are the mirrored "
            "`orders`' many-to-one join with different namespaces"
        ),
        "unnamespaced-local-name": (
            "portable compatibility-only model: it exists to give an Entity without a namespace "
            "and a namespaced one a single local name in a reference position, and its two "
            "declarations are plain Entities of scalar attributes"
        ),
        "storage-layout": (
            "no mirror authored; it places the mirrored `payment`'s table-per-hierarchy family, "
            "the mirrored `document`'s table-per-concrete-subtype family, and the mirrored "
            "`customer`'s top-level Value Object in one descriptor so physical composition can "
            "be witnessed, adding no declaration construct of its own"
        ),
        "classification-transparency-layout-twin-columns": (
            "no mirror authored; this production descriptor is the Columns twin of the "
            "cross-layout stored-data classification proof, and the twin-layout gate compares "
            "its logical model directly with the Document twin"
        ),
        "classification-transparency-layout-twin-document": (
            "no mirror authored; this production descriptor is the Document twin of the "
            "cross-layout stored-data classification proof, and the twin-layout gate compares "
            "its logical model directly with the Columns twin"
        ),
        "shared-coverage-layout-twin-columns": _SHARED_COVERAGE_TWIN,
        "shared-coverage-layout-twin-document": _SHARED_COVERAGE_TWIN,
        "storage-layout-transparency-layout-twin-document": _MIRRORED_TWIN,
        "unchanged-milestone-layout-twin-document": _MIRRORED_TWIN,
        "unchanged-milestone-scalar": (
            "no mirror authored; its Bitemporal and Transaction-Time-Only Entities are the "
            "mirrored unchanged-milestone twin's without their Value Object"
        ),
        "write-transparency-layout-twin-columns": (
            "no mirror authored; this production descriptor is the Columns twin of the "
            "cross-layout Value Object write proof, and the twin-layout gate compares its "
            "logical model directly with the Document twin"
        ),
        "write-transparency-layout-twin-document": (
            "no mirror authored; this production descriptor is the Document twin of the "
            "cross-layout Value Object write proof, and the twin-layout gate compares its "
            "logical model directly with the Columns twin"
        ),
        "tariff": (
            "the balance and position mirrors cover both temporal declarations. "
            "The shared reads exercise how the query propagates time across the join."
        ),
        "subscriber": (
            "no mirror authored; it composes the nested Value Object tree the mirrored `customer` "
            "and `supplier` prove with the optimistic-lock version `account` proves"
        ),
        "value-object-depth-limit": (
            "no mirror authored; its one occurrence repeats the nested declaration the mirrored "
            "`customer` proves, and its depth is the formation limit the Value Object rule "
            "tests and the depth-limit cases grade"
        ),
        "vehicle": (
            "no mirror authored; it composes the mirrored `payment`'s table-per-hierarchy with "
            "the root-owned optimistic-lock version `account` proves"
        ),
        "vessel": (
            "no mirror authored; it is the mirrored `document`'s table-per-concrete-subtype "
            "family under an unversioned root, related from an owner as `workshop` relates one"
        ),
        "workshop": (
            "no mirror authored; a model composes any number of classes and the mirrored "
            "`document` "
            "already relates an owner to an abstract root, so two independent families in one "
            "descriptor add no construct"
        ),
        "write-order": (
            "no mirror authored; its mutual many-to-one references, primary-key one-to-one "
            "pairs, versioned unique key and Transaction-Time-Only owners repeat the mirrored "
            "`orders`, `person`, `account` and `balance` declarations, and the foreign-key API "
            "tests declare their own classes"
        ),
    }
)
"""Corpus model stem -> why the class frontend does not mirror it.

Every reason here is either a redundant declaration shape or an unwritten
mirror. **No corpus model is unmirrorable:** the class grammar can author every
one, so this mapping records the guard's chosen breadth, not a grammar limit. A reason
that ever becomes a real limit belongs in the grammar's own specification instead.
"""
