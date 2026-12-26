"""Says what a review covers: the files that changed, the crates they are part of, and the crates
that depend on those.

    python scope.py [target]

The target is what `/review` takes: nothing for the current branch, with what is not committed; a
pull request's number or URL; a path, for all of its files; a branch; or a range, such as `a..b`.

A crate also counts when it embeds a file under review, with `include_str!` and the like. What stays
unseen: files that git ignores, and what a crate meets only as it runs or in its build script, such
as a file it opens, a program it starts or a message it receives.
"""

import argparse
import json
import re
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import assert_never

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shared"))

from commands import (  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
    Commit,
    Stop,
    ask,
    commit_of,
    main_branch,
    need,
    print_utf8,
)

PULL_REQUEST = re.compile(r"(?:https?://\S+/pull/)?#?(\d+)(?:/\S*)?")
# `git diff --numstat` gives a file's two counts and its path. A moved file's paths come after.
COUNT_TABS = 2
# What a crate takes in as it compiles, by its path from the file or from the crate's folder.
EMBEDDED = re.compile(
    r"(?:\binclude(?:_str|_bytes)?!\s*[(\[{]\s*|#\[path\s*=\s*)"
    r"(concat!\s*\(\s*env!\s*\(\s*\"CARGO_MANIFEST_DIR\"\s*\)\s*,\s*)?\"([^\"]+)\""
)
TOOLCHAIN = frozenset({"Cargo.lock", "rust-toolchain", "rust-toolchain.toml"})


class State(Enum):
    ADDED = "added"
    CHANGED = "changed"
    DELETED = "deleted"
    UNTRACKED = "untracked"
    # Under review as a whole, not for its changes.
    WHOLE = "whole"


# By git's letter. Any other one, such as for a new type, is a change.
STATES: Mapping[str, State] = {"A": State.ADDED, "D": State.DELETED}


@dataclass(frozen=True)
class File:
    path: str
    state: State
    # How many lines are new or changed.
    added: int = 0


@dataclass(frozen=True)
class Moved:
    """A file that git found under another path."""

    path: str
    old: str
    copied: bool
    added: int


@dataclass(frozen=True)
class Crate:
    name: str
    folder: Path


@dataclass(frozen=True)
class Changes:
    # The command that shows them.
    diff: str
    # The commit under review, or `None` for the files as they are in this folder.
    head: Commit | None


@dataclass(frozen=True)
class Target:
    title: str
    # `None` for a path, whose files are under review as a whole.
    changes: Changes | None
    files: tuple[File | Moved, ...]


@dataclass(frozen=True)
class Scope:
    target: Target
    crates: tuple[Crate, ...]
    dependents: tuple[Crate, ...]
    # The files under review that every crate below them builds with.
    everywhere: tuple[str, ...]
    # The manifests that cargo could not read, whose crates may be missing.
    unread: tuple[str, ...]


def find(target: str | None) -> Scope:
    root = Path(need("git", "rev-parse", "--show-toplevel")).resolve()
    return with_crates(files_under_review(target, root), root)


# The files


def files_under_review(target: str | None, root: Path) -> Target:
    if target is None:
        main = main_branch()
        base = common("HEAD", main)
        files = (*changed_files(root, base), *untracked(root))
        changes = Changes(f"git diff {base[:12]}", None)
        return Target(f"The current branch since {main}", changes, files)
    if Path(target).exists():
        return Target(f"All of {target}", None, all_of(target, root))
    if pull_request := PULL_REQUEST.fullmatch(target):
        return of_pull_request(pull_request[1], root)
    if ".." in target:
        old, dots, new = target.partition("..." if "..." in target else "..")
        base, head = existing(old or "HEAD"), existing(new or "HEAD")
        if dots == "...":
            base = common(base, head)
        return between(target, base, head, root)
    head = existing(target)
    main = main_branch()
    return between(f"{target} since {main}", common(main, head), head, root)


def common(one: str, other: str) -> Commit:
    """The last commit that both have."""
    return Commit(need("git", "merge-base", one, other))


def existing(name: str) -> Commit:
    commit = commit_of(name)
    if commit is None:
        raise Stop(f"{name} is no path, pull request, branch or commit")
    return commit


