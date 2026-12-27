# Dependencies

## Adding a crate

### Ask before adding a dependency

Ask the user before you add an external crate that is neither a direct dependency of
the workspace nor in [the list below](#crates-allowed-without-asking). Before you
ask, check in this order:

1. **Need:** the standard library or a current dependency cannot do it, and it
   would take more than about 100 lines of simple code to write. Never write your
   own cryptography, or your own parser for a complex existing format.
2. **Trust:** the crate is widely used, has a known author, has a recent release or
   is complete, and no [RustSec](https://rustsec.org/) advisory affects its latest
   version. Look it up on crates.io, not from memory, and check the exact spelling of
   its name.
3. **Cost:** its license suits the project, and what it brings is worth its indirect
   dependencies, build time, C code and `unsafe` code.

In the question, give the need, your choice, the best alternative, and what
writing it ourselves would take.

A crate that only [`workspace_hack`](build_speed.md#unify-the-features-in-a-workspace)
lists does not count as a direct dependency of the workspace. `cargo-hakari` generates
that list, and many of its crates are only used by other libraries.

For every new crate, listed or not, enable only the features you use.

## Crates allowed without asking

| need | crates |
| --- | --- |
| errors | `anyhow` (top level of a binary, tests), `thiserror` |
| serialization | `serde`, `serde_json`, `toml`, `toml_edit` |
| logs | `tracing`, `tracing-subscriber` |
| command line | `clap` |
| async helpers, if the project uses Tokio | `tokio-util`, `futures-util`, `bytes` |
| text and encoding | `regex`, `base64`, `percent-encoding`, `url` |
| identifiers, hashes, randomness | `uuid`, `sha2`, `blake3`, `getrandom`, `rand` |
| dates | `jiff` |
| collections, enums, parallel loops | `indexmap`, `strum`, `rayon` |
| system calls | `libc`, `rustix`, `windows-sys` |
| tests | `tempfile` |

A project can allow more crates in its `AGENTS.md`.

## Crates that are a design decision

These crates are well known and trusted, but they shape the whole project. Ask
before you add one, and compare it with its alternatives:

- async runtime: `tokio`
- web server: `axum`
- database: `sqlx`
- TLS: `rustls`
- user interface: `dioxus`
- game engine: `bevy`

The same goes for any other framework.
