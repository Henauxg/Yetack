"""Makes every Cargo command of a workspace build the libraries with the same features.

    python workspace_hack.py            sets up the helper crate, or updates it
    python workspace_hack.py --check    fails when it is out of date, and changes nothing

The helper crate, `workspace_hack`, depends on the libraries with every feature that the workspace
needs, and every other crate depends on it. `cargo hakari` writes its dependencies. Run this again
after a change to the dependencies, and for a new crate.

It needs Cargo, `cargo-hakari`, Python 3.11 or later, and no package. SPDX-License-Identifier: MIT
"""

import argparse
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from collections import Counter
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path

NAME = "workspace_hack"
SETTINGS = Path(".config/hakari.toml")
INSTALL = "cargo install cargo-hakari --locked"
UPDATE = "Run `just update-workspace-hack`."
SECONDS = 600
OUT_OF_DATE = 1

# These builds must not get the features and the libraries of the desktop programs: a phone app, a
# web page, and a server that is linked statically for any Linux.
NOT_FOR = (
    'target_os = "android"',
    'target_os = "ios"',
    'target_family = "wasm"',
    'target_env = "musl"',
)
TABLE = f"[target.'cfg(not(any({', '.join(NOT_FOR)})))'.dependencies]"
# rustfmt puts each condition on its own line.
NEXT_LINE = ",\n    "
USE = f"""\
// Cargo reports a dependency that no code names.
#[cfg(not(any(
    {NEXT_LINE.join(NOT_FOR)}
)))]
use {NAME} as _;"""
HAS_USE = re.compile(rf"^\s*use {NAME} as _;", re.MULTILINE)

NEW_SETTINGS = f"""\
# The settings of `cargo hakari`, which writes the dependencies of the crate {NAME}.
hakari-package = "{NAME}"
dep-format-version = "4"
resolver = "3"
# Without these, it leaves out the libraries that only one system uses, such as windows-sys.
platforms = ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]
"""
NEW_CRATE = f"""\
[package]
name = "{NAME}"
version = "0.1.0"
edition = "2024"
publish = false
description = "Makes every Cargo command build the libraries with the same features"

# No code uses these dependencies.
[lints.cargo]
unused_dependencies = "allow"

# `cargo hakari generate` writes the lines between the two markers.

### BEGIN HAKARI SECTION
### END HAKARI SECTION
"""
NEW_CODE = (
    "//! Makes every Cargo command build the libraries with the same features. It has no code.\n"
)

BYTE_ORDER_MARK = "\ufeff"
SPACE = re.compile(r"\s+")
# Four slashes start a comment, and three the docs of the next item.
LINE_COMMENT = re.compile(r"//(?!/(?!/))[^\n]*")
ATTRIBUTE = re.compile(r"#!\s*\[")
BLOCK_EDGE = re.compile(r"/\*|\*/")
# Strings, characters and comments can contain brackets that do not end the attribute.
TEXT = re.compile(
    r"""b?r(?P<hashes>#*)".*?"(?P=hashes)|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)'|//[^\n]*""", re.DOTALL
)


class HackError(Exception):
    """A reason to stop, for the user."""


@dataclass(frozen=True)
class Crate:
    """A crate of the workspace, with the file that its code starts from."""

    name: str
    manifest: Path
    code: Path
    has_helper: bool


@dataclass(frozen=True)
class Workspace:
    root: Path
    crates: tuple[Crate, ...]


def cargo(*args: str) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(
            ("cargo", *args),
            check=False,
            capture_output=True,
            encoding="utf-8",
            errors="replace",
            timeout=SECONDS,
        )
    except FileNotFoundError as error:
        raise HackError("cargo is not installed") from error
    except subprocess.TimeoutExpired as error:
        raise HackError(f"cargo {args[0]} did not end in {SECONDS} seconds") from error


def crate_from(about: object) -> Crate:
    match about:
        case {
            "name": str(name),
            "manifest_path": str(manifest),
            "targets": list(targets),
            "dependencies": list(needs),
        }:
            has_helper = any(is_helper(need) for need in needs)
            return Crate(name, Path(manifest), code_from(name, targets), has_helper=has_helper)
        case _:
            raise HackError(f"cargo metadata gave a crate that cannot be read: {about}")


def is_helper(need: object) -> bool:
    match need:
        case {"name": str(name), "kind": None}:
            return name == NAME
        case _:
            return False


