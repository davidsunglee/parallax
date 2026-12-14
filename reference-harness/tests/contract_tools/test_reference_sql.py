from pathlib import Path

import pytest
import yaml

from reference_harness.sql_lint import lint_tree

_CORPUS = Path(__file__).resolve().parents[3] / "core" / "compatibility"


@pytest.mark.parametrize(
    "case_id",
    ["m-predicate-075", "m-predicate-100", "m-inheritance-093", "m-predicate-059"],
)
def test_nontrivial_read_requires_independent_sql(tmp_path: Path, case_id: str) -> None:
    source = next((_CORPUS / "cases").glob(f"{case_id}-*.yaml"))
    case = yaml.safe_load(source.read_text())
    model = tmp_path / case["model"]
    model.parent.mkdir(parents=True)
    model.write_bytes((_CORPUS / case["model"]).read_bytes())
    path = tmp_path / "cases" / "renamed.yaml"
    path.parent.mkdir()
    path.write_text(yaml.safe_dump(case))
    assert lint_tree(tmp_path) == []

    del case["then"]["referenceSql"]
    path.write_text(yaml.safe_dump(case))
    errors = lint_tree(tmp_path)
    assert errors and all(
        "renamed.yaml" in error and "then.referenceSql" in error for error in errors
    )
