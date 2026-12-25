"""The skip an optional database run takes where no database can be provisioned."""

from __future__ import annotations

import pytest

__all__ = ["DatabaseUnavailable"]


class DatabaseUnavailable(pytest.skip.Exception):
    """No database could be provisioned for a run that does not require one."""
