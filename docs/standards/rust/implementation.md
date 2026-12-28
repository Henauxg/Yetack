# Implementation

## Panics

### Let Clippy check what it can

`just clippy` denies each lint of [lints.txt](lints.txt), such as those that
find a panic ([api_design.md](api_design.md#do-not-panic)). The settings in
[clippy.toml](clippy.toml) ban functions that the rules below name.

If a lint is wrong, or if review allows the code, add an `expect` attribute with
the reason. The compiler tells you when the attribute is no longer needed:

```rust
#[expect(
    clippy::expect_used,
    reason = "the rules table ships with the binary and is checked at startup"
)]
fn rules_table() -> RulesTable {
    RulesTable::parse(RULES).expect("the shipped rules table parses")
}
```

An `expect` fails where its lint does not fire. For a lint that fires on one
system only, write `#[cfg_attr(windows, expect(...))]`. `wildcard_imports` does
not fire in a crate's test build: write `#[cfg_attr(not(test), expect(...))]`.

Tests may use `unwrap`, `expect`, `panic!` and an index. Clippy accepts them in
`#[test]` functions and in `#[cfg(test)]` modules. In a workspace, it still
reports them in the helper functions of an integration test. If a test has such
helpers, mark the whole test as test code. Write this line at the top of its main
file, such as `tests/orders.rs`. It also covers the modules of that file:

```rust
#![cfg(test)]
```

An index (`v[i]`) and the subtraction of a `Duration` can panic too. Instead of
an index, iterate or use `.get(i)`. Instead of the subtraction, use
`saturating_sub`, or `checked_sub` for an `Instant`. If the surrounding code
clearly makes the panic impossible, an `expect` attribute that says how is fine.
Clippy does not report `-=` on a `Duration`.

### Prefer pattern matching to check-then-unwrap

Do not rely on a runtime check to make a panicking call safe. Let a pattern
prove it to the compiler.

```rust
// Good: the match proves that `option` is `Some`, so no panic is possible.
if let Some(value) = option {
    use_value(value);
}

// Bad: the `unwrap` is correct only because of the check before it.
if option.is_some() {
    use_value(option.unwrap());
}
```

### Prefer `expect` to `unwrap`

Where a panic is allowed, write `expect` with a message saying why the value is
there, never `unwrap`.

### Check invariants with `debug_assert!`

`debug_assert!` may check an invariant the code already guarantees. It runs in
development builds and does nothing in release builds, so it finds bugs early
and never fails for a user. `assert!` outside tests is a panic, and follows the
panic rule.

### Give assertions a context string

Many assertions are clearer with a message saying why they should hold or what
broke them. Use the optional format string of `assert!` and `debug_assert!`.
Consider one especially:

- instead of a comment next to the assertion: the message appears in the
  output;
- when users may see the failure: a sentence helps them more than a Rust
  expression;
- when printing a value shows why it failed;
- to say whether a failure means the caller misused an API, or the
  implementation has a bug.

```rust
// Explains why the assertion holds.
debug_assert!(
    values.is_sorted(),
    "`values` comes from a `PriorityQueue`, so it is sorted"
);

// Prints the value that broke it.
assert!(refund > 0, "a refund must be positive, got {refund:?}");

// Flags a misuse of the API.
debug_assert!(
    self.stream.is_some(),
    "call connect() before executing queries"
);

// Bad: the message only repeats the condition.
assert!(values.is_sorted(), "values should always be sorted");
```

### Do not call `panic::catch_unwind`

Do not call `panic::catch_unwind`. It works only with `panic = "unwind"`, and
code that relies on it to recover hides the bug that panicked.

It is allowed as one more protection at a critical entry point, in code that
already does most of what it can to avoid panics. The `expect` attribute says how
that code avoids them. Nothing may rely on `catch_unwind`.

## Writing code

### Do not overuse type inference

Write enough explicit types that someone who knows the codebase can tell what
the inferred types are. Prefer a type on the variable to a turbofish. When the
compiler forces a turbofish, `_` inside it is fine. In a `let ... else`, a
turbofish is fine too, because a type there would have to annotate the pattern.

Add a type in particular:

- on the result of a method with a generic return type, such as `.into()` or
  `.parse()`;
- on the result of a complex iterator chain.

### Match every variant of a `#[non_exhaustive]` enum

When matching a `#[non_exhaustive]` enum, list every variant. Variants that
need nothing go in the wildcard arm. When only some variants matter, use an
`if let` or a `let ... else`.

```rust
#[non_exhaustive]
pub enum Shape {
    Circle,
    Square,
    Triangle,
}

// Good
fn process_shape(shape: Shape) {
    match shape {
        Shape::Circle => println!("It's a circle"),
        Shape::Square => println!("It's a square"),
        // Triangle and any later variant need nothing.
        Shape::Triangle | _ => {}
    }
}

// Good
fn process_shape(shape: Shape) {
    if let Shape::Circle = shape {
        println!("It's a circle");
    }
}

// Bad
fn process_shape(shape: Shape) {
    match shape {
        Shape::Circle => println!("It's a circle"),
        _ => {}
    }
}
```

Exception: only some variants matter, and a `match` reads more clearly than an
`if let`.

### Prefer a `for` loop to an unclear combinator chain

- Avoid long, complex combinator chains.
- Do not build a chain in the header of a `for` loop. Assign it to a variable,
  whose name says what it is, and loop over the variable.
- Avoid `Iterator::for_each` without a good reason. A `for` loop usually reads
  better.

A combinator is better for a short chain, and where it holds logic the loop
would have to write out.

```rust
// Bad: conditions and outside state inside a chain.
let mut error_count = 0;
let _processed_items: Vec<_> = items
    .into_iter()
    .map(transformation_that_may_fail)
    .map(|result| {
        if result.is_err() {
            error_count += 1;
        }
        result
    })
    .filter_map(Result::ok)
    .collect();

// Good
let mut error_count = 0;
let mut processed_items = Vec::with_capacity(items.len());

for item in items {
    match transformation_that_may_fail(item) {
        Ok(val) => processed_items.push(val),
        Err(_) => error_count += 1,
    }
}
```

```rust
// Bad: a chain in the loop's header.
for bug in bug_descriptions
    .iter()
    .filter_map(|description| parse_bug_description(description).ok())
    .filter(|bug| bug.priority <= Priority::P1)
{
    assign_bug(bug);
}

// Good
let urgent_bugs = bug_descriptions
    .iter()
    .filter_map(|description| parse_bug_description(description).ok())
    .filter(|bug| bug.priority <= Priority::P1);

for bug in urgent_bugs {
    assign_bug(bug);
}
```

```rust
// Good: the combinator holds the logic.
let threshold_exceeded = values.iter().any(|&v| v > threshold);

// Bad: the loop rewrites what `any()` does.
let mut threshold_exceeded = false;
for v in values {
    if v > threshold {
        threshold_exceeded = true;
        break;
    }
}
```

### Build strings with `format!` and `write!`

Use `format!()` or `write!()`:

- to join more than two strings: `format!("{a}{b}{c}")`, not `a + b + c`;
- to substitute values into a literal string, instead of `str::replace`.

They allocate less than `+`, and standard format strings are better than a
templating syntax of our own.

### Do not store a path of the build in a program

Do not keep a path of the source folder or of `target` in a library or a
program. Such a path can come from `env!("CARGO_MANIFEST_DIR")`,
`env!("OUT_DIR")`, a variable that a build script or `.cargo/config.toml` sets,
or the code that a procedural macro generates. The path is wrong when the
program runs on another computer. It can also be wrong in another worktree,
because [`sccache`](build_speed.md#reuse-the-compiled-libraries-in-every-worktree)
can reuse a library that was compiled elsewhere.

- To use a file of the project, put its content in the program with
  `include_str!`, `include_bytes!` or `include!`. The path in these macros can
  use `env!`, because only the content is stored.
- To open a file while the program runs, find it from the folder of the
  executable, an argument or the configuration.

```rust
// Good: the program contains the text.
const HELP: &str = include_str!("../assets/help.txt");

// Bad: the program looks for the file in the folder where it was compiled.
let help = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/help.txt"))?;
```

Tests, benchmarks, build scripts and development tools can use such paths, for
example `env!("CARGO_MANIFEST_DIR")`. They run in the worktree that compiled
them, and `sccache` does not cache programs. A library that only they use can
store `env!("CARGO_MANIFEST_DIR")`, but no other path of the build.

If another library must store such a path, use `env!("CARGO_MANIFEST_DIR")`
somewhere in its code. `sccache` then keeps a separate copy of the library for
each worktree. If the code does not use it yet, add this constant:

```rust
// This library stores a path, so sccache must not share it between worktrees.
const _: &str = env!("CARGO_MANIFEST_DIR");
```

This does not help for C and C++ code that a build script compiles.

### Do not run code before `main()`

Do not make code run before `main()`, for example with the
[`ctor`](https://docs.rs/ctor/latest/ctor/) crate.

## Concurrency

### Never read through a poisoned mutex

Never access the content of a poisoned mutex, however tempting the case.

Exception: code whose work must still run after a panic, such as starting
and stopping a child process, may read the content if both of these conditions
are true:

- the content is valid whatever state the code that panicked left it in. An
  example is an enum, if the code handles each of its values;
- the code must still run, because skipping it has worse consequences than the
  panic, such as processes left running after the program ends.

The `expect` attribute at each such read says why both conditions are true
there.

## Databases

### Check queries as the code compiles

Send each query to the database through a library that checks it as the code
compiles. The library must check the SQL against the database's schema, and the
types of the parameters and of the rows that the query returns. sqlx's `query!`,
`query_as!` and `query_scalar!` macros check it against a database, or against
the query data that `cargo sqlx prepare` saves. Diesel's query builder checks it
through Rust's types.

Clippy bans sqlx's `query`, `query_as`, `query_scalar` and `QueryBuilder`. If SQL
must be built as the program runs, add an `expect` attribute. Clippy does not
report `QueryBuilder::default`, the `_unchecked!` macros, or a text passed
directly to a connection or a pool. It does not report `raw_sql` either. Use
`raw_sql` only for a statement that the macros do not support.

```rust
// Good: a misspelled column, or an `id` of the wrong type, stops the build.
let user = sqlx::query_as!(User, "SELECT id, name FROM users WHERE id = $1", id)
    .fetch_one(&pool)
    .await?;

// Bad: the same mistakes show only when the query runs.
let user = sqlx::query_as::<_, User>("SELECT id, name FROM users WHERE id = $1")
    .bind(id)
    .fetch_one(&pool)
    .await?;
```

A query is code in a language the Rust compiler does not read. If a library
checks it as the code compiles, a typo or a change to the schema makes the build
fail, instead of a request in production.

### Never change a merged migration

A migration can change on its branch. Once the default branch has it, do not
change, rename or delete the file. Write a new migration instead.

sqlx stores a checksum of each migration that it applies. When the program
starts, sqlx returns an error if the file has changed, even in a comment, or if a
migration that it applied is missing.

If the project uses sqlx, give the folders of its migrations to the shared
recipes, as described in [sqlx migrations](../databases/sqlx.md).
`just check` then finds these changes, and `just fmt` formats the new migrations.

## Macros

### Prefer plain Rust to macros

To express an API, prefer, in this order:

1. ordinary Rust functions, types, traits and modules;
2. `macro_rules!` macros;
3. other code generation, such as a build script;
4. procedural macros.

When choosing a macro or generated code, weigh its costs:

- editors, code search and other tools work less well on code using macros;
- macros create dialects of the language, which make it harder to move
  across the codebase, and a reader can assume less about a macro call than
  about ordinary code;
- refactorings across the codebase become harder and more expensive.

A `macro_rules!` macro works on the syntax tree, so it is less fragile than
textual code generation. Use it for simple generation.

A procedural macro is worth these costs if it checks what the compiler cannot.
For example, sqlx's query macros check SQL against the database's schema
([Check queries as the code compiles](#check-queries-as-the-code-compiles)).

### Declare the files that a procedural macro reads

If a procedural macro of the project reads a file, also generate this line, with
the absolute path of the file:

```rust
const _: &[u8] = include_bytes!("<absolute path of the file>");
```

Otherwise, Cargo and `sccache` do not detect a change to the file. They can then
reuse a crate that was compiled with another version of it.

## Unsafe code

### Write unsafe code only when safe code cannot do it

Do not write unsafe code unless there is no way to do the same with safe code.
When unsafe code is needed:

- wrap it in a safe abstraction, kept apart from the rest of the logic, ideally
  in its own crate with few dependencies beyond the standard library;
- add a comment starting with `SAFETY:` that explains why the code is correct;
- justify it technically, for one block or for a whole file or crate. The
  justification answers: why is the code not written safely? If the reason is
  performance, where are the benchmarks?

## Unstable features

### Use stable Rust

Do not use unstable language or library features. Formatting with nightly
rustfmt ([organization.md](organization.md#formatting)) does not count: it is
a tool, and the code still builds on stable.

## Tests

### Use the built-in test harness

Tests use the built-in `#[test]`. Unit tests sit in a `mod tests` at the end of
the file they test, with `use super::*`. Integration tests sit in the crate's
`tests/` directory.

### Write deterministic tests

A test gives the same result on every run: on a fast machine or a loaded one,
alone or beside other tests. Avoid what makes it depend on timing or on other
tests:

- Sleeping, then asserting. Wait for the event itself, under a deadline long
  enough for a loaded machine. Only a failing test waits that long.
- Waiting on an event that can no longer come. When the process a test waits
  on exits, fail at once with its output.
- Asserting that nothing happens within a short delay. Show it with a signal
  or a paused clock.
- Blocking with no time limit. For example, use `recv_timeout` instead of `recv`.
- Real time. Pause or inject the clock, as `#[tokio::test(start_paused = true)]`
  does.
- Unseeded randomness, and the order of a hash map or a folder listing.
- State shared between tests. Each test gets its own temp folder, `HOME` and
  port, and leaves the process's environment and current folder alone: every
  test of the binary shares them.
- What a forked child inherits: open files and locks. Release a lock
  explicitly, and stop child processes in a `Drop`, which also runs on a panic.

### Fuzz targets follow the test rules

A fuzz target feeds random input to a function and reports a bug by panicking,
as a test does. A crate's fuzz targets sit in a `fuzz/` crate beside it,
outside the workspace, because `cargo-fuzz` runs on nightly Rust. Their code
still builds on stable: nightly is a tool here, as it is for rustfmt.

`just clippy` does not reach a crate outside the workspace. A project with fuzz
targets lints them with a recipe of its own, which passes `{{ clippy_lints }}`
to a `cargo clippy` run in their folder. Clippy does not treat a fuzz target as
a test, so each one allows the panic lints at its top:

```rust
#![no_main]
#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a fuzz target reports a bug by panicking"
)]
```
