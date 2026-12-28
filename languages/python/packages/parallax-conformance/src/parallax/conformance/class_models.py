from __future__ import annotations

from types import MappingProxyType
from typing import TYPE_CHECKING

from parallax.conformance.animal_owner import ANIMAL_MODEL
from parallax.conformance.composed_beast_document_models import COMPOSED_BEAST_DOCUMENT_READER
from parallax.conformance.composed_beast_models import COMPOSED_BEAST_READER
from parallax.conformance.document_layout_models import DOCUMENT_LAYOUT_MODEL
from parallax.conformance.dormant_position_document_models import DORMANT_POSITION_DOCUMENT
from parallax.conformance.dormant_position_models import DORMANT_POSITION_COLUMNS
from parallax.conformance.edit_models import NOTE_MODEL
from parallax.conformance.graph_models import INVOICE_MODEL, POLICY_MODEL
from parallax.conformance.identifier_models import (
    IDENTIFIER_TPCS_DOCUMENT,
    IDENTIFIER_TPH_DOCUMENT,
    IDENTIFIER_TYPES,
)
from parallax.conformance.key_sequence_models import (
    PK_AUDIT_MODEL,
    PK_KEY_SEQUENCE_MODEL,
    PK_SEQUENCE_MODEL,
)
from parallax.conformance.predicate_models import (
    PREDICATE_COLLECTIONS_MODEL,
    STREAM_COORDINATES_MODEL,
)
from parallax.conformance.rate_sheet_document_models import RATE_SHEET_DOCUMENT_MODEL
from parallax.conformance.read_models import (
    BALANCE_MODEL,
    DOCUMENT_MODEL,
    PAYMENT_MODEL,
    PERSON_MODEL,
    PREDICATE_TRAVERSAL_MODEL,
    RATE_MODEL,
    RATE_SHEET_MODEL,
    READ_ONLY_INHERITANCE_MODEL,
    SCALARS_MODEL,
)
from parallax.conformance.story_models import (
    ACCOUNT_MODEL,
    ORDERS_MODEL,
    POSITION_MODEL,
    WALLET_MODEL,
)
from parallax.conformance.value_type_models import (
    DOCUMENT_CODEC_MODEL,
    SCALAR_COLLECTION_COLUMNS_MODEL,
    SCALAR_COLLECTION_DOCUMENT_MODEL,
    WRITABLE_SCALARS_MODEL,
)
from parallax.conformance.vo_models import (
    BRANCH_MODEL,
    CONTACT_MODEL,
    CUSTOMER_MODEL,
    SHIPMENT_MODEL,
    SUPPLIER_MODEL,
)
from parallax.conformance.write_models import (
    AUTHORED_INDEX_MODEL,
    BUFFERED_SEQUENCE_MODEL,
    COLLECTION_LIFECYCLE_MODEL,
    EVENT_MODEL,
    INSTRUMENT_MODEL,
    LAYOUT_TWIN_MODEL,
    UNCHANGED_MILESTONE_MODEL,
)

if TYPE_CHECKING:
    from collections.abc import Mapping

    from parallax.core import DomainModel

__all__ = ["MODELS"]

MODELS: Mapping[str, DomainModel] = MappingProxyType(
    {
        "account": ACCOUNT_MODEL,
        "animal": ANIMAL_MODEL,
        "balance": BALANCE_MODEL,
        "branch": BRANCH_MODEL,
        "buffered-sequence-layout-twin-columns": BUFFERED_SEQUENCE_MODEL,
        "composed-beast-document-reader": COMPOSED_BEAST_DOCUMENT_READER,
        "composed-beast-reader": COMPOSED_BEAST_READER,
        "contact": CONTACT_MODEL,
        "customer": CUSTOMER_MODEL,
        "document": DOCUMENT_MODEL,
        "document-codec": DOCUMENT_CODEC_MODEL,
        "document-layout": DOCUMENT_LAYOUT_MODEL,
        "dormant-position-layout-twin-columns": DORMANT_POSITION_COLUMNS,
        "dormant-position-layout-twin-document": DORMANT_POSITION_DOCUMENT,
        "event": EVENT_MODEL,
        "identifier-tpcs-document": IDENTIFIER_TPCS_DOCUMENT,
        "identifier-tph-document": IDENTIFIER_TPH_DOCUMENT,
        "identifier-types": IDENTIFIER_TYPES,
        "instrument": INSTRUMENT_MODEL,
        "invoice": INVOICE_MODEL,
        "note": NOTE_MODEL,
        "orders": ORDERS_MODEL,
        "payment": PAYMENT_MODEL,
        "person": PERSON_MODEL,
        "pk-audit": PK_AUDIT_MODEL,
        "pk-key-sequence": PK_KEY_SEQUENCE_MODEL,
        "pk-sequence": PK_SEQUENCE_MODEL,
        "policy": POLICY_MODEL,
        "position": POSITION_MODEL,
        "predicate-collections": PREDICATE_COLLECTIONS_MODEL,
        "predicate-traversal": PREDICATE_TRAVERSAL_MODEL,
        "rate": RATE_MODEL,
        "rate-sheet": RATE_SHEET_MODEL,
        "rate-sheet-document": RATE_SHEET_DOCUMENT_MODEL,
        "read-only-inheritance": READ_ONLY_INHERITANCE_MODEL,
        "scalar-collection-layout-twin-columns": SCALAR_COLLECTION_COLUMNS_MODEL,
        "scalar-collection-layout-twin-document": SCALAR_COLLECTION_DOCUMENT_MODEL,
        "scalar-collection-lifecycle-layout-twin-columns": COLLECTION_LIFECYCLE_MODEL,
        "scalars": SCALARS_MODEL,
        "shipment": SHIPMENT_MODEL,
        "storage-layout-transparency-layout-twin-columns": LAYOUT_TWIN_MODEL,
        "stream-coordinates": STREAM_COORDINATES_MODEL,
        "supplier": SUPPLIER_MODEL,
        "temporal-authored-index": AUTHORED_INDEX_MODEL,
        "unchanged-milestone-layout-twin-columns": UNCHANGED_MILESTONE_MODEL,
        "wallet": WALLET_MODEL,
        "writable-scalars": WRITABLE_SCALARS_MODEL,
    }
)
"""Corpus model stem -> the Domain Model its idiomatic classes compose into."""
