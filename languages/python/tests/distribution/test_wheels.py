"""Built-wheel content and public-export health (§8 / `artifact` marker)."""

from __future__ import annotations

import importlib.machinery
import subprocess
import sys
import tarfile
import zipfile
from email.parser import Parser
from pathlib import Path, PurePosixPath

from tests._support.distributions import PRODUCTION_PACKAGES, TOP_PACKAGE_DIR, Wheelhouse
from tests._support.repo import PY_ROOT, REPO_ROOT

_PACKAGED_SCHEMA = "parallax/descriptor/_schemas/metamodel.schema.json"


def _names(wheelhouse: Wheelhouse, package: str) -> list[str]:
    with zipfile.ZipFile(wheelhouse.wheels[package]) as archive:
        return archive.namelist()


def _modules_directly_in(wheelhouse: Wheelhouse, package: str, directory: str) -> set[str]:
    """Every module the wheel ships directly inside ``directory``, nested ones excluded.

    An exact set is what a completeness claim needs. Hatch discovers the tree
    rather than enumerating modules, so a required-path list grades only the
    modules it happens to name and passes over every other module the tree
    carries; compared as a set, an unexpected module fails as loudly as a
    missing one.
    """
    return {
        name
        for name in _names(wheelhouse, package)
        if name.startswith(directory) and name.endswith(".py") and "/" not in name[len(directory) :]
    }


def test_no_namespace_root_init_in_any_wheel(wheelhouse: Wheelhouse) -> None:
    # PEP 420: the shared `parallax` namespace root must never carry __init__.py.
    for package in wheelhouse.wheels:
        assert "parallax/__init__.py" not in _names(wheelhouse, package)


def test_each_wheel_ships_py_typed(wheelhouse: Wheelhouse) -> None:
    for package, top in TOP_PACKAGE_DIR.items():
        assert f"{top}/py.typed" in _names(wheelhouse, package)


def test_production_wheels_exclude_conformance_and_tests(wheelhouse: Wheelhouse) -> None:
    for package in PRODUCTION_PACKAGES:
        names = _names(wheelhouse, package)
        assert not any(n.startswith("parallax/conformance/") for n in names), package
        assert not any(n.startswith("tests/") or "/tests/" in n for n in names), package
        # No stray sibling namespaces leak into a production wheel.
        own = TOP_PACKAGE_DIR[package]
        code = [n for n in names if n.startswith("parallax/") and n.endswith(".py")]
        assert code, package
        assert all(n.startswith(f"{own}/") for n in code), package


def test_production_wheels_pin_the_release_and_ship_licence_notices(wheelhouse: Wheelhouse) -> None:
    for package in PRODUCTION_PACKAGES:
        with zipfile.ZipFile(wheelhouse.wheels[package]) as archive:
            metadata_path = next(n for n in archive.namelist() if n.endswith(".dist-info/METADATA"))
            metadata = Parser().parsestr(archive.read(metadata_path).decode())
            assert metadata["Version"] == "0.2.0"
            assert metadata["License-Expression"] == "Apache-2.0"
            assert set(metadata.get_all("License-File", [])) == {"LICENSE", "NOTICE"}
            for requirement in metadata.get_all("Requires-Dist", []):
                if requirement.startswith("parallax-"):
                    assert requirement.partition(";")[0].strip().endswith("==0.2.0"), requirement
            licence_dir = metadata_path.removesuffix("METADATA") + "licenses/"
            assert archive.read(licence_dir + "LICENSE") == (REPO_ROOT / "LICENSE").read_bytes()
            assert b"Copyright 2026 David Lee" in archive.read(licence_dir + "NOTICE")


def test_core_distributions_ship_normative_reserved_words(wheelhouse: Wheelhouse) -> None:
    resource = "parallax/core/internal/dialect/dialect-reserved-words.json"
    source = (REPO_ROOT / "core/schemas/dialect-reserved-words.json").read_bytes()
    with zipfile.ZipFile(wheelhouse.wheels["parallax-core"]) as archive:
        assert archive.read(resource) == source
    (sdist,) = wheelhouse.directory.glob("parallax_core-*.tar.gz")
    with tarfile.open(sdist) as archive:
        member = next(name for name in archive.getnames() if name.endswith(f"/src/{resource}"))
        packaged = archive.extractfile(member)
        assert packaged is not None
        assert packaged.read() == source


