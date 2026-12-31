"""Read the simple shell commands used by repository recipes and CI steps."""

from __future__ import annotations

import re
import shlex
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import NamedTuple

# shlex strips quotes, so locate only unquoted boundaries before decoding words.
_SHELL_SPAN = re.compile(
    r"""
        '[^']*(?:'|$)
      | "(?:[^"\\]|\\.)*(?:"|$)
      | \\.
      | (?<![^\s;|&()])\#[^\n]*
      | (?P<separator>[\n;|()]|(?<![<>])&)
    """,
    re.DOTALL | re.VERBOSE,
)
_UV_PROJECT_OPTIONS = frozenset({"--directory", "--project"})
_UV_MODULE_OPTIONS = frozenset({"-m", "--module"})
_UV_VALUE_OPTIONS = frozenset(
    {
        "--cache-dir",
        "--color",
        "--config-file",
        "--default-index",
        "--env-file",
        "--exclude-newer",
        "--extra",
        "--extra-index-url",
        "--group",
        "--index",
        "--index-url",
        "--link-mode",
        "--no-group",
        "--only-group",
        "--package",
        "--prerelease",
        "--python",
        "--resolution",
        "--with",
        "--with-editable",
        "--with-requirements",
        "-p",
    }
)
_PYTHON_EXECUTABLE_RE = re.compile(r"python(?:3(?:\.\d+)?)?")
_ENVIRONMENT_ASSIGNMENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*=")
_ENV_UNSET_OPTIONS = frozenset({"-u", "--unset"})


def _without_environment(words: list[str]) -> list[str]:
    """*words* with what only shapes the command's environment dropped: leading
    assignments, and an ``env`` utility together with its options and its own
    assignments, so the command ``env`` runs is what remains."""
    remaining = iter(words)
    for word in remaining:
        if _ENVIRONMENT_ASSIGNMENT_RE.match(word):
            continue
        if word != "env":
            return [word, *remaining]
        for argument in remaining:
            if argument in _ENV_UNSET_OPTIONS:
                next(remaining, None)
            elif not (argument.startswith("-") or _ENVIRONMENT_ASSIGNMENT_RE.match(argument)):
                return [argument, *remaining]
    return []


def simple_commands(script: str) -> Iterator[list[str]]:
    """Each simple command in a shell *script*, as words, without what only
    shapes its environment."""
    script = script.replace("\\\n", "") + "\n"
    start = 0
    for span in _SHELL_SPAN.finditer(script):
        if span.lastgroup != "separator":
            continue
        lexer = shlex.shlex(script[start : span.start()], posix=True, punctuation_chars="<>")
        lexer.whitespace_split = True
        start = span.end()
        try:
            command = _without_environment(list(lexer))
        except ValueError:
            continue
        if command:
            yield command


class UvRun(NamedTuple):
    project: Path
    executable: str | None
    module: str | None
    arguments: tuple[str, ...]


def _python_module(arguments: Iterator[str]) -> str | None:
    for argument in arguments:
        if argument == "-m":
            return next(arguments, None)
        if argument.startswith("-m"):
            return argument[2:]
        if argument == "-c" or not argument.startswith("-"):
            return None
    return None


def uv_run(words: Sequence[str]) -> UvRun | None:
    """The project directory, executable, and module a ``uv run`` command
    resolves to, with the words that follow them, or ``None`` when *words* is not
    one."""
    if list(words[:2]) != ["uv", "run"]:
        return None
    project = Path()
    arguments = iter(words[2:])
    for word in arguments:
        option, _, attached = word.partition("=")
        if option in _UV_PROJECT_OPTIONS:
            project = Path(attached or next(arguments, ""))
        elif option in _UV_MODULE_OPTIONS:
            module = attached or next(arguments, None)
            return UvRun(project, None, module, tuple(arguments))
        elif option in _UV_VALUE_OPTIONS and not attached:
            next(arguments, None)
        elif not word.startswith("-"):
            name = Path(word).name
            module = _python_module(arguments) if _PYTHON_EXECUTABLE_RE.fullmatch(name) else None
            return UvRun(project, name, module, tuple(arguments))
    return None


def invokes_module(words: Sequence[str], module: str) -> bool:
    if invocation := uv_run(words):
        return invocation.module == module
    if words and _PYTHON_EXECUTABLE_RE.fullmatch(Path(words[0]).name):
        return _python_module(iter(words[1:])) == module
    return False
