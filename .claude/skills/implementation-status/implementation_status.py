"""Keeps where each implementation stands, and shows it as a table.

    implementation_status.py show [branch ...]          shows the plans of these branches
    implementation_status.py start "<title>"            starts a plan on the current branch
    implementation_status.py run <step> -- <command>    runs a command, and records how it went
    implementation_status.py set <step> <state> [note]  records a step of the current branch's plan

Without a branch, `show` shows every plan under way, or the last one that ended. So does the script
without arguments. With branches, it also counts the other plans under way.

`start` replaces the record of an older plan on the same branch. It also deletes the plans that
ended and whose record was last written more than 30 days ago.

A state is done, waiting, failed, or skip for a step that does not apply. `--branch` names another
branch than the current one. `set merge done --commit <hash>` names the commit that merged the plan.

The record sits in the repository's git folder: every worktree shares it, and it is never committed.
The branch, the merge and CI are looked up again each time.

It needs git, Python 3.11 or later, and no package. `gh` tells how CI went.
"""

import argparse
import json
import os
import shlex
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Generator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass, field, replace
from datetime import UTC, datetime, timedelta
from enum import Enum
from functools import partial
from pathlib import Path
from typing import IO, TypeVar
from urllib.parse import quote
from zlib import crc32

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shared"))

from commands import (  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
    Branch,
    Commit,
    Stop,
    ask,
    commit_of,
    holds,
    local,
    lock,
    main_branch,
    print_utf8,
    uncommitted,
    worktrees,
)

T = TypeVar("T")


class State(Enum):
    DONE = "done"
    WAITING = "waiting"
    FAILED = "failed"
    SKIP = "skip"


ICONS: Mapping[State, str] = {State.DONE: "✅", State.WAITING: "⏳", State.FAILED: "❌"}
STEPS = ("Implement", "Checks", "Review", "Review standard", "Merge", "CI")
# Only a plan whose documentation was reviewed has this step.
REVIEW_DOCUMENTATION = "Review documentation"
# In the order they run.
REVIEWS = ("Review", "Review standard", REVIEW_DOCUMENTATION)
# Names that a record of an older version can have.
RENAMED: Mapping[str, str] = {"review style": "Review standard"}
SHOWN_LINES = 40
END_SECONDS = 10
# How long to wait for the lock on the records. A process holds it only for a moment.
WAIT_SECONDS = 30
# How long Windows may refuse a file that another process has open.
REFUSED_SECONDS = 5
# How long an ended plan stays recorded.
KEPT = timedelta(days=30)


# The records


def folder() -> Path:
    found = ask("git", "rev-parse", "--path-format=absolute", "--git-common-dir")
    if found is None:
        raise Stop("this is no git repository")
    # Every worktree shares this folder, also one whose copy of this script is older: a new name
    # would hide the plans under way.
    return Path(found) / "implement-status"


def record_path(branch: Branch) -> Path:
    return folder() / f"{quote(branch, safe='')}.json"


@dataclass(frozen=True)
class Ran:
    """The commands of a step."""

    # Whether each one passed on this code.
    runs: Mapping[str, bool]
    # Where each one last passed, on older code too.
    passed: Mapping[str, Commit]
    # Fewer checks than all of them were enough.
    limited: bool = False


@dataclass(frozen=True)
class Step:
    state: State
    note: str
    # The commit it was recorded on.
    commit: Commit
    # `None` for a step that was set by hand.
    ran: Ran | None = None
    # The note of a failure set by hand on this code. Among the commands, only one that covers the
    # whole step ends it.
    failure: str | None = None


@dataclass(frozen=True)
class Plan:
    title: str
    branch: Branch
    start: Commit
    changed: str
    steps: Mapping[str, Step] = field(default_factory=dict)
    ended: bool = False

    def with_step(self, name: str, step: Step) -> "Plan":
        return replace(self, steps={**self.steps, name: step})


