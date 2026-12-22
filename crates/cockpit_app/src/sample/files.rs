//! The sample's files, which both apps' demos show, and what a daemon holding them answers to a
//! listing, a read and a search.

use std::path::{Path, PathBuf};

use cockpit_client::RequestError;
use cockpit_protocol::{
    Base64, Completeness, DirEntry, DirListing, EntryKind, EntryLink, ErrorBody, ErrorCode,
    FileLocation, FileNow, GitIgnore, IgnoredSearch, IgnoredSearched, Image, ImageMediaType,
    ResponseBody, TranscriptItem, is_pdf_name,
};

use super::{
    CHANGELOG_FILE, ERROR_FILE, ICON_PNG, LEXER_FILE, PARSER_BENCH_WORKTREE,
    PARSER_COLUMNS_WORKTREE, PARSER_FOLDER, POSITION_FILE, TEST_FILE, TEST_TEXT, in_folder,
};
use crate::path_style::PathStyle;
use crate::state::file_edits;

/// The files git ignores in the parser's folder, as a full search counts them.
const IGNORED_COUNT: u32 = 1_284;
/// A file in a folder git ignores, which a link by name opens.
const SCRATCH_FILE: &str = ".scratch/bench-notes.md";
const SCRATCH_TEXT: &str = "Parse times on the large sample, before and after the cache.\n";
/// A one-page PDF in the parser's folder, written by hand in plain ASCII.
const GRAMMAR_PDF: &str = include_str!("../../assets/sample-grammar.pdf");

/// Files of the columns worktree: one the agent changed, one it only read, and a name the parser's
/// own folder has too.
const TOKEN_FILE: &str = "crates/calc-lexer/src/tokens/unexpected_token.rs";
const WORKTREE_LIB_FILE: &str = "crates/calc-lexer/src/lib.rs";
const LIB_FILE: &str = "src/lib.rs";

const TOKEN_TEXT: &str = "use crate::position::Position;

/// A token the parser did not expect, with where it starts.
pub struct UnexpectedToken {
    pub text: String,
    pub at: Position,
}
";

const POSITION_TEXT: &str = "/// Where a token starts, as editors count: lines and columns from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

impl Position {
    pub fn start() -> Self {
        Self { line: 1, column: 1 }
    }

    /// Moves past `character`: a new line starts again at column 1.
    pub fn advance(&mut self, character: char) {
        if character == '\\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
    }
}
";

const WORKTREE_LIB_TEXT: &str = "pub mod position;
pub mod tokens;

pub use position::Position;
";

const LIB_TEXT: &str = "mod error;
mod lexer;

pub use error::ParseError;
";

const CARGO_TEXT: &str = "[package]
name = \"calc-parser\"
version = \"0.4.0\"
edition = \"2024\"

[dependencies]

[dev-dependencies]
criterion = \"0.5\"

[[bench]]
name = \"eval\"
harness = false
";

const README_TEXT: &str = "# calc-parser

Parses and evaluates arithmetic expressions, and says where an error is: line and column.

    cargo run -- \"1 + 2 * 3\"
";

const MAIN_TEXT: &str = "use calc_parser::parse;

