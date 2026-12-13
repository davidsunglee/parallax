from __future__ import annotations

import copy
from pathlib import Path
from typing import Any

import pytest
import sqlglot
import yaml

from reference_harness.case import Model
from reference_harness.inheritance import Family
from reference_harness.schema_validate import validation_error
from reference_harness.schemas import registry_for
from reference_harness.sql_lint import lint_tree

_REPO = Path(__file__).resolve().parents[3]
_SCHEMAS, _REGISTRY = registry_for(_REPO / "core" / "compatibility")
_ACCOUNT = "select t0.id, t0.version from px.account t0"
_WALLET = "select t0.id, t0.account_id from px.wallet t0"
_SHARED = {"postgres": "for share of t0", "mariadb": "lock in share mode"}
_MODEL = {
    "entities": [
        {
            "name": "Account",
            "table": "account",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "version", "type": "int32", "optimisticLocking": True},
            ],
            "relationships": [
                {
                    "name": "wallets",
                    "cardinality": "one-to-many",
                    "join": {
                        "source": "id",
                        "target": {"entity": "Wallet", "attribute": "accountId"},
                    },
                }
            ],
        },
        {
            "name": "Wallet",
            "table": "wallet",
            "attributes": [
                {"name": "id", "type": "int64", "primaryKey": True},
                {"name": "accountId", "type": "int64"},
            ],
            "relationships": [{"name": "account", "reverseOf": "Account.wallets"}],
        },
    ]
}


def _entry(sql: str, dialect: str = "postgres") -> dict[str, Any]:
    return {"sql": {dialect: sql}, "binds": [1] * sql.count("?")}


def _step(
    sql: str = _ACCOUNT, *, target: str = "Account", grouped: bool = True, dialect: str = "postgres"
) -> dict[str, Any]:
    step: dict[str, Any] = {
        "objectQuery": {"target": target, "predicate": {"true": {}}},
        "databaseCalls": 1,
        "statements": [_entry(sql, dialect)],
        "expectRows": [],
    }
    if grouped:
        step["uow"] = "writer"
    return step


def _store(root: Path, case: dict[str, Any], model: dict[str, Any] | None = None) -> Path:
    (root / "models").mkdir(parents=True)
    (root / "cases").mkdir()
    descriptor = model or _MODEL
    assert validation_error(descriptor, _SCHEMAS["metamodel.schema.json"], _REGISTRY) is None
    (root / "models" / "model.yaml").write_text(yaml.safe_dump(descriptor))
    assert validation_error(case, _SCHEMAS["compatibility-case.schema.json"], _REGISTRY) is None
    (root / "cases" / "lock.yaml").write_text(yaml.safe_dump(case, sort_keys=False))
    return root


def _borrow(root: Path, name: str) -> dict[str, Any]:
    """A shipped case's raw document, its model copied beside it under *root*."""
    source = _REPO / "core" / "compatibility"
    raw: dict[str, Any] = yaml.safe_load((source / "cases" / name).read_text())
    (root / "models").mkdir(parents=True)
    (root / "cases").mkdir()
    (root / raw["model"]).write_text((source / raw["model"]).read_text())
    return raw


def _read_corpus(
    root: Path,
    statements: list[dict[str, Any]],
    *,
    target: str = "Account",
    uow: dict[str, Any] | None = None,
    default: str | None = None,
    include: str | None = None,
) -> Path:
    query: dict[str, Any] = {"target": target, "predicate": {"true": {}}}
    if include is not None:
        query["includes"] = [{"segments": [{"rel": include}]}]
    when: dict[str, Any] = {"objectQuery": query}
    if uow is not None:
        when["uow"] = uow
    case: dict[str, Any] = {
        "model": "models/model.yaml",
        "shape": "read",
        "tags": ["m-dialect"],
        "when": when,
        "then": {"statements": statements, "rows": [], "databaseCalls": len(statements)},
    }
    if include is not None:
        case["then"]["referenceSql"] = "select id, version from px.account"
    if default is not None:
        case["given"] = {"databaseOptions": {"concurrency": default}}
    return _store(root, case)


