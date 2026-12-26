"""What the skills' scripts share: how they run git and other programs, and how they stop."""

import io
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import NewType

SECONDS = 60

# A commit's whole hash.
Commit = NewType("Commit", str)
# A local branch's name, such as `feat/x`.
Branch = NewType("Branch", str)


class Stop(Exception):  # ruff: ignore[exception-class-without-error-suffix] a program that stops may have met no error
    """A reason to stop, in words for whoever ran the script."""


@dataclass(frozen=True)
class _Done:
    code: int
    output: str
    errors: str


def _run(command: tuple[str, ...], cwd: Path | None, stdin: str | None, seconds: float) -> _Done:
    done = subprocess.run(
        command,
        check=False,
        cwd=cwd,
        # As bytes: in text mode, Windows ends the lines with \r\n, and git keeps the \r.
        input=None if stdin is None else stdin.encode(),
        capture_output=True,
        timeout=seconds,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
    )
    output, errors = (text.decode(errors="replace").strip() for text in (done.stdout, done.stderr))
    return _Done(done.returncode, output, errors)


def ask(
    *command: str, cwd: Path | None = None, stdin: str | None = None, seconds: float = SECONDS
) -> str | None:
    """What the command printed, or `None` when it failed, took too long or is not installed."""
    try:
        done = _run(command, cwd, stdin, seconds)
    except (FileNotFoundError, subprocess.TimeoutExpired):
        return None
    return done.output if done.code == 0 else None


def need(
    *command: str, cwd: Path | None = None, stdin: str | None = None, seconds: float = SECONDS
) -> str:
    """What the command printed. Its failure stops the script."""
    try:
        done = _run(command, cwd, stdin, seconds)
    except FileNotFoundError as error:
        raise Stop(f"{command[0]} is not installed") from error
    except subprocess.TimeoutExpired as error:
        raise Stop(f"`{' '.join(command[:2])}` took more than {seconds:.0f} seconds") from error
    if done.code != 0:
        said = done.errors or done.output or f"exit code {done.code}"
        raise Stop(f"`{' '.join(command[:2])}` failed: {said}")
    return done.output


def print_utf8(*, line_buffering: bool = False) -> None:
    """A Windows console's own encoding may lack what a script prints."""
    if isinstance(sys.stdout, io.TextIOWrapper):
        sys.stdout.reconfigure(encoding="utf-8", line_buffering=line_buffering)


def commit_of(name: str) -> Commit | None:
    found = ask("git", "rev-parse", "--verify", "-q", f"{name}^{{commit}}")
    return None if found is None else Commit(found)


def main_branch() -> str:
    """The default branch as git finds it, on the remote when there is one: `origin/main`."""
    found = ask("git", "symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD")
    if found is not None:
        return found
    for name in ("origin/main", "origin/master", "main"):
        if commit_of(name) is not None:
            return name
    return "master"


def local(main: str) -> Branch:
    """The name that the default branch has here."""
    return Branch(main.removeprefix("origin/"))


def holds(newer: str, older: str) -> bool:
    """Whether the history of one commit or branch has the other in it."""
    return ask("git", "merge-base", "--is-ancestor", older, newer) is not None


def worktrees() -> dict[Branch, Path]:
    """Where each branch is checked out, the repository's first folder first."""
    found = {}
    for block in need("git", "worktree", "list", "--porcelain").split("\n\n"):
        lines = block.splitlines()
        if any(line.startswith("prunable") for line in lines):
            continue  # Its folder is gone.
        for line in lines:
            if line.startswith("branch refs/heads/"):
                path = Path(lines[0].removeprefix("worktree "))
                found[Branch(line.removeprefix("branch refs/heads/"))] = path
    return found


def first_worktree() -> Path:
    """The repository's own folder, which git never removes."""
    return Path(need("git", "worktree", "list", "--porcelain").splitlines()[0].split(" ", 1)[1])


def uncommitted(folder: Path) -> list[str]:
    return need("git", "status", "--porcelain", cwd=folder).splitlines()