def code_from(name: str, targets: Iterable[object]) -> Path:
    """The library's file, else that of a program, else that of a test or an example."""
    ranked: dict[int, Path] = {}
    for target in targets:
        match target:
            case {"kind": ["custom-build"]}:
                continue
            case {"kind": ["bin"], "src_path": str(path), "required-features": [_, *_]}:
                rank = 2
            case {"kind": ["bin"], "src_path": str(path)}:
                rank = 1
            case {"kind": ["example" | "test" | "bench"], "src_path": str(path)}:
                rank = 3
            case {"src_path": str(path)}:
                rank = 0
            case _:
                raise HackError(f"cargo metadata gave a target of {name} that cannot be read")
        ranked.setdefault(rank, Path(path))
    if not ranked:
        raise HackError(f"{name} has no code")
    return ranked[min(ranked)]


def read_workspace() -> Workspace:
    done = cargo("metadata", "--no-deps", "--format-version", "1")
    if done.returncode != 0:
        raise HackError(done.stderr.strip())
    match json.loads(done.stdout):
        case {"packages": list(packages), "workspace_root": str(root)}:
            return Workspace(Path(root), tuple(crate_from(package) for package in packages))
        case _:
            raise HackError("cargo metadata gave an answer that cannot be read")


def needs_hakari() -> None:
    if shutil.which("cargo-hakari") is None:
        raise HackError(f"cargo-hakari is not installed. Run `{INSTALL}`.")


def read(path: Path) -> str:
    # Keeps the line endings as they are.
    try:
        return path.read_bytes().decode("utf-8")
    except UnicodeDecodeError as error:
        raise HackError(f"{path} is not UTF-8") from error


def left_out() -> frozenset[str]:
    """The crates that the settings of hakari keep without the helper crate."""
    if not SETTINGS.exists():
        return frozenset()
    try:
        about = tomllib.loads(read(SETTINGS))
    except tomllib.TOMLDecodeError as error:
        raise HackError(f"{SETTINGS.as_posix()} cannot be read: {error}") from error
    other = about.get("hakari-package")
    if other is None:
        raise HackError(f'{SETTINGS.as_posix()} lacks the line `hakari-package = "{NAME}"`')
    if other != NAME:
        raise HackError(
            f"{SETTINGS.as_posix()} names the helper crate {other}. Rename it to {NAME} first."
        )
    names: set[str] = set()
    for table in ("final-excludes", "traversal-excludes"):
        match about.get(table):
            case {"workspace-members": list(members)}:
                names.update(str(member) for member in members)
            case _:
                pass
    return frozenset(names)


def with_dependency(manifest: str, path: str) -> str:
    end = "\r\n" if "\r\n" in manifest else "\n"
    line = f'{NAME} = {{ path = "{path}" }}'
    whole = re.search(rf"^{re.escape(TABLE)}[ \t]*\r?$", manifest, re.MULTILINE)
    if whole is not None:
        at = whole.end()
        return f"{manifest[:at].rstrip()}{end}{line}{manifest[at:].removeprefix(chr(13))}"
    return f"{manifest.rstrip()}{end}{end}{TABLE}{end}{line}{end}"


def without_dependency(manifest: str) -> str:
    """The manifest without the line of the helper, and without its table if that is empty."""
    text = re.sub(rf"^{NAME}(?![\w-])[^\n]*(\n|\Z)", "", manifest, flags=re.MULTILINE)
    return re.sub(rf"\s*^{re.escape(TABLE)}\s*(?=^\[|\Z)", next_table, text, flags=re.MULTILINE)


def next_table(removed: re.Match[str]) -> str:
    """What replaces a table: an empty line before the next one, or the end of the file."""
    end = "\r\n" if "\r\n" in removed[0] else "\n"
    return end if removed.end() == len(removed.string) else end * 2


def without_use(code: str) -> str:
    lines = r"\r?\n".join(re.escape(line) for line in USE.split("\n"))
    ours = re.search(rf"^{BYTE_ORDER_MARK}?({lines}\s*)", code, re.MULTILINE)
    if ours is None:
        raise HackError(f"a line `use {NAME} as _;` to delete by hand")
    head, rest = code[: ours.start(1)], code[ours.end(1) :]
    if rest or not head.strip(BYTE_ORDER_MARK):
        return head + rest
    return head.rstrip() + ("\r\n" if "\r\n" in code else "\n")


