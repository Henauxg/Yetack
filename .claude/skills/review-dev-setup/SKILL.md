---
name: review-dev-setup
description: Compare a project's whole setup with the current dev-standards, on one topic or on all of them - build speed, just recipes, lints, CI, AGENTS.md, Python tools, SQL migrations, window tests, and leftovers, such as a recipe that a shared one replaces or a mention of a skill that was renamed. Measures a setting when its gain is unclear, then shows what is applied, missing, not relevant or declined, and changes nothing until the user chooses. Use when asked whether a project follows the current standards in its setup, to evaluate its setup again, or why its builds are slower than they could be. For code, use the review-standard skill. To copy a new version of the standards, use the update-dev-standards skill.
license: MIT, in LICENSE.txt
---

# Review a project's setup

This skill compares the settings, recipes and instructions of a project with the
standards in `docs/standards/`. It finds advice that the project never applied, even if
that advice is old. `/update-dev-standards` looks only at what changed between two versions,
and at the few points that `update.ts` detects.

The review does not change the project.

## Arguments

`/review-dev-setup [topic]`

- `topic`: one or more topics of step 2, by name or in the user's own words. If it is
  missing, review all of them.

## 1. Prepare the review

Review the latest version of the default branch, because the local checkout can be out of
date and `/implementation` starts from that version. Run `git fetch origin`, then read the
files in a temporary worktree of `origin/main`. Remove the worktree at the end of the
review. If the user names another branch, review that one.

```sh
git worktree add --detach ../<project>-setup origin/main
```

