"""Brings the default branch into a finished branch, runs the checks, and merges with `merge.py`. It
starts again when the default branch moved meanwhile.

    python merge_loop.py <branch> [-F <message file, or - for the input>] [--check "just check"]

`--check` is the command that runs every check. Once it passed on the branch, a default branch that
moved asks for less: `just check-merge`, and `just test-crate <crate>` for each crate the branch
changes. Every check runs again when the branch itself changed since, after a check that failed, and
in a project without these two recipes.

It merges nothing when the branch conflicts with the default one, when a check fails, when another
step of the plan is not done, or when the default branch still moves in the last round.

The checks run in the branch's worktree, and `/implementation-status` shows them.

One merge runs at a time in a repository, all its worktrees included: another one waits for its end.
"""

import argparse
import errno
import json
import os
import shlex
import signal
import sys
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import BinaryIO

if os.name == "nt":
    import msvcrt
else:
    import fcntl

sys.dont_write_bytecode = True
for sibling in ("shared", "implementation-status", "review"):
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / sibling))

import implementation_status as status  # noqa: E402
import merge  # noqa: E402
import scope  # noqa: E402
from commands import (  # noqa: E402
    Stop,
    ask,
    commit_of,
    first_worktree,
    holds,
    main_branch,
    need,
    uncommitted,
    worktrees,
)

RECIPES = {"check-merge", "test-crate"}
LATER = ("Checks", "Merge", "CI")
DONE = ("done", "skip")
TURN_SECONDS = 1
# Windows lets nobody read what is locked, so the lock is far after the holder's name.
LOCKED_BYTE = 1 << 30


def merge_loop(branch: str, file: str | None, every_check: str, rounds: int, look: float) -> str:
    need("git", "fetch", "-q", "origin")
    main = main_branch()
    if not main.startswith("origin/"):
        raise Stop("origin has no default branch")
    try:
        every_check = shlex.join(shlex.split(every_check))
    except ValueError as error:
        raise Stop(f"--check cannot be read: {error}") from error
    if not every_check:
        raise Stop("--check names no command")
    # What the branch lacks shows before the wait. The turn looks at all of it again.
    worktree_of(branch, main)
    text = merge.message(branch, main, file)
    every_step_recorded(branch)
    # The merge that runs may remove the caller's folder.
    os.chdir(first_worktree())
    with turn(branch):
        need("git", "fetch", "-q", "origin")
        return check_and_merge(
            branch, main, None if file is None else text, every_check, rounds, look
        )


def worktree_of(branch: str, main: str) -> Path:
    """Where the checks run. Stops when they cannot."""
    if commit_of(f"refs/heads/{branch}") is None or branch == main.removeprefix("origin/"):
        raise Stop(f"there is no branch {branch} to merge")
    folder = worktrees().get(branch)
    if folder is None:
        raise Stop(f"{branch} is checked out nowhere: the checks need its worktree")
    if status.read(status.record_path(branch)) is None:
        raise Stop(f"no plan is recorded for {branch}: start one, or merge with merge.py")
    if files := uncommitted(folder):
        raise Stop(f"{branch} has uncommitted files:\n" + "\n".join(files))
    return folder


def every_step_recorded(branch: str) -> None:
    """Stops when a step besides the checks was never recorded as done.

    Whether the code changed since shows only with the default branch brought in."""
    steps = status.read(status.record_path(branch))["steps"]
    needed = [name for name in {**dict.fromkeys(status.STEPS), **steps} if name not in LATER]
    states = {name: steps.get(name, {}).get("state", "not started") for name in needed}
    if left := [f"{name}: {state}" for name, state in states.items() if state not in DONE]:
        raise Stop("not every step is done:\n" + "\n".join(left))


def every_step_done(branch: str) -> None:
    """Stops when a step besides the checks is not done."""
    plan = status.read(status.record_path(branch))
    if left := [one for one in status.unfinished(plan) if not one.startswith("Checks:")]:
        raise Stop("not every step is done:\n" + "\n".join(left))


def check_and_merge(
    branch: str, main: str, text: str | None, every_check: str, rounds: int, look: float
) -> str:
    """Without a `text`, the message is the branch's own, as it is when its checks start."""
    for number in range(1, rounds + 1):
        os.chdir(worktree_of(branch, main))
        message = text or merge.message(branch, main, None)
        print(f"Round {number}: {main} is at {need('git', 'rev-parse', '--short', main)}")
        bring_in(branch, main)
        merge.ready(branch, main, unfinished=True)
        every_step_done(branch)
        if check(branch, main, every_check, look) and not moved(main):
            try:
                return merge.merge(branch, None, False, message)
            except Stop:
                # The default branch may have moved just before the push.
                if not moved(main):
                    raise
        print(f"{main} moved")
    raise Stop(f"{main} moved in each of the {rounds} rounds: nothing was merged")


def moved(main: str) -> bool:
    """Whether the default branch has commits that the branch lacks. Without an answer from the
    remote, it has not: the push will tell."""
    ask("git", "fetch", "-q", "origin")
    return not holds("HEAD", main)


