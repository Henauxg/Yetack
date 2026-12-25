"""Keeps where each implementation stands, and shows it as a table.

    implementation_status.py                            shows the plans under way, or the last one
    implementation_status.py start "<title>"            starts a plan on the current branch
    implementation_status.py run <step> -- <command>    runs a command, and records how it went
    implementation_status.py set <step> <state> [note]  records a step of the current branch's plan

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
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import IO
from urllib.parse import quote
from zlib import crc32

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shared"))

from commands import Stop, ask, commit_of, holds, main_branch, uncommitted, worktrees  # noqa: E402

ICONS = {"done": "✅", "waiting": "⏳", "failed": "❌"}
STEPS = ["Implement", "Checks", "Review", "Review style", "Merge", "CI"]
SHOWN_LINES = 40
END_SECONDS = 10


# The records


def folder() -> Path:
    found = ask("git", "rev-parse", "--path-format=absolute", "--git-common-dir")
    if found is None:
        raise Stop("this is no git repository")
    # Every worktree shares this folder, also one whose copy of this script is older: a new name
    # would hide the plans under way.
    return Path(found) / "implement-status"


def record_path(branch: str) -> Path:
    return folder() / f"{quote(branch, safe='')}.json"


def read(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None


def write(plan: dict) -> None:
    path = record_path(plan["branch"])
    path.parent.mkdir(exist_ok=True)
    # Another worktree's session may read it meanwhile.
    new = path.with_suffix(f".{os.getpid()}.new")
    new.write_text(json.dumps(plan, indent=2, ensure_ascii=False), encoding="utf-8")
    new.replace(path)


def plans() -> list[dict]:
    """The recorded plans, the last one changed first."""
    found = [plan for path in folder().glob("*.json") if (plan := read(path)) is not None]
    return sorted(found, key=lambda plan: plan["changed"], reverse=True)


def now() -> str:
    return datetime.now(UTC).isoformat()


def new_plan(branch: str, title: str) -> dict:
    start = commit_of(f"refs/heads/{branch}")
    if start is None:
        raise Stop(f"there is no branch {branch}")
    return {"title": title, "branch": branch, "start": start, "changed": now(), "steps": {}}


def start(branch: str, title: str) -> None:
    for plan in plans():
        if plan.get("ended"):
            record_path(plan["branch"]).unlink(missing_ok=True)
            for log in folder().glob(f"{quote(plan['branch'], safe='')}.*.log"):
                log.unlink(missing_ok=True)
    write(new_plan(branch, title))


def step_name(step: str) -> str:
    known = {name.lower(): name for name in STEPS}
    return known.get(step.lower().replace("-", " "), step)


def run_watched(
    command: list[str], output: IO[str], give_up: Callable[[], bool], every: float
) -> int | None:
    """The command's exit code, or `None` once `give_up`, asked every so many seconds, ended it."""
    # In a session of its own, so that its end is also that of what it started.
    apart = os.name != "nt"
    running = subprocess.Popen(
        command, stdout=output, stderr=subprocess.STDOUT, start_new_session=apart
    )
    try:
        while True:
            try:
                return running.wait(every)
            except subprocess.TimeoutExpired:
                if give_up():
                    return None
    finally:
        if running.poll() is None:
            end(running)


