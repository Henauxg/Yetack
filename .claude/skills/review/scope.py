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
from dataclasses import dataclass, field
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shared"))

from commands import Stop, ask, commit_of, main_branch, need  # noqa: E402

PULL_REQUEST = re.compile(r"(?:https?://\S+/pull/)?#?(\d+)(?:/\S*)?")
# What a crate takes in as it compiles, by its path from the file or from the crate's folder.
EMBEDDED = re.compile(
    r"(?:\binclude(?:_str|_bytes)?!\s*[(\[{]\s*|#\[path\s*=\s*)"
    r"(concat!\s*\(\s*env!\s*\(\s*\"CARGO_MANIFEST_DIR\"\s*\)\s*,\s*)?\"([^\"]+)\""
)
TOOLCHAIN = {"Cargo.lock", "rust-toolchain", "rust-toolchain.toml"}
STATES = {"A": "added", "D": "deleted", "R": "renamed", "C": "copied"}


@dataclass
class File:
    path: str
    state: str
    # How many lines are new or changed.
    added: int = 0
    # Where a renamed file was.
    old: str | None = None

    @property
    def paths(self) -> list[str]:
        return [self.path] if self.old is None else [self.path, self.old]


@dataclass(frozen=True)
class Crate:
    name: str
    folder: Path


@dataclass
class Scope:
    title: str
    # How to read the changes, for a target that has any.
    diff: str | None
    # The commit under review, or `None` for the files as they are in this folder.
    head: str | None
    files: list[File]
    crates: list[Crate] = field(default_factory=list)
    dependents: list[Crate] = field(default_factory=list)
    # The files under review that every crate below them builds with.
    everywhere: list[str] = field(default_factory=list)
    # The manifests that cargo could not read, whose crates may be missing.
    unread: list[str] = field(default_factory=list)


def find(target: str | None) -> Scope:
    root = Path(need("git", "rev-parse", "--show-toplevel")).resolve()
    scope = files_under_review(target, root)
    add_crates(scope, root)
    return scope


# The files


def files_under_review(target: str | None, root: Path) -> Scope:
    if target is None:
        main = main_branch()
        base = need("git", "merge-base", "HEAD", main)
        files = changes(root, base) + untracked(root)
        return Scope(f"The current branch since {main}", f"git diff {base[:12]}", None, files)
    if Path(target).exists():
        return Scope(f"All of {target}", None, None, all_of(target, root))
    if pull_request := PULL_REQUEST.fullmatch(target):
        return of_pull_request(pull_request[1], root)
    if ".." in target:
        old, dots, new = target.partition("..." if "..." in target else "..")
        base, head = existing(old or "HEAD"), existing(new or "HEAD")
        if dots == "...":
            base = need("git", "merge-base", base, head)
        return between(target, base, head, root)
    head = existing(target)
    main = main_branch()
    return between(f"{target} since {main}", need("git", "merge-base", main, head), head, root)


def existing(name: str) -> str:
    commit = commit_of(name)
    if commit is None:
        raise Stop(f"{name} is no path, pull request, branch or commit")
    return commit


def between(title: str, base: str, head: str, root: Path) -> Scope:
    diff = f"git diff {base[:12]} {head[:12]}"
    return Scope(title, diff, head, changes(root, base, head))


def of_pull_request(number: str, root: Path) -> Scope:
    about = json.loads(need("gh", "pr", "view", number, "--json", "baseRefName,title"))
    need("git", "fetch", "-q", "origin", about["baseRefName"])
    main = need("git", "rev-parse", "FETCH_HEAD")
    need("git", "fetch", "-q", "origin", f"pull/{number}/head")
    head = need("git", "rev-parse", "FETCH_HEAD")
    title = f"Pull request {number}, {about['title']}"
    return between(title, need("git", "merge-base", main, head), head, root)


def changes(root: Path, *commits: str) -> list[File]:
    diff = ("git", "diff", "--no-ext-diff", "-M", "-z")
    files = []
    entries = iter(need(*diff, "--name-status", *commits, cwd=root).split("\0"))
    for state in entries:
        if state:
            path, old = next(entries), None
            if state[0] in "RC":
                path, old = next(entries), path
            files.append(File(path, STATES.get(state[0], "changed"), old=old))
    # Both lists hold the same files, in the same order.
    counts = [
        entry.split("\t")[0]
        for entry in need(*diff, "--numstat", *commits, cwd=root).split("\0")
        if entry.count("\t") >= 2
    ]
    for file, count in zip(files, counts, strict=True):
        file.added = int(count) if count.isdigit() else 0  # A binary file has no lines.
    return files


