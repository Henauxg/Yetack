"""Copies the standards and the skills of dev-standards into the project it runs in.

    python update.py [ref]      copies a tag, a branch or a full commit hash (main without one)
    python update.py --check    says when main has a newer version, and changes nothing

`standards/` goes to `docs/standards/` and `skills/` to `.claude/skills/`. A project that keeps
skills in `.agents/skills/` too, for other agents, gets a link there to each one. A `rustfmt.toml`
at the project's root that is the standard's, a link or a copy, becomes a copy that follows it. The
copy is staged, for the user to commit. `docs/standards/dev-standards.json` keeps what was copied,
so that the next update finds what the project changed since, and removes what dev-standards
dropped.

It also prints suggestions for a few things that the project's setup lacks.
`docs/dev-standards-declined.toml` lists the suggestions that the user declined, one per line, as a
name and a reason. The script does not print those. A line without a reason has no effect.

It needs git, Python 3.11 or later, and no package. SPDX-License-Identifier: MIT
"""

import argparse
import io
import json
import os
import re
import subprocess
import sys
import tomllib
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import NewType

SOURCE = "https://github.com/Henauxg/dev-standards"
MANIFEST = "docs/standards/dev-standards.json"
DECLINED = "docs/dev-standards-declined.toml"
FOLDERS: Mapping[str, str] = {"standards": "docs/standards", "skills": ".claude/skills"}
LINKS = ".agents/skills"
LINK_MODE = "120000"
# rustfmt reads the root's settings. They are no link: Git on Windows makes none by default.
SETTINGS = "docs/standards/rust/rustfmt.toml"
ROOT_SETTINGS = "rustfmt.toml"
RULES = "docs/standards/develop.md"
PYTHON_RECIPES = "docs/standards/just/python.just"
RUST_RECIPES = "docs/standards/just/rust.just"
CLIPPY_LINTS = "docs/standards/rust/lints.txt"
CARGO_SETTINGS = "docs/standards/rust/cargo_config.toml"
HACK_SCRIPT = "docs/standards/rust/workspace_hack.py"
HACK_SETTINGS = ".config/hakari.toml"
HACK_CHECK = "check-workspace-hack"
SECONDS = 60
FETCH_SECONDS = 600
CHECK_SECONDS = 10

Commit = NewType("Commit", str)


class UpdateError(Exception):
    """A reason to stop, for the user."""


@dataclass(frozen=True)
class Entry:
    """A file as git's index has it."""

    mode: str
    blob: str


# Each file by its path, as git writes it.
Files = Mapping[str, Entry]


@dataclass(frozen=True)
class Manifest:
    commit: Commit
    files: Files