def end(running: subprocess.Popen) -> None:
    """Ends a command that `run_watched` started, and what it started."""
    if os.name == "nt":
        ask("taskkill", "/F", "/T", "/PID", str(running.pid))
        running.wait()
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
    branch: str,
    step: str,
    command: list[str],
    give_up: Callable[[], bool] | None = None,
    every: float = 60,
) -> int | None:
    """Runs the command and records whether it passed. A step may take several commands, each in a
    run of its own: it is done once the last run of each passed on the same code.

    With `give_up`, asked every so many seconds, the command may end early: the answer is then
    `None`, and nothing is recorded."""
    if uncommitted(Path.cwd()):
        raise Stop("commit first: a result belongs to a commit, and there are uncommitted files")
    name, commit = step_name(step), commit_of("HEAD")
    line = shlex.join(command)
    # Two commands may run at once, each with its log.
    log = folder() / f"{quote(branch, safe='')}.{crc32(line.encode()):08x}.log"
    log.parent.mkdir(exist_ok=True)
    started = time.monotonic()
    with log.open("w", encoding="utf-8") as output:
        try:
            if give_up is None:
                code = subprocess.run(command, stdout=output, stderr=subprocess.STDOUT).returncode
            else:
                code = run_watched(command, output, give_up, every)
        except FileNotFoundError as error:
            raise Stop(f"{command[0]} is not installed") from error
    if code is None:
        return None
    seconds = time.monotonic() - started

    plan = read(record_path(branch)) or new_plan(branch, branch)
    before = plan["steps"].get(name, {})
    runs = before.get("runs", {}) if same_tree(before.get("commit", ""), commit) else {}
    runs[line] = code == 0
    # Where each command last passed, on older code too. A failure forgets them all.
    passed_at = {**before.get("passed", {}), line: commit} if code == 0 else {}
    failed = [f"`{one}`" for one, passed in runs.items() if not passed]
    if failed:
        state, note = "failed", f"{', '.join(failed)} failed"
    else:
        state = "done"
        note = f"`{line}` passed" if len(runs) == 1 else f"{len(runs)} commands passed"
    plan["steps"][name] = {
        "state": state,
        "note": note,
        "commit": commit,
        "runs": runs,
        "passed": passed_at,
    }
    plan["changed"] = now()
    write(plan)

    print(f"{'passed' if code == 0 else f'failed, exit code {code}'} in {seconds:.0f} s: {line}")
    if code != 0:
        lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
        print("\n".join(lines[-SHOWN_LINES:]))
        print(f"The whole output: {log}")
    return 0 if code == 0 else 1


def limit_checks(branch: str, note: str) -> None:
    """Says that the checks which just passed are enough, though they are not all of them."""
    plan = read(record_path(branch))
    plan["steps"]["Checks"].update(note=note, limited=True)
    write(plan)


def set_step(branch: str, step: str, state: str, note: str, commit: str | None) -> None:
    plan = read(record_path(branch)) or new_plan(branch, branch)
    name = step_name(step)
    if name == "Merge" and state == "done" and commit is None:
        raise Stop("a merge that is done needs --commit, the commit that holds the plan")
    at = commit or f"refs/heads/{branch}"
    hash_ = commit_of(at)
    if hash_ is None:
        # The branch is gone once merged: what comes after, such as the cleanup, has no commit.
        if commit is not None or "Merge" not in plan["steps"]:
            raise Stop(f"there is no commit {at}")
        hash_ = plan["steps"]["Merge"]["commit"]
    plan["steps"][name] = {"state": state, "note": note, "commit": hash_}
    plan["changed"] = now()
    plan.pop("ended", None)
    write(plan)


# What git and CI say now


def commit_tree(commit: str) -> str | None:
    return ask("git", "rev-parse", "--verify", "-q", f"{commit}^{{tree}}")


def same_tree(one: str, other: str) -> bool:
    tree = commit_tree(one)
    return tree is not None and tree == commit_tree(other)


def own_change(main: str, commit: str) -> str | None:
    """What the branch itself changes at `commit`, the same after `main` is merged into it."""
    diff = ask("git", "diff", "--no-ext-diff", f"{main}...{commit}")
    patch = None if diff is None else ask("git", "patch-id", "--stable", stdin=diff + "\n")
    return None if patch is None else patch.partition(" ")[0]


