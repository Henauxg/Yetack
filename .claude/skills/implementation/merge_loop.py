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
"""

import argparse
import json
import os
import shlex
import signal
import sys
from pathlib import Path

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
    holds,
    main_branch,
    need,
    uncommitted,
    worktrees,
)

RECIPES = {"check-merge", "test-crate"}


def merge_loop(branch: str, file: str | None, every_check: str, rounds: int, look: float) -> str:
    need("git", "fetch", "-q", "origin")
    main = main_branch()
    if not main.startswith("origin/"):
        raise Stop("origin has no default branch")
    if commit_of(f"refs/heads/{branch}") is None or branch == main.removeprefix("origin/"):
        raise Stop(f"there is no branch {branch} to merge")
    folder = worktrees().get(branch)
    if folder is None:
        raise Stop(f"{branch} is checked out nowhere: the checks need its worktree")
    if status.read(status.record_path(branch)) is None:
        raise Stop(f"no plan is recorded for {branch}: start one, or merge with merge.py")
    # Before the checks, which may take long, and from the folder that the file's path starts at.
    text = merge.message(branch, main, file)
    os.chdir(folder)

    for number in range(1, rounds + 1):
        print(f"Round {number}: {main} is at {need('git', 'rev-parse', '--short', main)}")
        bring_in(branch, main)
        merge.ready(branch, main, unfinished=True)
        plan = status.read(status.record_path(branch))
        if left := [one for one in status.unfinished(plan) if not one.startswith("Checks:")]:
            raise Stop("not every step is done:\n" + "\n".join(left))
        if check(branch, main, every_check, look) and not moved(main):
            try:
                return merge.merge(branch, None, False, text)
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
    if files := uncommitted(Path.cwd()):
        raise Stop(f"{branch} has uncommitted files:\n" + "\n".join(files))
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


# The checks


def check(branch: str, main: str, every_check: str, look: float) -> bool:
    """Runs the checks that the branch still needs. False when the default branch moved first."""
    every_check = shlex.join(shlex.split(every_check))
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
