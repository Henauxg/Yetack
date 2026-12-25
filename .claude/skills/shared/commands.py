"""What the skills' scripts share: how they run git and other programs, and how they stop."""

import os
import subprocess
from pathlib import Path

SECONDS = 60


class Stop(Exception):
    """A reason to stop, in words for whoever ran the script."""


def _run(
    command: tuple[str, ...], cwd: Path | None, stdin: str | None, seconds: float
) -> tuple[int, str, str]:
    """The exit code, the output and the errors."""
    done = subprocess.run(
        command,
        cwd=cwd,
        # As bytes: in text mode, Windows ends the lines with \r\n, and git keeps the \r.
        input=None if stdin is None else stdin.encode(),
        capture_output=True,
        timeout=seconds,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
    )
    output, errors = (text.decode(errors="replace").strip() for text in (done.stdout, done.stderr))
    return done.returncode, output, errors


def ask(*command: str, cwd: Path | None = None, stdin: str | None = None) -> str | None:
    """What the command printed, or `None` when it failed or is not installed."""
    try:
        code, output, _ = _run(command, cwd, stdin, SECONDS)
    except (FileNotFoundError, subprocess.TimeoutExpired):
        return None
    return output if code == 0 else None


def need(
    *command: str, cwd: Path | None = None, stdin: str | None = None, seconds: float = SECONDS
) -> str:
    """What the command printed. Its failure stops the script."""
    try:
        code, output, errors = _run(command, cwd, stdin, seconds)
    except FileNotFoundError as error:
        raise Stop(f"{command[0]} is not installed") from error
    except subprocess.TimeoutExpired as error:
        raise Stop(f"`{' '.join(command[:2])}` took more than {seconds:.0f} seconds") from error
    if code != 0:
        said = errors or output or f"exit code {code}"
        raise Stop(f"`{' '.join(command[:2])}` failed: {said}")
    return output


def commit_of(name: str) -> str | None:
    return ask("git", "rev-parse", "--verify", "-q", f"{name}^{{commit}}")


def main_branch() -> str:
    """The default branch, on the remote when there is one: `origin/main`."""
    found = ask("git", "symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD")
    if found is not None:
        return found
    for name in ("origin/main", "origin/master", "main"):
        if commit_of(name) is not None:
            return name
    return "master"


def holds(branch: str, commit: str) -> bool:
    return ask("git", "merge-base", "--is-ancestor", commit, branch) is not None


def worktrees() -> dict[str, Path]:
    """Where each branch is checked out, the repository's first folder first."""
    found = {}
    for block in need("git", "worktree", "list", "--porcelain").split("\n\n"):
        lines = block.splitlines()
        if any(line.startswith("prunable") for line in lines):
            continue  # Its folder is gone.
        for line in lines:
            if line.startswith("branch refs/heads/"):
                path = Path(lines[0].removeprefix("worktree "))
                found[line.removeprefix("branch refs/heads/")] = path
    return found


def first_worktree() -> Path:
    """The repository's own folder, which git never removes."""
    return Path(need("git", "worktree", "list", "--porcelain").splitlines()[0].split(" ", 1)[1])


def uncommitted(folder: Path) -> list[str]:
    return need("git", "status", "--porcelain", cwd=folder).splitlines()