def with_use(code: str) -> str:
    """The code with the helper named after the comments and the attributes of the whole file."""
    end = "\r\n" if "\r\n" in code else "\n"
    at = head_end(code)
    head = code[:at].rstrip()
    rest = code[at:].strip()
    start = ""
    if head == BYTE_ORDER_MARK:
        # The byte order mark stays the first character of the file.
        head, start = "", BYTE_ORDER_MARK
    parts = (head, USE.replace("\n", end), rest)
    return start + (end * 2).join(part for part in parts if part) + end


def head_end(code: str) -> int:
    """Where the docs and the attributes of the whole file end, or its first comment."""
    at = end = start = len(BYTE_ORDER_MARK) if code.startswith(BYTE_ORDER_MARK) else 0
    if code.startswith("#!", at) and ATTRIBUTE.match(code, at) is None:
        at = end = code.find("\n", at) if "\n" in code else len(code)
    while at < len(code):
        if (space := SPACE.match(code, at)) is not None:
            at = space.end()
        elif (line := LINE_COMMENT.match(code, at)) is not None:
            # A comment on the line of an attribute is about the attribute.
            is_beside = end > start and "\n" not in code[end:at]
            at = line.end()
            if line[0].startswith("//!") or is_beside or is_apart(code, at):
                end = at
        elif code.startswith("/*", at) and not is_outer_doc(code, at):
            is_inner = code.startswith("/*!", at)
            at = block_end(code, at)
            if is_inner or is_apart(code, at):
                end = at
        elif (attribute := ATTRIBUTE.match(code, at)) is not None:
            at = end = attribute_end(code, attribute.end())
        else:
            break
    return end


def is_apart(code: str, at: int) -> bool:
    """Whether an empty line follows, so that the comment is not about the next item."""
    space = SPACE.match(code, at)
    return space is None or space[0].count("\n") > 1 or space.end() == len(code)


def is_outer_doc(code: str, at: int) -> bool:
    """Whether a block comment documents the next item: `/**`, but neither `/***` nor `/**/`."""
    return re.compile(r"/\*\*(?![*/])").match(code, at) is not None


def block_end(code: str, at: int) -> int:
    depth = 0
    for edge in BLOCK_EDGE.finditer(code, at):
        depth += 1 if edge[0] == "/*" else -1
        if depth == 0:
            return edge.end()
    raise HackError("a comment that does not end")


def attribute_end(code: str, at: int) -> int:
    depth = 1
    while at < len(code):
        if (text := TEXT.match(code, at)) is not None:
            at = text.end()
        elif code.startswith("/*", at):
            at = block_end(code, at)
        else:
            depth += {"[": 1, "]": -1}.get(code[at], 0)
            at += 1
            if depth == 0:
                return at
    raise HackError("an attribute that does not end")


def folder_for(workspace: Workspace) -> Path:
    """Where most crates are, inside the workspace."""
    folders = [crate.manifest.parent for crate in workspace.crates]
    parents = Counter(folder.parent for folder in folders if folder != workspace.root)
    inside = [one for one, _ in parents.most_common() if one.is_relative_to(workspace.root)]
    folder = (inside[0] if inside else workspace.root / "crates") / NAME
    if any(folder.is_relative_to(one) for one in excluded(workspace.root)):
        return workspace.root / NAME
    return folder


def excluded(root: Path) -> list[Path]:
    """The folders that the workspace excludes, or none when Python cannot read its manifest."""
    try:
        about = tomllib.loads(read(root / "Cargo.toml").removeprefix(BYTE_ORDER_MARK))
    except tomllib.TOMLDecodeError:
        return []
    match about.get("workspace"):
        case {"exclude": list(folders)}:
            return [root / str(folder) for folder in folders]
        case _:
            return []


