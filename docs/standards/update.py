"""Copies the standards and the skills of dev-standards into the project it runs in.

    python update.py [ref]      copies a tag, a branch or a full commit hash (main without one)
    python update.py --check    says in one line when main has a newer version

`standards/` goes to `docs/standards/` and `skills/` to `.claude/skills/`. A project that keeps
skills in `.agents/skills/` too, for other agents, gets a link there to each one. A `rustfmt.toml`
at the project's root that is the standard's, a link or a copy, becomes a copy that follows it. The
copy is staged, for the user to commit. `docs/standards/dev-standards.json` keeps what was copied, so that
the next update finds what the project changed since, and removes what dev-standards dropped.

It needs git, Python 3.11 or later, and no package. SPDX-License-Identifier: MIT
"""

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

SOURCE = "https://github.com/Henauxg/dev-standards"
MANIFEST = "docs/standards/dev-standards.json"
FOLDERS = {"standards": "docs/standards", "skills": ".claude/skills"}
LINKS = ".agents/skills"
LINK_MODE = "120000"
# rustfmt reads the root's settings. They are no link: Git on Windows makes none by default.
SETTINGS = "docs/standards/rust/rustfmt.toml"
ROOT_SETTINGS = "rustfmt.toml"
RULES = "docs/standards/develop.md"
CHECK_SECONDS = 10


class UpdateError(Exception):
    """A reason to stop, for the user."""


def git(*args: str, stdin: str | None = None, timeout: float | None = None) -> str:
    try:
        done = subprocess.run(
            ["git", *args],
            # As bytes: in text mode, Windows ends the lines with \r\n, and git takes the \r as part
            # of each path.
            input=None if stdin is None else stdin.encode(),
            capture_output=True,
            timeout=timeout,
            env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
        )
    except FileNotFoundError as error:
        raise UpdateError("git is not installed") from error
    except subprocess.TimeoutExpired as error:
        raise UpdateError(f"git {args[0]} took too long") from error
    if done.returncode != 0:
        raise UpdateError(done.stderr.decode(errors="replace").strip() or f"git {args[0]} failed")
    return done.stdout.decode()


def files_of(commit: str, copied: dict[str, list[str]]) -> dict[str, list[str]]:
    """Each file the project gets, as its path there, with its mode and its blob."""
    files = {}
    for entry in git("ls-tree", "-r", "-z", commit, "--", *FOLDERS).split("\0"):
        if entry:
            about, path = entry.split("\t", 1)
            mode, _, blob = about.split()
            folder, rest = path.split("/", 1)
            files[f"{FOLDERS[folder]}/{rest}"] = [mode, blob]
    if not files:
        raise UpdateError(f"{commit} has no standards or skills")
    if git("ls-files", "--", LINKS):
        files.update(links_to(files))
    if SETTINGS in files and root_settings(copied):
        files[ROOT_SETTINGS] = files[SETTINGS]
    return files


def root_settings(copied: dict[str, list[str]]) -> list[str] | None:
    """The rustfmt settings at the project's root, unless they are its own."""
    found = staged_files([ROOT_SETTINGS]).get(ROOT_SETTINGS)
    link = [LINK_MODE, git("hash-object", "--stdin", stdin=SETTINGS).strip()]
    if ROOT_SETTINGS in copied or found in (link, copied.get(SETTINGS)):
        return found
    return None


def links_to(files: dict[str, list[str]]) -> dict[str, list[str]]:
    links = {}
    for path in files:
        if path.startswith(f"{FOLDERS['skills']}/") and path.endswith("/SKILL.md"):
            skill = path.split("/")[-2]
            # `-w` keeps the link's text in the repository, where the index looks for it.
            blob = git("hash-object", "-w", "--stdin", stdin=f"../../{FOLDERS['skills']}/{skill}")
            links[f"{LINKS}/{skill}"] = [LINK_MODE, blob.strip()]
    return links


def staged_files(places: list[str]) -> dict[str, list[str]]:
    files = {}
    for entry in git("ls-files", "-s", "-z", "--", *places).split("\0"):
        if entry:
            about, path = entry.split("\t", 1)
            mode, blob, _ = about.split()
            files[path] = [mode, blob]
    return files


def places_of(files: dict[str, list[str]]) -> list[str]:
    """What the copy replaces whole: a skill's or a standard's folder, or a file beside them."""
    folders = tuple(f"{folder}/" for folder in (*FOLDERS.values(), LINKS))
    places = set()
    for path in files:
        if path == ROOT_SETTINGS:
            places.add(path)
            continue
        folder = next((folder for folder in folders if path.startswith(folder)), None)
        if folder is None:
            raise UpdateError(f"{MANIFEST} names {path}, which is no copy")
        places.add(folder + path.removeprefix(folder).split("/", 1)[0])
    return sorted(places)


