# The recipes every Rust project shares. The README.md beside this file says how to use them.
# SPDX-License-Identifier: MIT

# A project's own recipe or variable replaces the one of the same name here.
set allow-duplicate-recipes
set allow-duplicate-variables
set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

# The standard's rustfmt.toml needs nightly rustfmt.
cargo_fmt := "cargo +nightly fmt"

# The crates and features that clippy, the tests and the docs build.
cargo_scope := "--workspace --all-features"

# The lints of the Rust standard, as arguments for clippy.
clippy_lints := prepend("-D clippy::", read(source_directory() / "../rust/lints.txt"))

# The folders of the project's sqlx migrations, such as `migrations`. Without one, no recipe looks for them.
migrations := ""

# The database of the migrations, as sqlfluff names it, such as `postgres`.
sql_dialect := "sqlite"

# The scripts need every permission, because Deno does not limit the programs that they start, such as git.
migrations_script := "deno run -A --no-config docs/standards/databases/migrations.ts"

# `update.ts` and `workspace_hack.ts` use a package, which the lock file pins. Each recipe adds the script's path.
locked_script := "deno run -A --no-config --lock=docs/standards/deno.lock --frozen docs/standards/"

# Cargo takes the compiled libraries from sccache where it is installed. An empty RUSTC_WRAPPER turns it off.
export RUSTC_WRAPPER := env("RUSTC_WRAPPER", if os() == "windows" { `(Get-Command sccache -ErrorAction Ignore).Name` } else { `command -v sccache || true` })
# Without this, Cargo compiles most libraries that use macros again in each worktree.
export SCCACHE_CACHE_PROC_MACROS := env("SCCACHE_CACHE_PROC_MACROS", "1")
# Without this, each worktree compiles again every library that reads a path in `target`, such as
# serde. It also compiles again every library that uses one of them.
export SCCACHE_BASEDIRS_GIT_ROOT := env("SCCACHE_BASEDIRS_GIT_ROOT", "true")
# Without this, a library that reads the path of its own folder with `env!` could get the path of another
# worktree. build_speed.md says what to do in the cases that remain.
export SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS := env("SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS", "CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH")
# If its server ends during a build, sccache compiles without it instead of failing.
export SCCACHE_IGNORE_SERVER_IO_ERROR := env("SCCACHE_IGNORE_SERVER_IO_ERROR", "1")

# Runs every check.
check: check-rust

# Runs the shared Rust checks, the quickest first.
check-rust: fmt-check clippy docs test

# Formats the code.
fmt: fmt-rust

# Formats the Rust code.
fmt-rust: fmt-migrations
    {{ cargo_fmt }} --all

# Checks the format of the code.
fmt-check: check-migrations
    {{ cargo_fmt }} --all -- --check

# Formats the sqlx migrations that the default branch does not have yet, in a project that has some.
fmt-migrations:
    {{ if migrations == "" { "" } else { migrations_script + " --dialect " + sql_dialect + " " + migrations } }}

# Checks the format of the new sqlx migrations, and that the merged ones did not change.
check-migrations:
    {{ if migrations == "" { "" } else { migrations_script + " --check --dialect " + sql_dialect + " " + migrations } }}

# Cargo before 1.100 ignores `build.warnings`, and says nothing.
[private]
needs-rust-1-100:
    @{{ if `cargo --version` =~ '^cargo 1\.\d\d?\.' { error("clippy needs Rust 1.100 to find unused dependencies: run `rustup update stable`, or raise the version that the project pins") } else { "" } }}

# Prints a line if the recipes do not use sccache. `just` runs this once per command.
[private]
says-without-sccache:
    @{{ if RUSTC_WRAPPER == "" { "echo 'sccache is not installed, or RUSTC_WRAPPER turns it off, so the first build of a new worktree is slower. See docs/standards/rust/build_speed.md.'" } else { "" } }}

# `-D warnings` leaves Cargo's own warnings alone, such as the one for an unused dependency.
# `build.warnings` makes them errors too.

# Runs clippy with the standard's lints and finds unused dependencies, where a warning is an error.
clippy: needs-rust-1-100 says-without-sccache check-workspace-hack
    cargo clippy -q {{ cargo_scope }} --all-targets --locked --config "build.warnings='deny'" -- -D warnings {{ clippy_lints }}

# Checks that the crate workspace_hack is up to date, in a project that has it.
check-workspace-hack:
    {{ if path_exists(justfile_directory() / ".config/hakari.toml") == "true" { locked_script + "rust/workspace_hack.ts --check" } else { "" } }}

# Sets up the crate workspace_hack, or updates it after a change to the dependencies.
update-workspace-hack:
    {{ locked_script }}rust/workspace_hack.ts

# Builds the docs, where a warning, such as a broken link, is an error.
docs: says-without-sccache
    cargo doc -q {{ cargo_scope }} --no-deps --locked --config "build.rustdocflags=['-Dwarnings']"

# Runs the tests.
test: says-without-sccache
    cargo test -q {{ cargo_scope }} --locked

# `merge_loop.ts` runs these two when the default branch moved after every check passed.

# Checks a finished branch again once it holds the newer default branch: all but the tests and the docs.
check-merge: fmt-check clippy

# Runs one crate's tests.
test-crate crate: says-without-sccache
    cargo test -q -p {{ crate }} --all-features --locked

# Copies the coding standards and the skills of dev-standards, staged: its main branch, or a tag, a branch or a full commit hash.
update-standard ref="main":
    {{ locked_script }}update.ts '{{ ref }}'
