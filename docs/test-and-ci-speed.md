# Test and CI speed

A warm `just check` takes about two minutes, and each CI job about ten. These rules keep them there.

## Measure

- `cargo test --workspace` prints each test file's time on its `test result` line. A file past 10 s needs a look.
- Each CI run shows its steps' times in the Actions tab.

## Tests

- A test waits for the event under a deadline, never a fixed time, as the standard's "Write deterministic tests" asks ([implementation.md](standards/rust/implementation.md)).
- A test copies the daemon through `crates/yetack/tests/support/stripped_daemon.rs`, never the debug binary itself, because a large part of that one is debug info, and a test that copies it runs at the disk's speed.
- Logic is tested in unit tests. An integration test that starts processes or runs a script covers what only that shows: one test per behaviour, not one per case.

## Builds

- Every crate keeps only line tables in dev and test builds. `.cargo/config.toml` includes the shared settings, which set this once the clone is [set up](./development.md#set-up-a-new-clone). The workspace's `Cargo.toml` repeats the setting for the dependencies, so that a build for a debugger (`CARGO_PROFILE_DEV_DEBUG=full`) does not compile them again. Keep both.
- A heavy dependency, with C or C++ code, a procedural macro or a large tree of crates, goes behind a feature when only some builds need it, as the speech library is behind `voice`.
- While working, test the crate you change with `cargo test -p <crate>`, and run `just check-fast` before a commit, or `just check` for a change to dictation. On a laptop, build at low priority with fewer jobs: `nice -n 19 env CARGO_BUILD_JOBS=4 cargo ...`.

## CI

- One step per check: clippy already type-checks, so no `cargo check` of the same targets beside it.
- A feature set gets its own clippy and test steps only when it compiles code that the other steps do not.
- A step that builds a release or an artifact goes in the Release workflow, which runs by hand for a release, not in CI.