def ci(commit: str) -> tuple[str, str] | None:
    """How CI went for a pushed commit, or `None` when the project has none."""
    if not ask("git", "ls-tree", "--name-only", commit, ".github/workflows/"):
        return None
    shown = ask("gh", "run", "list", "--commit", commit, "--json", "workflowName,status,conclusion")
    if shown is None:
        return "waiting", "not known: gh gave no answer"
    # The last run of each workflow comes first.
    last: dict[str, dict] = {}
    for one in json.loads(shown):
        last.setdefault(one["workflowName"], one)
    if not last:
        return "waiting", "no run yet"
    good = ("success", "skipped", "neutral")
    ended = {name: one for name, one in last.items() if one["status"] == "completed"}
    failed = sorted(name for name, one in ended.items() if one["conclusion"] not in good)
    if failed:
        return "failed", ", ".join(failed)
    if len(ended) < len(last):
        return "waiting", "running"
    return "done", "passed"


# The table


def rows(plan: dict, main: str) -> tuple[list[tuple[str, str, str]], bool]:
    """The plan's rows, as a state, a step and a note, and whether the plan ended."""
    steps = plan["steps"]
    recorded = steps.get("Merge", {})
    tip = commit_of(f"refs/heads/{plan['branch']}")
    merged = recorded["commit"] if recorded.get("state") == "done" else None
    # Without a record, the built plan's commit in main shows it. The tip alone does not: a new
    # branch that takes main in is there too.
    built = steps.get("Implement", {}).get("commit", plan["start"])
    if merged is None and tip is not None and built != plan["start"] and holds(main, tip):
        merged = tip
    pushed = merged is not None and holds(main, merged)

    def row(name: str) -> tuple[str, str, str]:
        step = steps.get(name)
        if step is None:
            return ("waiting", name, "not known" if merged else "not started")
        state, note = step["state"], step["note"]
        if state in ("done", "failed") and tip is not None and merged is None:
            if name == "Checks" and not same_tree(step["commit"], tip):
                return ("waiting", name, "run again: the code changed since")
            if name == "Review" and steps.get("Review style", {}).get("state") == "done":
                # The fixes of the second review come after the first one, which need not run again.
                step = steps["Review style"]
            at = step["commit"]
            if name.startswith("Review") and own_change(main, at) != own_change(main, tip):
                return ("waiting", name, "one more pass: the code changed since")
        return (state, name, note)

    def merge() -> tuple[str, str, str]:
        if merged is not None:
            note = recorded.get("note") or f"`{merged[:8]}`"
            return ("done", "Merge", note) if pushed else ("waiting", "Merge", "not pushed yet")
        if tip is None:
            return ("waiting", "Merge", "the branch is gone")
        state, note = recorded.get("state", "waiting"), recorded.get("note") or "not started"
        if missing := int(ask("git", "rev-list", "--count", f"{tip}..{main}") or 0):
            note += f"; {missing} new on {main.removeprefix('origin/')}"
        return (state, "Merge", note)

    def ci_row() -> tuple[str, str, str] | None:
        on_branch = commit_of(f"refs/remotes/origin/{plan['branch']}")
        commit = merged if pushed else on_branch if on_branch == tip else None
        if commit is not None:
            found = ci(commit)
            return None if found is None else (found[0], "CI", found[1])
        if "CI" in steps:
            return row("CI")
        has_ci = ask("git", "ls-tree", "--name-only", merged or tip or main, ".github/workflows/")
        return ("waiting", "CI", "after the push") if has_ci else None

    others = [name for name in steps if name not in STEPS]
    found = [row("Implement"), *(row(name) for name in others)]
    folder = worktrees().get(plan["branch"])
    if merged is None and folder is not None and (files := len(uncommitted(folder))):
        found.append(("waiting", "Commit", f"{files} uncommitted file{'s' if files > 1 else ''}"))
    found += [row(name) for name in STEPS[1:4]]
    found.append(merge())
    ci_found = ci_row()
    if ci_found is not None:
        found.append(ci_found)
    shown = [one for one in found if steps.get(one[1], {}).get("state") != "skip"]
    ended = (pushed and (ci_found is None or ci_found[0] == "done")) or (
        merged is None and tip is None
    )
    return shown, ended


