# Just recipes

All projects use [just](https://just.systems) to run their commands, with the same recipe names, so that people and agents can use the same commands in every project. `rust.just` contains the shared recipes for Rust, `python.just` those for Python, and `typescript.just` those for TypeScript.

## Use them

Install just 1.39 or later and [Deno](https://docs.deno.com/runtime/) 2.9 or later on each computer and in CI. Some recipes run a script with Deno. To install Deno on Windows, run `winget install DenoLand.Deno`.

Then add this at the top of the project's `justfile`:

```just
import 'docs/standards/just/rust.just'

# Lists the recipes.
default:
    @just --list
```

Define `default` in the project's own `justfile`, because `just` without arguments runs the first recipe of that file.

`just check` runs these recipes, starting with the fastest:

| Recipe | What it does | Requirements |
| --- | --- | --- |
| `fmt-check` | Checks the formatting | nightly rustfmt: `rustup toolchain install nightly --profile minimal --component rustfmt` |
| `check-migrations` | Checks the project's [sqlx migrations](../databases/sqlx.md), if it has any. `fmt-check` runs it first. | Deno, if the project sets `migrations`. uv too, if there is a new migration. |
| `check-workspace-hack` | Checks that the crate [`workspace_hack`](../rust/build_speed.md#unify-the-features-in-a-workspace) is up to date, if the project has it. `clippy` runs it first. | Deno and `cargo-hakari`, if the project has the crate |
| `clippy` | Runs Clippy with the [standard's lints](../rust/lints.txt) and reports unused dependencies. Warnings are errors. | Rust 1.100 or later (fails with an older version) |
| `docs` | Builds the docs. Warnings are errors. | |
| `test` | Runs the tests | |

Two more recipes are used by `merge_loop.ts`, the script that the `implementation` skill uses to merge. If the default branch changes after all the checks passed on a branch, the script merges it into the branch and runs only these recipes:

| Recipe | What it does |
| --- | --- |
| `check-merge` | Checks the formatting and runs Clippy, which also compiles the tests |
| `test-crate <crate>` | Runs the tests of one crate. The script runs it for each crate that the branch changes. |

CI runs the remaining tests after the push. If this is not enough for a project, replace these two recipes with ones that check more.

`just update-workspace-hack` sets up the crate `workspace_hack`, or updates it after a change to the dependencies. `just fmt` formats the code and the new migrations, and `just update-standard` updates the project's copy of this repository.

## Python code

If a Rust project also has Python code, import `python.just` as well, and add its recipes to the shared ones:

```just
import 'docs/standards/just/python.just'

# Runs every check.
check: check-rust check-python

# Formats the code.
fmt: fmt-rust fmt-python

# Checks a finished branch again once it holds the newer default branch.
check-merge: fmt-check clippy check-python
```

| Recipe | What it does |
| --- | --- |
| `check-python` | Checks the formatting and the lint rules with `ruff`, and the types with `ty` for Linux, macOS and Windows |
| `fmt-python` | Formats the code and sorts its imports |

Both recipes install the tools with [uv](https://docs.astral.sh/uv/). Install uv 0.9.17 or later on each computer and in CI. On Windows, run `winget install astral-sh.uv`. The first run creates the folder `.python-tools`, which git ignores, and installs the versions pinned in [uv.lock](../python/uv.lock) there. The project's code does not need this folder.

The programs that uv installs do not start on NixOS. If the project has a Nix shell, let Nix install both tools there, and the shell does not need uv. Add this line to the `mkShell` of the project's `flake.nix`, where `pkgs` is its nixpkgs:

```nix
PYTHON_TOOLS = "${import ./docs/standards/python/tools.nix { inherit pkgs; }}/bin";
```

The recipes then use the tools in that folder. They have the versions pinned in `uv.lock`, and Nix checks their hashes. After an update of the standard, open the shell again to get the new versions.

If the project uses direnv with nix-direnv, also add this line to its `.envrc`, before `use flake`. Without it, nix-direnv can keep the old versions, because it renews the shell only when a file that direnv watches changes.

```sh
watch_file docs/standards/python/tools.nix docs/standards/python/uv.lock
```

- **Select the code to check:** `python_code := "scripts tools"`. By default, the recipes check the whole project.
- **Tell ty where to find modules**, if the code adds their folder to `sys.path` at runtime: `ty_args := "--extra-search-path scripts/shared"`.
- **Use custom ruff settings:** create a file that starts with `extend = "docs/standards/python/ruff.toml"`, and set `ruff_settings := "ruff.toml"`.

`python.just` does not contain any `set` line. If the project does not import `rust.just`, add these lines to its `justfile`:

```just
set allow-duplicate-variables
set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]
```

## TypeScript code

If the project has TypeScript code outside of web pages, import `docs/standards/just/typescript.just` in the same way. Add `check-ts` to `check` and `check-merge`, and `fmt-ts` to `fmt`.

| Recipe | What it does |
| --- | --- |
| `check-ts` | Checks the project's compiler options, the formatting, the types, the lock file and the lint rules. The lint rules are those that Deno recommends and those in [lint_rules.txt](../typescript/lint_rules.txt). |
| `fmt-ts` | Formats the code |

Install Deno as described in [Use them](#use-them). Both recipes also need the `deno.json` that the [TypeScript standard](../typescript/README.md#3-format-lint-and-check-with-deno) shows, and at least one TypeScript file. The standard also explains how to turn off a lint rule.

If the project does not import `rust.just`, add this line to its `justfile`, unless the line is already there:

```just
set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]
```

## Adapt them

A recipe or variable in the project's `justfile` replaces the shared one with the same name.

- **Add a check:** define a `check` recipe that starts with the shared ones. The project then also gets any check that is added to `rust.just` later.

  ```just
  # Runs every check.
  check: check-rust check-links
  ```

  If the new check is fast, add it to `check-merge` too.

- **Select the crates and features** that `clippy`, `docs` and `test` build. The default is `--workspace --all-features`. `test-crate` always enables all the features of its crate, so a project that needs other features must define its own `test-crate`.

  ```just
  cargo_scope := "--workspace"
  ```

- **Define a custom `clippy` recipe:** add `{{ clippy_lints }}` after `-- -D warnings`. The recipe then also gets the lints that the standard adds later. If the project has the crate `workspace_hack`, also add `check-workspace-hack` to the dependencies of the recipe.
- **Add or disable a lint:** add the project's own lints to `[workspace.lints.clippy]` in `Cargo.toml`. This table cannot disable one of the standard's lints in `just clippy`. To do that, write `#![allow(...)]` with a reason at the top of the crate. You can still list the standard's lints in the table: editors use it, and so does any `cargo clippy` command without `{{ clippy_lints }}`, for example in CI.
- **Format without rustup:** if cargo already uses nightly rustfmt, for example in a Nix shell, set `cargo_fmt := "cargo fmt"`.
- **Keep a dependency that Cargo reports as unused**, for example one that only enables a feature of another crate. Reference it in the code and give the reason:

  ```rust
  // Turns on the system's TLS certificates for the HTTP client.
  use tls_roots as _;
  ```

  Cargo does not check `[dev-dependencies]`.
- **Use an older version of Rust**, which cannot report unused dependencies: define a custom `clippy` recipe.
- **Replace a recipe** if a variable is not enough, for example to test several sets of features. Keep the recipe's name and purpose.

`rust.just` sets `windows-shell`. Remove this setting from the project's `justfile`, because just reports an error if it is set twice.

## Rules for every recipe

1. **Use the same name for the same task in every project:** `check`, `fmt`, `test`, `clippy`, `docs`, and `run` for the app.
2. **`just check` runs every CI check that can run on one machine.** CI may also build and test on other systems, so it can fail even if `just check` passes.
3. **A check does not modify tracked files.** Only `fmt` rewrites code.
4. **A check fails if a tool is missing.** If a check cannot run on the current system, it prints one line to say so.
5. **`check-fast` is optional.** Add it if `check` takes several minutes, and list what it skips in its comment.
6. **Keep the output short when a recipe succeeds**, so that failures are easy to find. Use `-q` if the tool supports it.
7. **Describe each recipe in the comment line directly above it**, which `just --list` displays. Put longer notes above that line, separated by a blank line.
8. **Make each recipe work on Windows and Linux**, or mark it `[unix]`, `[linux]` or `[windows]`. If a recipe needs more than a few lines of shell, move them to a script.