def between(title: str, base: Commit, head: Commit, root: Path) -> Target:
    changes = Changes(f"git diff {base[:12]} {head[:12]}", head)
    return Target(title, changes, changed_files(root, base, head))


def of_pull_request(number: str, root: Path) -> Target:
    match json.loads(need("gh", "pr", "view", number, "--json", "baseRefName,title")):
        case {"baseRefName": str(base), "title": str(name)}:
            pass
        case about:
            raise Stop(f"gh said nothing readable of pull request {number}: {about}")
    need("git", "fetch", "-q", "origin", base)
    main = need("git", "rev-parse", "FETCH_HEAD")
    need("git", "fetch", "-q", "origin", f"pull/{number}/head")
    head = Commit(need("git", "rev-parse", "FETCH_HEAD"))
    title = f"Pull request {number}, {name}"
    return between(title, common(main, head), head, root)


def changed_files(root: Path, *commits: Commit) -> tuple[File | Moved, ...]:
    diff = ("git", "diff", "--no-ext-diff", "-M", "-z")
    # Both lists hold the same files, in the same order.
    counts = [
        entry.split("\t")[0]
        for entry in need(*diff, "--numstat", *commits, cwd=root).split("\0")
        if entry.count("\t") >= COUNT_TABS
    ]
    files: list[File | Moved] = []
    entries = iter(need(*diff, "--name-status", *commits, cwd=root).split("\0"))
    states = (state for state in entries if state)
    for state, count in zip(states, counts, strict=True):
        path = next(entries)
        added = int(count) if count.isdigit() else 0  # A binary file has no lines.
        if state[0] in "RC":
            files.append(Moved(next(entries), old=path, copied=state[0] == "C", added=added))
        else:
            files.append(File(path, STATES.get(state[0], State.CHANGED), added))
    return tuple(files)


def untracked(root: Path) -> tuple[File, ...]:
    found = need("git", "ls-files", "--others", "--exclude-standard", "-z", cwd=root)
    return tuple(File(path, State.UNTRACKED) for path in found.split("\0") if path)


def all_of(target: str, root: Path) -> tuple[File, ...]:
    found = need(
        "git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--full-name", target
    )
    paths = sorted({path for path in found.split("\0") if path and (root / path).exists()})
    return tuple(File(path, State.WHOLE) for path in paths)


# The crates


def with_crates(target: Target, root: Path) -> Scope:
    found = read_crates(root)
    known = found.known
    paths = {root / file.path for file in target.files}
    paths |= {root / file.old for file in target.files if isinstance(file, Moved)}
    holding = {folder for path in paths if (folder := crate_of(path, known)) is not None}
    touched = holding | embedding(paths, known, root)

    # Those that depend on them, straight or through others.
    reached = set(touched)
    while new := {folder for folder, on in found.needs.items() if on & reached} - reached:
        reached |= new
    everywhere = sorted(
        path.relative_to(root).as_posix() for path in paths if is_for_every_crate(path, known)
    )
    dependents = by_name(reached - touched, known)
    return Scope(target, by_name(touched, known), dependents, tuple(everywhere), found.unread)


def is_for_every_crate(path: Path, known: Mapping[Path, Crate]) -> bool:
    if path.name == "Cargo.toml":
        # A workspace's own manifest, which is no crate's.
        return path.parent not in known
    return path.name in TOOLCHAIN or path.parts[-2:] == (".cargo", "config.toml")


def by_name(folders: set[Path], known: Mapping[Path, Crate]) -> tuple[Crate, ...]:
    return tuple(sorted((known[folder] for folder in folders), key=lambda crate: crate.name))


def crate_of(path: Path, known: Mapping[Path, Crate]) -> Path | None:
    """The folder of the crate the file is in."""
    return next((folder for folder in path.parents if folder in known), None)


def listed(root: Path, *patterns: str) -> list[Path]:
    """The repository's files, new ones included."""
    command = ("git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--")
    found = need(*command, *patterns, cwd=root).split("\0")
    return sorted({root / path for path in found if path and (root / path).is_file()})