def step_from(about: object) -> Step:
    match about:
        case {"state": str(state), "note": str(note), "commit": str(commit), **more}:
            runs = {str(line): bool_from(ok) for line, ok in items(more.get("runs", {}))}
            passed = {
                str(line): Commit(text_from(at)) for line, at in items(more.get("passed", {}))
            }
            ran = Ran(runs, passed, limited=bool_from(more.get("limited", False)))
            # An older copy of this script saves no `failure`. A failed step without a failed
            # command was then set by hand.
            by_hand = note if State(state) is State.FAILED and all(runs.values()) else None
            failure = text_from(more["failure"]) if "failure" in more else by_hand
            return Step(State(state), note, Commit(commit), ran if runs else None, failure)
        case _:
            raise ValueError("a step lacks its state, its note or its commit")


def plan_from(about: object) -> Plan:
    match about:
        case {
            "title": str(title),
            "branch": str(branch),
            "start": str(start),
            "changed": str(changed),
            "steps": steps,
            **more,
        }:
            return Plan(
                title,
                Branch(branch),
                Commit(start),
                changed,
                {step_name(str(name)): step_from(step) for name, step in items(steps)},
                ended=bool_from(more.get("ended", False)),
            )
        case _:
            raise ValueError("it lacks its title, branch, start, last change or steps")


def items(about: object) -> list[tuple[object, object]]:
    match about:
        case dict():
            return list(about.items())
        case _:
            raise ValueError(f"{about!r} is no object")


def bool_from(about: object) -> bool:
    match about:
        case bool():
            return about
        case _:
            raise ValueError(f"{about!r} is neither true nor false")


def text_from(about: object) -> str:
    match about:
        case str():
            return about
        case _:
            raise ValueError(f"{about!r} is no text")


def step_record(step: Step) -> dict[str, object]:
    # An older copy of this script tells a step set by hand by its lack of `runs`.
    ran = step.ran
    more = {} if ran is None else {"runs": ran.runs, "passed": ran.passed}
    limited = {"limited": True} if ran is not None and ran.limited else {}
    failure = {} if step.failure is None else {"failure": step.failure}
    return {
        "state": step.state.value,
        "note": step.note,
        "commit": step.commit,
        **more,
        **limited,
        **failure,
    }


def plan_record(plan: Plan) -> dict[str, object]:
    return {
        "title": plan.title,
        "branch": plan.branch,
        "start": plan.start,
        "changed": plan.changed,
        "steps": {name: step_record(step) for name, step in plan.steps.items()},
        **({"ended": True} if plan.ended else {}),
    }


@contextmanager
def alone() -> Generator[None]:
    """Holds the lock on the records, so that no other process changes them.

    Read a record inside this block before you change it. Otherwise you may overwrite what another
    session just recorded."""
    folder().mkdir(exist_ok=True)
    with (folder() / "records.lock").open("ab", buffering=0) as file:
        until = time.monotonic() + WAIT_SECONDS
        while not lock(file, "Recording without a lock"):
            if time.monotonic() > until:
                raise Stop(f"another process keeps {file.name} locked: nothing was recorded")
            time.sleep(0.05)
        yield


def patiently(access: Callable[[], T]) -> T:
    """Tries again for a few seconds while Windows refuses the access.

    Windows refuses to read a file while it is replaced, and to replace or delete it while it is
    read."""
    until = time.monotonic() + REFUSED_SECONDS
    while True:
        try:
            return access()
        except PermissionError:
            if os.name != "nt" or time.monotonic() > until:
                raise
        time.sleep(0.02)


def read(path: Path) -> Plan | None:
    try:
        return plan_from(json.loads(patiently(lambda: path.read_text(encoding="utf-8"))))
    except FileNotFoundError:
        return None
    except ValueError as error:
        raise Stop(f"{path} holds no plan: {error}") from error


def recorded(branch: Branch) -> Plan | None:
    return read(record_path(branch))