def bring_in(branch: str, main: str) -> None:
    try:
        need("git", "merge", "-q", "--no-edit", main)
    except Stop as reason:
        files = ask("git", "diff", "--name-only", "--diff-filter=U")
        ask("git", "merge", "--abort")
        if files:
            raise Stop(
                f"{main} conflicts with {branch}: merge it by hand, then run this again\n{files}"
            ) from reason
        raise


# The turns


@contextmanager
def turn(branch: str) -> Iterator[None]:
    """Waits until no other merge runs in the repository, and has the next ones wait.

    The system frees the lock when the process ends, however it ends. The file itself stays."""
    with (status.folder() / "merge.lock").open("a+b", buffering=0) as file:
        said = b""
        while not lock(file):
            file.seek(0)
            holder = file.read()
            # Empty for the moment between the lock and the name.
            if holder and holder != said:
                print(f"Waiting for the merge of {holder.decode(errors='replace')}")
                said = holder
            time.sleep(TURN_SECONDS)
        file.truncate(0)
        file.write(f"{branch}, process {os.getpid()}".encode())
        yield


def lock(file: BinaryIO) -> bool:
    """False when another process has the file locked."""
    try:
        if os.name == "nt":
            file.seek(LOCKED_BYTE)
            msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError as error:
        if error.errno in (errno.EACCES, errno.EAGAIN):
            return False
        # Some network drives have no locks. The push still refuses what another merge overtook.
        print(f"Merging without a turn: {file.name} cannot be locked: {error}")
    return True


# The checks


def check(branch: str, main: str, every_check: str, look: float) -> bool:
    """Runs the checks that the branch still needs. False when the default branch moved first."""
    step = status.read(status.record_path(branch))["steps"].get("Checks", {})
    if are_done(step, every_check):
        return True
    crates = crates_to_test(step, main, every_check)
    if crates is None:
        # What failed on this very code stays recorded until it passes.
        runs = step["runs"] if "runs" in step and status.same_tree(step["commit"], "HEAD") else {}
        failed = [line for line, passed in runs.items() if not passed and line != every_check]
        lines = [every_check, *failed]
    else:
        lines = ["just check-merge", *(f"just test-crate {crate}" for crate in crates)]
    # Every check is worth its end when less can follow it: started again each time, it might never
    # reach one.
    to_the_end = crates is None and has_recipes()
    for line in lines:
        print(f"Running {line}")
        code = status.run_step(
            branch, "checks", shlex.split(line), lambda: not to_the_end and moved(main), look
        )
        if code is None:
            return False
        if code != 0:
            raise Stop(f"`{line}` failed: fix it, commit, and run this again")
    if crates is not None:
        tests = f" and the tests of {', '.join(crates)}" if crates else ""
        note = f"`just check-merge`{tests} passed; `{every_check}` did on an earlier {main}"
        status.limit_checks(branch, note)
    return True


def are_done(step: dict, every_check: str) -> bool:
    if step.get("state") != "done" or not status.same_tree(step["commit"], "HEAD"):
        return False
    # A step set by hand has no runs: it holds a failure that is known.
    return "runs" not in step or step.get("limited", False) or step["runs"].get(every_check, False)


def crates_to_test(step: dict, main: str, every_check: str) -> list[str] | None:
    """The crates whose tests are enough, beside `check-merge`. `None` when every check must run."""
    passed_at = step.get("passed", {}).get(every_check)
    if passed_at is None or not has_recipes():
        return None
    change = status.own_change(main, "HEAD")
    if change is None or change != status.own_change(main, passed_at):
        return None
    changed = scope.find(None)
    if changed.unread:
        return None
    if not changed.crates:
        return []
    said = ask("cargo", "metadata", "--no-deps", "--format-version", "1")
    if said is None:
        return None
    # A crate outside the workspace, such as a fuzz crate, is in no `cargo test` of it.
    members = {package["name"] for package in json.loads(said)["packages"]}
    return [crate.name for crate in changed.crates if crate.name in members]


def has_recipes() -> bool:
    return RECIPES <= set((ask("just", "--summary") or "").split())


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    parser = argparse.ArgumentParser(description="Checks a branch and merges it, until it holds.")
    parser.add_argument("branch")
    parser.add_argument("-F", "--file", help="the commit's message, - to read it from the input")
    parser.add_argument("--check", default="just check", help="the command that runs every check")
    parser.add_argument("--rounds", type=int, default=5, help="how often to start, 5 without it")
    parser.add_argument(
        "--look", type=float, default=60, help="seconds between two looks at the default branch"
    )
    args = parser.parse_args()
    # Ended from outside, it ends the check it runs, which is in a session of its own.
    for name in ("SIGTERM", "SIGHUP"):
        number = getattr(signal, name, None)
        # `nohup` has it ignore the terminal's end: that stays so.
        if number is not None and signal.getsignal(number) != signal.SIG_IGN:
            signal.signal(number, lambda number, _: sys.exit(128 + number))
    here = Path.cwd()
    try:
        print(merge_loop(args.branch, args.file, args.check, args.rounds, args.look))
    except Stop as reason:
        print(f"merge-loop: {reason}", file=sys.stderr)
        return 1
    if not here.exists():
        print(f"This shell's folder, {here}, is gone: move to another one.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
