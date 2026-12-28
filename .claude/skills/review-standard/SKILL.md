---
name: review-standard
description: Review Rust, Python and TypeScript code against their coding standards (the project's copies, or those that come with this skill), for a pull request, a branch, the working tree or a path. With the `fix` argument, fix what does not comply, in passes, until the code complies. Use when asked to review Rust, Python or TypeScript changes against the standard, check compliance, or make code compliant.
license: MIT, in LICENSE.txt
---

# Review code against the coding standard

This skill checks that Rust, Python and TypeScript code follows its coding standard. With
`fix`, it also corrects the code. It does not check whether the code works. Use `/review`
for that.

## Where to find the standard

The Rust standard is a folder that contains `README.md`, `organization.md`,
`api_design.md`, `implementation.md`, `documentation.md`, `dependencies.md`,
`clippy.toml`, `lints.txt` and `rustfmt.toml`. Use the project's copy if it has one. To
find it, look in the project's `AGENTS.md` or `CLAUDE.md`, or search the repository for
`api_design.md`. Otherwise, use the `standards/rust/` folder that comes with this skill,
at `../../standards/rust/` relative to the skill's folder. Below, `<standard>` is the
path of this folder.

The Python standard is the `python/` folder next to the Rust one. It contains
`README.md`, `ruff.toml`, `ty.toml` and the files that install both tools. Read and
apply only the standards for the languages under review. The "Python code" section below
describes the differences for Python.

The TypeScript standard is the `typescript/` folder next to them. It contains `README.md`,
`lint_rules.txt` and `compiler_options.ts`, which checks the project's compiler options.

## Arguments

`/review-standard [fix] [target]`

- `fix`: fix what does not comply, in several passes (see below). Without it, only
  report.
- `target`: what to review:
  - nothing: the changes of the current branch. This includes the commits since it
    left the default branch, uncommitted changes and untracked files;
  - a pull request number or URL: its changes compared to its base;
  - a branch or a commit range: `main..feature`;
  - a path (a file, a directory, a crate): all of its code, including unchanged code.

## What to review

- Rust code: `.rs` files, and the `[lints]` section in the `Cargo.toml` of each changed
  crate.
- Python code: `.py` files.
- TypeScript and JavaScript code outside of web pages, except the files copied from
  dev-standards, which `docs/standards/dev-standards.json` lists. Also `deno.json` or
  `deno.jsonc`, `deno.lock`, and the recipes that run Deno or Node.
- When you review changes, judge only the changed lines and the items they belong to.
  Use the surrounding code as context, but do not report violations in it. When you
  review a path, judge all of its code.
- Accept a deviation that the code already justifies, with
  `#[expect(lint, reason = "...")]`, `# ruff: ignore[rule] reason`,
  `// deno-lint-ignore rule -- reason` or a comment that explains the decision. Check
  that the reason is valid.

## 1. Read the standard

Read these files in `<standard>`: `README.md`, `organization.md`, `api_design.md`,
`implementation.md` and `documentation.md`. For each finding, cite the file and heading
of the rule. Leave out `dependencies.md`, because `/review` checks it.

Decide whether each changed crate is library code or application code (`README.md`,
"Library code and application code"). Library code has callers outside this repository,
such as the users of a published crate. If you are not sure, ask the user. The API
design rules are mandatory for library code. For application code they are
recommendations, so report them as such.

## 2. Collect the code to review

`scope.ts`, in the folder of the `review` skill next to this one, lists the files to
review, the command that shows their changes, and the crates that contain them. Run
`deno run -A --no-config <path of scope.ts> [target]`. Omit the target to review the
current branch. This skill only needs the files listed under "What to review".

A fuzz crate (`<crate>/fuzz/`) is outside the workspace, so check that one of the
project's recipes lints it.

## 3. Run the tools

A project that uses the standard has the recipes of `rust.just`, the standard's
`rustfmt.toml` at the workspace root, and `CLIPPY_CONF_DIR` set. In that case, use
the project's own checks for this step. If they already passed on exactly this code, use
that result. Otherwise, run only the recipes for the formatter and Clippy, such as
`just fmt-check clippy`, because this review does not need the tests. Check that they
run Clippy and the formatter on the changed crates, and that each Clippy command
includes the standard's lints, for example with `{{ clippy_lints }}` in a recipe. Use the
commands below only for what the project's checks do not cover.

Use quiet flags to keep the output short. For each changed crate:

1. **Formatting:**

   ```sh
   cargo +nightly fmt -p <crate> -- --check --config-path <standard>/rustfmt.toml
   ```

   If the project's docs describe another way to run nightly rustfmt, such as
   `cargo fmt` in a dev shell, use that. If nightly rustfmt is missing, install it with
   `rustup component add --toolchain nightly rustfmt`. If the installation fails, say
   in the report that you did not check the formatting.

2. **Lints:**

   ```sh
   CLIPPY_CONF_DIR=<standard> cargo clippy -q -p <crate> --all-targets -- \
     $(tr -d '\r' < <standard>/lints.txt | sed 's/^/-D clippy::/')
   ```

   Add `-D missing_docs` for a library crate. `CLIPPY_CONF_DIR` tells Clippy to use the
   standard's `clippy.toml`.

When you review changes, keep only the diagnostics on changed lines.

## 4. Check the other rules

The tools check only a small part of the standard. Go through the rules that you read
in step 1, one at a time, and check the code against each of them. Each `###` heading is
one rule.

## Python code

Follow the same steps, with these differences:

- **The standard** is a single page, where each numbered section is one rule. Cite a
  rule as `python/README.md, "3. Use dataclasses for structured data"`. The rules are
  the same for library and application code.
- **The tools:** run `just check-python` if the project has it. Otherwise, run these
  commands from the project's root. Start each one with
  `uv run --frozen --project <python standard>`, or run the programs in the folder that
  the variable `PYTHON_TOOLS` names, if it is set. If the code uses packages, tell ty
  where they are, for example with `--python .venv`. Run `ruff format --check` and
  `ruff check`, each with `--config <python standard>/ruff.toml`. Also run
  `ty check --config-file <python standard>/ty.toml` three times, with
  `--python-platform` set to `linux`, `darwin` and `win32`.
- **New scripts and tools:** report those that the change adds in Python, because
  `develop.md` asks for TypeScript when possible. Do not report them if the project's
  `AGENTS.md` asks for Python, or if you can see that the user agreed to use Python.
  In fix mode, ask for a decision instead of rewriting them.
- **When you read the code**, start with what the tools cannot detect: dicts and tuples
  that should be a dataclass, strings that should be an `Enum`, long `try` blocks,
  mutable state, commands without a timeout, and ignores without a valid reason.
- **After a fix**, format with `just fmt-python`, or `ruff format` with the same
  settings, and run the project's Python tests.
- **Ask for a decision** before you change the format of a file that the code saves, or
  the output or arguments of a script.

## TypeScript code

Follow the same steps, with these differences:

- **The standard** is a single page. Cite a rule as
  `typescript/README.md, "12. Start other programs safely"`.
- **The tools:** run `just check-ts`. If the project does not have it, run
  `deno fmt --check`, `deno lint` and `deno check` on the files under review. Run
  `deno lint` a second time with the names in `lint_rules.txt`, separated by commas:
  `--rules-include=<names>`. This option replaces the rules that the project's settings
  include, so both runs are needed. Also run
  `deno run --frozen --config <settings> --check <typescript standard>/compiler_options.ts`
  from the project's root, where `<settings>` is its `deno.json` or `deno.jsonc`.
- **When you read the code**, start with what the tools cannot detect: promises without an
  `await`, `as` without a reason, a `string` that should be a union, types with optional
  fields that should be a union, `catch` blocks that handle more than the expected error or
  lose the original one, mutable state, programs without a time limit, and ignores without a
  valid reason.
- **After a fix**, format with `just fmt-ts` or `deno fmt <files>`, and run the tests of the
  code that you changed.
- **Ask for a decision** before you change the format of a file that the code saves, or
  the output or arguments of a script.

## 5. Report

Write one entry per finding, grouped by file:

```
crates/core/src/rules.rs:42  api_design.md, "Do not panic"
  `table.get(key).unwrap()` panics when the key is missing.
  Fix: return `Option<&Rule>`, and let the caller decide.
```

Say when a finding is only a recommendation (an API design rule on application code). At
the end, give the number of findings for each file of the standard, and list separately
the findings that need a decision (see below).

If you find nothing, say so, and still list the tools you ran and the files you read.

## Fix mode

With `fix`, repeat these steps:

1. **Review** the current state of the target (steps 3 and 4).
2. **Stop** if this pass finds nothing.
3. **Fix** every finding that does not need a decision, with the smallest change that
   applies the rule. Do not change anything that the standard does not ask for. Change
   code outside the target only if necessary, for example the callers of a function
   whose signature changed. Run the formatter last:

   ```sh
   cargo +nightly fmt -p <crate> -- --config-path <standard>/rustfmt.toml
   ```

4. **Verify** that the code still works: run `cargo check -q` and `cargo test -q` on
   each changed crate. If something broke, fix it before the next pass.
5. **Continue** with the next pass, which also reviews the fixes.

Stop after five passes, or if a finding comes back after a fix. Report what remains and
why. Do not commit, because the caller decides when to do that.

## Findings that need a decision

Report these without fixing them:

- a panic that may be the exception that the standard allows, because there is no other
  way: propose the `#[expect(..., reason = "...")]` form or the alternative;
- a change to the public API of a library crate, which breaks callers outside the
  repository;
- a rule that seems to be broken on purpose, without a stated reason;
- two rules that conflict, or a case that the standard does not cover: propose a new
  rule if it would help.

At the end, ask the user about each one, and give your recommendation.

## Final report in fix mode

- the passes you ran and the fixes made in each one (file and line, rule);
- what remains, and why;
- the commands you ran and their results. For Rust: formatting, Clippy, `cargo check` and
  `cargo test`. For Python: `ruff`, `ty` and the tests. For TypeScript: `just check-ts`
  and the tests.