If the project has no `docs/standards/`, say so, give the link to the
[instructions](https://github.com/Henauxg/dev-standards#use-it-in-a-project), remove the
worktree and stop.

In the worktree, run this command. It does not change any file.

```sh
deno run -A --no-config --lock=docs/standards/deno.lock --frozen docs/standards/update.ts --check
```

- If a newer version exists, ask the user whether to update first. Recommend it, because
  the review cannot find advice that the copy does not contain.
  - If the user agrees, run `/update-dev-standards` with this request: "Copy the new version
    and adapt what it breaks. Do not apply the script's suggestions about the setup."
    Without this request, it applies them before the user chooses. Then remove the worktree
    and start this step again.
  - Otherwise, say in the report which version you compared with.
- If the script fails, for example without a network connection, continue with the
  project's copy. Say in the report that you could not look for a newer version.
- Keep the script's suggestions for step 3. Each one is a missing point, but the script
  detects only a few of them.

Then read `docs/dev-standards-declined.toml`, if it exists. It lists the points that the
project declined, with the reasons.

## 2. Read the standards and the setup

For each topic, read the pages in the table, or only the section if the table names one.
Then read the project's files. The paths of the pages are relative to `docs/standards/`.

| Topic | Pages | In the project |
| --- | --- | --- |
| `build-speed` | `rust/build_speed.md`, `rust/cargo_config.toml` | `.cargo/config.toml`, the profiles in `Cargo.toml`, `.config/hakari.toml`, the recipes that build |
| `just` | `just/README.md`, `just/*.just`, and `android.md` if the project builds an APK | the `justfile` and the files it imports |
| `lints` | `just/README.md` ("Adapt them"), `rust/organization.md` ("Format with rustfmt"), `rust/implementation.md` ("Fuzz targets follow the test rules"), `rust/documentation.md` ("Document every public item of library code"), `rust/lints.txt`, `rust/clippy.toml`, `rust/rustfmt.toml` | `[workspace.lints]` and `[lints]`, `clippy.toml`, `rustfmt.toml`, `#![allow(...)]` at the top of the crates, the recipes that run Clippy |
| `ci` | `just/README.md` ("Use them", "Python code", "TypeScript code", "Rules for every recipe"), `rust/build_speed.md` ("Set them up", "Unify the features in a workspace"), `window_tests/README.md`, and `android.md` if the project builds an APK | the CI workflows, compared with what `just check` runs |
| `agents` | `develop.md` | `AGENTS.md`, `CLAUDE.md` |
| `python` | `python/README.md`, `just/README.md` ("Python code") | the settings of `ruff` and `ty`, the recipes, the Nix shell |
| `typescript` | `typescript/README.md`, `typescript/lint_rules.txt`, `just/README.md` ("TypeScript code") | `deno.json` or `deno.jsonc`, `deno.lock`, the recipes that run Deno or Node, scripts, programs and tests in JavaScript |
| `migrations` | `databases/sqlx.md`, `rust/implementation.md` ("Never change a merged migration"), `databases/sqlfluff.cfg` | the folders of the sqlx migrations, `migrations` and `sql_dialect` in the `justfile`, how CI fetches the history, the Nix shell |
| `window-tests` | `window_tests/README.md`, `develop.md` ("The user's desktop") | the recipes and test runners that open windows |
| `leftovers` | the pages of the other topics | the files of the other topics, the scripts, and every mention of a file, a skill or a recipe of dev-standards |

For `agents`, check that:

- `AGENTS.md` has, near its top, the line that tells agents to read
  `docs/standards/develop.md`, and `CLAUDE.md` contains the line `@AGENTS.md`;
- `AGENTS.md` gives the path of the standard of each language that the project uses;
- the project's own rules do not repeat the shared rules. A rule that differs from a shared
  one takes precedence, so report it only if it looks outdated.

For `leftovers`, look for what the project can delete or must correct, because the standards
changed after the project was set up:

- a setting, a recipe or a script of the project that does the same as a shared one. For
  example, the project has its own script that hides the windows of the tests, and
  `run_hidden_window.ts` now does this;
- a mention of a file, a heading, a skill, a recipe or a variable of dev-standards that no
  longer exists. For example, `AGENTS.md` names a skill that was renamed.

In the report, write each leftover as an action, such as "Delete `scripts/hide_windows.py`",
with the state "missing".

## 3. Compare

List each piece of advice in these pages that is about the setup. Each one is a point of the
report. Give it one state:

- **applied**: the project follows it;
- **missing**: the project does not follow it, or follows only a part of it;
- **not relevant**: its condition does not apply. For example, the project has a single
  crate, or does not open windows;
- **declined**: `docs/dev-standards-declined.toml` names it. If its reason is no longer
  true, say so in the report.

Look at the files before you give a state, and note the file and line. A setting can be
present without any effect, for example because another file replaces its value. If a
command can show the value in use quickly, run it.

Do not review the code itself. Use `/review-standard` for that.

## 4. Measure if the gain is unclear

Measure a missing point only if the result can change your recommendation. The page often
already says when a setting helps.

- Measure in the worktree of step 1, with its own `target`. Undo each change after you
  measure it.
- Change one setting at a time. Run the same command before and after the change, and
  start both runs from the same state, such as an empty `target`.
- Do not measure while another build runs on the computer. Turn off the compiler cache
  by setting `RUSTC_WRAPPER` to an empty value, because it hides the difference.
  But to find out whether the project needs the helper crate `workspace_hack`, use the
  cache, with the libraries already in it. Run `just test`, then `just test-crate <crate>`,
  because Cargo commands that run without `just` do not use the cache. The page recommends
  that crate only if `sccache` is not enough.
- If the measurements need several full builds of a large project, show the report first.
  Say what you want to measure and about how long it takes, and ask the user.

## 5. Report

Show one table. List the missing points first, starting with the most valuable one:

| # | Topic | Point | State | Now | Expected gain | Work |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | build-speed | Include the shared Cargo settings | missing | `.cargo/config.toml:3` sets only the linker | smaller `target` (not measured) | small |
| 2 | build-speed | Do not optimize the libraries for the tests | declined | "The tests simulate physics, which takes minutes without optimization." | | |

- Say whether a gain was measured. If it was, give both values and the command.
- For a declined point, give the reason in the column "Now".
- If many points are applied or not relevant, group them in one row for each topic.
- Below the table, give your recommendation for each missing point: apply it or decline
  it, with the reason. Also describe any drawback, such as a full build in each worktree.
- Then list the points that depend on the computer instead of the project, such as
  installing `sccache`. Do not install anything.

If nothing is missing, say so, and still list the pages that you compared.

## 6. Let the user choose

Ask the user which points to apply and which ones to decline. If the user does not answer
about a point, do not apply it and do not record it. The next review then shows it again.

The points to apply are an agreed plan. Follow the `implementation` skill to build it.
Record the declined points in the same branch, in `docs/dev-standards-declined.toml`. If the
user only declines points, this record is the whole plan.

```toml
# Advice of dev-standards that this project does not follow, and the reasons.
tests-without-optimization = "The tests simulate physics, which takes minutes without optimization."
```

- Use the name that `update.ts` prints for the suggestion. The script then stops printing
  it. For any other point, choose a name that identifies the advice, as in this
  example.
- Write the user's reason. If the user agreed with your recommendation, write the reason
  that you gave there.
- When the project applies a declined point later, delete its line.
