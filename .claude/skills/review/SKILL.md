---
name: review
description: Review code for correctness, for a pull request, a branch, the working tree or a path. Checks that the code works and does what it must, that it handles edge cases and errors, and that a user, a file or a network peer cannot make it misbehave. With the `fix` argument, fix the bugs found, each with a test, in passes, until a pass finds none. Use when asked to review changes for bugs or security holes, check that code works, or find unhandled cases. For style and the coding standard, use the review-standard skill.
license: MIT, in LICENSE.txt
---

# Review code for correctness

This skill checks that code works: it does what it is supposed to do for every
possible input, it reports errors properly, and external input cannot make it
misbehave. With `fix`, it also fixes the bugs it finds.

Style and the coding standard are out of scope, because `/review-standard` checks
them. Report a violation of the standard here only if it causes a bug, such as a
panic on input that a user can supply. The rule on new dependencies is the exception:
check it here (step 5).

## Arguments

`/review [fix] [target] [intent]`

- `fix`: fix the bugs found, in several passes (see below). Without it, only report
  them.
- `target`: what to review:
  - nothing: the changes of the current branch. This includes the commits since it
    left the default branch, uncommitted changes and untracked files;
  - a pull request number or URL: its changes compared to its base;
  - a branch or a commit range: `main..feature`;
  - a path (a file, a directory, a crate): all of its code, including unchanged code.
- `intent`: any other text describes what the code must do. It takes precedence over
  the other sources listed in step 1.

## What to review

- Review code in any language. The cargo commands below are for Rust. For other
  languages, build and test with the tools that the repository provides.
- When you review changes, look at the changed code and at everything it affects:
  the callers of a changed function, the users of a changed type, and the data that
  the code reads or writes (saved files, the database, network messages). If the
  change causes a bug in other code, report it as a finding of the change.
- If a bug is in code that the change does not modify or depend on, it is a
  pre-existing bug. List it separately, and fix it only if the user asks.

## 1. Find what the code must do

Before looking for bugs, write a short list of the behaviors that the code must
have, with the source of each one. Use these sources:

- the intent given as an argument;
- the pull request's description, and the issues it links;
- the commit messages;
- the specs and design documents that the code implements, often in `docs/`;
- doc comments and the existing tests;
- for a path: the module's documentation and its callers.

If two sources disagree, for example the code and the spec, report it as a finding
that needs a decision. If no source says what the code must do, write down what you
assume, and mark the findings that depend on this assumption.

## 2. Collect the code to review

`scope.py`, in this skill's folder, lists the files to review, the command that shows
their changes, the crates that contain them, and the workspace crates that depend on
those crates. Run it with `python3` (or `python`, depending on your system) and the
target. Omit the target to review the current branch. It requires Python 3.11 or
later.

Read each changed file completely, in addition to the diff. Find the code that
depends on the changes by searching for the names of the changed functions, types and
fields. The script only finds the dependencies between crates. A crate can also
depend on the changed code by starting a program, reading a file at runtime or
receiving a message. You can only find these cases by reading the code.

## 3. Build, test and run the code

Use quiet flags to keep the output short. If the project's checks already ran on
exactly this code, do not run them again. For each crate listed in step 2:

1. **Build:** `cargo check -q -p <crate> --all-targets`.
2. **Test:** `cargo test -q -p <crate>`. Report a failing test as a finding. If it
   fails in the same way on the base, report it as pre-existing.
3. **Lint:** `cargo clippy -q -p <crate> --all-targets`. Keep the diagnostics of the
   `correctness` and `suspicious` groups, and any other that indicates a bug.

Then run the code if possible: a command-line tool on real input, or the app through
the repository's scripts or `justfile` recipes. This can reveal bugs that are hard to
see by reading.

When you check the fixes of an earlier pass, build and lint only the crates that the fixes
change, and run only the tests that the fixes affect. The `implementation` skill runs
every check again before it merges.

If you cannot run a step, for example because a tool is missing or the base does not
build, say so in the report.

## 4. Look for bugs

For each changed function, take each kind of input it can receive and follow it
through the code to the output. Check at least:

- **Logic:** an inverted or wrong condition; a wrong operator or variable; an
  off-by-one error or a wrong range bound; an early `return` or `continue` that skips
  work; a `match` arm or an `if let` that silently ignores a case; a `_` arm that
  would silently accept variants added later; shadowing.