def git(*args: str, stdin: str | None = None, timeout: float = SECONDS) -> str:
    try:
        done = subprocess.run(
            ["git", *args],
            check=False,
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


def files_of(commit: Commit, copied: Files) -> Files:
    """Each file the project gets, by its path there."""
    files: dict[str, Entry] = {}
    for entry in git("ls-tree", "-r", "-z", commit, "--", *FOLDERS).split("\0"):
        if entry:
            about, path = entry.split("\t", 1)
            mode, _, blob = about.split()
            folder, rest = path.split("/", 1)
            files[f"{FOLDERS[folder]}/{rest}"] = Entry(mode, blob)
    if not files:
        raise UpdateError(f"{commit} has no standards or skills")
    if git("ls-files", "--", LINKS):
        files.update(links_to(files))
    if SETTINGS in files and root_settings(copied) is not None:
        files[ROOT_SETTINGS] = files[SETTINGS]
    return files


def root_settings(copied: Files) -> Entry | None:
    """The rustfmt settings at the project's root, unless they are its own."""
    found = staged_files([ROOT_SETTINGS]).get(ROOT_SETTINGS)
    link = Entry(LINK_MODE, git("hash-object", "--stdin", stdin=SETTINGS).strip())
    if ROOT_SETTINGS in copied or found in (link, copied.get(SETTINGS)):
        return found
    return None


def links_to(files: Files) -> Files:
    links = {}
    for path in files:
        if path.startswith(f"{FOLDERS['skills']}/") and path.endswith("/SKILL.md"):
            skill = path.split("/")[-2]
            # `-w` keeps the link's text in the repository, where the index looks for it.
            blob = git("hash-object", "-w", "--stdin", stdin=f"../../{FOLDERS['skills']}/{skill}")
            links[f"{LINKS}/{skill}"] = Entry(LINK_MODE, blob.strip())
    return links


def staged_files(places: list[str]) -> Files:
    files = {}
    for entry in git("ls-files", "-s", "-z", "--", *places).split("\0"):
        if entry:
            about, path = entry.split("\t", 1)
            mode, blob, _ = about.split()
            files[path] = Entry(mode, blob)
    return files


def places_of(paths: Iterable[str]) -> list[str]:
    """What the copy replaces whole: a skill's or a standard's folder, or a file beside them."""
    folders = tuple(f"{folder}/" for folder in (*FOLDERS.values(), LINKS))
    places = set()
    for path in paths:
        if path == ROOT_SETTINGS:
            places.add(path)
            continue
        folder = next((folder for folder in folders if path.startswith(folder)), None)
        if folder is None:
            raise UpdateError(f"{MANIFEST} names {path}, which is no copy")
        places.add(folder + path.removeprefix(folder).split("/", 1)[0])
    return sorted(places)


def manifest_from(about: object) -> Manifest:
    match about:
        case {"commit": str(commit), "files": dict(files)}:
            return Manifest(
                Commit(commit), {str(path): entry_from(file) for path, file in files.items()}
            )
        case _:
            raise ValueError("it names no commit or no files")


def entry_from(about: object) -> Entry:
    match about:
        case [str(mode), str(blob)]:
            return Entry(mode, blob)
        case _:
            raise ValueError(f"{about} is no mode and blob")


def read_manifest() -> Manifest | None:
    try:
        return manifest_from(json.loads(Path(MANIFEST).read_text(encoding="utf-8")))
    except FileNotFoundError:
        return None
    except ValueError as error:
        raise UpdateError(f"{MANIFEST} cannot be read: {error}") from error


def update(source: str, ref: str, *, force: bool) -> str:
    git("fetch", "-q", "--no-tags", source, ref, timeout=FETCH_SECONDS)
    commit = Commit(git("rev-parse", "FETCH_HEAD^{commit}").strip())
    manifest = read_manifest()
    copied = manifest.files if manifest is not None else {}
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
        added = {
            path: staged[path]
            for path in (files.keys() - copied.keys()) & staged.keys()
            if path == ROOT_SETTINGS or staged[path] == files[path]
        }
        expected = {**copied, **added}
        if copied and staged != expected:
            edited = {path for path, _ in set(staged.items()) ^ set(expected.items())}
            raise UpdateError(
                "The project changed these copies, and an update would undo that. Make the change "
                "in dev-standards, or pass --force to drop it:\n" + "\n".join(sorted(edited))
            )
    shown = git("log", "-1", "--format=%h (%s)", commit).strip()
    if files == copied and staged_files(places) == files:
        return f"Already the same as dev-standards {shown}."

    git("rm", "-r", "-q", "-f", "--ignore-unmatch", "--", *places)
    entries = "".join(f"{file.mode} {file.blob}\t{path}\n" for path, file in files.items())
    git("update-index", "--add", "--index-info", stdin=entries)
    git("checkout-index", "-f", "-z", "--stdin", stdin="\0".join(files))
    Path(MANIFEST).write_text(
        manifest_text(Manifest(commit, files)), encoding="utf-8", newline="\n"
    )
    git("add", "--", MANIFEST)
    return f"Copied dev-standards {shown}. Commit it."


def manifest_text(manifest: Manifest) -> str:
    files = {path: [file.mode, file.blob] for path, file in manifest.files.items()}
    text = json.dumps({"commit": manifest.commit, "files": files}, indent=2) + "\n"
    # A blob a line, for a short file with a readable diff.
    for mode, blob in files.values():
        text = text.replace(f'[\n      "{mode}",\n      "{blob}"\n    ]', f'["{mode}", "{blob}"]')
    return text


def check(source: str) -> str:
    """The line that says main has something newer, or nothing."""
    manifest = read_manifest()
    if manifest is None:
        return ""
    found = git("ls-remote", source, "refs/heads/main", timeout=CHECK_SECONDS).split()
    if not found:
        raise UpdateError(f"{source} has no main branch")
    copied = manifest.files
    root = root_settings(copied)
    # A script that did not know the root's settings leaves the link after it copied this one.
    linked = root is not None and root.mode == LINK_MODE and ROOT_SETTINGS not in copied
    if found[0] == manifest.commit and not linked:
        return ""
    if root is not None:
        copied = {ROOT_SETTINGS: root, **copied}
    # Other files of the repository change too: only the copied ones count.
    fetch = ("fetch", "-q", "--no-tags", "--no-write-fetch-head")
    git(*fetch, source, found[0], timeout=CHECK_SECONDS)
    files = files_of(Commit(found[0]), copied)
    changed = {path for path, _ in set(files.items()) ^ set(copied.items())}
    if not changed:
        return ""
    names = ", ".join(place.rsplit("/", 1)[-1] for place in places_of(changed))
    return (
        f"dev-standards has a newer version ({names}). To update, the user can run "
        "/update-dev-standards, or python docs/standards/update.py to only copy the files."
    )


def reminders(copied: Files) -> list[str]:
    """What the project's setup lacks and the project did not decline, and how to decline it."""
    found = {
        "shared-rules": rules_reminder(),
        "python-recipes": python_reminder(copied),
        **clippy_reminders(copied),
        "cargo-settings": cargo_reminder(copied),
        "workspace-hack": hack_reminder(copied),
    }
    reasons: Mapping[str, object] = {}
    problem = ""
    try:
        reasons = tomllib.loads(Path(DECLINED).read_text(encoding="utf-8-sig"))
    except FileNotFoundError:
        pass
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
        problem = f"{DECLINED} cannot be read: {error}"
    declined = {
        name for name, reason in reasons.items() if isinstance(reason, str) and reason.strip()
    }
    said = {name: text for name, text in found.items() if text and name not in declined}
    if not said:
        return [problem]
    lines = [f'  {name} = "<reason>"' for name in said]
    how = f"If the user declines a suggestion, add its line to {DECLINED}, with the reason:"
    return [problem, *said.values(), how, *lines]


def python_reminder(copied: Files) -> str:
    """What to add for the project's own Python code to be checked, when its recipes are not."""
    if not Path(PYTHON_RECIPES).exists():
        return ""
    own = [path for path in git("ls-files", "-z", "--", "*.py").split("\0") if path not in copied]
    code = [path for path in own if path]
    # Loaded with `mod`, the recipes run in their own folder, and find no code.
    if not code or re.search(r"^import\b.*python\.just", own_recipes(copied), re.MULTILINE):
        return ""
    return (
        f"No recipe checks this project's Python code yet, such as {code[0]}. Add the recipes of "
        f"{PYTHON_RECIPES} to the justfile, as the README.md beside it shows."
    )


def clippy_reminders(copied: Files) -> Mapping[str, str]:
    """What to add for the project's own Clippy commands to have the standard's lints, by the name
    of the suggestion. Each recipe has its own suggestion, so that the project can decline it alone.
    """
    recipes = own_recipes(copied)
    if not Path(CLIPPY_LINTS).exists():
        return dict[str, str]()
    # A variable may hold the lints, with what else its commands share.
    named = re.findall(r"^([\w-]+)\s*:=.*\bclippy_lints\b", recipes, re.MULTILINE)
    has_lints = re.compile(rf"{{{{.*\b({'|'.join(['clippy_lints', *named])})\b")
    lacking: dict[str, list[str]] = {}
    recipe = ""
    for line in recipes.splitlines():
        # A recipe starts with its name, and its commands are indented.
        if start := re.match(r"@?([\w-]+)", line):
            recipe = start[1]
        command = line.strip()
        runs_clippy = "cargo clippy" in command and not command.startswith("#")
        if runs_clippy and not has_lints.search(command):
            lacking.setdefault(recipe, []).append(f"  {command}")
    imported = re.search(r"^import\b.*rust\.just", recipes, re.MULTILINE) is not None
    first = "" if imported else f" Import {RUST_RECIPES} first, which defines them."
    return {
        f"clippy-lints-{recipe}": f"`{recipe}` runs Clippy without the standard's "
        f"lints. Add `{{{{ clippy_lints }}}}` after the `-- -D warnings` of each command "
        f"below.{first}\n" + "\n".join(commands)
        for recipe, commands in lacking.items()
    }


def cargo_reminder(copied: Files) -> str:
    """What to add for Cargo to read the shared settings, in a project with Rust code."""
    settings = Path(".cargo/config.toml")
    if not Path(CARGO_SETTINGS).exists() or not own_crates(copied) or includes(settings):
        return ""
    return (
        "Cargo does not read the shared settings yet. Add this line at the top of "
        f"{settings.as_posix()}, and remove the settings that the shared file has too:\n"
        f'include = ["../{CARGO_SETTINGS}"]'
    )


def includes(settings: Path) -> bool:
    """Whether these settings of Cargo include the shared ones."""
    if not settings.exists():
        return False
    text = settings.read_text(encoding="utf-8-sig", errors="replace")
    try:
        files = tomllib.loads(text).get("include")
    except tomllib.TOMLDecodeError:
        # Cargo reads a newer version of TOML than Python. That version allows an inline table on
        # several lines.
        line = rf"^include\b.*{re.escape(CARGO_SETTINGS)}"
        return re.search(line, text, re.MULTILINE) is not None
    return isinstance(files, list) and any(CARGO_SETTINGS in str(file) for file in files)


def hack_reminder(copied: Files) -> str:
    """What a workspace of several crates lacks to compile each library once."""
    if not Path(HACK_SCRIPT).exists():
        return ""
    if not Path(HACK_SETTINGS).exists():
        if "workspace" not in toml(Path("Cargo.toml")) or len(own_crates(copied)) <= 1:
            return ""
        return (
            "Cargo can compile a library again for each crate of this workspace. Run "
            "`just update-workspace-hack` to avoid it, as docs/standards/rust/build_speed.md says."
        )
    recipes = own_recipes(copied)
    if re.search(r"^@?clippy(?![\w-])(?!\s*:=).*:", recipes, re.MULTILINE) is None:
        return ""
    if HACK_CHECK in recipes:
        return ""
    return (
        "The project's own recipe `clippy` replaces the one that checks the crate workspace_hack. "
        f"Add `{HACK_CHECK}` to its dependencies."
    )


def own_crates(copied: Files) -> list[str]:
    """The manifests of the project's own crates, without those that the workspace excludes."""
    names = git("ls-files", "-z", "--", "Cargo.toml", "*/Cargo.toml").split("\0")
    match toml(Path("Cargo.toml")).get("workspace"):
        case {"exclude": list(folders)}:
            excluded = [Path(str(folder)) for folder in folders]
        case _:
            excluded = []
    crates = []
    for name in names:
        path = Path(name)
        if not name or name in copied or any(path.is_relative_to(one) for one in excluded):
            continue
        about = toml(path)
        # A crate with a workspace of its own, such as a fuzz crate, is not in the main one.
        if "package" in about and ("workspace" not in about or name == "Cargo.toml"):
            crates.append(name)
    return crates


def toml(path: Path) -> Mapping[str, object]:
    """What a TOML file holds, or nothing when it is missing or cannot be read. A reminder is not
    worth stopping the update.
    """
    try:
        return tomllib.loads(path.read_text(encoding="utf-8-sig"))
    except (FileNotFoundError, UnicodeDecodeError, tomllib.TOMLDecodeError):
        return {}


def own_recipes(copied: Files) -> str:
    """The text of the project's own justfiles."""
    texts = []
    for name in git("ls-files", "-z").split("\0"):
        path = Path(name)
        # Just takes the first two names in any case.
        is_just = path.name.lower() in {"justfile", ".justfile"} or path.suffix == ".just"
        if is_just and name not in copied and path.exists():
            # Windows may start the file with a mark.
            texts.append(path.read_text(encoding="utf-8-sig", errors="replace"))
    return "\n".join(texts)


def rules_reminder() -> str:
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
        "Agents do not read the shared rules yet. Add this line at the top of AGENTS.md:\n"
        f"Before anything else, read @{RULES} and follow it."
    )


def say(lines: Iterable[str]) -> None:
    for line in lines:
        if line:
            print(line)


def main() -> int:
    # A Windows console's own encoding may lack what a justfile holds.
    if isinstance(sys.stdout, io.TextIOWrapper):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Copies dev-standards into this project, staged.")
    parser.add_argument("ref", nargs="?", default="main", help="tag, branch or full commit hash")
    parser.add_argument(
        "--check", action="store_true", help="change nothing, and say when main is newer"
    )
    parser.add_argument("--force", action="store_true", help="drop the project's own changes")
    parser.add_argument("--source", default=SOURCE, help="another repository to copy from")
    args = parser.parse_args()
    try:
        os.chdir(git("rev-parse", "--show-toplevel").strip())
        if not args.check:
            say([update(args.source, args.ref, force=args.force)])
        # An older copy of this script, which does not say it, may have made the last update.
        manifest = read_manifest()
        say(reminders(manifest.files if manifest is not None else {}))
        if args.check:
            # Last, because only this needs the network.
            say([check(args.source)])
    except UpdateError as error:
        print(f"dev-standards: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