def changes(workspace: Workspace) -> Mapping[Path, str]:
    """The new text of each file to write, the helper crate's first."""
    names = left_out()
    others = [one for one in workspace.crates if one.name != NAME and one.name not in names]
    skipped = [one for one in workspace.crates if one.name in names]
    helpers = [crate.manifest.parent for crate in workspace.crates if crate.name == NAME]
    if len(others) <= 1:
        remains = f"{NAME}, {SETTINGS.as_posix()} and the lines that name {NAME}"
        advice = f". Delete {remains}" if helpers else ""
        raise HackError(f"a single crate does not need the helper crate{advice}")
    helper = helpers[0] if helpers else folder_for(workspace)
    texts: dict[Path, str] = {}
    if not helpers:
        texts[helper / "src/lib.rs"] = NEW_CODE
        texts[helper / "Cargo.toml"] = NEW_CRATE
    if not SETTINGS.exists():
        texts[workspace.root / SETTINGS] = NEW_SETTINGS
    for crate in others:
        if not crate.has_helper:
            path = Path(os.path.relpath(helper, crate.manifest.parent)).as_posix()
            texts[crate.manifest] = with_dependency(read(crate.manifest), path)
        code = read(crate.code)
        if HAS_USE.search(code) is None:
            texts[crate.code] = changed(crate, with_use, code)
    for crate in skipped:
        if crate.has_helper:
            texts[crate.manifest] = without_dependency(read(crate.manifest))
        code = read(crate.code)
        if HAS_USE.search(code) is not None:
            texts[crate.code] = changed(crate, without_use, code)
    return texts


def changed(crate: Crate, change: Callable[[str], str], code: str) -> str:
    try:
        return change(code)
    except HackError as error:
        raise HackError(f"{crate.code} has {error}") from error


def write(texts: Mapping[Path, str], root: Path) -> None:
    """Writes every file, or none when Cargo cannot read the result."""
    before = {path: path.read_bytes() if path.exists() else None for path in texts}
    try:
        for path, text in texts.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode("utf-8"))
        needs_readable_crates()
    # Ctrl+C must restore the files too.
    except BaseException:
        for path, content in before.items():
            if content is None:
                remove(path, root)
            else:
                path.write_bytes(content)
        raise


def needs_readable_crates() -> None:
    try:
        workspace = read_workspace()
    except HackError as error:
        raise HackError(
            "Cargo cannot read the files after the change, so the script restored them. Change the "
            f"dependency on `{NAME}` in this crate by hand. It belongs under\n{TABLE}\n{error}"
        ) from error
    if all(crate.name != NAME for crate in workspace.crates):
        raise HackError(
            f"the workspace excludes the folder of {NAME}, so the script restored the files. "
            "Change `exclude` in its Cargo.toml"
        )


def remove(path: Path, root: Path) -> None:
    """Removes a file and the folders that it leaves empty, which Cargo could take for crates."""
    path.unlink(missing_ok=True)
    for folder in path.parents:
        if folder == root or not folder.exists() or any(folder.iterdir()):
            return
        folder.rmdir()


def update() -> None:
    needs_hakari()
    workspace = read_workspace()
    os.chdir(workspace.root)
    texts = changes(workspace)
    write(texts, workspace.root)
    for path in texts:
        print(f"Changed {Path(os.path.relpath(path, workspace.root)).as_posix()}")
    done = cargo("hakari", "generate")
    # It also ends with this code when it wrote something.
    if done.returncode not in {0, OUT_OF_DATE}:
        raise HackError(done.stderr.strip())
    if problem := out_of_date():
        raise HackError(problem)
    print(f"{NAME} is up to date.")


def out_of_date() -> str:
    """What `cargo hakari` would change, or nothing."""
    for args in (("generate", "--diff"), ("manage-deps", "--dry-run")):
        done = cargo("hakari", *args)
        said = (done.stdout + done.stderr).strip()
        if done.returncode == OUT_OF_DATE:
            return said
        if done.returncode != 0:
            raise HackError(said)
    return ""


def check() -> None:
    os.chdir(read_workspace().root)
    if not SETTINGS.exists():
        return
    needs_hakari()
    # `cargo hakari` would update a lock file that is out of date.
    done = cargo("metadata", "--locked", "--format-version", "1")
    if done.returncode != 0:
        raise HackError(f"{done.stderr.strip()}\n{UPDATE}")
    if problem := out_of_date():
        raise HackError(f"{problem}\n{NAME} is out of date. {UPDATE}")


def main() -> int:
    # A Windows console's own encoding may lack what cargo prints.
    for stream in (sys.stdout, sys.stderr):
        if isinstance(stream, io.TextIOWrapper):
            stream.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Sets up or updates the crate workspace_hack.")
    parser.add_argument(
        "--check", action="store_true", help="change nothing, and fail when it is out of date"
    )
    args = parser.parse_args()
    try:
        if args.check:
            check()
        else:
            update()
    except HackError as error:
        print(f"workspace_hack: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
