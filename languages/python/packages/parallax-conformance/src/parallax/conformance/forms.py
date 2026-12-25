from __future__ import annotations

from typing import Final, Literal

__all__ = ["FORMS", "Form"]

type Form = Literal["typed", "wire"]
"""One of the two forms a developer works in (`m-api-conformance` *The partition*)."""

FORMS: Final[tuple[Form, ...]] = ("typed", "wire")
