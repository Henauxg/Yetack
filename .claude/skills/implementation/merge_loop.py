"""Brings the default branch into a finished branch, runs the checks, and merges with `merge.py`. It
starts again when the default branch moved meanwhile.

    python merge_loop.py <branch> [-F <message file, or - for the input>] [--check "just check"]
                         [--accept <review>]

`--check` is the command that runs every check. Once it passed on the branch, a default branch that
moved asks for less: `just check-merge`, and `just test-crate <crate>` for each crate the branch
changes. Every check runs again when the branch itself changed since, after a check that failed, and
in a project without these two recipes.

It merges nothing when the branch conflicts with the default one, when a check fails, when another
step of the plan is not done, or when the default branch still moves in the last round.

`--accept <review>` merges with a review that is recorded as failed, because the user accepts the
findings in its note. The review is `review`, `review-standard` or `review-documentation`. It then
counts as done. If the code changes, it must run again, like any other review. Every other step must
still be done. To accept several reviews, repeat `--accept`.

The checks run in the branch's worktree, and `/implementation-status` shows them.

One merge runs at a time in a repository, all its worktrees included: another one waits for its end.
"""

import argparse
import os
import shlex
import signal
import sys
import time
from collections.abc import Generator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, replace
from pathlib import Path

sys.dont_write_bytecode = True
for sibling in ("shared", "implementation-status", "review"):
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / sibling))

import implementation_status as status  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
import merge  # ruff: ignore[module-import-not-at-top-of-file] above, Python is told to save no bytecode
import scope  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
from commands import (  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
    Branch,
    Stop,
    ask,
    commit_of,
    first_worktree,
    holds,
    local,
    lock,
    main_branch,
    need,
    print_utf8,
    uncommitted,
    worktrees,
)

RECIPES = frozenset({"check-merge", "test-crate"})
LATER = ("Checks", "Merge", "CI")
ACCEPTABLE = tuple(name.lower().replace(" ", "-") for name in status.REVIEWS)
DONE = (status.State.DONE, status.State.SKIP)
TURN_SECONDS = 1


@dataclass(frozen=True)
class Checks:
    # The command that runs all of them.
    every: str
    # How often to start.
    rounds: int
    # The seconds between two looks at the default branch.
    look: float


def merge_loop(
    branch: Branch, file: str | None, checks: Checks, accepted: Sequence[str] = ()
) -> str:
    """Merges with the `accepted` reviews as they are."""
    need("git", "fetch", "-q", "origin")
    main = main_branch()
    if not main.startswith("origin/"):
        raise Stop("origin has no default branch")
    try:
        every = shlex.join(shlex.split(checks.every))
    except ValueError as error:
        raise Stop(f"--check cannot be read: {error}") from error
    if not every:
        raise Stop("--check names no command")
    # What the branch lacks shows before the wait. The turn looks at all of it again.
    worktree_of(branch, main)
    text = merge.message(branch, main, file)
    for step in accepted:
        status.accept(branch, step, main)
    every_step_recorded(branch)
    # The merge that runs may remove the caller's folder.
    os.chdir(first_worktree())
    with turn(branch):
        need("git", "fetch", "-q", "origin")
        return check_and_merge(
            branch, main, None if file is None else text, replace(checks, every=every)
        )


def worktree_of(branch: Branch, main: str) -> Path:
    """Where the checks run. Stops when they cannot."""
    if commit_of(f"refs/heads/{branch}") is None or branch == local(main):
        raise Stop(f"there is no branch {branch} to merge")
    folder = worktrees().get(branch)
    if folder is None:
        raise Stop(f"{branch} is checked out nowhere: the checks need its worktree")
    status.plan_of(branch)
    if files := uncommitted(folder):
        raise Stop(f"{branch} has uncommitted files:\n" + "\n".join(files))
    return folder


def every_step_recorded(branch: Branch) -> None:
    """Stops when a step besides the checks was never recorded as done.

    Whether the code changed since shows only with the default branch brought in."""
    steps = status.plan_of(branch).steps
    needed = [name for name in {**dict.fromkeys(status.STEPS), **steps} if name not in LATER]
    left = [
        f"{name}: {steps[name].state.value if name in steps else 'not recorded'}"
        for name in needed
        if name not in steps or steps[name].state not in DONE
    ]
    if left:
        raise Stop("not every step is done:\n" + "\n".join(left))


def every_step_done(branch: Branch) -> None:
    """Stops when a step besides the checks is not done."""
    plan = status.plan_of(branch)
    if left := [one for one in status.unfinished(plan) if not one.startswith("Checks:")]:
        raise Stop("not every step is done:\n" + "\n".join(left))