def test_core_wheel_contains_spine_scopes(wheelhouse: Wheelhouse) -> None:
    names = _names(wheelhouse, "parallax-core")
    assert "parallax/core/__init__.py" in names
    assert "parallax/core/internal/base/__init__.py" in names
    assert "parallax/core/internal/predicate/__init__.py" in names
    # The application modules and private support sit at the top; every
    # first-party module ships beneath `internal`.
    assert _modules_directly_in(wheelhouse, "parallax-core", "parallax/core/") == {
        "parallax/core/__init__.py",
        "parallax/core/_formation_profile.py",
        "parallax/core/_stored_data.py",
        "parallax/core/introspection.py",
    }
    assert "parallax/core/internal/__init__.py" in names


def test_core_wheel_ships_sql_gen_package(wheelhouse: Wheelhouse) -> None:
    # Same idiom, same reasoning as the Snapshot packages below: the shipped set is
    # asserted whole, so a module the split never meant to ship fails here as
    # loudly as a missing one. The ABSENT `sql_gen/compile.py` is the half an
    # exact set would not otherwise reach — the old single-file compiler sits
    # beside the package rather than inside it, which is what a stale build or a
    # half-applied split looks like.
    assert _modules_directly_in(wheelhouse, "parallax-core", "parallax/core/internal/sql_gen/") == {
        "parallax/core/internal/sql_gen/__init__.py",
        "parallax/core/internal/sql_gen/_compile.py",
        "parallax/core/internal/sql_gen/_context.py",
        "parallax/core/internal/sql_gen/_inheritance.py",
        "parallax/core/internal/sql_gen/_navigation.py",
        "parallax/core/internal/sql_gen/_planning.py",
        "parallax/core/internal/sql_gen/_predicate.py",
        "parallax/core/internal/sql_gen/_seek.py",
        "parallax/core/internal/sql_gen/_select_list.py",
        "parallax/core/internal/sql_gen/_write.py",
    }
    assert "parallax/core/internal/sql_gen/compile.py" not in _names(wheelhouse, "parallax-core")


def test_evolution_wheel_ships_each_of_its_scopes(wheelhouse: Wheelhouse) -> None:
    # Same idiom, same reasoning as the packages below: each shipped set is
    # asserted whole, so a private module nobody named fails as loudly as a
    # missing one, and the top-level set excludes a `model_evolution.py` beside the
    # package, which is what a stale build or a half-applied split looks like. One
    # wheel carries both behavioral modules, because they declare the same
    # manifest, the Domain Model door beside them, and the operations vocabulary.
    assert _modules_directly_in(wheelhouse, "parallax-evolution", "parallax/evolution/") == {
        "parallax/evolution/__init__.py",
        "parallax/evolution/_domain_models.py",
        "parallax/evolution/operations.py",
    }
    assert _modules_directly_in(
        wheelhouse, "parallax-evolution", "parallax/evolution/internal/"
    ) == {
        "parallax/evolution/internal/__init__.py",
    }
    assert _modules_directly_in(
        wheelhouse, "parallax-evolution", "parallax/evolution/internal/model_evolution/"
    ) == {
        "parallax/evolution/internal/model_evolution/__init__.py",
        "parallax/evolution/internal/model_evolution/_classify.py",
        "parallax/evolution/internal/model_evolution/_diff.py",
        "parallax/evolution/internal/model_evolution/_impacts.py",
        "parallax/evolution/internal/model_evolution/_matching.py",
        "parallax/evolution/internal/model_evolution/_values.py",
    }
    assert _modules_directly_in(
        wheelhouse, "parallax-evolution", "parallax/evolution/internal/schema_delta/"
    ) == {
        "parallax/evolution/internal/schema_delta/__init__.py",
        "parallax/evolution/internal/schema_delta/_coordinated.py",
        "parallax/evolution/internal/schema_delta/_naming.py",
        "parallax/evolution/internal/schema_delta/_order.py",
        "parallax/evolution/internal/schema_delta/_physical.py",
        "parallax/evolution/internal/schema_delta/_plan.py",
        "parallax/evolution/internal/schema_delta/_render.py",
        "parallax/evolution/internal/schema_delta/_values.py",
    }


