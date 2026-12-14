"""Read the simple shell commands used by repository recipes and CI steps."""

from __future__ import annotations

import re
import shlex
from collections.abc import Iterator

_SHELL_SEPARATORS = frozenset({"&&", "||", ";", "|", "&", "(", ")"})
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
    for line in script.replace("\\\n", " ").splitlines():
        lexer = shlex.shlex(line, posix=True, punctuation_chars=True)
        lexer.whitespace_split = True
        try:
            words = list(lexer)
        except ValueError:
            words = line.split()
        command: list[str] = []
        for word in [*words, ";"]:
            if word not in _SHELL_SEPARATORS:
                command.append(word)
                continue
            command = _without_environment(command)
            if command:
                yield command
            command = []