def check_and_merge(branch: Branch, main: str, text: str | None, checks: Checks) -> str:
    """Without a `text`, the message is the branch's own, as it is when its checks start."""
    for number in range(1, checks.rounds + 1):
        os.chdir(worktree_of(branch, main))
        message = text or merge.message(branch, main, None)
        print(f"Round {number}: {main} is at {need('git', 'rev-parse', '--short', main)}")
        bring_in(branch, main)
        merge.ready(branch, main, unfinished=True)
        every_step_done(branch)
        if check(branch, main, checks) and not moved(main):
            try:
                return merge.merge(branch, None, message, unfinished=False)
            except Stop:
                # The default branch may have moved just before the push.
                if not moved(main):
                    raise
        print(f"{main} moved")
    raise Stop(f"{main} moved in each of the {checks.rounds} rounds: nothing was merged")


def moved(main: str) -> bool:
    """Whether the default branch has commits that the branch lacks. Without an answer from the
    remote, it has not: the push will tell."""
    ask("git", "fetch", "-q", "origin")
    return not holds("HEAD", main)


def bring_in(branch: Branch, main: str) -> None:
    try:
        need("git", "merge", "-q", "--no-edit", main)
    except Stop as reason:
        files = ask("git", "diff", "--name-only", "--diff-filter=U")
        ask("git", "merge", "--abort")
        if files is not None and files != "":
            raise Stop(
                f"{main} conflicts with {branch}: merge it by hand, then run this again\n{files}"
            ) from reason
        raise


# The turns


@contextmanager
def turn(branch: Branch) -> Generator[None]:
    """Waits until no other merge runs in the repository, and has the next ones wait.

    The system frees the lock when the process ends, however it ends. The file itself stays."""
    with (status.folder() / "merge.lock").open("a+b", buffering=0) as file:
        said = b""
        # Without a lock, the push still refuses what another merge overtook.
        while not lock(file, "Merging without a turn"):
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


# The checks


def check(branch: Branch, main: str, checks: Checks) -> bool:
    """Runs the checks that the branch still needs. False when the default branch moved first."""
    step = status.plan_of(branch).steps.get("Checks")
    if step is not None and are_done(step, checks.every):
        return True
    crates = crates_to_test(step, main, checks.every)
    if crates is None:
        # What failed on this very code stays recorded until it passes.
        same_code = step is not None and status.same_tree(step.commit, "HEAD")
        runs = step.ran.runs if step is not None and same_code and step.ran is not None else {}
        failed = [line for line, passed in runs.items() if not passed and line != checks.every]
        lines = [checks.every, *failed]
    else:
        lines = ["just check-merge", *(f"just test-crate {crate}" for crate in crates)]
    # Every check is worth its end when less can follow it: started again each time, it might never
    # reach one.
    to_the_end = crates is None and has_recipes()
    for line in lines:
        print(f"Running {line}")
        code = status.run_step(
            branch,
            "checks",
            shlex.split(line),
            status.Watch(lambda: not to_the_end and moved(main), checks.look),
            covers_all=line == checks.every,
        )
        if code is None:
            return False
        if code != 0:
            raise Stop(f"`{line}` failed: fix it, commit, and run this again")
    if crates is not None:
        tests = f" and the tests of {', '.join(crates)}" if crates else ""
        note = f"`just check-merge`{tests} passed; `{checks.every}` did on an earlier {main}"
        status.limit_checks(branch, note)
    return True


def are_done(step: status.Step, every_check: str) -> bool:
    if step.state is not status.State.DONE or not status.same_tree(step.commit, "HEAD"):
        return False
    # A step set by hand holds a failure that is known.
    return step.ran is None or step.ran.limited or step.ran.runs.get(every_check, False)


def crates_to_test(step: status.Step | None, main: str, every_check: str) -> list[str] | None:
    """The crates whose tests are enough, beside `check-merge`. `None` when every check must run."""
    ran = step.ran if step is not None else None
    passed_at = ran.passed.get(every_check) if ran is not None else None
    if passed_at is None or not has_recipes():
        return None
    if not status.same_change(main, "HEAD", passed_at):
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
    members = {package.name for package in scope.packages(said)}
    return [crate.name for crate in changed.crates if crate.name in members]


def has_recipes() -> bool:
    return RECIPES.issubset((ask("just", "--summary") or "").split())


def main() -> int:
    print_utf8(line_buffering=True)
    parser = argparse.ArgumentParser(description="Checks a branch and merges it, until it holds.")
    parser.add_argument("branch")
    parser.add_argument("-F", "--file", help="the commit's message, - to read it from the input")
    parser.add_argument("--check", default="just check", help="the command that runs every check")
    parser.add_argument(
        "--accept",
        action="append",
        default=[],
        choices=ACCEPTABLE,
        help="a failed review whose open findings the user accepted; repeat it for several",
    )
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
        checks = Checks(args.check, args.rounds, args.look)
        print(merge_loop(Branch(args.branch), args.file, checks, args.accept))
    except Stop as reason:
        print(f"merge-loop: {reason}", file=sys.stderr)
        return 1
    if not here.exists():
        print(f"This shell's folder, {here}, is gone: move to another one.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