def _corpus(
    tmp_path: Path,
    steps: list[dict[str, Any]],
    *,
    concurrency: str | None = None,
    default: str | None = None,
    model: dict[str, Any] | None = None,
) -> Path:
    sequence = "scenario"
    case: dict[str, Any] = {
        "model": "models/model.yaml",
        "shape": sequence,
        "tags": ["m-concurrency"],
        "when": {sequence: steps},
        "then": {"databaseCalls": sum(step.get("databaseCalls", 0) for step in steps)},
    }
    if concurrency is not None:
        case["when"]["uow"] = {"concurrency": concurrency}
    if default is not None:
        case["given"] = {"databaseOptions": {"concurrency": default}}
    return _store(tmp_path, case, model)


def _lock_errors(root: Path) -> list[str]:
    return [error for error in lint_tree(root) if "lock consistency:" in error]


def test_lock_check_resolves_a_plain_yaml_target_named_no(tmp_path: Path) -> None:
    account = {**_MODEL["entities"][0], "name": "NO", "relationships": []}
    root = _corpus(
        tmp_path, [_step(target="NO")], concurrency="locking", model={"entities": [account]}
    )
    case = root / "cases" / "lock.yaml"
    case.write_text(case.read_text().replace("target: 'NO'", "target: NO"))
    assert _lock_errors(root) == [
        "case lock.yaml: when.scenario[0].statements[0].postgres "
        "lock consistency: missing required 'for share of t0'"
    ]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_missing_required_lock_is_rejected_with_location(tmp_path: Path, dialect: str) -> None:
    root = _corpus(tmp_path, [_step(dialect=dialect)], concurrency="locking")
    assert _lock_errors(root) == [
        f"case lock.yaml: when.scenario[0].statements[0].{dialect} "
        f"lock consistency: missing required {_SHARED[dialect]!r}"
    ]


@pytest.mark.parametrize(
    ("dialect", "suffix"),
    [
        ("postgres", "for update of t0"),
        ("postgres", "for key share of t0"),
        ("postgres", "for share"),
        ("postgres", "for share of t1"),
        ("postgres", "for share of t0 nowait"),
        ("postgres", "lock in share mode"),
        ("mariadb", "for share"),
        ("mariadb", "for update"),
        ("mariadb", "for share of t0"),
    ],
)
def test_incorrect_lock_is_rejected(tmp_path: Path, dialect: str, suffix: str) -> None:
    root = _corpus(
        tmp_path, [_step(f"{_ACCOUNT} {suffix}", dialect=dialect)], concurrency="locking"
    )
    errors = _lock_errors(root)
    assert len(errors) == 1
    assert "flavor, target, placement, spelling" in errors[0]


def test_lock_before_other_clauses_is_rejected(tmp_path: Path) -> None:
    root = _corpus(tmp_path, [_step(f"{_ACCOUNT} for share of t0 limit ?")], concurrency="locking")
    assert "expected only outer suffix" in _lock_errors(root)[0]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("concurrency", "default", "required"),
    [
        (None, None, False),
        (None, "locking", True),
        ("optimistic", "locking", False),
        ("locking", "optimistic", True),
    ],
)
def test_preference_precedence(
    tmp_path: Path, dialect: str, concurrency: str | None, default: str | None, required: bool
) -> None:
    suffix = f" {_SHARED[dialect]}" if required else ""
    root = _corpus(
        tmp_path,
        [_step(_ACCOUNT + suffix, dialect=dialect)],
        concurrency=concurrency,
        default=default,
    )
    assert lint_tree(root) == []


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_optimistic_preference_locks_unversioned_entity(tmp_path: Path, dialect: str) -> None:
    root = _corpus(
        tmp_path, [_step(_WALLET + " " + _SHARED[dialect], target="Wallet", dialect=dialect)]
    )
    assert lint_tree(root) == []


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_optimistic_read_forbids_shared_lock(tmp_path: Path, dialect: str) -> None:
    root = _corpus(tmp_path, [_step(_ACCOUNT + " " + _SHARED[dialect], dialect=dialect)])
    assert "forbidden lock" in _lock_errors(root)[0]