def unfinished(plan: dict) -> list[str]:
    """What the plan still lacks before a merge, a step and its note each."""
    found, _ = rows(plan, main_branch())
    left = [one for one in found if one[0] != "done" and one[1] not in ("Merge", "CI")]
    return [f"{name}: {note}" for _, name, note in left]


def table(plan: dict, found: list[tuple[str, str, str]]) -> str:
    def cell(text: str) -> str:
        return " ".join(text.split()).replace("|", "\\|")

    lines = [(cell(name), cell(note)) for _, name, note in found]
    name_width = max(len("Step"), *(len(name) for name, _ in lines))
    note_width = max(3, *(len(note) for _, note in lines))
    title = plan["title"]
    head = f"**{title}**" if title == plan["branch"] else f"**{title}** (`{plan['branch']}`)"
    text = [
        head,
        "",
        f"|    | {'Step':<{name_width}} | {'':<{note_width}} |",
        f"|----|{'-' * (name_width + 2)}|{'-' * (note_width + 2)}|",
    ]
    for (state, _, _), (name, note) in zip(found, lines, strict=True):
        text.append(f"| {ICONS[state]} | {name:<{name_width}} | {note:<{note_width}} |")
    return "\n".join(text)


def newer_standards() -> str | None:
    """The line that says the project's copy of dev-standards is behind."""
    top = ask("git", "rev-parse", "--show-toplevel")
    script = None if top is None else Path(top) / "docs/standards/update.py"
    if script is None or not script.is_file():
        return None
    return ask(sys.executable, str(script), "--check")


def show() -> str:
    known = plans()
    if not known:
        return "No implementation is recorded in this repository."
    offline = ask("git", "remote") and ask("git", "fetch", "-q", "origin") is None
    main = main_branch()
    under_way, last = [], None
    for plan in known:
        # One that ended stays so: only the last of them is worth a look.
        if plan.get("ended") and (last is not None or under_way):
            continue
        found, ended = rows(plan, main)
        if ended != plan.get("ended", False):
            plan["ended"] = ended
            write(plan)
        if not ended:
            under_way.append(table(plan, found))
        elif last is None:
            last = table(plan, found)
    text = "\n\n".join(under_way) or last or ""
    if offline:
        text += "\n\nThe remote gave no answer: the merge is as this machine last saw it."
    return text


def main() -> int:
    # A Windows console's own encoding may lack the icons.
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Keeps where each implementation stands.")
    commands = parser.add_subparsers(dest="command")
    starts = commands.add_parser("start", help="start a plan on the branch")
    starts.add_argument("title")
    runs = commands.add_parser("run", help="run a step's command, and record how it went")
    runs.add_argument("step")
    runs.add_argument("line", nargs=argparse.REMAINDER, metavar="-- command")
    sets = commands.add_parser("set", help="record a step")
    sets.add_argument("step")
    sets.add_argument("state", choices=[*ICONS, "skip"])
    sets.add_argument("note", nargs="?", default="")
    sets.add_argument("--commit", help="the commit it ran on, the branch's last one without it")
    for command in (starts, sets):
        command.add_argument("--branch", help="the plan's branch, the current one without it")
    args = parser.parse_args()
    try:
        if args.command is None:
            print(show())
            if line := newer_standards():
                print(f"\n{line}")
            return 0
        # A command runs on the code of this folder, so `run` takes no other branch.
        branch = getattr(args, "branch", None) or ask("git", "branch", "--show-current")
        if not branch:
            raise Stop("no branch is checked out here: name the plan's with --branch")
        if branch == main_branch().removeprefix("origin/"):
            raise Stop(f"{branch} holds no plan of its own: name the plan's with --branch")
        if args.command == "start":
            start(branch, args.title)
        elif args.command == "run":
            command = args.line[1:] if args.line[:1] == ["--"] else args.line
            if not command:
                raise Stop("name the command after --")
            return run_step(branch, args.step, command)
        else:
            set_step(branch, args.step, args.state, args.note, args.commit)
    except Stop as error:
        print(f"implementation-status: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