- **Edge cases:**
  - empty collections, one element, many elements, duplicates;
  - zero, negative and maximum values, integer overflow (which wraps in release
    builds), division by zero, the rounding direction, and casts that truncate or
    change the sign;
  - text with Unicode, different case, or whitespace;
  - paths: separators, case on Windows and macOS, missing or unreadable files;
  - missing optional values, and references to something that does not exist;
  - cycles, such as two items that depend on each other, or derived values that read
    each other.
- **Errors:** every error is reported to someone who can act on it. No error is
  silently ignored (`let _ =`, `.ok()`, or `unwrap_or_default()` that hides a
  failure). The message says what failed and where. After a failure, the state is
  consistent, without partial changes or partly written files.
- **State and order:** invariants hold on every path, including error paths. A
  collection is not modified while it is iterated. If the result must be
  deterministic, it does not depend on timing or on the iteration order of a
  `HashMap`. Each event is handled exactly once. Initialization happens in the right
  order. Tasks or systems that depend on each other's writes run in an explicit order.
- **Concurrency and async:** shared state without synchronization, a lock held across
  `.await`, locks acquired in different orders, a task that is dropped or never
  awaited, a cancellation that leaves partial state.
- **Compatibility:** a changed function still works for every caller. A changed type
  can still read data that was saved before (files, the database and its migrations).
  A changed message still matches what the other side sends.
- **Resources:** files, connections and tasks are released on every path. Caches and
  queues have a size limit.
- **Intent:** the code implements every behavior listed in step 1, including each case
  that the spec names. It does not allow anything that the spec forbids.
- **Tests:** each behavior from step 1, and each edge case above that applies, has a
  test. A test must check a result. Running the code without checking anything
  is not enough. Report a test as missing if it passes for the wrong reason: it has no
  assertion, it only tests a mock, or its input never reaches the branch. If you are
  not sure, make a copy of the code, remove the part that the test covers, and check
  that the test fails.

Performance is in scope only if it affects behavior: a hang, a timeout, memory use
that grows over time, or a quadratic loop on realistic input sizes.

## 5. Check security

Read the code again from an attacker's point of view. First find the project's
trust model, usually in a "Security" or "Threats" section of its docs. It says who
has authority, and what each party may see and do. If the project has none, treat
everything from outside the process as untrusted, and say so in the report. Always
treat these as untrusted:

- a client, and every message it sends;
- a network peer, including one that should not be able to connect;
- a plugin or a package that the program loads: its data, its code and its files;
- an external file: an upload, an import, an image.

Check at least:

- **Hidden data:** a user or a process never receives data that it may not see. Check
  what is sent, including the messages, logs and error texts sent to a client. Hidden
  data can also leak through a derived value, a count, or an id that only exists when
  something hidden exists.
- **Authority:** the side with authority validates every request: the sender may act
  on this object, the action is still allowed, the inputs have the right types, and
  the conditions are still met. A check that only runs on the client gives no
  protection. The server computes the results it is responsible for, and does not
  accept them from a client. Old or repeated requests are rejected.
- **Identity:** the sender of a message is identified by the connection (the peer's
  key), and never by a field that the sender fills in.
- **External input:** malformed or malicious input causes an error. It never causes a
  panic, a hang or unbounded memory use. Sizes and counts read from input are limited
  before any allocation. Nesting and recursion have a maximum depth. A single request
  cannot cause unbounded work on the server.
- **Plugins and packages:** a plugin can only do what the spec allows. Its code (WASM,
  scripts) runs with time and memory limits, and can only access the host through the
  API. Paths in a package stay inside the package: no `..`, no absolute paths, no
  symlinks to the outside. A plugin cannot read or change data that the spec protects
  from it.
- **Files and paths:** an external name cannot create a path outside its folder.
  Archive extraction checks the path of each entry. A write never replaces the wrong
  file.
- **Database:** queries receive values as parameters (`sqlx` macros, `.bind`), and
  never through `format!`.
- **Secrets:** keys, passwords and tokens do not appear in logs or error messages, are
  not committed, and are only sent to their intended recipient.
- **Randomness and cryptography:** random values used for security (a key, a token)
  come from a cryptographic generator. Cryptography comes from established crates, and
  is never implemented in the project.