def plan_of(branch: Branch) -> Plan:
    plan = recorded(branch)
    if plan is None:
        raise Stop(f"no plan is recorded for {branch}: start one, or merge with merge.py")
    return plan


def write(plan: Plan) -> None:
    """Call it inside `alone`, and read the plan that you change in the same block."""
    path = record_path(plan.branch)
    # Another worktree's session may read it meanwhile.
    new = path.with_suffix(f".{os.getpid()}.new")
    new.write_text(json.dumps(plan_record(plan), indent=2, ensure_ascii=False), encoding="utf-8")
    patiently(lambda: new.replace(path))


def plans() -> list[Plan]:
    """The recorded plans, the last one changed first."""
    found = [plan for path in folder().glob("*.json") if (plan := read(path)) is not None]
    return sorted(found, key=lambda plan: plan.changed, reverse=True)


def now() -> str:
    return datetime.now(UTC).isoformat()


def new_plan(branch: Branch, title: str) -> Plan:
    start = commit_of(f"refs/heads/{branch}")
    if start is None:
        raise Stop(f"there is no branch {branch}")
    return Plan(title, branch, start, now())


def written_before(path: Path, at: float) -> bool:
    """False if the file is gone: an older copy of this script deletes it without the lock."""
    try:
        return path.stat().st_mtime < at
    except FileNotFoundError:
        return False


def start(branch: Branch, title: str) -> None:
    oldest = time.time() - KEPT.total_seconds()
    with alone():
        for plan in plans():
            # The file was written when the plan ended, which can be long after its last step.
            if plan.ended and written_before(record_path(plan.branch), oldest):
                logs = folder().glob(f"{quote(plan.branch, safe='')}.*.log")
                for file in (record_path(plan.branch), *logs):
                    patiently(partial(file.unlink, missing_ok=True))
        write(new_plan(branch, title))


def step_name(step: str) -> str:
    named = {name.lower(): name for name in (*STEPS, REVIEW_DOCUMENTATION)}
    known = {**named, **RENAMED}
    return known.get(step.lower().replace("-", " "), step)


@dataclass(frozen=True)
class Watch:
    """Ends a command early once `give_up`, asked every so many seconds, says so."""

    give_up: Callable[[], bool]
    every: float


def run_watched(command: list[str], output: IO[str], watch: Watch) -> int | None:
    """The command's exit code, or `None` once `watch` ended it."""
    # No time limit but `watch`: only whoever runs the checks knows how long they take. In a
    # session of its own, so that its end is also that of what it started.
    apart = os.name != "nt"
    running = subprocess.Popen(
        command, stdout=output, stderr=subprocess.STDOUT, start_new_session=apart
    )
    try:
        while True:
            try:
                return running.wait(watch.every)
            except subprocess.TimeoutExpired:
                if watch.give_up():
                    end(running)
                    return None
    finally:
        if running.poll() is None:
            try:
                end(running)
            except Stop as reason:
                # Raised, it would hide the first error.
                print(reason, file=sys.stderr)


def end(running: subprocess.Popen[bytes]) -> None:
    """Ends a command that `run_watched` started, and what it started."""
    if os.name == "nt":
        ask("taskkill", "/F", "/T", "/PID", str(running.pid))
        try:
            running.wait(END_SECONDS)
        except subprocess.TimeoutExpired as error:
            raise Stop(f"the command does not end: stop process {running.pid} by hand") from error
        return
    for how in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(running.pid, how)
            running.wait(END_SECONDS)
        except ProcessLookupError:
            return
        except subprocess.TimeoutExpired:
            continue


