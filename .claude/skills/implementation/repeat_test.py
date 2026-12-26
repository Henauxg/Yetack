"""Runs one Rust test many times, to tell a test that fails at random from one that is broken.

    python repeat_test.py <crate> <test> [--times 30] [--main] [-- <cargo's arguments>]

The test's name is the whole one, as `cargo test` prints it: `hub::tests::it_answers`. It runs
alone, then with the tests of its module, then with all of its binary, since a test may fail only
beside others. Each round ends after a minute, or after `--times` runs.

`--main` does the same on the default branch, in a worktree it makes beside this checkout and
removes at the end: a failure there is no fault of the branch. It builds everything again.

It ends with 0 when every run passed, with 1 when one failed, and with 2 when it could not run.
"""

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shared"))

from commands import (  # ruff: ignore[module-import-not-at-top-of-file] the path is set above
    Stop,
    ask,
    main_branch,
    need,
)

ROUND_SECONDS = 60
RUN_SECONDS = 600


@dataclass(frozen=True)
class Round:
    title: str
    passed: int
    failed: int
    # The output of the first run that failed.
    output: str

    def __str__(self) -> str:
        return f"{self.title}: {self.passed} of {self.passed + self.failed} passed"


def cargo_test(folder: Path, arguments: Sequence[str], filters: list[str]) -> str:
    """What `cargo test` printed, whether the tests passed or not."""
    try:
        return subprocess.run(
            ["cargo", "test", *arguments, "--", *filters],
            check=False,
            cwd=folder,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            encoding="utf-8",
            errors="replace",
            timeout=RUN_SECONDS,
        ).stdout
    except FileNotFoundError as error:
        raise Stop("cargo is not installed") from error
    except subprocess.TimeoutExpired as error:
        raise Stop(f"a run took more than {RUN_SECONDS} seconds: the test may hang") from error


def binaries(folder: Path, build: list[str]) -> list[list[str]]:
    """Builds the crate's tests, and gives the arguments that choose each of their binaries."""
    # No time limit: a first build may take very long.
    done = subprocess.run(
        ["cargo", "test", "-q", *build, "--no-run", "--message-format", "json"],
        check=False,
        cwd=folder,
        stdout=subprocess.PIPE,
        encoding="utf-8",
        errors="replace",
    )
    if done.returncode != 0:
        raise Stop("the tests do not build: see cargo's errors above")
    found = []
    for line in done.stdout.splitlines():
        match json.loads(line) if line.startswith("{") else None:
            case {
                "reason": "compiler-artifact",
                "executable": str(),
                "target": {"kind": [str(kind), *_], "name": str(name)},
                "profile": {"test": True},
            }:
                named = kind in ("bin", "test", "example")
                found.append([f"--{kind}", name] if named else ["--lib"])
            case _:
                pass
    return found


def binary_with(test: str, folder: Path, build: list[str]) -> list[str]:
    """The arguments that run the one binary that holds the test."""
    holding = []
    for binary in binaries(folder, build):
        listed = cargo_test(folder, ["-q", *build, *binary], [test, "--exact", "--list"])
        if f"{test}: test" in listed.splitlines():
            holding.append([*build, *binary])
    if not holding:
        raise Stop(f"no test has the name {test}: give it whole, as cargo test prints it")
    if len(holding) > 1:
        choices = " or ".join(" ".join(one[len(build) :]) for one in holding)
        raise Stop(f"several binaries have {test}: choose one after --, {choices}")
    return holding[0]


@dataclass(frozen=True)
class Trial:
    test: str
    folder: Path
    # Those of cargo, which choose the test's binary.
    arguments: tuple[str, ...]
    times: int


def repeat(title: str, trial: Trial, filters: list[str]) -> Round:
    passed, failures = 0, []
    started = time.monotonic()
    while passed + len(failures) < trial.times:
        output = cargo_test(trial.folder, trial.arguments, filters)
        # Only this test counts: another one may fail beside it.
        if f"test {trial.test} ... ok" in output:
            passed += 1
        else:
            failures.append(output)
        if time.monotonic() - started > ROUND_SECONDS:
            break
    result = Round(title, passed, len(failures), failures[0] if failures else "")
    print(result, flush=True)
    return result


def rounds(test: str, folder: Path, build: list[str], times: int) -> list[Round]:
    trial = Trial(test, folder, tuple(binary_with(test, folder, build)), times)
    module = test.rpartition("::")[0]
    found = [repeat("Alone", trial, [test, "--exact"])]
    if module:
        found.append(repeat(f"With {module}", trial, [f"{module}::"]))
    found.append(repeat("With its whole binary", trial, []))
    return found


def rounds_on_main(test: str, build: list[str], times: int) -> list[Round]:
    main = main_branch()
    root = Path(need("git", "rev-parse", "--show-toplevel"))
    folder = Path(tempfile.mkdtemp(prefix=f"{root.name}-main-", dir=root.parent))
    print(f"\nOn {main}, in {folder}:", flush=True)
    try:
        need("git", "worktree", "add", "-q", "--detach", str(folder), main, seconds=RUN_SECONDS)
    except Stop:
        shutil.rmtree(folder, ignore_errors=True)
        raise
    try:
        return rounds(test, folder, build, times)
    finally:
        # Its failure must not hide the one of a run.
        if ask("git", "worktree", "remove", "--force", str(folder), seconds=RUN_SECONDS) is None:
            print(f"{folder} is left: remove it with git worktree remove", file=sys.stderr)


def show_failure(found: list[Round]) -> None:
    first = next((one for one in found if one.failed), None)
    if first is not None:
        print(f"\nThe first failure, {first.title.lower()}:\n{first.output.strip()}")


def main() -> int:
    ours, extra = sys.argv[1:], []
    if "--" in ours:  # What follows is cargo's.
        dashes = ours.index("--")
        ours, extra = ours[:dashes], ours[dashes + 1 :]
    parser = argparse.ArgumentParser(description="Runs one Rust test many times.")
    parser.add_argument("crate")
    parser.add_argument("test", help="its whole name, as cargo test prints it")
    parser.add_argument("--times", type=int, default=30, help="at most this many runs a round")
    parser.add_argument("--main", action="store_true", help="also on the default branch")
    args = parser.parse_args(ours)
    build = ["-p", args.crate, *extra]
    try:
        found = rounds(args.test, Path.cwd(), build, args.times)
        show_failure(found)
        if args.main:
            found += rounds_on_main(args.test, build, args.times)
    except Stop as reason:
        print(f"repeat_test: {reason}", file=sys.stderr)
        return 2
    return 1 if any(one.failed for one in found) else 0


if __name__ == "__main__":
    sys.exit(main())