def read_manifest() -> dict | None:
    try:
        return json.loads(Path(MANIFEST).read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None
    except json.JSONDecodeError as error:
        raise UpdateError(f"{MANIFEST} cannot be read: {error}") from error


def update(source: str, ref: str, force: bool) -> str:
    git("fetch", "-q", "--no-tags", source, ref)
    commit = git("rev-parse", "FETCH_HEAD^{commit}").strip()
    manifest = read_manifest()
    copied = manifest["files"] if manifest else {}
    files = files_of(commit, copied)
    places = places_of({**copied, **files})
    if not force:
        if changed := git("status", "--porcelain", "--", *places, MANIFEST).rstrip():
            raise UpdateError(
                f"These copies have uncommitted changes. Commit or restore them first:\n{changed}"
            )
        staged = staged_files(places)
        # A file the project added itself is no edit when it is what the copy would put there. The
        # root's settings are in `files` only when they are the standard's.
        expected = copied | {
            path: staged[path]
            for path in (files.keys() - copied.keys()) & staged.keys()
            if path == ROOT_SETTINGS or staged[path] == files[path]
        }
        if copied and staged != expected:
            edited = {path for path, _ in _items(staged) ^ _items(expected)}
            raise UpdateError(
                "The project changed these copies, and an update would undo that. Make the change "
                "in dev-standards, or pass --force to drop it:\n" + "\n".join(sorted(edited))
            )
    shown = git("log", "-1", "--format=%h (%s)", commit).strip()
    if files == copied and staged_files(places) == files:
        return f"Already the same as dev-standards {shown}."

    git("rm", "-r", "-q", "-f", "--ignore-unmatch", "--", *places)
    entries = "".join(f"{mode} {blob}\t{path}\n" for path, (mode, blob) in files.items())
    git("update-index", "--add", "--index-info", stdin=entries)
    git("checkout-index", "-f", "-z", "--stdin", stdin="\0".join(files))
    text = json.dumps({"commit": commit, "files": files}, indent=2)
    # A blob a line, for a short file with a readable diff.
    for mode, blob in files.values():
        text = text.replace(f'[\n      "{mode}",\n      "{blob}"\n    ]', f'["{mode}", "{blob}"]')
    Path(MANIFEST).write_text(text + "\n", encoding="utf-8", newline="\n")
    git("add", "--", MANIFEST)
    return f"Copied dev-standards {shown}. Commit it."


def _items(files: dict[str, list[str]]) -> set[tuple[str, tuple[str, ...]]]:
    return {(path, tuple(about)) for path, about in files.items()}


def check(source: str) -> str:
    """The line that says main has something newer, or nothing."""
    manifest = read_manifest()
    if manifest is None:
        return ""
    found = git("ls-remote", source, "refs/heads/main", timeout=CHECK_SECONDS).split()
    if not found:
        raise UpdateError(f"{source} has no main branch")
    copied = manifest["files"]
    root = root_settings(copied)
    # A script that did not know the root's settings leaves the link after it copied this one.
    linked = root is not None and root[0] == LINK_MODE and ROOT_SETTINGS not in copied
    if found[0] == manifest["commit"] and not linked:
        return ""
    if root is not None:
        copied = {ROOT_SETTINGS: root} | copied
    # Other files of the repository change too: only the copied ones count.
    fetch = ("fetch", "-q", "--no-tags", "--no-write-fetch-head")
    git(*fetch, source, found[0], timeout=CHECK_SECONDS)
    files = files_of(found[0], copied)
    changed = {path for path, _ in _items(files) ^ _items(copied)}
    if not changed:
        return ""
    names = ", ".join(place.rsplit("/", 1)[-1] for place in places_of(dict.fromkeys(changed, [])))
    return f"dev-standards has a newer version ({names}). Update: python docs/standards/update.py"


def reminder() -> str:
    """What to add for agents to read the rules, when neither file they start from names them."""
    if not Path(RULES).exists():
        return ""
    for name in ("AGENTS.md", "CLAUDE.md"):
        try:
            if RULES in Path(name).read_text(encoding="utf-8", errors="replace"):
                return ""
        except FileNotFoundError:
            pass
    return (
        "\nAgents do not read the shared rules yet. Add this line at the top of AGENTS.md:\n"
        f"Before anything else, read @{RULES} and follow it."
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Copies dev-standards into this project, staged.")
    parser.add_argument("ref", nargs="?", default="main", help="tag, branch or full commit hash")
    parser.add_argument("--check", action="store_true", help="only say when main is newer")
    parser.add_argument("--force", action="store_true", help="drop the project's own changes")
    parser.add_argument("--source", default=SOURCE, help="another repository to copy from")
    args = parser.parse_args()
    try:
        os.chdir(git("rev-parse", "--show-toplevel").strip())
        if args.check:
            said = check(args.source)
        else:
            said = update(args.source, args.ref, args.force) + reminder()
    except UpdateError as error:
        print(f"dev-standards: {error}", file=sys.stderr)
        return 1
    if said:
        print(said)
    return 0


if __name__ == "__main__":
    sys.exit(main())