def run_step(
    branch: Branch,
    step: str,
    command: list[str],
    watch: Watch | None = None,
    *,
    covers_all: bool = False,
) -> int | None:
    """Runs the command and records whether it passed. A step may take several commands, each in a
    run of its own: it is done once the last run of each passed on the same code.

    With a `watch`, the command may end early: the answer is then `None`, and nothing is recorded.
    When a command that `covers_all` of the step passes, it also ends a failure set by hand."""
    if uncommitted(Path.cwd()):
        raise Stop("commit first: a result belongs to a commit, and there are uncommitted files")
    name, commit = step_name(step), commit_of("HEAD")
    if commit is None:
        raise Stop("commit first: this branch has no commit")
    line = shlex.join(command)
    # Two commands may run at once, each with its log.
    log = folder() / f"{quote(branch, safe='')}.{crc32(line.encode()):08x}.log"
    log.parent.mkdir(exist_ok=True)
    started = time.monotonic()
    with log.open("w", encoding="utf-8") as output:
        try:
            if watch is None:
                # No time limit: only whoever runs the checks knows how long they take.
                code = subprocess.run(
                    command, check=False, stdout=output, stderr=subprocess.STDOUT
                ).returncode
            else:
                code = run_watched(command, output, watch)
        except FileNotFoundError as error:
            raise Stop(f"{command[0]} is not installed") from error
    if code is None:
        return None
    seconds = time.monotonic() - started

    with alone():
        plan = recorded(branch) or new_plan(branch, branch)
        after = after_run(plan.steps.get(name), line, commit, code, covers_all=covers_all)
        write(replace(plan.with_step(name, after), changed=now()))

    print(f"{'passed' if code == 0 else f'failed, exit code {code}'} in {seconds:.0f} s: {line}")
    if code != 0:
        lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
        print("\n".join(lines[-SHOWN_LINES:]))
        print(f"The whole output: {log}")
    return 0 if code == 0 else 1


def after_run(
    before: Step | None, line: str, commit: Commit, code: int, *, covers_all: bool
) -> Step:
    """The step once this command ended with this code."""
    ran = before.ran if before is not None else None
    same_code = before is not None and same_tree(before.commit, commit)
    runs = {**(ran.runs if ran is not None and same_code else {}), line: code == 0}
    failure = before.failure if before is not None and same_code else None
    if covers_all and code == 0:
        failure = None
    # A failure forgets where every command passed.
    older = ran.passed if ran is not None else {}
    now_ran = Ran(runs, {**older, line: commit} if code == 0 and failure is None else {})
    failed = [f"`{one}`" for one, went_well in runs.items() if not went_well]
    if failed or failure is not None:
        said = [failure or "", f"{', '.join(failed)} failed" if failed else ""]
        note = "; ".join(one for one in said if one != "")
        return Step(State.FAILED, note, commit, now_ran, failure)
    note = f"`{line}` passed" if len(runs) == 1 else f"{len(runs)} commands passed"
    return Step(State.DONE, note, commit, now_ran)


def limit_checks(branch: Branch, note: str) -> None:
    """Says that the checks which just passed are enough, though they are not all of them."""
    with alone():
        plan = plan_of(branch)
        checks = plan.steps["Checks"]
        if checks.ran is None:
            raise Stop("the checks were set by hand, and ran no command")
        limited = replace(checks, note=note, ran=replace(checks.ran, limited=True))
        write(plan.with_step("Checks", limited))


def accept(branch: Branch, step: str, main: str) -> None:
    """Records that the user accepts a failed review as it is, with the findings in its note.

    Changes nothing if the review is already done or skipped, for example because it was accepted
    before."""
    name = step_name(step)
    with alone():
        plan = plan_of(branch)
        row = step_row(plan, place_of(plan, main), name)
        if row.state in (State.DONE, State.SKIP):
            return
        if row.state is not State.FAILED or row.note == "":
            said = row.note or f"{row.state.value} without a note"
            raise Stop(
                f"{name}: {said}\nOnly a review of the current code "
                "that is recorded as failed, with its open findings as the note, can be accepted"
            )
        note = f"accepted by the user: {row.note}"
        accepted = replace(plan.steps[name], state=State.DONE, note=note, failure=None)
        write(replace(plan.with_step(name, accepted), changed=now()))


