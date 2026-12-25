"""Squash-merges a finished branch into the default branch, pushes it, and cleans up.

    python merge.py <branch> [-F <message file, or - for the input>] [--unfinished]

`merge_loop.py` runs the checks first, and starts again when the default branch moved meanwhile.

It stops before it changes anything when the branch is not ready: uncommitted files, commits of the
default branch it lacks, or a step that `/implementation-status` does not show as done
(`--unfinished` merges all the same). The push comes first: refused, it leaves everything as it was.

The message is the branch's own when it has a single commit. With several, give one with `-F`.
"""

import argparse
import os
import sys
from pathlib import Path

sys.dont_write_bytecode = True
for sibling in ("shared", "implementation-status"):
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / sibling))

import implementation_status as status  # noqa: E402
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

PUSH_SECONDS = 600


def ready(branch: str, main: str, unfinished: bool) -> None:
    """Stops with the first reason why the branch cannot be merged now."""
    name = main.removeprefix("origin/")
    tip = commit_of(f"refs/heads/{branch}")
    if tip is None or branch == name:
        raise Stop(f"there is no branch {branch} to merge into {name}")
    folders = worktrees()
    for one in (branch, name):
        if one in folders and (files := uncommitted(folders[one])):
            raise Stop(f"{folders[one]} has uncommitted files:\n" + "\n".join(files))
    if commit_of(f"refs/heads/{name}") and not holds(main, f"refs/heads/{name}"):
        raise Stop(f"the local {name} has commits that are not pushed")
    if behind := int(need("git", "rev-list", "--count", f"{tip}..{main}")):
        raise Stop(
            f"{main} has {behind} commit(s) the branch lacks: merge it into {branch}, then run the "
            "checks again"
        )
    if ask("git", "diff", "--quiet", main, tip) is not None:
        raise Stop(f"{branch} changes nothing")
    plan = status.read(status.record_path(branch))
    if plan is not None and not unfinished and (left := status.unfinished(plan)):
        raise Stop("not every step is done:\n" + "\n".join(left))


def message(branch: str, main: str, file: str | None) -> str:
    if file is not None:
        try:
            text = (sys.stdin.buffer.read() if file == "-" else Path(file).read_bytes()).decode()
        except (OSError, UnicodeDecodeError) as error:
            raise Stop(f"the message cannot be read: {error}") from error
    else:
        commits = need("git", "rev-list", "--no-merges", f"{main}..{branch}").split()
        if len(commits) != 1:
            raise Stop(f"the branch has {len(commits)} commits: give the merge's message with -F")
        text = need("git", "log", "-1", "--format=%B", commits[0])
    if not text.strip():
        raise Stop("the message is empty")
    return text.strip() + "\n"


def push_squashed(branch: str, main: str, text: str) -> str:
    """The branch as one commit on top of the default branch, pushed.

    The branch holds all of the default branch, so its files are the merge's: the commit is made
    from them, without touching a checkout."""
    signed = ask("git", "config", "--type=bool", "commit.gpgsign") == "true"
    sign = ["-S"] if signed else []
    commit = need("git", "commit-tree", f"{branch}^{{tree}}", "-p", main, *sign, stdin=text)
    target = f"{commit}:refs/heads/{main.removeprefix('origin/')}"
    need("git", "push", "-q", "origin", target, seconds=PUSH_SECONDS)
    return commit


def clean_up(
    branch: str, name: str, commit: str, first: Path, folders: dict[str, Path]
) -> list[str]:
    """Moves the local default branch on, and removes the branch and its worktree. Returns what
    could not be done: the merge is pushed by then, so nothing here stops it.

    `first` is the repository's own folder, which git never removes."""
    left = []

    def attempt(*command: str, cwd: Path | None = None) -> bool:
        try:
            need(*command, cwd=cwd)
        except Stop as reason:
            left.append(str(reason))
            return False
        return True

    # The folder this process is in may go.
    os.chdir(first)
    if name in folders:
        attempt("git", "merge", "-q", "--ff-only", commit, cwd=folders[name])
    else:
        attempt("git", "fetch", "-q", ".", f"{commit}:refs/heads/{name}")
    home = folders.get(branch)
    if home == first:
        gone = attempt("git", "switch", "-q", name)
    else:
        gone = home is None or attempt("git", "worktree", "remove", str(home))
    if gone:
        attempt("git", "branch", "-q", "-D", branch)
    return left


def merge(branch: str, file: str | None, unfinished: bool, text: str | None = None) -> str:
    """`text` is the message, for a caller that read it already."""
    need("git", "fetch", "-q", "origin")
    main = main_branch()
    if not main.startswith("origin/"):
        raise Stop("origin has no default branch")
    name = main.removeprefix("origin/")
    ready(branch, main, unfinished)
    on_remote = commit_of(f"refs/remotes/origin/{branch}") is not None
    first = Path(need("git", "worktree", "list", "--porcelain").splitlines()[0].split(" ", 1)[1])
    folders = worktrees()
    commit = push_squashed(branch, main, text or message(branch, main, file))
    if status.read(status.record_path(branch)) is not None:
        status.set_step(branch, "merge", "done", "", commit)
    left = clean_up(branch, name, commit, first, folders)
    if on_remote:
        left.append(f"origin still has the branch {branch}")
    said = [f"Merged {branch} into {name} as {commit[:8]}, and pushed it."]
    if left:
        said += ["Left to do by hand:", *(f"- {one}" for one in left)]
    else:
        said.append("Removed the branch and its worktree.")
    return "\n".join(said)


def main() -> int:
    parser = argparse.ArgumentParser(description="Squash-merges a branch, pushes and cleans up.")
    parser.add_argument("branch")
    parser.add_argument("-F", "--file", help="the commit's message, - to read it from the input")
    parser.add_argument("--unfinished", action="store_true", help="merge with steps not done")
    args = parser.parse_args()
    here = Path.cwd()
    try:
        print(merge(args.branch, args.file, args.unfinished))
    except Stop as reason:
        print(f"merge: {reason}", file=sys.stderr)
        return 1
    if not here.exists():
        print(f"This shell's folder, {here}, is gone: move to another one.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