@pytest.mark.parametrize("target", ["Account", "Wallet"])
def test_standalone_reads_forbid_lock_even_with_locking_root(tmp_path: Path, target: str) -> None:
    sql = _ACCOUNT if target == "Account" else _WALLET
    step = _step(sql + " for share of t0", target=target, grouped=False)
    root = _corpus(tmp_path, [step], default="locking")
    assert "forbidden lock" in _lock_errors(root)[0]


def test_unlabeled_read_does_not_inherit_boundary_participation(tmp_path: Path) -> None:
    root = _corpus(tmp_path, [_step(grouped=False)], concurrency="locking")
    assert lint_tree(root) == []


def test_temporal_entity_uses_optimistic_gate_without_version_attribute(tmp_path: Path) -> None:
    model = copy.deepcopy(_MODEL)
    model["entities"][1]["temporality"] = "transaction-time"
    assert lint_tree(_corpus(tmp_path, [_step(_WALLET, target="Wallet")], model=model)) == []


@pytest.mark.parametrize("missing_child_lock", [False, True])
def test_included_entities_resolve_strategy_independently(
    tmp_path: Path, missing_child_lock: bool
) -> None:
    step = _step()
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Account.wallets"}]}]
    step["statements"].append(_entry(_WALLET + ("" if missing_child_lock else " for share of t0")))
    step["databaseCalls"] = 2
    root = _corpus(tmp_path, [step])
    if missing_child_lock:
        assert "statements[1].postgres lock consistency: missing required" in _lock_errors(root)[0]
    else:
        assert lint_tree(root) == []


def test_reverse_include_uses_canonical_directional_metadata(tmp_path: Path) -> None:
    step = _step(_WALLET + " for share of t0", target="Wallet")
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Wallet.account"}]}]
    step["statements"].append(_entry(_ACCOUNT))
    step["databaseCalls"] = 2
    assert lint_tree(_corpus(tmp_path, [step])) == []


def test_elided_include_and_no_sql_reads_require_no_invented_statements(tmp_path: Path) -> None:
    step = _step()
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Account.wallets"}]}]
    access = {"action": "access", "on": 0, "path": "wallets", "databaseCalls": 0}
    assert lint_tree(_corpus(tmp_path, [step, access])) == []


def test_exists_predicate_table_is_not_a_materialized_entity(tmp_path: Path) -> None:
    sql = _ACCOUNT + " where exists (select t1.id from px.wallet t1 where t1.account_id = t0.id)"
    assert lint_tree(_corpus(tmp_path, [_step(sql)])) == []


@pytest.mark.parametrize("mutation", ["none", "missing-outer", "inner-lock", "wrong-join"])
def test_wrapped_stream_continuation_grades_only_outer_physical_lock(
    tmp_path: Path, mutation: str
) -> None:
    raw = _borrow(tmp_path, "m-concurrency-060-locking-stream-two-arm-continuation.yaml")
    sql = raw["when"]["scenario"][0]["statements"][1]["sql"]["postgres"]
    if mutation == "missing-outer":
        sql = sql.removesuffix(" for share of t0")
    elif mutation == "inner-lock":
        sql = sql.replace("limit ?) union all", "limit ? for share of t0) union all", 1)
    elif mutation == "wrong-join":
        sql = sql.replace("join px.account t0", "join px.wallet t0")
    raw["when"]["scenario"][0]["statements"][1]["sql"]["postgres"] = sql
    (tmp_path / "cases" / "stream.yaml").write_text(yaml.safe_dump(raw))
    errors = lint_tree(tmp_path)
    if mutation == "none":
        assert errors == []
    else:
        assert any(
            "when.scenario[0].statements[1].postgres lock consistency:" in error for error in errors
        )


