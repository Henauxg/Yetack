# Build speed

These settings make builds faster, and some of them make `target` smaller. They matter
most when several sessions build at the same time, each in a worktree of its own.

| setting | where | main gain |
| --- | --- | --- |
| Link with `rust-lld`, the linker that comes with Rust | every project, on Windows | faster rebuilds after a small change |
| Reduce the debug info | every project | a smaller `target` |
| [Unify the features](#unify-the-features-in-a-workspace) | a workspace of several crates | faster builds of one crate after a build of the whole workspace |
| [Install `sccache`](#reuse-the-compiled-libraries-in-every-worktree) | every computer with several worktrees | a faster first build of a new worktree |
| [Do not optimize the libraries for the tests](#optimize-less-for-the-tests) | a project that optimizes its libraries in development builds | a faster first build of the tests |
| [Link a large library dynamically](#link-a-large-library-dynamically) | a program with a very large library, such as Bevy | faster rebuilds of the program after a small change |

[update.py](../update.py), which copies these standards into a project, says which of the
first three the project still lacks, unless the project declined them.
`/review-dev-setup build-speed` compares the project with the whole page.

## Set them up

1. Add this line at the top of `.cargo/config.toml`. Cargo then reads
   [cargo_config.toml](cargo_config.toml), which sets the linker, the debug info and the
   folder of `clippy.toml`. This needs Rust 1.94 or later.

   ```toml
   include = ["../docs/standards/rust/cargo_config.toml"]
   ```

2. Remove the settings that the project has in common with the shared file. If the
   project needs another value for one of them, set it in its own `.cargo/config.toml`,
   because a value in its `Cargo.toml` has no effect. If the
   project sets its own `CLIPPY_CONF_DIR`, write it as a table, as the shared file does.
   Cargo fails if one file uses a table and the other a string.
3. If the workspace has several crates, install `cargo-hakari` with
   `cargo install cargo-hakari --locked`, on each computer and in CI. Then run
   `just update-workspace-hack`. It needs the [shared recipes](../just/README.md) and
   Python 3.11 or later.

Cargo compiles everything again after this change, once in each worktree. Make the
change when no other session is building, because several full builds at once slow each
other down.

With the reduced debug info, a backtrace still shows files and lines, but a debugger no
longer shows the values of variables. To use a debugger, set the environment variable
`CARGO_PROFILE_DEV_DEBUG` to `full` for the build:

```sh
CARGO_PROFILE_DEV_DEBUG=full cargo build
```

In PowerShell, run `$env:CARGO_PROFILE_DEV_DEBUG = "full"` first. It applies until you
close the terminal or run `Remove-Item Env:CARGO_PROFILE_DEV_DEBUG`. If your editor starts
the build, set the variable in the editor's settings.

The first build with this variable compiles everything again. Cargo keeps the results of
both kinds of build, so you can switch between them without compiling everything each
time.

## Unify the features in a workspace

Cargo compiles a library with the features that the crates in the current command
need. `cargo test -p <crate>` and `cargo test --workspace` can therefore need
different features of the same library. Cargo then compiles this library twice. It
also compiles every library that depends on it twice.

To avoid this, the workspace has a helper crate, `workspace_hack`, that contains no
code. It depends on these libraries, with all the features that the workspace needs.
Every other crate depends on the helper crate.
[`cargo-hakari`](https://docs.rs/cargo-hakari) generates the dependency list of the
helper crate.

- Run `just update-workspace-hack` after a change to the dependencies or their
  features, and after you add a crate. The first run creates the helper crate and
  `.config/hakari.toml`. Each run adds the helper crate to the crates that lack it.
- `just clippy`, which is part of `just check`, fails if the helper crate is out of date.
- Phone apps, web pages and static Linux builds (`musl`) do not use the helper crate,
  because they would get the features and the libraries of the desktop programs.
- Some other crates should not use the helper crate either: a small program that must
  stay small, a crate that is also built without its default features, and a crate that
  a fuzz crate uses. After the first run, list such a crate in `.config/hakari.toml`,
  with every crate of the workspace that it uses, directly or not. Then run the recipe
  again, which removes the helper crate from them.

  ```toml
  [final-excludes]
  workspace-members = ["small_tool", "library_of_small_tool"]
  ```

  To check the list, run `cargo tree -p small_tool -i workspace_hack`. If the list is
  complete, Cargo says that `workspace_hack` did not match any packages. Otherwise, it
  shows the crates to add.
- `platforms` in `.config/hakari.toml` lists the systems that the project is developed
  on. The first run writes Windows and Linux on x86-64, and macOS on ARM. Add yours if it
  is missing. Otherwise, your computer compiles some libraries twice, such as
  `windows-sys`.

## Reuse the compiled libraries in every worktree

[`sccache`](https://github.com/mozilla/sccache) keeps the compiled libraries of all
projects in one cache. A new worktree then takes them from the cache instead of
compiling them. The shared recipes use it on each computer where it is installed, so CI
and other people do not need it. If it is not used, the recipes that compile print a
line that says so.

- To install it, run `winget install Mozilla.sccache` on Windows, or
  `cargo install sccache --locked`.
- To turn it off, set the environment variable `RUSTC_WRAPPER` to an empty value. To use
  another program in place of `sccache`, set `RUSTC_WRAPPER` to its name. The recipes
  ignore `build.rustc-wrapper` in Cargo's settings.
- Cargo commands that you run without `just` do not use it. This does not make Cargo
  compile anything again.
- It does not make `target` smaller, because each `target` keeps its own copy of the
  libraries. The cache takes up to 10 GB more.
- On Windows, it can cache macro crates only if the project sets its linker, as
  `cargo_config.toml` does. Otherwise, Cargo compiles the macro crates again in each
  worktree, and many libraries that use them.

## Optimize less for the tests

Some programs, such as games, are too slow in a development build unless Cargo optimizes
their libraries. Such a project sets `opt-level` for all libraries in
`[profile.dev.package."*"]`. The tests use the same setting, but most of them do not need
it. In the `Cargo.toml` of the workspace, turn it off for the tests:

```toml
[profile.dev.package."*"]
opt-level = 3

[profile.test.package."*"]
opt-level = 0
```

`cargo run` still optimizes the libraries. The setting for the tests saves time in a
worktree where you only build the tests. If you build both, Cargo compiles the libraries
twice, so the first builds take longer in total, and `target` becomes larger.

If some tests are then too slow, optimize the crate in which they spend their time, and
measure them again. This can be a crate of the project or a library:

```toml
[profile.test.package.slow_crate]
opt-level = 2
```

Use level 2 or 3. At a lower level, a crate uses generic code that its libraries already
compiled, for example the collections of the standard library. This code is slow if the
libraries are not optimized.

## Link a large library dynamically

After a small change to a program, Cargo spends most of the time on linking if the
program has a very large library. Some libraries have a feature that links them
dynamically. Bevy's is `dynamic_linking`. Add a second recipe for it to the `justfile`:

```just
# Runs the game, with faster rebuilds after a change.
run-fast:
    cargo run --features bevy/dynamic_linking
```

- The first run compiles part of the library again, which can take many minutes.
- Start the program with `cargo run`, which tells the system where the dynamic libraries
  are.
- Do not use the feature in a release, because the program then needs the dynamic
  libraries of Bevy and of Rust's standard library to start.
- Do not add a feature to the project that turns on `dynamic_linking`. The shared recipes
  turn on all features, so the tests would then link dynamically.
- On Windows, Bevy also needs optimized libraries, which `[profile.dev.package."*"]` sets
  in [the previous section](#optimize-less-for-the-tests). Otherwise, the linker fails
  with the error "too many exported symbols".

## What to expect

In a large workspace, the shared settings and the helper crate together can halve the
time of a full build and the size of `target`. With `sccache`, the first build of a new
worktree can take less than half of the remaining time. After a full build, a build of
one crate takes seconds instead of minutes, because Cargo reuses the libraries.

The helper crate can make a program slightly larger, because the program gets features
that only other programs need.

We do not use a shared `build.build-dir`. It would save time and disk space, because all
projects would use the same compiled libraries. However, Cargo locks the folder during a
build. The builds of different projects would then wait for each other.