def set_step(branch: Branch, step: str, state: State, note: str, commit: str | None) -> None:
    name = step_name(step)
    if name == "Merge" and state is State.DONE and commit is None:
        raise Stop("a merge that is done needs --commit, the commit that holds the plan")
    with alone():
        plan = recorded(branch) or new_plan(branch, branch)
        changed = set_by_hand(plan, name, state, note, commit)
        write(replace(plan.with_step(name, changed), changed=now(), ended=False))


def set_by_hand(plan: Plan, name: str, state: State, note: str, commit: str | None) -> Step:
    branch = plan.branch
    at = commit or f"refs/heads/{branch}"
    found = commit_of(at)
    if found is None:
        # The branch is gone once merged: what comes after, such as the cleanup, has no commit.
        if commit is not None or "Merge" not in plan.steps:
            raise Stop(f"there is no commit {at}")
        found = plan.steps["Merge"].commit
    before = plan.steps.get(name)
    if state is State.WAITING and before is not None:
        if before.ran is not None:
            # Keep the results of the commands, and the commit that they ran on.
            return replace(before, state=state, note=note)
        failure = before.failure if same_tree(before.commit, found) else None
        return Step(state, note, found, failure=failure)
    return Step(state, note, found, failure=note if state is State.FAILED else None)


# What git and CI say now


def commit_tree(commit: str) -> str | None:
    return ask("git", "rev-parse", "--verify", "-q", f"{commit}^{{tree}}")


def same_tree(one: str, other: str) -> bool:
    tree = commit_tree(one)
    return tree is not None and tree == commit_tree(other)


def own_change(main: str, commit: str) -> str | None:
    """What the branch itself changes at `commit`, the same after `main` is merged into it. `None`
    when git cannot tell."""
    diff = ask("git", "diff", "--no-ext-diff", f"{main}...{commit}")
    patch = None if diff is None else ask("git", "patch-id", "--stable", stdin=diff + "\n")
    return None if patch is None else patch.partition(" ")[0]


def same_change(main: str, one: str, other: str) -> bool:
    if same_tree(one, other):
        return True
    change = own_change(main, one)
    return change is not None and change == own_change(main, other)


@dataclass(frozen=True)
class CiRun:
    workflow: str
    # Waiting until the run ended.
    state: State


def ci_run(about: object) -> CiRun:
    match about:
        case {"workflowName": str(name), "status": "completed", "conclusion": str(conclusion)}:
            good = conclusion in {"success", "skipped", "neutral"}
            return CiRun(name, State.DONE if good else State.FAILED)
        case {"workflowName": str(name), "status": str()}:
            return CiRun(name, State.WAITING)
        case _:
            raise Stop(f"gh listed a run that cannot be read: {about}")


def has_ci(commit: str) -> bool | None:
    """Whether the project has workflows at this commit. `None` when git cannot tell."""
    found = ask("git", "ls-tree", "--name-only", commit, ".github/workflows/")
    return None if found is None else found != ""


def ci(commit: Commit) -> "Row":
    """How CI went for a pushed commit."""
    shown = ask("gh", "run", "list", "--commit", commit, "--json", "workflowName,status,conclusion")
    if shown is None:
        return Row(State.WAITING, "CI", "not known: gh gave no answer")
    # The last run of each workflow comes first.
    last: dict[str, CiRun] = {}
    for one in map(ci_run, json.loads(shown)):
        last.setdefault(one.workflow, one)
    if not last:
        return Row(State.WAITING, "CI", "no run yet")
    if failed := sorted(one.workflow for one in last.values() if one.state is State.FAILED):
        return Row(State.FAILED, "CI", ", ".join(failed))
    if any(one.state is State.WAITING for one in last.values()):
        return Row(State.WAITING, "CI", "running")
    return Row(State.DONE, "CI", "passed")


# The table