- **Unsafe and foreign code:** at an `unsafe` block or an FFI boundary (a C library, a
  WASM host), the reasoning in the `SAFETY:` comment is correct for every input that
  can reach it.
- **Dependencies:** a new dependency is maintained, comes from a known source, and
  enables only the necessary features. Always report a new Rust crate that needs the
  user's agreement according to the Rust standard's `dependencies.md`, unless you can
  see that the user agreed to it. Skip this if the project has no such file. Run
  `cargo audit` or `cargo deny check advisories` if one is installed. Otherwise, say in
  the report that you did not check the advisories.

## 6. Verify each finding

A finding describes a specific failure: a given input or state leads to a wrong
result, a crash or lost data. Before you report one:

1. Try to disprove it. Look for a check elsewhere, a caller that never passes that
   input, or a type that makes it impossible. If you find one, drop the finding.
2. If it is easy, reproduce it with a failing unit test or a run of the program. Mark
   a reproduced finding as **confirmed**, and a finding based only on reading as
   **likely**.
3. Drop any concern that you cannot turn into a specific scenario.

In review mode, do not leave reproduction tests in the code. Run them, remove them,
and include them in the report so that fix mode or the user can reuse them.

## 7. Report

Write one entry per finding, ordered by severity, then by file:

```
high  crates/billing/src/invoice.rs:88  confirmed
  A discount of 30 on a price of 20 totals 4294967286: the total is a `u32`
  and wraps.
  Expected: 0, the lowest total an invoice can have.
  Fix: subtract with `saturating_sub`.

high  crates/server/src/requests.rs:41  likely  security
  A user can delete any document: the handler checks that the document
  exists, not that the user owns it.
  Expected: the server refuses to delete a document the user does not own.
  Fix: check the document's owner before deleting it.
```

Severity:

- **high:** a wrong result, a crash, a hang or lost data, in normal use or caused by
  external input;
- **medium:** a wrong result in an edge case that a user can reach;
- **low:** an edge case that is unlikely in practice, or a missing test for a behavior
  that works.

Mark security findings with `security`. Rate them by who can exploit them: use high if
a user, a client, a peer, a plugin or an external file can do so in normal use.

After the findings, add:

- the findings that need a decision (see below);
- the pre-existing bugs;
- what you checked: the list of expected behaviors with their sources, the commands
  you ran and their results, and the files you read.

If you find nothing, say so, and still list what you checked.

## Fix mode

With `fix`, repeat these steps:

1. **Review** the current state of the target (steps 3 to 6).
2. **Stop** if this pass finds nothing to fix.
3. **Fix** each finding that does not need a decision, starting with the most severe:
   1. Write a test that fails because of the bug, and run it to see it fail. If the
      finding is a missing test, write that test, remove the code it covers, check
      that the test fails, and restore the code.
   2. Fix the bug with the smallest possible change. Do not change any behavior that
      the intent does not ask you to change.
   3. Check that the test passes.

   If no test can reproduce the bug (timing, the UI), say how you checked the fix. If
   a security finding has two possible fixes, choose the safer one. Rust and Python
   fixes follow their coding standard (`/review-standard` says where to find it).
4. **Verify:** build, and run the tests of the changed crates and of the crates that
   depend on them. Format your changes as described in `/review-standard`. If
   something broke, fix it before the next pass.
5. **Continue** with the next pass, which also reviews the fixes.

Stop after five passes, or if a finding comes back after a fix. Report what remains
and why. Keep the tests that you wrote for the fixes. Do not commit, because the
caller decides when to do that.

## Findings that need a decision

Report these without fixing them:

- the intent is unclear, or the code and the spec disagree: ask which one is right;
- the fix changes behavior that other code, saved data or users rely on;
- a new Rust crate needs the user's agreement, and you cannot see that they gave it;
- the fix needs a design change, a new dependency that the standard does not allow, or
  a change to the public API of a library crate;
- the spec does not cover an edge case, such as the average of an empty list: propose
  an answer;
- a security fix removes or restricts a feature, or needs a limit that the spec does
  not define (a message size, a plugin's memory): propose a value.

At the end, ask the user about each one, and give your recommendation.

## Final report in fix mode

- the passes you ran and the fixes made in each one: file and line, the bug, and the
  test that covers it;
- what remains, and why;
- the commands you ran and their results.
