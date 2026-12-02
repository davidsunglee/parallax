"""A module's own source recompiled under ``from __future__ import annotations``."""

import __future__

import sys
from pathlib import Path
from types import ModuleType


def stringized(module: ModuleType) -> ModuleType:
    """``module`` re-executed once with every annotation kept as its source text.

    The copy lives in ``sys.modules`` because annotation text resolves against
    the globals of the module a class names as its ``__module__``; a second call
    returns that registration, so every caller shares one set of classes. It
    compiles from the original file, so tracebacks and ``linecache`` read the
    authored lines.
    """
    name = f"{module.__name__}_stringized"
    if (registered := sys.modules.get(name)) is not None:
        return registered
    path = module.__file__
    if path is None:
        raise ValueError(f"{module.__name__} has no source file to recompile")
    code = compile(
        Path(path).read_text(encoding="utf-8"),
        path,
        "exec",
        flags=__future__.annotations.compiler_flag,
        dont_inherit=True,
    )
    copy = ModuleType(name, module.__doc__)
    copy.__file__ = path
    sys.modules[name] = copy
    exec(code, copy.__dict__)
    return copy