def test_snapshot_wheel_ships_only_its_private_packages(wheelhouse: Wheelhouse) -> None:
    # The checks above see `parallax/snapshot` only at the top-package prefix, so
    # they cannot tell a private package from a retired one beside it. Each
    # shipped set is compared whole, so a module nobody named fails as loudly as
    # a missing one: the package interface and node inspection at the top, the
    # facades and write doors in `_handle/`, and Root View, classification, and
    # value publication in `_publication/`, with no Page or conversion module
    # beside their read-delivery home.
    assert _modules_directly_in(wheelhouse, "parallax-snapshot", "parallax/snapshot/") == {
        "parallax/snapshot/__init__.py",
        "parallax/snapshot/_inspection.py",
    }
    assert _modules_directly_in(wheelhouse, "parallax-snapshot", "parallax/snapshot/_handle/") == {
        "parallax/snapshot/_handle/__init__.py",
        "parallax/snapshot/_handle/_database.py",
        "parallax/snapshot/_handle/_errors.py",
        "parallax/snapshot/_handle/_read.py",
        "parallax/snapshot/_handle/_sources.py",
        "parallax/snapshot/_handle/_stream.py",
        "parallax/snapshot/_handle/_transaction.py",
        "parallax/snapshot/_handle/_typed_writes.py",
        "parallax/snapshot/_handle/_wire.py",
        "parallax/snapshot/_handle/_wire_projection.py",
        "parallax/snapshot/_handle/_wire_writes.py",
    }
    assert _modules_directly_in(
        wheelhouse, "parallax-snapshot", "parallax/snapshot/_publication/"
    ) == {
        "parallax/snapshot/_publication/__init__.py",
        "parallax/snapshot/_publication/_classify.py",
        "parallax/snapshot/_publication/_graph_view.py",
        "parallax/snapshot/_publication/_root_publication.py",
        "parallax/snapshot/_publication/_typed.py",
        "parallax/snapshot/_publication/_wire.py",
        "parallax/snapshot/_publication/_wire_memo.py",
        "parallax/snapshot/_publication/_wire_render.py",
    }


def test_snapshot_wheel_ships_nothing_at_the_retired_package_paths(wheelhouse: Wheelhouse) -> None:
    # The exact sets above grade the directories they name; a stale build or a
    # half-applied move would still carry a file at a retired path, as a package
    # directory, a single module, or a stub, and no set over another directory
    # reaches it.
    retired = ("parallax/snapshot/handle", "parallax/snapshot/materialize")
    assert [
        name for name in _names(wheelhouse, "parallax-snapshot") if name.startswith(retired)
    ] == []


def test_descriptor_wheel_ships_the_privatized_frontend(wheelhouse: Wheelhouse) -> None:
    # Same idiom, same reasoning as the Snapshot package checks above: the shipped set
    # is asserted whole, so an unexpected module fails as loudly as a missing one.
    # A wheel still carrying `records.py` beside `_records.py` is what a stale
    # build or a half-applied move looks like, and it would re-expose the record
    # vocabulary §8 keeps private; a wheel carrying a module the frontend retired
    # fails the same way.
    assert _modules_directly_in(wheelhouse, "parallax-descriptor", "parallax/descriptor/") == {
        "parallax/descriptor/__init__.py",
        "parallax/descriptor/_adapter.py",
        "parallax/descriptor/_diagnosis.py",
        "parallax/descriptor/_errors.py",
        "parallax/descriptor/_export.py",
        "parallax/descriptor/_hub.py",
        "parallax/descriptor/_ingest.py",
        "parallax/descriptor/_parse.py",
        "parallax/descriptor/_records.py",
        "parallax/descriptor/_type_spelling.py",
    }