@dataclass(frozen=True)
class Row:
    state: State
    step: str
    note: str


@dataclass(frozen=True)
class Merged:
    # The commit that holds the plan.
    commit: Commit
    pushed: bool


@dataclass(frozen=True)
class Place:
    """Where a plan's work is."""

    main: str
    # The branch's last commit, or `None` once the branch is gone.
    tip: Commit | None
    # `None` until the plan is merged.
    merged: Merged | None


def place_of(plan: Plan, main: str) -> Place:
    recorded = plan.steps.get("Merge")
    tip = commit_of(f"refs/heads/{plan.branch}")
    merged = recorded.commit if recorded is not None and recorded.state is State.DONE else None
    # Without a record, the built plan's commit in main shows it. The tip alone does not: a new
    # branch that takes main in is there too.
    implement = plan.steps.get("Implement")
    built = (
        implement is not None
        and implement.state is not State.WAITING
        and implement.commit != plan.start
    )
    if merged is None and tip is not None and built and holds(main, tip):
        merged = tip
    if merged is None:
        return Place(main, tip, None)
    return Place(main, tip, Merged(merged, pushed=holds(main, merged)))


def reviewed_at(plan: Plan, name: str) -> tuple[Commit, ...]:
    """The commits of a review and of the later ones, whose fixes do not need it again. A later
    review that still runs or that failed counts too, because the session records it after each
    pass."""
    later = REVIEWS[REVIEWS.index(name) + 1 :] if name in REVIEWS else ()
    steps = (plan.steps[each] for each in later if each in plan.steps)
    return (
        plan.steps[name].commit,
        *(step.commit for step in steps if step.state is not State.SKIP),
    )


def step_row(plan: Plan, place: Place, name: str) -> Row:
    step = plan.steps.get(name)
    if step is None:
        # The step may be under way or done, because a session can forget to record it.
        return Row(State.WAITING, name, "not recorded")
    if step.state in (State.DONE, State.FAILED) and place.tip is not None and place.merged is None:
        if name == "Checks" and not same_tree(step.commit, place.tip):
            return Row(State.WAITING, name, "run again: the code changed since")
        if name.startswith("Review") and not any(
            same_change(place.main, commit, place.tip) for commit in reviewed_at(plan, name)
        ):
            return Row(State.WAITING, name, "one more pass: the code changed since")
    return Row(step.state, name, step.note)


def merge_row(plan: Plan, place: Place) -> Row:
    recorded = plan.steps.get("Merge")
    note = recorded.note if recorded is not None else ""
    if place.merged is not None:
        if not place.merged.pushed:
            return Row(State.WAITING, "Merge", "not pushed yet")
        return Row(State.DONE, "Merge", note or f"`{place.merged.commit[:8]}`")
    if place.tip is None:
        return Row(State.WAITING, "Merge", "the branch is gone")
    state = recorded.state if recorded is not None else State.WAITING
    note = note or "not merged yet"
    missing = ask("git", "rev-list", "--count", f"{place.tip}..{place.main}")
    if missing is None:
        note += f"; git cannot compare it with {place.main}"
    elif missing != "0":
        note += f"; {missing} new on {local(place.main)}"
    return Row(state, "Merge", note)


def ci_row(plan: Plan, place: Place) -> Row | None:
    on_branch = commit_of(f"refs/remotes/origin/{plan.branch}")
    merged = place.merged
    pushed = on_branch if on_branch == place.tip else None
    if merged is not None and merged.pushed:
        pushed = merged.commit
    if pushed is None and "CI" in plan.steps:
        return step_row(plan, place, "CI")
    at = pushed or (merged.commit if merged is not None else place.tip or place.main)
    found = has_ci(at)
    if found is None:
        return Row(State.WAITING, "CI", f"not known: git cannot read {at[:8]}")
    if not found:
        return None
    return Row(State.WAITING, "CI", "after the push") if pushed is None else ci(pushed)


