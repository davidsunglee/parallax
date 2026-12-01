"""Corpus-wide invariants of every model's independent physical Table Layouts."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path

from reference_harness.case import Model, load_model
from reference_harness.storage_layout import (
    AttributeContributor,
    DirectColumn,
    MemberAddress,
    ValueObjectContributor,
)

_REPO_ROOT = Path(__file__).resolve().parents[2]
_COMPATIBILITY_ROOT = _REPO_ROOT / "core" / "compatibility"
_MODELS_ROOT = _COMPATIBILITY_ROOT / "models"


def _corpus_models() -> Iterator[tuple[str, Model]]:
    model_paths = sorted(set(_MODELS_ROOT.rglob("*.yaml")) | set(_MODELS_ROOT.rglob("*.yml")))
    assert model_paths, f"no corpus models found under {_MODELS_ROOT}"
    for model_path in model_paths:
        relative_path = model_path.relative_to(_COMPATIBILITY_ROOT).as_posix()
        yield relative_path, load_model(_COMPATIBILITY_ROOT, relative_path)


def test_every_corpus_layout_holds_exactly_the_tables_its_concrete_entities_reach() -> None:
    for relative_path, model in _corpus_models():
        row_owning_tables: set[str] = set()
        for entity in model.entities:
            if entity.is_abstract:
                continue
            view = model.storage_layout.entity(entity.canonical_name)
            assert view is not None, f"{relative_path}: {entity.canonical_name} has no layout"
            row_owning_tables.add(view.layout.mapping_owner)
        layout_tables = sorted(layout.mapping_owner for layout in model.storage_layout.tables)
        assert layout_tables == sorted(row_owning_tables), relative_path


def test_every_corpus_contributor_is_placed_over_the_slot_it_owns() -> None:
    """Placement agrees with contribution for every contributor in the corpus.

    Wherever a top-level member holds a Column of its own the two lookups answer
    the same question about it, so a table where they disagree is a
    consumer-visible defect rather than a layout choice. This walks slots, so a
    Relational Document Layout's document-resident members are outside it by
    construction: they contribute no slot at all, and their Document Path
    placement states where they went instead.
    """
    for relative_path, model in _corpus_models():
        for layout in model.storage_layout.tables:
            for slot in layout.columns:
                contributor = slot.contributor
                if not isinstance(contributor, (AttributeContributor, ValueObjectContributor)):
                    continue
                address = MemberAddress(contributor.owner, (contributor.name,))
                assert layout.placement(address) == DirectColumn(slot), (
                    f"{relative_path}: {layout.table}.{slot.column} disagrees"
                )