_CANDIDATE = "(select t0.id from px.account t0 order by t0.id asc limit ? offset ?) p"
_JOIN_BACK = (
    f"select t0.id, t0.version from {_CANDIDATE} join px.account t0 on p.id = t0.id "
    "order by t0.id asc"
)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_page_locks_only_the_base_row_it_joins_back_to(
    tmp_path: Path, dialect: str
) -> None:
    root = _corpus(
        tmp_path,
        [_step(f"{_JOIN_BACK} {_SHARED[dialect]}", dialect=dialect)],
        concurrency="locking",
    )
    assert lint_tree(root) == []


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_join_back_requires_the_complete_physical_key(tmp_path: Path, dialect: str) -> None:
    sql = _JOIN_BACK.replace("select t0.id from", "select t0.version from")
    sql = sql.replace("p.id = t0.id", "p.version = t0.version")
    step = _step(f"{sql} {_SHARED[dialect]}", dialect=dialect)
    step["page"] = {"size": 1, "offset": 0}
    errors = _lock_errors(_corpus(tmp_path, [step], concurrency="locking"))

    assert len(errors) == 1
    assert "complete physical key" in errors[0]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_select_skipping_rows_is_rejected(tmp_path: Path, dialect: str) -> None:
    sql = f"{_ACCOUNT} order by t0.id asc limit ? offset ? {_SHARED[dialect]}"
    errors = _lock_errors(_corpus(tmp_path, [_step(sql, dialect=dialect)], concurrency="locking"))
    assert len(errors) == 1
    assert "skips no rows with `offset`" in errors[0]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("label", "was", "now"),
    [
        ("outer-offset", "order by t0.id asc", "order by t0.id asc limit ? offset ?"),
        ("foreign-root", "join px.account t0", "join px.wallet t0"),
        ("inner-lock", "offset ?) p", "offset ? for share of t1) p"),
        ("payload-from-candidate", "t0.version from", "p.version from"),
    ],
)
def test_a_malformed_join_back_page_is_rejected(
    tmp_path: Path, dialect: str, label: str, was: str, now: str
) -> None:
    head, found, tail = f"{_JOIN_BACK} {_SHARED[dialect]}".rpartition(was)
    assert found, label
    sql = head + now + tail
    errors = _lock_errors(_corpus(tmp_path, [_step(sql, dialect=dialect)], concurrency="locking"))
    assert len(errors) == 1, label


@pytest.mark.parametrize(
    "sql", ["select t0.id from unknown t0", "select u.id from (select t0.id from px.account t0) u"]
)
def test_unmappable_emitted_reads_fail_with_precise_diagnostic(tmp_path: Path, sql: str) -> None:
    errors = _lock_errors(_corpus(tmp_path, [_step(sql)]))
    assert len(errors) == 1
    assert errors[0].startswith(
        "case lock.yaml: when.scenario[0].statements[0].postgres "
        "lock consistency: cannot map emitted read unambiguously:"
    )


def test_competing_materialized_strategies_fail_mapping(tmp_path: Path) -> None:
    step = _step(_ACCOUNT + " union all " + _WALLET)
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Account.wallets"}]}]
    assert "incompatible strategies" in _lock_errors(_corpus(tmp_path, [step]))[0]


def test_unrelated_union_positions_fail_even_with_the_same_strategy(tmp_path: Path) -> None:
    step = _step(_ACCOUNT + " union all " + _WALLET, grouped=False)
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Account.wallets"}]}]
    assert "read spans unrelated entity positions" in _lock_errors(_corpus(tmp_path, [step]))[0]