@dataclass(frozen=True)
class Package:
    name: str
    folder: Path
    # The folders of the local crates it depends on.
    needs: frozenset[Path]


def packages(metadata: str) -> list[Package]:
    """The packages in what `cargo metadata` printed."""
    match json.loads(metadata):
        case {"packages": [*found]}:
            return [package_from(about) for about in found]
        case _:
            raise Stop("cargo metadata listed no packages")


def package_from(about: object) -> Package:
    match about:
        case {"name": str(name), "manifest_path": str(manifest), "dependencies": [*needs]}:
            local = frozenset(path for need in needs if (path := local_path(need)) is not None)
            return Package(name, Path(manifest).parent.resolve(), local)
        case _:
            raise Stop(f"cargo metadata listed a package that cannot be read: {about}")


def local_path(dependency: object) -> Path | None:
    match dependency:
        case {"path": str(path)}:
            return Path(path).resolve()
        case _:
            return None


@dataclass(frozen=True)
class Crates:
    # Every crate, by its folder.
    known: Mapping[Path, Crate]
    # The folders of the local crates that each one depends on.
    needs: Mapping[Path, frozenset[Path]]
    # The manifests that cargo could not read.
    unread: tuple[str, ...]


def read_crates(root: Path) -> Crates:
    """The crates of the repository, which may hold several workspaces."""
    known: dict[Path, Crate] = {}
    needs: dict[Path, frozenset[Path]] = {}
    unread = []
    command = ("cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path")
    # A workspace's own manifest comes before those of its crates, which are known by then.
    for manifest in sorted(listed(root, "*Cargo.toml"), key=lambda path: len(path.parts)):
        if manifest.name != "Cargo.toml" or manifest.parent in known:
            continue
        said = ask(*command, str(manifest))
        if said is None:
            unread.append(manifest.relative_to(root).as_posix())
            continue
        for package in packages(said):
            known[package.folder] = Crate(package.name, package.folder)
            needs[package.folder] = package.needs
    return Crates(known, needs, tuple(unread))


def embedding(paths: set[Path], known: Mapping[Path, Crate], root: Path) -> set[Path]:
    """The folders of the crates whose code embeds one of the files."""
    found = set()
    for source in listed(root, "*.rs"):
        code = source.read_text(encoding="utf-8", errors="replace")
        for from_crate, path in EMBEDDED.findall(code):
            crate = crate_of(source, known)
            start = crate if from_crate else source.parent
            if start is None or crate is None:
                continue
            if (start / path.lstrip("/")).resolve() in paths:
                found.add(crate)
    return found


# The text


def describe(scope: Scope) -> str:
    target, files = scope.target, scope.target.files
    said = [f"{target.title}: {len(files)} file{'' if len(files) == 1 else 's'}"]
    if target.changes is not None:
        said.append(f"The changes: {target.changes.diff}")
        head = target.changes.head
        if head is not None and head != commit_of("HEAD"):
            said.append(
                f"Not what this folder holds: check out {head[:12]} to build it. The crates below "
                "are read from this folder."
            )
    said += ["", "Files:"]
    for file in files:
        match file:
            case File():
                how = file.state.value
            case Moved():
                how = f"{'copied' if file.copied else 'renamed'} from {file.old}"
            case _:
                assert_never(file)
        lines = f", {file.added} new or changed line{'' if file.added == 1 else 's'}"
        said.append(f"- {file.path} ({how}{lines if file.added else ''})")
    for title, crates in (("Crates", scope.crates), ("Depend on them", scope.dependents)):
        if crates:
            said += ["", f"{title}: {', '.join(crate.name for crate in crates)}"]
    if scope.everywhere:
        said += ["", f"Every crate below it builds with {', '.join(scope.everywhere)}"]
    if scope.unread:
        said += ["", f"Cargo cannot read {', '.join(scope.unread)}: look for its crates by hand"]
    return "\n".join(said)


def main() -> int:
    print_utf8()
    parser = argparse.ArgumentParser(description="Says what a review covers.")
    parser.add_argument("target", nargs="?", help="a pull request, a path, a branch or a range")
    args = parser.parse_args()
    try:
        print(describe(find(args.target)))
    except Stop as reason:
        print(f"scope: {reason}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
