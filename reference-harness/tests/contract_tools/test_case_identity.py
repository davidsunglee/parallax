from pathlib import Path

import pytest

from reference_harness.case_identity_check import check, main


@pytest.fixture
def corpus(tmp_path: Path) -> Path:
    spec = tmp_path / "spec"
    spec.mkdir()
    catalog = Path(__file__).resolve().parents[3] / "core" / "spec" / "modules.md"
    (spec / "modules.md").write_bytes(catalog.read_bytes())
    root = tmp_path / "compatibility"
    (root / "cases").mkdir(parents=True)
    (root / "cases" / "m-core-007-proof-123.yaml").write_text("tags: [feature, m-core, m-sql]")
    return root


def test_number_is_unique_within_primary_module(corpus: Path) -> None:
    other = corpus / "cases" / "m-sql-007-another.yaml"
    other.write_text("tags: [m-sql]")
    assert main([str(corpus)]) == 0
    other.rename(other.with_name("m-core-007-another.yaml"))
    errors = check(corpus)
    assert any("duplicate case ID m-core-007" in error for error in errors)
    assert any("first module tag" in error for error in errors)


@pytest.mark.parametrize("stem", ["m-missing-001-test", "m-core-1-test", "m-core-020-"])
def test_invalid_case_name(corpus: Path, stem: str) -> None:
    (corpus / "cases" / f"{stem}.yaml").write_text("tags: [m-core]")
    assert any(stem in error for error in check(corpus))


def test_unknown_primary_tag_is_not_skipped(corpus: Path) -> None:
    (corpus / "cases" / "m-core-008-second.yaml").write_text("tags: [feature, m-unknown, m-core]")
    assert any("m-unknown" in error for error in check(corpus))