@dataclass(frozen=True)
class Shown:
    rows: tuple[Row, ...]
    # Nothing is left to do for the plan.
    ended: bool


def shown_of(plan: Plan, main: str) -> Shown:
    place = place_of(plan, main)
    others = [name for name in plan.steps if name not in (*STEPS, REVIEW_DOCUMENTATION)]
    found = [step_row(plan, place, name) for name in ("Implement", *others)]
    folder = worktrees().get(plan.branch)
    if place.merged is None and folder is not None and (files := len(uncommitted(folder))):
        note = f"{files} uncommitted file{'s' if files > 1 else ''}"
        found.append(Row(State.WAITING, "Commit", note))
    found += [step_row(plan, place, name) for name in STEPS[1:4]]
    if REVIEW_DOCUMENTATION in plan.steps:
        found.append(step_row(plan, place, REVIEW_DOCUMENTATION))
    found.append(merge_row(plan, place))
    ci_found = ci_row(plan, place)
    if ci_found is not None:
        found.append(ci_found)
    skipped = {name for name, step in plan.steps.items() if step.state is State.SKIP}
    if place.merged is None:
        ended = place.tip is None
    else:
        ended = place.merged.pushed and (ci_found is None or ci_found.state is State.DONE)
    return Shown(tuple(one for one in found if one.step not in skipped), ended=ended)


def unfinished(plan: Plan) -> list[str]:
    """What the plan still lacks before a merge, a step and its note each."""
    merged = plan.steps.get("Merge")
    if merged is not None and merged.state is State.DONE:
        # The branch is a new one of the same name: nothing was recorded about its code.
        return [
            f"Merge: this plan was merged as {merged.commit[:8]}: start a plan for the new work"
        ]
    found = shown_of(plan, main_branch())
    left = [
        row for row in found.rows if row.state is not State.DONE and row.step not in ("Merge", "CI")
    ]
    return [f"{row.step}: {row.note}" for row in left]


def table(plan: Plan, found: tuple[Row, ...]) -> str:
    def cell(text: str) -> str:
        return " ".join(text.split()).replace("|", "\\|")

    lines = [(cell(row.step), cell(row.note)) for row in found]
    name_width = max(len("Step"), *(len(name) for name, _ in lines))
    note_width = max(3, *(len(note) for _, note in lines))
    title = f"**{plan.title}**"
    head = title if plan.title == plan.branch else f"{title} (`{plan.branch}`)"
    text = [
        head,
        "",
        f"|    | {'Step':<{name_width}} | {'':<{note_width}} |",
        f"|----|{'-' * (name_width + 2)}|{'-' * (note_width + 2)}|",
    ]
    text += [
        f"| {ICONS[row.state]} | {name:<{name_width}} | {note:<{note_width}} |"
        for row, (name, note) in zip(found, lines, strict=True)
    ]
    return "\n".join(text)


def newer_standards() -> str | None:
    """What the project's copy of dev-standards says about itself, such as that it is behind."""
    top = ask("git", "rev-parse", "--show-toplevel")
    script = None if top is None else Path(top) / "docs/standards/update.py"
    if script is None or not script.is_file():
        return None
    return ask(sys.executable, str(script), "--check")


def shown_now(plan: Plan, main: str) -> Shown:
    """What to show of the plan. Records whether it ended."""
    found = shown_of(plan, main)
    if found.ended != plan.ended:
        with alone():
            # Another session may have changed it since: the next `show` looks at that.
            if recorded(plan.branch) == plan:
                write(replace(plan, ended=found.ended))
    return found


def every_table(known: list[Plan], main: str) -> list[str]:
    """The tables of the plans under way, or that of the last one that ended."""
    under_way: list[str] = []
    last: str | None = None
    for plan in known:
        # One that ended stays so: only the last of them is worth a look.
        if plan.ended and (last is not None or under_way):
            continue
        found = shown_now(plan, main)
        if not found.ended:
            under_way.append(table(plan, found.rows))
        elif last is None:
            last = table(plan, found.rows)
    return under_way or ([] if last is None else [last])