def untracked(root: Path) -> list[File]:
    found = need("git", "ls-files", "--others", "--exclude-standard", "-z", cwd=root)
    return [File(path, "untracked") for path in found.split("\0") if path]


def all_of(target: str, root: Path) -> list[File]:
    found = need(
        "git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--full-name", target
    )
    paths = sorted({path for path in found.split("\0") if path and (root / path).exists()})
    return [File(path, "whole") for path in paths]


# The crates


def add_crates(scope: Scope, root: Path) -> None:
    known, needs, scope.unread = read_crates(root)
    paths = {root / path for file in scope.files for path in file.paths}
    touched = {crate_of(path, known) for path in paths} | embedding(paths, known, root)
    touched.discard(None)

    # Those that depend on them, straight or through others.
    reached = set(touched)
    while new := {folder for folder, on in needs.items() if on & reached} - reached:
        reached |= new
    scope.crates = by_name(touched, known)
    scope.dependents = by_name(reached - touched, known)

    scope.everywhere = sorted(
        path.relative_to(root).as_posix() for path in paths if is_for_every_crate(path, known)
    )


def is_for_every_crate(path: Path, known: dict[Path, Crate]) -> bool:
    if path.name == "Cargo.toml":
        # A workspace's own manifest, which is no crate's.
        return path.parent not in known
    return path.name in TOOLCHAIN or path.parts[-2:] == (".cargo", "config.toml")


def by_name(folders: set[Path], known: dict[Path, Crate]) -> list[Crate]:
    return sorted((known[folder] for folder in folders), key=lambda crate: crate.name)


def crate_of(path: Path, known: dict[Path, Crate]) -> Path | None:
    """The folder of the crate the file is in."""
    return next((folder for folder in path.parents if folder in known), None)


def listed(root: Path, *patterns: str) -> list[Path]:
    """The repository's files, new ones included."""
    command = ("git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--")
    found = need(*command, *patterns, cwd=root).split("\0")
    return sorted({root / path for path in found if path and (root / path).is_file()})


def read_crates(root: Path) -> tuple[dict[Path, Crate], dict[Path, set[Path]], list[str]]:
    """Every crate by its folder, the local crates each depends on, and the manifests that cargo
    could not read. A repository may hold several workspaces."""
    known: dict[Path, Crate] = {}
    needs: dict[Path, set[Path]] = {}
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
        for package in json.loads(said)["packages"]:
            folder = Path(package["manifest_path"]).parent.resolve()
            known[folder] = Crate(package["name"], folder)
            local = (on["path"] for on in package["dependencies"] if on.get("path"))
            needs[folder] = {Path(path).resolve() for path in local}
    return known, needs, unread


def embedding(paths: set[Path], known: dict[Path, Crate], root: Path) -> set[Path | None]:
    """The folders of the crates whose code embeds one of the files."""
    found = set()
    for source in listed(root, "*.rs"):
        code = source.read_text(encoding="utf-8", errors="replace")
        for from_crate, path in EMBEDDED.findall(code):
            crate = crate_of(source, known)
            start = crate if from_crate else source.parent
            if start is not None and (start / path.lstrip("/")).resolve() in paths:
                found.add(crate)
    return found


# The text


def describe(scope: Scope) -> str:
    said = [f"{scope.title}: {len(scope.files)} file{'' if len(scope.files) == 1 else 's'}"]
    if scope.diff is not None:
        said.append(f"The changes: {scope.diff}")
    if scope.head is not None and scope.head != commit_of("HEAD"):
        said.append(
            f"Not what this folder holds: check out {scope.head[:12]} to build it. The crates "
            "below are read from this folder."
        )
    said += ["", "Files:"]
    for file in scope.files:
        moved = f" from {file.old}" if file.old else ""
        lines = f", {file.added} new or changed line{'' if file.added == 1 else 's'}"
        said.append(f"- {file.path} ({file.state}{moved}{lines if file.added else ''})")
    for title, crates in (("Crates", scope.crates), ("Depend on them", scope.dependents)):
        if crates:
            said += ["", f"{title}: {', '.join(crate.name for crate in crates)}"]
    if scope.everywhere:
        said += ["", f"Every crate below it builds with {', '.join(scope.everywhere)}"]
    if scope.unread:
        said += ["", f"Cargo cannot read {', '.join(scope.unread)}: look for its crates by hand"]
    return "\n".join(said)


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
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