@pytest.mark.parametrize("gate", ["version", "transaction-time"])
def test_inherited_optimistic_gate_is_resolved_from_canonical_metadata(
    tmp_path: Path, gate: str
) -> None:
    root: dict[str, Any] = {
        "name": "Base",
        "table": "account",
        "attributes": [{"name": "id", "type": "int64", "primaryKey": True}],
        "inheritance": {
            "role": "root",
            "strategy": "table-per-hierarchy",
            "tag": {"column": "kind"},
        },
    }
    if gate == "version":
        root["attributes"].append({"name": "version", "type": "int32", "optimisticLocking": True})
        sql = "select t0.id, t0.version, t0.kind from px.account t0"
    else:
        root["temporality"] = "transaction-time"
        sql = "select t0.id, t0.in_z, t0.out_z, t0.kind from px.account t0"
    concrete = {
        "name": "Account",
        "inheritance": {"role": "concrete-subtype", "parent": "Base", "tagValue": "account"},
    }
    step = _step(sql, target="Base")
    step["objectQuery"]["narrowTo"] = ["Account"]
    if gate == "transaction-time":
        step["objectQuery"]["temporal"] = {"transaction-time": {"asOf": "latest"}}
    assert lint_tree(_corpus(tmp_path, [step], model={"entities": [root, concrete]})) == []


def test_include_elision_does_not_shift_later_materialized_entity_strategy(tmp_path: Path) -> None:
    step = _step()
    step["objectQuery"]["includes"] = [
        {
            "segments": [
                {"rel": "Account.wallets"},
                {"rel": "Wallet.account"},
                {"rel": "Account.wallets"},
            ]
        }
    ]
    step["statements"].append(_entry(_WALLET + " for share of t0"))
    step["databaseCalls"] = 2
    assert lint_tree(_corpus(tmp_path, [step])) == []


def test_diagnostic_order_is_stable_by_case_step_statement_and_dialect(tmp_path: Path) -> None:
    step = _step()
    step["statements"][0]["sql"]["mariadb"] = _ACCOUNT
    step["statements"].append(copy.deepcopy(step["statements"][0]))
    root = _corpus(tmp_path, [step, copy.deepcopy(step)], concurrency="locking")
    first = _lock_errors(root)
    assert first == _lock_errors(root)
    assert [error.split(" lock consistency:")[0] for error in first] == [
        f"case lock.yaml: when.scenario[{step_index}].statements[{statement_index}].{dialect}"
        for step_index in range(2)
        for statement_index in range(2)
        for dialect in ("postgres", "mariadb")
    ]