def test_postgres_wheel_ships_exactly_its_adapter_modules(wheelhouse: Wheelhouse) -> None:
    # Same idiom, same reasoning as the Descriptor package check above. The root
    # publishes `PostgresAdapter`, so a public `adapter.py` beside `_adapter.py`
    # is what a stale build looks like, and so is any lifecycle module the shared
    # runtime in core now owns: a copy left in the build's staging tree would
    # ship a second, dead policy implementation.
    assert _modules_directly_in(wheelhouse, "parallax-postgres", "parallax/postgres/") == {
        "parallax/postgres/__init__.py",
        "parallax/postgres/_adapter.py",
        "parallax/postgres/_authorization.py",
        "parallax/postgres/_binding.py",
        "parallax/postgres/_compiled_loaders.py",
        "parallax/postgres/_connection.py",
        "parallax/postgres/_driver.py",
        "parallax/postgres/_endpoint.py",
        "parallax/postgres/_failures.py",
        "parallax/postgres/_isolation.py",
        "parallax/postgres/_options.py",
        "parallax/postgres/_pool.py",
    }


def test_postgres_wheel_ships_compiled_loaders_for_this_interpreter(
    wheelhouse: Wheelhouse,
) -> None:
    # The adapter's loaders are compiled, so its wheel is the one platform wheel
    # in the workspace: tagged for the interpreter and platform that built it,
    # carrying both compiled variants and their stub, and none of the Cython
    # sources, which only a source build needs. Everything else it ships is
    # Python, and the checks above already grade that.
    names = _names(wheelhouse, "parallax-postgres")
    with zipfile.ZipFile(wheelhouse.wheels["parallax-postgres"]) as archive:
        wheel = archive.read(next(n for n in names if n.endswith(".dist-info/WHEEL"))).decode()
    interpreter = f"cp{sys.version_info.major}{sys.version_info.minor}"
    assert "Root-Is-Purelib: false" in wheel
    assert all(
        line.startswith(f"Tag: {interpreter}-{interpreter}-")
        for line in wheel.splitlines()
        if line.startswith("Tag:")
    ), wheel
    suffix = importlib.machinery.EXTENSION_SUFFIXES[0]
    assert {
        name for name in names if name.startswith("parallax/postgres/") and not name.endswith(".py")
    } == {
        "parallax/postgres/py.typed",
        "parallax/postgres/_cloaders_binary.pyi",
        "parallax/postgres/_cloaders_c.pyi",
        f"parallax/postgres/_cloaders_binary{suffix}",
        f"parallax/postgres/_cloaders_c{suffix}",
    }


def test_postgres_sdist_builds_the_compiled_loaders_from_source(tmp_path: Path) -> None:
    # A platform without a published wheel installs from the sdist, so it must
    # carry every Cython source the build compiles. Building the wheel from the
    # sdist rather than from the checkout is what proves it does: a source the
    # sdist dropped fails the compile here and nowhere else.
    subprocess.run(
        [
            "uv",
            "build",
            "--package",
            "parallax-postgres",
            "--python",
            sys.executable,
            "--out-dir",
            str(tmp_path),
        ],
        cwd=PY_ROOT,
        check=True,
        capture_output=True,
        text=True,
    )
    (sdist,) = tmp_path.glob("parallax_postgres-*.tar.gz")
    (wheel,) = tmp_path.glob("parallax_postgres-*.whl")
    with tarfile.open(sdist) as archive:
        packaged = {PurePosixPath(name).name for name in archive.getnames()}
    assert {"setup.py", "_cloaders.pxi", "_cloaders_binary.pyx", "_cloaders_c.pyx"} <= packaged
    suffix = importlib.machinery.EXTENSION_SUFFIXES[0]
    with zipfile.ZipFile(wheel) as archive:
        assert f"parallax/postgres/_cloaders_binary{suffix}" in archive.namelist()
        assert f"parallax/postgres/_cloaders_c{suffix}" in archive.namelist()


