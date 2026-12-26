# Documentation and comments

## Doc comments

### Document every public item of library code

In library code, every public item has a doc comment, and the crate enables
the `missing_docs` lint:

```toml
# Cargo.toml of a library crate
[lints.rust]
missing_docs = "deny"
```

The users of a library read its documentation without the source, for example on
docs.rs.

In application code, an item gets a doc comment only where it says something
its name and signature do not.

### Write doc comments that add something

- Cover enough of the crate with examples, somewhere, to show how it works.
  Not every function needs one.
- Document every case where a function panics on bad input. Under the
  no-panic rule ([api_design.md](api_design.md#do-not-panic)) these are rare.
- Document the invariants of unsafe functions and traits.
- Write sentences, with capitals and punctuation.
- Do not explain the language:

  ```rust
  struct MockFileSystem { ... }

  // Bad: says what `impl FileSystem for MockFileSystem` already says.
  /// A mock implementation of the FileSystem trait, intended to be used in unit tests.
  impl FileSystem for MockFileSystem
  ```

- Do not repeat the name. If you have nothing useful to say, leave the comment
  out, and allow `missing_docs` on that item if it is library code:

  ```rust
  // Bad
  /// Removes an element.
  pub fn remove_element() -> Element {}
  ```

- An enum's variants may go undocumented when their names explain them.

### Format doc comments as Rust does

- `///` documents the item that follows: a function, a struct, an enum, a
  trait, a type alias.
- `//!` documents the module or the crate, at the top of its file.
- Follow the [Rust Style Guide on doc comments](https://doc.rust-lang.org/nightly/style-guide/#doc-comments),
  and write them in Markdown.
- Write documentation directly with `///` and `//!`. Do not generate it with a
  macro, so that it can be read in the source.

You may mix doc comments and ordinary comments. The doc comment is for the users
of the item, and the ordinary comment is for whoever changes it.

```rust
/// Finds the first `FooItem` with the given `name`, or `None` if not present.
// TODO(#123): `name` should be a `&str`, not a `String`.
pub fn get_named(items: &[FooItem], name: String) -> Option<&FooItem> {...}
```

Rust gives doc comments a syntax of their own, which tools rely on. Rustdoc and
editors read them, and they follow Markdown. A lint reports a doc comment in a
place where it cannot document anything. Macros can produce and read them.

## Code comments

### Comment only what the code cannot show

Use `//` for everything that is not documentation. Most code needs no comment.
A comment says what the code cannot: a constraint, a measurement, a trap.

- Write in the present tense. No history, dates or incident stories, and no
  "this used to be X": the history is in `git log`.
- Keep a comment shorter than the code it explains, as a rule of thumb. A dense
  line may need more.
- Write plainly: the point first, one idea per sentence, common words, no em
  dashes. The same applies to doc comments.

### Track a TODO with an issue

A TODO names the GitHub issue that tracks it: `// TODO(#123): what remains`.
Do not commit a TODO without an issue.