def test_rule_reuses_parses_metadata_include_resolution_and_corpus_pass(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    step = _step()
    step["objectQuery"]["includes"] = [{"segments": [{"rel": "Account.wallets"}]}]
    step["statements"].append(_entry(_WALLET + " for share of t0"))
    root = _corpus(tmp_path, [step, copy.deepcopy(step)])
    (root / "fixtures").mkdir()
    (root / "fixtures" / "model.yaml").write_text("[invalid: fixture:")
    calls = {"parses": 0, "entities": 0, "positions": 0, "case_passes": 0}
    parse = sqlglot.parse_one
    entities = Model.entities.fget
    position = Family.effective_concrete_set
    glob = Path.glob

    def count_parse(*args: Any, **kwargs: Any) -> Any:
        calls["parses"] += 1
        return parse(*args, **kwargs)

    def count_entities(model: Model) -> Any:
        calls["entities"] += 1
        assert entities is not None
        return entities(model)

    def count_position(family: Family, name: str) -> list[str]:
        calls["positions"] += 1
        return position(family, name)

    def count_glob(path: Path, pattern: str, **kwargs: Any) -> Any:
        if path == root / "cases":
            calls["case_passes"] += 1
        return glob(path, pattern, **kwargs)

    monkeypatch.setattr(sqlglot, "parse_one", count_parse)
    monkeypatch.setattr(Model, "entities", property(count_entities))
    monkeypatch.setattr(Family, "effective_concrete_set", count_position)
    monkeypatch.setattr(Path, "glob", count_glob)
    assert lint_tree(root) == []
    assert calls == {"parses": 8, "entities": 1, "positions": 2, "case_passes": 1}


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_shared_lock_targets_only_root_rows(tmp_path: Path, dialect: str) -> None:
    sql = _ACCOUNT + " join px.wallet t1 on t1.account_id = t0.id " + _SHARED[dialect]
    root = _corpus(tmp_path, [_step(sql, dialect=dialect)], concurrency="locking")
    if dialect == "postgres":
        assert lint_tree(root) == []
    else:
        assert "MariaDB shared lock must cover only the physical root" in _lock_errors(root)[0]


# --- top-level reads: `when.objectQuery` graded against `then.statements` -------


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    ("uow", "default", "target", "required"),
    [
        pytest.param(None, "locking", "Account", False, id="standalone-under-locking-root"),
        pytest.param(None, None, "Wallet", False, id="standalone-unversioned"),
        pytest.param({}, "locking", "Account", True, id="empty-block-inherits-locking-root"),
        pytest.param({}, None, "Account", False, id="empty-block-default-optimistic"),
        pytest.param({}, None, "Wallet", True, id="writable-unversioned-fallback"),
        pytest.param(
            {"concurrency": "optimistic"}, "locking", "Account", False, id="explicit-override"
        ),
        pytest.param({"concurrency": "locking"}, None, "Account", True, id="explicit-locking"),
        pytest.param(
            {"accessMode": "read-write"}, "locking", "Account", True, id="explicit-read-write"
        ),
        pytest.param(
            {"accessMode": "read-only"}, "locking", "Account", False, id="read-only-versioned"
        ),
        pytest.param(
            {"accessMode": "read-only"}, None, "Wallet", False, id="read-only-unversioned"
        ),
    ],
)
def test_top_level_read_participation_decides_the_lock(
    tmp_path: Path,
    dialect: str,
    uow: dict[str, Any] | None,
    default: str | None,
    target: str,
    required: bool,
) -> None:
    sql = _ACCOUNT if target == "Account" else _WALLET
    locked = _entry(f"{sql} {_SHARED[dialect]}", dialect)
    unlocked = _entry(sql, dialect)
    expected, wrong = (locked, unlocked) if required else (unlocked, locked)
    kwargs: dict[str, Any] = {"target": target, "uow": uow, "default": default}

    failure = (
        f"missing required {_SHARED[dialect]!r}"
        if required
        else "forbidden lock on nonparticipating/optimistic read"
    )

    assert lint_tree(_read_corpus(tmp_path / "authored", [expected], **kwargs)) == []
    assert _lock_errors(_read_corpus(tmp_path / "mutated", [wrong], **kwargs)) == [
        f"case lock.yaml: then.statements[0].{dialect} lock consistency: {failure}"
    ]