def named_tables(known: list[Plan], main: str, branches: list[Branch]) -> list[str]:
    """For each branch, the table of its plan, or a line when it has none."""
    found = {plan.branch: plan for plan in known}
    return [
        table(plan, shown_now(plan, main).rows)
        if (plan := found.get(branch)) is not None
        else f"No plan is recorded for `{branch}`."
        for branch in dict.fromkeys(branches)
    ]


def others_line(known: list[Plan], main: str, branches: list[Branch]) -> str | None:
    """Counts the plans under way on other branches than these."""
    others = [plan for plan in known if plan.branch not in branches and not plan.ended]
    count = sum(not shown_now(plan, main).ended for plan in others)
    if count == 0:
        return None
    return f"{count} other plan{'s' if count > 1 else ''}: `/implementation-status all`"


def show(branches: list[Branch]) -> str:
    """The text for the plans of these branches, or for those under way if no branch is given."""
    known = plans()
    if known:
        has_remote = ask("git", "remote") not in {None, ""}
        offline = has_remote and ask("git", "fetch", "-q", "origin") is None
        main = main_branch()
        parts = named_tables(known, main, branches) if branches else every_table(known, main)
        if offline:
            parts.append("The remote gave no answer: the merge is as this machine last saw it.")
        others = others_line(known, main, branches) if branches else None
    else:
        parts, others = ["No implementation is recorded in this repository."], None
    every = (*parts, newer_standards(), others)
    return "\n\n".join(part for part in every if part is not None and part != "")


def plan_branch(named: str | None) -> Branch:
    """The branch of this name, or the current one without it."""
    found = named if named is not None else ask("git", "branch", "--show-current")
    if found is None or found == "":
        raise Stop("no branch is checked out here: name the plan's with --branch")
    if found == local(main_branch()):
        raise Stop(f"{found} holds no plan of its own: name the plan's with --branch")
    return Branch(found)


def run(args: argparse.Namespace) -> int:
    if args.command in (None, "show"):
        print(show([Branch(name) for name in getattr(args, "branches", [])]))
        return 0
    # A command runs on the code of this folder, so `run` takes no other branch.
    branch = plan_branch(getattr(args, "branch", None))
    if args.command == "start":
        start(branch, args.title)
        return 0
    if args.command == "set":
        set_step(branch, args.step, State(args.state), args.note, args.commit)
        return 0
    command = args.line[1:] if args.line[:1] == ["--"] else args.line
    if not command:
        raise Stop("name the command after --")
    return run_step(branch, args.step, command) or 0


def main() -> int:
    print_utf8()
    parser = argparse.ArgumentParser(description="Keeps where each implementation stands.")
    commands = parser.add_subparsers(dest="command")
    shows = commands.add_parser("show", help="show the plans of some branches, or those under way")
    shows.add_argument(
        "branches",
        nargs="*",
        metavar="branch",
        help="a branch whose plan to show (default: every plan under way)",
    )
    starts = commands.add_parser(
        "start", help="start a plan on the branch, and erase what was recorded for it"
    )
    starts.add_argument("title")
    runs = commands.add_parser("run", help="run a step's command, and record how it went")
    runs.add_argument("step")
    runs.add_argument("line", nargs=argparse.REMAINDER, metavar="-- command")
    sets = commands.add_parser("set", help="record a step")
    sets.add_argument("step")
    sets.add_argument("state", choices=[state.value for state in State])
    sets.add_argument("note", nargs="?", default="")
    sets.add_argument("--commit", help="the commit it ran on, the branch's last one without it")
    for command in (starts, sets):
        command.add_argument("--branch", help="the plan's branch, the current one without it")
    try:
        return run(parser.parse_args())
    except Stop as error:
        print(f"implementation-status: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