fn main() {
    let input = std::env::args().nth(1).unwrap_or_default();
    match parse(&input) {
        Ok(value) => println!(\"{value}\"),
        Err(error) => eprintln!(\"{}:{}: {}\", error.line, error.column, error.message),
    }
}
";

const PARSER_TEXT: &str = "use crate::error::ParseError;
use crate::lexer::tokens;

/// Parses `input` and evaluates it.
pub fn parse(input: &str) -> Result<f64, ParseError> {
    let tokens = tokens(input);
    evaluate(&tokens)
}
";

const TOKEN_KIND_TEXT: &str = "/// What a token is.
pub enum TokenKind {
    Number,
    Operator,
    Parenthesis,
}
";

const BENCH_TEXT: &str = "use criterion::{criterion_group, criterion_main, Criterion};

fn deep_nesting(c: &mut Criterion) {
    let input = format!(\"{}1{}\", \"(\".repeat(200), \")\".repeat(200));
    c.bench_function(\"deep_nesting\", |b| b.iter(|| calc_parser::parse(&input)));
}

criterion_group!(benches, deep_nesting);
criterion_main!(benches);
";

const NOTES_FILE: &str = "AGENTS.md";

const ERROR_AFTER: &str = "/// A parse error, with where it happened.
pub struct ParseError {
    pub line: u32,
    /// Counted from 1, as editors show it.
    pub column: u32,
    pub message: String,
}
";

/// Long lines, to look at the file view's sideways scroll and its wrap toggle.
pub const LEXER_TEXT: &str = "//! Splits an expression into tokens, each with the line and the column where it starts, so that the parser can point at the token an error is about.

use crate::token::{Token, TokenKind};

/// The characters that end a number or a name: an operator, a parenthesis, a comma, or white space between two tokens.
const SEPARATORS: [char; 12] = ['+', '-', '*', '/', '%', '^', '(', ')', ',', ' ', '\\t', '\\n'];

pub fn tokens(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let (mut line, mut column) = (1, 1);
    for (offset, character) in input.char_indices() {
        if character == '\\n' {
            line += 1;
            column = 1;
            continue;
        }
        tokens.push(Token { kind: TokenKind::from_char(character), line, column, offset, text: input[offset..offset + character.len_utf8()].to_owned() });
        column += 1;
    }
    tokens
}
";

const NOTES_TEXT: &str = "# calc-parser

Notes for agents working in this repository.

- Lines and columns count from 1, as editors show them.
- Every error carries the line and the column of the token it is about.
- Run `cargo test` before saying a change is done.

## Error positions

| Input | Error | Line | Column |
| --- | --- | --- | --- |
| `1 +` | unexpected end | 1 | 4 |
| `2 * (3` | missing `)` | 1 | 7 |

## Before a release

- [x] Count columns from 1
- [ ] Report the line of an error in a multi-line input
- [ ] Add a benchmark for deep nesting, in `benches/`
";

pub const CHANGELOG_TEXT: &str = "# Changelog

Every change that a user of calc-parser can notice, newest first.

## 0.4.0

The columns release: every error says where it is.

### Features

- Errors carry the line and the column of the token they are about.
- `calc --repl` keeps the last 100 expressions, and the up arrow brings them back.
- Two new functions, `pow` and `sqrt`:

```text
> pow(2, 10)
1024
> sqrt(2)
1.4142135623730951
```

### Fixes

- A missing `)` at the end of the input reports its column instead of 0.
- `1e309` gives an overflow error instead of `inf`.

### Performance

| Benchmark | 0.3.0 | 0.4.0 |
| --- | --- | --- |
| eval, 1 kB input | 41 µs | 28 µs |
| eval, 1 MB input | 46 ms | 30 ms |
| 500 nested parentheses | 3.1 ms | 0.9 ms |

### Before you update

`ParseError::position` is now a `Span`. Replace `error.position` with `error.span.start`.

### Release checklist

- [x] Bump the version in `Cargo.toml`
- [x] Run the benchmarks on the release build
- [ ] Tag `v0.4.0`
- [ ] Publish the crate

## 0.3.0

- Variables: `let x = 2`, then `x * 3`.
- Integer division with `//`.
";

const LICENSE_TEXT: &str = "MIT License

Copyright (c) the calc-parser authors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software.
";

const GRAMMAR_TEXT: &str = "# Grammar

    expr   = term (('+' | '-') term)*
    term   = factor (('*' | '/' | '//') factor)*
    factor = number | name | call | '(' expr ')'
";

const ERRORS_DOC_TEXT: &str = "---
title: Errors
description: How the parser names a bad token.
tags: [parser, errors]
---

# Errors

Each error names the line and the column of the token it is about, counted from 1.
";

const REPL_TEXT: &str = "use calc_parser::eval;

fn main() {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        println!(\"{:?}\", eval(&line));
    }
}
";

const EVAL_TEXT: &str = "use crate::parser::Expr;

/// Evaluates a parsed expression.
pub fn eval(expr: &Expr) -> f64 {
    expr.value()
}
";

const SPAN_TEXT: &str =
    "/// Where a token starts and ends, as editors count: lines and columns from 1.
pub struct Span {
    pub start: (u32, u32),
    pub end: (u32, u32),
}
";

const ERRORS_TEST_TEXT: &str = "use calc_parser::parse;

#[test]
fn a_missing_parenthesis_reports_its_column() {
    let error = parse(\"2 * (3\").unwrap_err();
    assert_eq!(error.span.start, (1, 7));
}
";

const EVAL_TEST_TEXT: &str = "use calc_parser::eval_str;

#[test]
fn pow_raises_to_a_power() {
    assert_eq!(eval_str(\"pow(2, 10)\"), Ok(1024.0));
}
";

/// The sample's files, absolute, with their text.
pub fn files() -> [(PathBuf, &'static str); 28] {
    [
        (in_folder(PARSER_FOLDER, "Cargo.toml"), CARGO_TEXT),
        (in_folder(PARSER_FOLDER, "README.md"), README_TEXT),
        (in_folder(PARSER_FOLDER, ".gitignore"), "/target\n"),
        (
            in_folder(PARSER_FOLDER, IGNORED_FILE),
            "A build output, which the .gitignore leaves out.\n",
        ),
        (in_folder(PARSER_FOLDER, "src/main.rs"), MAIN_TEXT),
        (in_folder(PARSER_FOLDER, "src/parser.rs"), PARSER_TEXT),
        (in_folder(PARSER_FOLDER, "src/token.rs"), TOKEN_KIND_TEXT),
        (in_folder(PARSER_FOLDER, "benches/eval.rs"), BENCH_TEXT),
        (in_folder(PARSER_FOLDER, ERROR_FILE), ERROR_AFTER),
        (in_folder(PARSER_FOLDER, TEST_FILE), TEST_TEXT),
        (in_folder(PARSER_FOLDER, LEXER_FILE), LEXER_TEXT),
        (in_folder(PARSER_FOLDER, NOTES_FILE), NOTES_TEXT),
        (in_folder(PARSER_FOLDER, LIB_FILE), LIB_TEXT),
        (in_folder(PARSER_FOLDER, CHANGELOG_FILE), CHANGELOG_TEXT),
        (in_folder(PARSER_FOLDER, "LICENSE"), LICENSE_TEXT),
        (in_folder(PARSER_FOLDER, "docs/grammar.md"), GRAMMAR_TEXT),
        (in_folder(PARSER_FOLDER, "docs/grammar.pdf"), GRAMMAR_PDF),
        // Any PNG is read as the app's icon.
        (in_folder(PARSER_FOLDER, "docs/logo.png"), ""),
        (in_folder(PARSER_FOLDER, "docs/errors.md"), ERRORS_DOC_TEXT),
        (in_folder(PARSER_FOLDER, "examples/repl.rs"), REPL_TEXT),
        (in_folder(PARSER_FOLDER, "src/eval.rs"), EVAL_TEXT),
        (in_folder(PARSER_FOLDER, "src/span.rs"), SPAN_TEXT),
        (
            in_folder(PARSER_FOLDER, "tests/errors.rs"),
            ERRORS_TEST_TEXT,
        ),
        (in_folder(PARSER_FOLDER, "tests/eval.rs"), EVAL_TEST_TEXT),
        (in_folder(PARSER_COLUMNS_WORKTREE, TOKEN_FILE), TOKEN_TEXT),
        (
            in_folder(PARSER_COLUMNS_WORKTREE, POSITION_FILE),
            POSITION_TEXT,
        ),
        (
            in_folder(PARSER_COLUMNS_WORKTREE, WORKTREE_LIB_FILE),
            WORKTREE_LIB_TEXT,
        ),
        (in_folder(PARSER_BENCH_WORKTREE, "README.md"), NOTES_TEXT),
    ]
}

/// The size of a worktree's `.git` file, which names the main checkout's folder for it.
const GIT_FILE_SIZE: u64 = 68;

/// The parser's folder and the worktrees beside it, which exist even without a sample file.
const CHECKOUTS: [&str; 3] = [
    PARSER_FOLDER,
    PARSER_COLUMNS_WORKTREE,
    PARSER_BENCH_WORKTREE,
];

/// As the daemon lists a folder for the parser agent: the sample's files under it, and the folders
/// that hold them.
pub fn list_dir(path: &Path) -> Result<ResponseBody, RequestError> {
    let folder = in_folder(PARSER_FOLDER, path);
    let mut entries: Vec<DirEntry> = Vec::new();
    for (file, text) in files() {
        let Ok(rest) = file.strip_prefix(&folder) else {
            continue;
        };
        let mut names = rest.iter();
        let Some(name) = names.next().map(|name| name.to_string_lossy().into_owned()) else {
            continue;
        };
        let inside = names.next().is_some();
        let name_is_ignored = name == IGNORED_FOLDER;
        if entries.iter().any(|entry| entry.name == name) {
            continue;
        }
        entries.push(DirEntry {
            name,
            kind: if inside {
                EntryKind::Folder
            } else {
                EntryKind::File
            },
            size: (!inside).then(|| u64::try_from(text.len()).unwrap_or(0)),
            link: EntryLink::Direct,
            ignore: if name_is_ignored {
                GitIgnore::Ignored
            } else {
                GitIgnore::Kept
            },
        });
    }
    let checkout = CHECKOUTS.iter().any(|root| folder == Path::new(root));
    if entries.is_empty() && !checkout {
        return Err(refused(
            ErrorCode::NotFound,
            &format!("{} does not exist", folder.display()),
        ));
    }
    if checkout {
        // A worktree's `.git` is a file.
        let main = folder == Path::new(PARSER_FOLDER);
        entries.push(DirEntry {
            name: ".git".to_owned(),
            kind: if main {
                EntryKind::Folder
            } else {
                EntryKind::File
            },
            size: (!main).then_some(GIT_FILE_SIZE),
            link: EntryLink::Direct,
            ignore: GitIgnore::Ignored,
        });
    }
    entries.sort_by_key(|entry| (entry.kind != EntryKind::Folder, entry.name.to_lowercase()));
    Ok(ResponseBody::Directory(DirListing {
        path: folder,
        entries,
        completeness: Completeness::Complete,
    }))
}

/// The folder the demo project's .gitignore leaves out, and a file in it.
const IGNORED_FOLDER: &str = "target";
const IGNORED_FILE: &str = "target/debug/calc-parser.d";

/// As the daemon finds files by name: the sample's files whose name holds `name`.
pub fn find_files(name: &str) -> ResponseBody {
    let needle = name.to_lowercase();
    let matches = files()
        .into_iter()
        .map(|(file, _)| file)
        .filter(|file| {
            file.file_name()
                .is_some_and(|file| file.to_string_lossy().to_lowercase().contains(&needle))
        })
        .collect();
    ResponseBody::FileMatches { matches }
}

/// Where each of `paths` is now: none of the sample's files moved.
pub fn locate(paths: &[PathBuf]) -> ResponseBody {
    let locations = paths
        .iter()
        .map(|path| FileLocation {
            path: path.clone(),
            now: FileNow::Here,
        })
        .collect();
    ResponseBody::FileLocations { locations }
}

/// A file's answer with the edits that `items`, the messages of an agent in `folder`, made to it,
/// as the daemon gives them.
pub fn with_edits<'items>(
    folder: &Path,
    items: impl Iterator<Item = &'items TranscriptItem>,
    body: ResponseBody,
) -> ResponseBody {
    let ResponseBody::File {
        path: Some(found),
        text,
        ignored,
        ..
    } = body
    else {
        return body;
    };
    let relative = file_edits::relative_path(folder, &found);
    let edits = file_edits::edits_among(items, folder, &relative);
    ResponseBody::File {
        edits: Some(edits.into_iter().cloned().collect()),
        path: Some(found),
        text,
        ignored,
    }
}

/// As the daemon answers for the parser agent: the path itself, else the sample's files whose
/// path ends with it, one read or several listed. Any PNG is the app's icon, and a PDF comes as
/// bytes. A name no file has is looked up in [`SCRATCH_FILE`], the one file git ignores
/// there, which even the quick lookup finds.
pub fn read_file(path: &Path, ignored: IgnoredSearch) -> Result<ResponseBody, RequestError> {
    if path.extension().is_some_and(|extension| extension == "png") {
        return Ok(ResponseBody::Image {
            path: path.to_owned(),
            image: Image {
                media_type: ImageMediaType::Png,
                data: Base64::encode(ICON_PNG),
            },
            ignored: false,
        });
    }
    let files = files();
    let wanted = in_folder(PARSER_FOLDER, path);
    let matches: Vec<&(PathBuf, &str)> = match files.iter().find(|(file, _)| *file == wanted) {
        Some(exact) => vec![exact],
        None => files
            .iter()
            .filter(|(file, _)| file.ends_with(path))
            .collect(),
    };
    match matches.as_slice() {
        [] if PathStyle::Unix.is_absolute(&path.to_string_lossy()) => Err(refused(
            ErrorCode::NotFound,
            &format!("{} does not exist", path.display()),
        )),
        [] if Path::new(SCRATCH_FILE).ends_with(path) => Ok(ResponseBody::File {
            path: Some(in_folder(PARSER_FOLDER, SCRATCH_FILE)),
            text: SCRATCH_TEXT.to_owned(),
            edits: Some(Vec::new()),
            ignored: true,
        }),
        [] => Ok(ResponseBody::FileNotFound {
            ignored: match ignored {
                IgnoredSearch::Quick => IgnoredSearched::Quick,
                IgnoredSearch::All | IgnoredSearch::Longer => IgnoredSearched::All {
                    files: IGNORED_COUNT,
                },
            },
        }),
        [(path, text)] if is_pdf_name(&path.to_string_lossy()) => Ok(ResponseBody::Pdf {
            path: path.clone(),
            data: Base64::encode(text.as_bytes()),
            ignored: false,
        }),
        [(path, text)] => Ok(ResponseBody::File {
            path: Some(path.clone()),
            text: (*text).to_owned(),
            edits: Some(Vec::new()),
            ignored: false,
        }),
        several => Ok(ResponseBody::FileMatches {
            matches: several.iter().map(|(path, _)| path.clone()).collect(),
        }),
    }
}

fn refused(code: ErrorCode, message: &str) -> RequestError {
    RequestError::Failed(ErrorBody::new(code, message.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_list_as_the_daemon_lists_them() {
        let names = |path: &str| -> Vec<String> {
            let Ok(ResponseBody::Directory(listing)) = list_dir(Path::new(path)) else {
                panic!("{path} lists");
            };
            listing
                .entries
                .into_iter()
                .map(|entry| entry.name)
                .collect()
        };

        assert_eq!(
            names(""),
            [
                ".git",
                "benches",
                "docs",
                "examples",
                "src",
                "target",
                "tests",
                ".gitignore",
                "AGENTS.md",
                "Cargo.toml",
                "CHANGELOG.md",
                "LICENSE",
                "README.md"
            ]
        );
        assert_eq!(names(PARSER_COLUMNS_WORKTREE), ["crates", ".git"]);
        assert_eq!(
            names("/home/dev/projects"),
            [
                "calc-parser",
                "calc-parser_benchmarks-for-large-inputs",
                "calc-parser_GH42Q-report-the-column-of-every-unexpected-token",
            ]
        );
        assert!(matches!(
            list_dir(Path::new("/home/dev/elsewhere")),
            Err(RequestError::Failed(body)) if body.code == ErrorCode::NotFound
        ));
        assert!(matches!(
            find_files("LEX"),
            ResponseBody::FileMatches { matches } if matches.len() == 1
        ));
    }

    #[test]
    fn names_are_looked_up_as_the_daemon_does() {
        let read = |path: &str| read_file(Path::new(path), IgnoredSearch::Quick);
        let position = in_folder(PARSER_COLUMNS_WORKTREE, POSITION_FILE);
        let lib = in_folder(PARSER_FOLDER, LIB_FILE);

        assert!(matches!(
            read("position.rs"),
            Ok(ResponseBody::File { path, .. }) if path == Some(position)
        ));
        assert!(
            matches!(read("lib.rs"), Ok(ResponseBody::FileMatches { matches }) if matches.len() == 2)
        );
        assert!(matches!(
            read("src/lib.rs"),
            Ok(ResponseBody::File { path, .. }) if path == Some(lib)
        ));
        assert_eq!(
            read("cache.rs").unwrap(),
            ResponseBody::FileNotFound {
                ignored: IgnoredSearched::Quick
            }
        );
        assert_eq!(
            read_file(Path::new("cache.rs"), IgnoredSearch::All).unwrap(),
            ResponseBody::FileNotFound {
                ignored: IgnoredSearched::All {
                    files: IGNORED_COUNT
                }
            }
        );
        assert!(matches!(
            read("/elsewhere/cache.rs"),
            Err(RequestError::Failed(body)) if body.code == ErrorCode::NotFound
        ));
        assert!(matches!(
            read("bench-notes.md"),
            Ok(ResponseBody::File { ignored: true, .. })
        ));
    }
}