@pytest.mark.parametrize(
    ("uow", "root_locked", "include_locked"),
    [
        pytest.param({}, False, True, id="versioned-root-unversioned-include"),
        pytest.param({"concurrency": "locking"}, True, True, id="locking-every-level"),
        pytest.param(None, False, False, id="standalone-no-level"),
    ],
)
def test_top_level_include_levels_resolve_their_own_strategy(
    tmp_path: Path, uow: dict[str, Any] | None, root_locked: bool, include_locked: bool
) -> None:
    def statements(root: bool, include: bool) -> list[dict[str, Any]]:
        return [
            _entry(_ACCOUNT + (" for share of t0" if root else "")),
            _entry(_WALLET + (" for share of t0" if include else "")),
        ]

    authored = statements(root_locked, include_locked)
    assert (
        lint_tree(_read_corpus(tmp_path / "a", authored, uow=uow, include="Account.wallets")) == []
    )
    flipped_root = statements(not root_locked, include_locked)
    flipped_include = statements(root_locked, not include_locked)
    root_errors = _lock_errors(
        _read_corpus(tmp_path / "r", flipped_root, uow=uow, include="Account.wallets")
    )
    include_errors = _lock_errors(
        _read_corpus(tmp_path / "i", flipped_include, uow=uow, include="Account.wallets")
    )
    assert [error.split(" lock consistency:")[0] for error in root_errors] == [
        "case lock.yaml: then.statements[0].postgres"
    ]
    assert [error.split(" lock consistency:")[0] for error in include_errors] == [
        "case lock.yaml: then.statements[1].postgres"
    ]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    "suffix", ["for share of t1", "for update of t0", "for share", "for share of t0 nowait"]
)
def test_top_level_malformed_lock_is_rejected(tmp_path: Path, dialect: str, suffix: str) -> None:
    root = _read_corpus(
        tmp_path, [_entry(f"{_ACCOUNT} {suffix}", dialect)], uow={"concurrency": "locking"}
    )
    errors = _lock_errors(root)
    assert len(errors) == 1
    assert "expected only outer suffix" in errors[0]


_TPH_LOCKED = "m-concurrency-054-document-layout-tph-partitioned.yaml"
_TPH_UNLOCKED = "m-inheritance-124-document-layout-tph-sibling-path-reuse.yaml"


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
@pytest.mark.parametrize(
    "mutation", ["none", "missing-outer", "inner-branch", "wrong-alias", "forbidden"]
)
def test_tph_document_partition_lock_is_graded_on_its_outer_base_select(
    tmp_path: Path, dialect: str, mutation: str
) -> None:
    raw = _borrow(tmp_path, _TPH_UNLOCKED if mutation == "forbidden" else _TPH_LOCKED)
    entry = raw["then"]["statements"][0]
    sql = entry["sql"][dialect]
    suffix = _SHARED[dialect]
    if mutation == "missing-outer":
        sql = sql.removesuffix(" " + suffix)
    elif mutation == "inner-branch":
        sql = sql.replace(") u on", f" {suffix}) u on", 1)
    elif mutation == "wrong-alias":
        sql = sql.removesuffix(" " + suffix) + " for share of u"
    elif mutation == "forbidden":
        sql = f"{sql} {suffix}"
    entry["sql"][dialect] = sql
    (tmp_path / "cases" / "tph.yaml").write_text(yaml.safe_dump(raw))
    errors = _lock_errors(tmp_path)
    if mutation == "none":
        assert errors == []
    else:
        assert any(
            error.startswith(f"case tph.yaml: then.statements[0].{dialect} lock consistency:")
            for error in errors
        ), errors


def test_a_wrapped_single_select_stays_unmappable_outside_a_union_branch(
    tmp_path: Path,
) -> None:
    sql = "select u.id from (select t0.id from px.account t0) u"
    errors = _lock_errors(_read_corpus(tmp_path, [_entry(sql)], uow={}))
    assert len(errors) == 1
    assert "cannot map emitted read unambiguously" in errors[0]


def test_reads_map_through_the_case_binding_not_the_declared_table_name(tmp_path: Path) -> None:
    # Two owners declare the table name `ledger`; the case binding places them
    # in two schemas, so each emitted table names exactly one of them.
    raw = _borrow(tmp_path, "m-database-binding-016-equal-table-names-joined-read.yaml")
    (tmp_path / "cases" / "lock.yaml").write_text(yaml.safe_dump(raw, sort_keys=False))
    assert _lock_errors(tmp_path) == []