def test_descriptor_wheel_schema_matches_the_authoritative_source(wheelhouse: Wheelhouse) -> None:
    # `core/schemas/metamodel.schema.json` stays authoritative and the wheel
    # embeds a byte-for-byte copy, so drift between them is the only failure this
    # can report — and an installed frontend loads the copy, never a
    # repository-relative path.
    authoritative = (REPO_ROOT / "core" / "schemas" / "metamodel.schema.json").read_bytes()
    with zipfile.ZipFile(wheelhouse.wheels["parallax-descriptor"]) as archive:
        assert _PACKAGED_SCHEMA in archive.namelist()
        assert archive.read(_PACKAGED_SCHEMA) == authoritative


def test_no_other_wheel_ships_the_descriptor_schema(wheelhouse: Wheelhouse) -> None:
    for package in wheelhouse.wheels:
        if package == "parallax-descriptor":
            continue
        assert _PACKAGED_SCHEMA not in _names(wheelhouse, package), package


def test_descriptor_sdist_schema_matches_the_authoritative_source(tmp_path: Path) -> None:
    # §8 embeds the copy in the sdist too, and hatchling selects sdist and wheel
    # files independently: the wheel check above cannot speak for the sdist.
    subprocess.run(
        ["uv", "build", "--package", "parallax-descriptor", "--sdist", "--out-dir", str(tmp_path)],
        cwd=PY_ROOT,
        check=True,
        capture_output=True,
        text=True,
    )
    sdists = sorted(tmp_path.glob("parallax_descriptor-*.tar.gz"))
    assert len(sdists) == 1, sdists
    authoritative = (REPO_ROOT / "core" / "schemas" / "metamodel.schema.json").read_bytes()
    with tarfile.open(sdists[0]) as archive:
        member = next(
            (n for n in archive.getnames() if n.endswith(f"src/{_PACKAGED_SCHEMA}")),
            None,
        )
        assert member is not None, archive.getnames()
        packaged = archive.extractfile(member)
        assert packaged is not None
        assert packaged.read() == authoritative


def test_the_aws_wheel_declares_the_credential_chain_and_nothing_else(
    wheelhouse: Wheelhouse,
) -> None:
    # §8 makes `parallax-aws` the sole botocore declarer and a LEAF beside the
    # adapters. The exact sets are what carry both halves: an adapter or a
    # driver added to the unconditional set would make an application that
    # installs a credential provider install a database driver with it, and the
    # clean-install fixture that proves the same thing installs a wheel this
    # assertion reads the declaration of. The adapter the engine-specific slice
    # composes is reachable only behind the `postgres` extra, which is the
    # artifact-level statement that one module of this distribution needs it and
    # the rest does not; the slice imports the driver too, so the extra declares
    # it beside the adapter.
    with zipfile.ZipFile(wheelhouse.wheels["parallax-aws"]) as archive:
        metadata = next(n for n in archive.namelist() if n.endswith(".dist-info/METADATA"))
        declared = archive.read(metadata).decode()
    requires = {
        line.partition(":")[2].strip()
        for line in declared.splitlines()
        if line.startswith("Requires-Dist:")
    }
    unconditional = {line for line in requires if ";" not in line}
    gated = requires - unconditional
    assert unconditional == {"parallax-core==0.2.0", "botocore>=1.43.99"}
    assert {line.partition(";")[0].strip() for line in gated} == {
        "parallax-postgres==0.2.0",
        "psycopg<3.4,>=3.3.6",
    }
    assert all('extra == "postgres"' in line.replace("'", '"') for line in gated), gated
    assert "Provides-Extra: postgres" in declared


def test_conformance_wheel_declares_console_script(wheelhouse: Wheelhouse) -> None:
    with zipfile.ZipFile(wheelhouse.wheels["parallax-conformance"]) as archive:
        entry_points = next(
            n for n in archive.namelist() if n.endswith(".dist-info/entry_points.txt")
        )
        text = archive.read(entry_points).decode()
    assert "[console_scripts]" in text
    assert "parallax-conformance = parallax.conformance.cli:main" in text
