"""Keeps where each implementation stands, and shows it as a table.

    python status.py                            shows the plans under way, or the last one that ended
    python status.py start "<title>"            starts a plan on the current branch
    python status.py set <step> <state> [note]  records a step of the current branch's plan

A state is done, waiting, failed, or skip for a step that does not apply. `--branch` names another
branch than the current one. `set merge done --commit <hash>` names the commit that merged the plan.

The record sits in the repository's git folder: every worktree shares it, and it is never committed.
The branch, the merge and CI are looked up again each time.

It needs git, Python 3.11 or later, and no package. `gh` tells how CI went.
"""

import argparse
import json
import os
import subprocess
import sys
from datetime import UTC, datetime
from pathlib import Path
from urllib.parse import quote

ICONS = {"done": "✅", "waiting": "⏳", "failed": "❌"}
STEPS = ["Implement", "Checks", "Review", "Review style", "Merge", "CI"]
SECONDS = 15


class StatusError(Exception):
    """A reason to stop, for the caller."""


def run(*command: str, stdin: str | None = None) -> str | None:
    """What the command printed, or `None` when it failed."""
    try:
        done = subprocess.run(
            command,
            input=stdin,
            capture_output=True,
            encoding="utf-8",
            errors="replace",
            timeout=SECONDS,
            env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
        )
    except (FileNotFoundError, subprocess.TimeoutExpired):
        return None
    return done.stdout.strip() if done.returncode == 0 else None


def git(*args: str, stdin: str | None = None) -> str | None:
    return run("git", *args, stdin=stdin)


# The records


def folder() -> Path:
    found = git("rev-parse", "--path-format=absolute", "--git-common-dir")
    if found is None:
        raise StatusError("this is no git repository")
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
    start = git("rev-parse", "--verify", "-q", f"refs/heads/{branch}")
    if start is None:
        raise StatusError(f"there is no branch {branch}")
    return {"title": title, "branch": branch, "start": start, "changed": now(), "steps": {}}


def start(branch: str, title: str) -> None:
    for plan in plans():
        if plan.get("ended"):
            record_path(plan["branch"]).unlink(missing_ok=True)
    write(new_plan(branch, title))


def set_step(branch: str, step: str, state: str, note: str, commit: str | None) -> None:
    plan = read(record_path(branch)) or new_plan(branch, branch)
    known = {name.lower(): name for name in STEPS}
    name = known.get(step.lower().replace("-", " "), step)
    if name == "Merge" and state == "done" and commit is None:
        raise StatusError("a merge that is done needs --commit, the commit that holds the plan")
    at = commit or f"refs/heads/{branch}"
    hash_ = git("rev-parse", "--verify", "-q", f"{at}^{{commit}}")
    if hash_ is None:
        # The branch is gone once merged: what comes after, such as the cleanup, has no commit.
        if commit is not None or "Merge" not in plan["steps"]:
            raise StatusError(f"there is no commit {at}")
        hash_ = plan["steps"]["Merge"]["commit"]
    plan["steps"][name] = {"state": state, "note": note, "commit": hash_}
    plan["changed"] = now()
    plan.pop("ended", None)
    write(plan)


# What git and CI say now


def main_branch() -> str:
    found = git("symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD")
    if found is not None:
        return found
    for name in ("origin/main", "origin/master", "main"):
        if git("rev-parse", "--verify", "-q", name) is not None:
            return name
    return "master"


def holds(branch: str, commit: str) -> bool:
    return git("merge-base", "--is-ancestor", commit, branch) is not None


def same_tree(one: str, other: str) -> bool:
    trees = [git("rev-parse", "--verify", "-q", f"{commit}^{{tree}}") for commit in (one, other)]
    return trees[0] is not None and trees[0] == trees[1]


def own_change(main: str, commit: str) -> str | None:
    """What the branch itself changes at `commit`, the same after `main` is merged into it."""
    diff = git("diff", "--no-ext-diff", f"{main}...{commit}")
    patch = None if diff is None else git("patch-id", "--stable", stdin=diff + "\n")
    return None if patch is None else patch.partition(" ")[0]


def uncommitted(branch: str) -> int:
    """How many files the branch's worktree has that are not committed."""
    for block in (git("worktree", "list", "--porcelain") or "").split("\n\n"):
        lines = block.splitlines()
        if f"branch refs/heads/{branch}" in lines:
            status = git("-C", lines[0].removeprefix("worktree "), "status", "--porcelain")
            return len((status or "").splitlines())
    return 0


def ci(commit: str) -> tuple[str, str] | None:
    """How CI went for a pushed commit, or `None` when the project has none."""
    if not git("ls-tree", "--name-only", commit, ".github/workflows/"):
        return None
    shown = run("gh", "run", "list", "--commit", commit, "--json", "workflowName,status,conclusion")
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
    tip = git("rev-parse", "--verify", "-q", f"refs/heads/{plan['branch']}")
    merged = recorded["commit"] if recorded.get("state") == "done" else None
    # Without a record, the built plan's commit in main shows it. The tip alone does not: a new branch
    # that takes main in is there too.
    built = steps.get("Implement", {}).get("commit", plan["start"])
    if merged is None and tip is not None and built != plan["start"] and holds(main, tip):
        merged = tip
    pushed = merged is not None and holds(main, merged)

    def row(name: str) -> tuple[str, str, str]:
        step = steps.get(name)
        if step is None:
            return ("waiting", name, "not known" if merged else "not started")
        state, note = step["state"], step["note"]
        if state == "done" and tip is not None and merged is None:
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
        if missing := int(git("rev-list", "--count", f"{tip}..{main}") or 0):
            note += f"; {missing} new on {main.removeprefix('origin/')}"
        return (state, "Merge", note)

    def ci_row() -> tuple[str, str, str] | None:
        on_branch = git("rev-parse", "--verify", "-q", f"refs/remotes/origin/{plan['branch']}")
        commit = merged if pushed else on_branch if on_branch == tip else None
        if commit is not None:
            found = ci(commit)
            return None if found is None else (found[0], "CI", found[1])
        if "CI" in steps:
            return row("CI")
        has_ci = git("ls-tree", "--name-only", merged or tip or main, ".github/workflows/")
        return ("waiting", "CI", "after the push") if has_ci else None

    others = [name for name in steps if name not in STEPS]
    found = [row("Implement"), *(row(name) for name in others)]
    if merged is None and (files := uncommitted(plan["branch"])):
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
    top = git("rev-parse", "--show-toplevel")
    script = None if top is None else Path(top) / "docs/standards/update.py"
    if script is None or not script.is_file():
        return None
    return run(sys.executable, str(script), "--check")


def show() -> str:
    known = plans()
    if not known:
        return "No implementation is recorded in this repository."
    offline = git("remote") and git("fetch", "-q", "origin") is None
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
    parser = argparse.ArgumentParser(description="Keeps and shows where each implementation stands.")
    commands = parser.add_subparsers(dest="command")
    starts = commands.add_parser("start", help="start a plan on the branch")
    starts.add_argument("title")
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
        branch = args.branch or git("branch", "--show-current")
        if not branch:
            raise StatusError("no branch is checked out here: name the plan's with --branch")
        if branch == main_branch().removeprefix("origin/"):
            raise StatusError(f"{branch} holds no plan of its own: name the plan's with --branch")
        if args.command == "start":
            start(branch, args.title)
        else:
            set_step(branch, args.step, args.state, args.note, args.commit)
    except StatusError as error:
        print(f"implement-status: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