def test_a_read_of_another_owners_qualified_table_is_outside_the_query(tmp_path: Path) -> None:
    raw = _borrow(tmp_path, "m-database-binding-011-equal-table-names-in-two-schemas-read.yaml")
    for entry in raw["then"]["statements"]:
        entry["sql"] = {
            dialect: sql.replace("px_audit.ledger", "px.ledger")
            for dialect, sql in entry["sql"].items()
        }
    (tmp_path / "cases" / "lock.yaml").write_text(yaml.safe_dump(raw, sort_keys=False))
    errors = _lock_errors(tmp_path)
    assert len(errors) == 2
    assert all("outside the authored root/includes" in error for error in errors)


_LOCKED_UNIONS = {
    "uncapped": "m-inheritance-180-a-locking-union-read-locks-inside-each-branch.yaml",
    "capped": (
        "m-inheritance-182-a-capped-locking-union-read-joins-its-candidates-back-per-branch.yaml"
    ),
}


def _locked_union_errors(tmp_path: Path, form: str, dialect: str, mutate: Any) -> list[str]:
    raw = _borrow(tmp_path, _LOCKED_UNIONS[form])
    sql = raw["then"]["statements"][0]["sql"]
    sql[dialect] = mutate(sql[dialect])
    (tmp_path / "cases" / "union.yaml").write_text(yaml.safe_dump(raw))
    return [error for error in lint_tree(tmp_path) if "lock consistency:" in error]


@pytest.mark.parametrize("form", ["uncapped", "capped"])
@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_union_locks_inside_each_branch_enclosure(
    tmp_path: Path, form: str, dialect: str
) -> None:
    assert _locked_union_errors(tmp_path, form, dialect, lambda sql: sql) == []


@pytest.mark.parametrize("form", ["uncapped", "capped"])
@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_union_missing_one_branch_lock_is_rejected(
    tmp_path: Path, form: str, dialect: str
) -> None:
    lock = f" {_SHARED[dialect]}) p2"
    errors = _locked_union_errors(tmp_path, form, dialect, lambda sql: sql.replace(lock, ") p2"))
    assert len(errors) == 1


def test_a_union_locked_at_its_end_is_rejected(tmp_path: Path) -> None:
    def trailing(sql: str) -> str:
        branches = [
            branch.removeprefix("select * from (").rsplit(" lock in share mode)", 1)[0]
            for branch in sql.split(" union all ")
        ]
        return " union all ".join(branches) + " lock in share mode"

    assert _locked_union_errors(tmp_path, "uncapped", "mariadb", trailing)


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_locking_candidate_relation_takes_no_lock(tmp_path: Path, dialect: str) -> None:
    def locked_candidates(sql: str) -> str:
        return sql.replace(
            ") u order by u.name asc limit ?)",
            f") u order by u.name asc limit ? {_SHARED[dialect]})",
            1,
        )

    errors = _locked_union_errors(tmp_path, "capped", dialect, locked_candidates)
    assert errors and "nowhere else" in errors[0]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_capped_locking_union_branch_reads_its_rows_through_the_candidates(
    tmp_path: Path, dialect: str
) -> None:
    def unjoined(sql: str) -> str:
        return sql.replace(
            "from p join px.vessel_ferry t0 on p.id = t0.id and p.family_variant = 'Ferry'",
            "from px.vessel_ferry t0",
        )

    errors = _locked_union_errors(tmp_path, "capped", dialect, unjoined)
    assert errors and "join back to" in errors[0]


@pytest.mark.parametrize("dialect", ["postgres", "mariadb"])
def test_a_bounded_candidate_branch_takes_no_lock(tmp_path: Path, dialect: str) -> None:
    def locked_candidate_branch(sql: str) -> str:
        bound = "px.vessel_barge t0 order by t0.name asc limit ?)"
        assert bound in sql
        return sql.replace(bound, f"{bound.removesuffix(')')} {_SHARED[dialect]})", 1)

    errors = _locked_union_errors(tmp_path, "capped", dialect, locked_candidate_branch)
    assert errors and "nowhere else" in errors[0]
