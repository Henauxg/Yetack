# Just recipes

Every project runs its commands with [just](https://just.systems), under the same names, so that a person or an agent who knows one project knows them all. `rust.just` holds the recipes that Rust projects share.

## Use them

At the top of the project's `justfile`:

```just
import 'docs/standards/just/rust.just'

# Lists the recipes.
default:
    @just --list
```

`default` stays in the project: plain `just` runs the first recipe of the project's own file.

`just check` then runs, the quickest first:

| Recipe | What it does | Needs |
| --- | --- | --- |
| `fmt-check` | Checks the format | nightly rustfmt: `rustup toolchain install nightly --profile minimal --component rustfmt` |
| `clippy` | Runs clippy and finds unused dependencies, warnings as errors | Rust 1.100 for the unused dependencies |
| `docs` | Builds the docs, warnings as errors | |
| `test` | Runs the tests | |

Two more are for `merge_loop.py`, which the `implementation` skill merges with. When the default branch moved after every check passed on a branch, it brings that in and runs only these:

| Recipe | What it does |
| --- | --- |
| `check-merge` | Checks the format and runs clippy, which also compiles the tests |
| `test-crate <crate>` | Runs the tests of one crate, for each crate that the branch changes |

CI runs the other tests after the push. A project where that is not enough replaces them with recipes that check more.

`just fmt` formats the code, and `just update-standard` updates the project's copy of this repository.

## Adapt them

A recipe or a variable in the project's `justfile` replaces the shared one of the same name.

- **Add a check**: write a `check` that starts with the shared ones. A check added to `rust.just` later then reaches the project too.

  ```just
  # Runs every check.
  check: check-rust check-js
  ```

  Add it to `check-merge` too when it is quick.

- **Choose the crates and features** that `clippy`, `docs` and `test` build. The default is `--workspace --all-features`. `test-crate` turns on all of its crate's features: a project that builds with others writes its own.

  ```just
  cargo_scope := "--workspace"
  ```

- **Format without rustup**, where the nightly rustfmt is already the one cargo runs, as in a Nix shell: `cargo_fmt := "cargo fmt"`.
- **Keep a dependency that Cargo calls unused**, such as one that is there to turn on a feature of another crate. Name it in the code, with the reason:

  ```rust
  // Turns on the system's TLS certificates for the HTTP client.
  use tls_roots as _;
  ```

  Cargo does not check `[dev-dependencies]`.
- **Replace a recipe** when a variable is not enough, for example to test several sets of features. Keep its name and what it promises.

`rust.just` sets `windows-shell`, and just refuses a setting made twice: remove it from the project's `justfile`.

## Rules for every recipe

1. **The same job has the same name in every project**: `check`, `fmt`, `test`, `clippy`, `docs`, and `run` for the app.
2. **`just check` runs every CI check that one machine can run.** CI can do more, such as builds and tests on other systems, so it can still fail after `check` passes.
3. **A check changes no tracked file.** Only `fmt` rewrites code.
4. **A missing tool fails the check.** A check that a system cannot run says so in one line.
5. **`check-fast` is optional**, for when `check` takes minutes. Its comment says what it leaves out.
6. **Little output when all is well**, so that a failure is easy to find: `-q` where the tool has it.
7. **One line above each recipe says what it does.** `just --list` shows it. Longer notes go above that line, after a blank line.
8. **A recipe works on Windows and Linux**, or is marked `[unix]`, `[linux]` or `[windows]`. More than a few lines of shell go in a script.
