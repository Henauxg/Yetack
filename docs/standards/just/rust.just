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

python := if os() == "windows" { "python" } else { "python3" }

# Runs every check.
check: check-rust

# Runs the shared Rust checks, the quickest first.
check-rust: fmt-check clippy docs test

# Formats the code.
fmt: fmt-rust

# Formats the Rust code.
fmt-rust:
    {{ cargo_fmt }} --all

# Checks the format of the code.
fmt-check:
    {{ cargo_fmt }} --all -- --check

# Cargo before 1.100 ignores `build.warnings`, and says nothing.
[private]
needs-rust-1-100:
    @{{ if `cargo --version` =~ '^cargo 1\.\d\d?\.' { error("clippy needs Rust 1.100 to find unused dependencies: run `rustup update stable`, or raise the version that the project pins") } else { "" } }}

# `-D warnings` leaves Cargo's own warnings alone, such as the one for an unused dependency.
# `build.warnings` makes them errors too.

# Runs clippy with the standard's lints and finds unused dependencies, where a warning is an error.
clippy: needs-rust-1-100
    cargo clippy -q {{ cargo_scope }} --all-targets --locked --config "build.warnings='deny'" -- -D warnings {{ clippy_lints }}

# Builds the docs, where a warning, such as a broken link, is an error.
docs:
    cargo doc -q {{ cargo_scope }} --no-deps --locked --config "build.rustdocflags=['-Dwarnings']"

# Runs the tests.
test:
    cargo test -q {{ cargo_scope }} --locked

# `merge_loop.py` runs these two when the default branch moved after every check passed.

# Checks a finished branch again once it holds the newer default branch: all but the tests and the docs.
check-merge: fmt-check clippy

# Runs one crate's tests.
test-crate crate:
    cargo test -q -p {{ crate }} --all-features --locked

# Copies the coding standards and the skills of dev-standards, staged: its main branch, or a tag, a branch or a full commit hash.
update-standard ref="main":
    {{ python }} docs/standards/update.py '{{ ref }}'
