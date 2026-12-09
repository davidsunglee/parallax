from __future__ import annotations

from pathlib import Path
from typing import Final

from parallax.conformance import case_format

__all__ = ["POSTGRES_DIGEST", "POSTGRES_IMAGE", "POSTGRES_TAG"]

# The exact image reference (tag pinned to its content digest) the provisioner
# boots, shared with every binding. Digest-pinning makes the base image
# reproducible; the human-readable tag rides alongside for inspection.
POSTGRES_IMAGE: Final[str] = (
    (
        case_format.find_repo_root(Path(__file__).parent)
        / "core"
        / "compatibility"
        / "postgres-image"
    )
    .read_text(encoding="utf-8")
    .strip()
)
POSTGRES_TAG: Final[str] = POSTGRES_IMAGE.partition("@")[0]
POSTGRES_DIGEST: Final[str] = POSTGRES_IMAGE.partition("@")[2]
