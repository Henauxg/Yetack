//! `--demo`: the window filled with made-up agents and no daemon, to look at the interface. The
//! requests that read data are answered from the sample; the others do nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::machine_config::{
    InstallChoice, MachineConfig, MachineSourceConfig, UpdateChoice,
};
use cockpit_app::path_style::PathStyle;
use cockpit_app::prefs::{CommentPlacement, Dock, GroupBy, ProjectRule, ProjectSplit};
use cockpit_app::sample::{
    self, APPROVAL_AGENT, BENCHMARK_AGENT, CHANGELOG_FILE, COUNT_ANSWER, COUNT_ITEM, ERROR_FILE,
    FUZZ_TASK, GONE_FOLDER, LEXER_FILE, LEXER_LINE_AFTER, LEXER_LINE_BEFORE, LIVE_AGENT,
    LOOKUP_ANSWER, LOOKUP_ITEM, MAP_AGENT, PARSER_BENCH_WORKTREE, PARSER_COLUMNS_WORKTREE,
    PARSER_FOLDER, PLAN_AGENT, POSITION_FILE, QUESTION_AGENT, SIGN_IN_AGENT, SummaryParts,
    TEST_FILE, TEST_TEXT,
};
use cockpit_app::state::daemon_probe::{
    DaemonOwner, DaemonProbe, InstalledDaemon, LinuxCpu, PackageFormat, ServerInstall,
};
use cockpit_app::state::daemon_start::{self, StartRun};
use cockpit_app::state::daemon_update::{
    self, HandStop, OutputLine, OutputStream, RestartFailure, StopFailure, UpdateFailure,
};
use cockpit_app::state::file_tree::{self, TreeFilter};
use cockpit_app::state::machine_sources::{ListedState, SourceMachine, SourceState};
use cockpit_app::state::machines::NewServer;
use cockpit_app::state::profiles::{self, Billing};
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::reload::Reload;
use cockpit_app::state::server_setup::{
    self, InstallReport, InstallStep, ServerSetup, SetupRun, SetupStage,
};
use cockpit_app::state::tasks::TaskKey;
use cockpit_app::state::update_offer::{self, GapKind, ProgramBuild, VersionGap};
use cockpit_app::state::update_plan::{
    CarriedDaemons, DaemonSource, SendProgress, ServerPlan, ServicePlan, UpdatePlan, UpdateStep,
};
use cockpit_app::state::{
    AgentEntry, AppState, Block, ConnectionState, Drafts, Loadable, MachineState, Popover,
    Utf16Offset, ViewMode, actions, file_edits, machines, quotes, resume, sending, source_stop,
    terminals,
};
use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentDetails, AgentHistory, AgentId, AgentLoad, AgentStatus, Answer, AnswerState, Approval,
    BackgroundTaskStatus, Base64, BlameRun, BranchState, BuildCommit, CheckoutKind, CheckoutState,
    ClaudeDefaults, ClaudeRoute, CommandChanges, CommandKind, CommandLoad, Commit, CommitHash,
    CommitTexts, Completeness, ConversationSize, Cores, CostUsd, CredentialSource, DaemonId,
    DirEntry, DirListing, Effort, EntryKind, EntryLink, EnvironmentCredentials, ErrorBody,
    ErrorCode, FileChange, FileStatus, GitBlame, GitCommitFile, GitFile, GitIgnore, GitStatus,
    HarnessKind, HarnessLoad, HistoryPage, IgnoredSearch, IgnoredSearched, Image, ImageMediaType,
    ItemBody, ItemId, LineCounts as GitLineCounts, LoadAverage, LoadHistory, LogEntry, LoginKind,
    MachineLoad, MachineTerminalInfo, McpServerStatus, NOT_SERVING_HINT, Notes, OlderItems,
    OnRemote, PROTOCOL_VERSION, PastSession, PlanUsage, Position, ProcessId, Profile, ProfileId,
    ProfileSpend, ProfileState, Prompt, PromptId, RateLimitStatus, ReleaseVersion, Remote,
    Repository, Request, ResourceUse, ResponseBody, ScheduledPrompt, ScheduledPromptId,
    SendTrigger, ServerLoad, ServerPoint, SessionId, ShellChoice, SignIn, SignInWait, SlashCommand,
    SpeechHintsFile, SubagentRun, SubagentStatus, TaskId, TaskProgress, TaskStatus, TerminalChange,
    TerminalId, TerminalInfo, TerminalOwner, TerminalUpdate, Timestamp, TranscriptItem, Upstream,
    UsageWindow, UserMessage, WaitingPrompt, WaitingState, WindowUsage, is_pdf_name,
};
use dioxus::prelude::{Signal, WritableExt};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::app_update::{self, APP_VERSION, AppStep, InstallKind, Release, ReleaseAsset};
use crate::config::DaemonConfig;
use crate::desktop_state::DesktopState;
use crate::local::LocalDaemon;
use crate::no_daemon::{self, Absence};
use crate::reach_label::ReachLabel;
use crate::self_update::CheckFileError;
use crate::{command_line, local, ui, voice_hints};

pub mod harnesses;
mod past_sessions;
mod relocation;
mod tasks;

pub use past_sessions::play_search;
pub use relocation::play_move;

/// The command-line flag that starts the demo.
pub const DEMO_FLAG: &str = "--demo";

/// With the demo, opens one of the screens of a daemon's update: `--demo-update older`.
const UPDATE_SCREEN_FLAG: &str = "--demo-update";

/// With the demo, trims it for one of the README's pictures: `--demo-showcase machines`.
const SHOWCASE_FLAG: &str = "--demo-showcase";

/// The README's pictures, each a scene of the showcase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum Scene {
    /// The agents by project then machine, a chat with replies under way, and its terminal.
    Main,
    /// The agents by machine, a question waiting, the files pane, the file view and the load.
    Machines,
    /// The Machines page: every machine, its version, its profiles and its agents.
    MachineList,
    /// The chat of an agent a scheduled task sends its prompt to, with the scheduled list open.
    Tasks,
}

/// The agent whose terminal the demo shows: the one the main picture selects.
const TERMINAL_AGENT: u32 = 1;

/// The demo's only terminal, the terminal agent's.
fn demo_terminal() -> TerminalId {
    TerminalId::new(1)
}

/// The demo's terminal of this computer that belongs to none of its agents: a shell for the
/// devbox's invoice agent.
fn machine_terminal() -> TerminalId {
    TerminalId::new(2)
}

/// The agent of the devbox that owns [`machine_terminal`], by the devbox's ids.
const MACHINE_TERMINAL_OWNER: u32 = 2;

/// What [`machine_terminal`] shows.
const MACHINE_TERMINAL_OUTPUT: &str = concat!(
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/shop\x1b[0m $ npm run dev\r\n",
    "\r\n",
    "  VITE v5.4.2  ready in 412 ms\r\n",
    "\r\n",
    "  \x1b[32m->\x1b[0m  Local:   http://localhost:5173/\r\n",
);

/// The daemon id of a demo machine.
fn demo_daemon(host: &str) -> DaemonId {
    DaemonId::new(format!("demo-{host}"))
}

/// The shells the demo's machine offers, as a Linux daemon finds them in `/etc/shells`.
fn demo_shells() -> Vec<ShellChoice> {
    let shell = |name: &str, default| ShellChoice {
        program: PathBuf::from(format!("/usr/bin/{name}")),
        name: name.to_owned(),
        default,
    };
    vec![
        shell("bash", false),
        shell("zsh", true),
        shell("fish", false),
    ]
}

/// What the demo's terminal shows: the agent's tests. It fits the pane's default height.
const TERMINAL_OUTPUT: &str = concat!(
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/calc-parser\x1b[0m \x1b[33m(columns)\x1b[0m $ cargo test -p calc-lexer columns\r\n",
    "\x1b[1;32m   Compiling\x1b[0m calc-lexer v0.4.0 (/home/dev/projects/calc-parser/crates/calc-lexer)\r\n",
    "\x1b[1;32m    Finished\x1b[0m `test` profile [unoptimized + debuginfo] target(s) in 2.41s\r\n",
    "\x1b[1;32m     Running\x1b[0m unittests src/lib.rs (target/debug/deps/calc_lexer-3f9c2e17ab54c90d)\r\n",
    "\r\n",
    "running 4 tests\r\n",
    "test position::tests::columns_count_from_one ... \x1b[32mok\x1b[0m\r\n",
    "test position::tests::a_tab_counts_as_one_column ... \x1b[32mok\x1b[0m\r\n",
    "test tests::columns::an_unexpected_token_reports_its_column ... \x1b[32mok\x1b[0m\r\n",
    "test tests::columns::the_end_of_the_input_has_a_column ... \x1b[32mok\x1b[0m\r\n",
    "\r\n",
    "test result: \x1b[32mok\x1b[0m. 4 passed; 0 failed; 0 ignored; 0 measured; 27 filtered out; finished in 0.00s\r\n",
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/calc-parser\x1b[0m \x1b[33m(columns)\x1b[0m $ ",
);

/// Wide enough for the showcase's titles to show whole.
const SHOWCASE_SIDEBAR_WIDTH: u16 = 430;

/// The projects the showcase keeps, as a user would name them, each with the repositories it
/// holds. The project takes the first repository's color.
const SHOWCASE_PROJECTS: [(&str, &[&str]); 3] = [
    (
        "Calc parser",
        &["calc-parser", "calc-service", "calc-stream"],
    ),
    ("Billing", &["invoices", "legacy-db", "docs-site"]),
    ("Ranking", &["ranking"]),
];

/// The showcase's third machine.
const GPU_SERVER: MachineId = MachineId::new(3);
const GPU_HOST: &str = "gpu-box";
const GPU_FOLDER: &str = "/home/dev/ml/ranking";
/// The folder of the agent on a machine of `MachinesScene::Cloud`.
const CLOUD_FOLDER: &str = "/home/coder/billing";

/// The agents of this computer the showcase leaves out: the sign-in, the map and the plan.
const SHOWCASE_LEFT_OUT: [u32; 3] = [SIGN_IN_AGENT, MAP_AGENT, PLAN_AGENT];

const UPDATE_MACHINE: &str = "build-box";
/// A made-up commit.
const UPDATE_COMMIT: &str = "3f9c2e17ab54c90d1e2f3a4b5c6d7e8f90a1b2c3";
/// The made-up commit of the older daemons on the update screens.
const OLDER_COMMIT: &str = "f00ba12c3d4e5f60718293a4b5c6d7e8f9012345";
/// The protocol of the older daemons on the update screens.
const OLDER_PROTOCOL: u16 = 8;
const REFUSED_FOR_OLDER: &str = "the daemon speaks protocol 8, the client 9";
/// The release of this computer's service on the update screens: older than any of the app's.
const LOCAL_OLDER_RELEASE: &str = "0.0.1";
/// This computer's state folder and the app's, made up.
const LOCAL_STATE: &str = "/home/dev/.local/state/yetack";
const LOCAL_APP_STATE: &str = "/home/dev/.local/state/yetack-desktop";

/// How long the demo's update waits before each line of its output.
pub const UPDATE_LINE_PAUSE: Duration = Duration::from_millis(700);

/// The script's lines on the demo's successful update.
pub const UPDATE_OUTPUT: &[&str] = &[
    "update-daemon: building 3f9c2e17ab54c90d1e2f3a4b5c6d7e8f90a1b2c3",
    "   Compiling cockpit_protocol v0.1.0",
    "   Compiling cockpit_client v0.1.0",
    "   Compiling cockpit_daemon v0.1.0",
    "    Finished `release` profile [optimized] target(s) in 3m 12s",
    "update-daemon: restarting the daemon",
    "update-daemon: the daemon runs 3f9c2e17ab54c90d1e2f3a4b5c6d7e8f90a1b2c3",
];

/// The script's lines after the app sent its daemon.
pub const SENT_OUTPUT: &[&str] = &[
    "update-daemon: checking /home/dev/.cache/yetack/sent/yetack.k3v9Qa",
    "update-daemon: restarting the daemon",
    "update-daemon: the daemon runs 3f9c2e17ab54c90d1e2f3a4b5c6d7e8f90a1b2c3",
];

/// The size of the daemon the demo sends, in bytes.
pub const SENT_SIZE: u64 = 9_800_000;

/// Where the demo's app finds the daemon it carries.
const CARRIED_DAEMON: &str = "/opt/yetack/yetack-x86_64-linux";

/// What the update script says when the daemon on the server is not the one the app sent.
const CHECKSUM_DIFFERS: &str = "update-daemon: the binary on this machine is not the one the app sent: its checksum differs; the daemon was not touched";

/// Why this computer's service did not start, and the end of its log.
const NOT_STARTED_ERROR: &str =
    "the service stopped as it started (exit status: 1): yetack: cannot bind the socket";
const NOT_STARTED_LOG: &str = "INFO reading the state folder\nyetack: cannot bind the socket";

/// Where the demo's servers keep their daemon.
const SERVER_DAEMON: &str = "/opt/yetack/bin/yetack";

/// The files git ignores in the parser's folder, as a full search counts them.
const DEMO_IGNORED_FILES: u32 = 1_284;
/// A file in a folder git ignores, which a link by name opens.
const DEMO_IGNORED_FILE: &str = ".scratch/bench-notes.md";
const DEMO_IGNORED_TEXT: &str = "Parse times on the large sample, before and after the cache.\n";
const PLATFORM_FOLDER: &str = "/home/dev/projects/acme-platform";

/// How long the demo's running tool calls have run when the window opens.
const RUNNING_CALLS_FOR: Duration = Duration::from_secs(48);
/// A second profile, which the service's agents and the platform's past sessions use.
const WORK_PROFILE: u32 = 1;
/// The agents of the work profile.
const WORK_AGENTS: [u32; 2] = [PLAN_AGENT, BENCHMARK_AGENT];
/// A profile that bills the daemon's API key, which the map's agent uses.
const LAB_PROFILE: u32 = 2;
/// A profile no one signed in to yet, whose agent waits for the sign-in.
const CLIENT_PROFILE: u32 = 3;
/// A profile signed in to an Anthropic Console login, which bills per token: the question's agent
/// uses it.
const CONSOLE_PROFILE: u32 = 4;
/// What the Console account's agents spent on this computer, and since how long ago.
const CONSOLE_SPENT: f64 = 5.47;
const CONSOLE_COUNT_AGE: Duration = Duration::from_secs(2 * 24 * 3600 + 3 * 3600);

/// A one-page PDF in the parser's folder, written by hand in plain ASCII.
const GRAMMAR_PDF: &str = include_str!("../assets/demo-grammar.pdf");

/// The second machine: a server with agents of its own.
const SERVER: MachineId = MachineId::new(1);
const SERVER_HOST: &str = "devbox";
const SERVER_FOLDER: &str = "/home/dev/services/invoices";

/// A passage of the selected agent's answers that the demo's draft quotes, with its comment.
struct DemoQuote {
    item: u32,
    /// The text of the answer the passage is in.
    answer: &'static str,
    passage: &'static str,
    comment: &'static str,
}

/// The demo draft's quotes, in the chat's order.
const DEMO_QUOTES: [DemoQuote; 3] = [
    DemoQuote {
        item: COUNT_ITEM,
        answer: COUNT_ANSWER,
        passage: "the lexer counts from 0",
        comment: "Keep 0 inside the lexer, and add 1 where errors are built.",
    },
    DemoQuote {
        item: LOOKUP_ITEM,
        answer: LOOKUP_ANSWER,
        passage: "the column math is in position.rs:12-20",
        comment: "Does it count a tab as one column?",
    },
    DemoQuote {
        item: LOOKUP_ITEM,
        answer: LOOKUP_ANSWER,
        passage: "The old cache.rs:10 is gone.",
        comment: "Then drop its import in lib.rs too.",
    },
];

/// How often the live agent adds or finishes an entry.
pub const LIVE_TICK: Duration = Duration::from_millis(1500);

/// Names the number of entries the demo adds to two agents, to check how the chat copes with a
/// long morning of work.
const DEMO_FILL_VARIABLE: &str = "YETACK_DEMO_FILL";
/// The first id of those entries, after every other demo entry.
const FILL_FIRST_ID: u32 = 10_000;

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
const LEXER_TEXT: &str = "//! Splits an expression into tokens, each with the line and the column where it starts, so that the parser can point at the token an error is about.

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

const CHANGELOG_TEXT: &str = "# Changelog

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

/// The sidebar's order, top first, as a user arranged it: neither by id nor by status.
const SIDEBAR_ORDER: [u32; 9] = [
    1,
    SIGN_IN_AGENT,
    MAP_AGENT,
    LIVE_AGENT,
    PLAN_AGENT,
    2,
    BENCHMARK_AGENT,
    APPROVAL_AGENT,
    6,
];

/// The room between two agents' positions, as the daemon leaves it.
const POSITION_STEP: u32 = 1024;

/// The screens of a daemon's update that `--demo-update` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum UpdateScreen {
    Older,
    NoCommit,
    Newer,
    Running,
    Refused,
    Failed,
    Cancelled,
    InstallFailed,
    RolledBack,
    AlreadyRunning,
    Lost,
    Sidebar,
    Dialog,
    LocalAvailable,
    LocalConfirm,
    LocalWaiting,
    LocalRunning,
    LocalNotStopped,
    LocalUnrecorded,
    LocalUnverified,
    LocalNotStarted,
    LocalOtherBuild,
    /// The confirmation, where an idle agent may hold a scheduled job.
    LocalConfirmJobs,
    /// The restart refused: an idle agent may hold a scheduled job.
    LocalHoldsJobs,
    /// The confirmation for a background service that refuses the app.
    LocalConfirmUnseen,
    /// A server's update that sends the app's daemon, its card open.
    Sending,
    /// The sent daemon failed its check.
    CheckFailed,
    /// A server whose daemon Nix owns.
    Nix,
    /// A server whose daemon a `.deb` installed.
    Package,
    /// A server whose daemon an `.rpm` installed.
    RpmPackage,
    /// A server whose daemon is in a folder the app does not own.
    Elsewhere,
}

/// The screen named by `--demo-update`, which only the demo opens. A name the demo does not know
/// opens nothing.
pub fn update_screen(arguments: &[String]) -> Option<UpdateScreen> {
    if !is_requested(arguments) {
        return None;
    }
    command_line::flag_value(arguments, UPDATE_SCREEN_FLAG)?
        .parse()
        .ok()
}

/// The update of a daemon, in the state of one of the screens: the rest of the demo stays.
pub fn show_update_screen(state: &mut AppState, desktop: &mut DesktopState, screen: UpdateScreen) {
    match screen {
        UpdateScreen::Older => {
            this_computer_refused(state, desktop, older_gap(), Some(update_plan()))
        }
        UpdateScreen::NoCommit => this_computer_refused(state, desktop, older_gap(), None),
        UpdateScreen::Newer => this_computer_refused(state, desktop, newer_gap(), None),
        UpdateScreen::Running => {
            this_computer_refused(state, desktop, older_gap(), Some(update_plan()));
            start_demo_update(state, local::THIS);
        }
        UpdateScreen::Refused => failed_update(state, desktop, UpdateFailure::Refused, Some(3)),
        UpdateScreen::Failed => failed_update(state, desktop, UpdateFailure::Failed, Some(1)),
        UpdateScreen::Cancelled => failed_update(state, desktop, UpdateFailure::Cancelled, Some(1)),
        UpdateScreen::InstallFailed => {
            failed_update(state, desktop, UpdateFailure::InstallFailed, Some(4))
        }
        UpdateScreen::RolledBack => {
            failed_update(state, desktop, UpdateFailure::RolledBack, Some(5))
        }
        UpdateScreen::AlreadyRunning => {
            failed_update(state, desktop, UpdateFailure::AlreadyRunning, Some(6))
        }
        UpdateScreen::Lost => failed_update(state, desktop, UpdateFailure::Unknown, Some(255)),
        UpdateScreen::Sidebar => {
            server_refused(state);
        }
        UpdateScreen::Dialog => {
            let machine = server_refused(state);
            daemon_update::open(state, machine);
        }
        UpdateScreen::Sending => {
            let machine = server_refused(state);
            if daemon_update::start(state, machine).is_some() {
                let sent = SendProgress {
                    sent: SENT_SIZE * 2 / 5,
                    total: SENT_SIZE,
                };
                daemon_update::sending(state, machine, sent);
            }
            daemon_update::open(state, machine);
        }
        UpdateScreen::CheckFailed => {
            let machine = server_refused(state);
            if daemon_update::start(state, machine).is_some() {
                daemon_update::sending(state, machine, all_sent());
                let stderr = |text: &str| OutputLine {
                    stream: OutputStream::Stderr,
                    text: text.to_owned(),
                };
                daemon_update::output(
                    state,
                    machine,
                    vec![
                        stderr(SENT_OUTPUT.first().copied().unwrap_or_default()),
                        stderr(CHECKSUM_DIFFERS),
                    ],
                );
                daemon_update::finished(state, machine, Some(1));
            }
            daemon_update::open(state, machine);
        }
        UpdateScreen::Nix => server_owned_by(
            state,
            "/nix/store/0c4d9kx2-yetack-0.0.1/bin/yetack",
            DaemonOwner::Nix,
        ),
        UpdateScreen::Package => {
            server_owned_by(
                state,
                "/usr/bin/yetack",
                DaemonOwner::Package {
                    name: "yetack".to_owned(),
                    format: PackageFormat::Deb,
                },
            );
        }
        UpdateScreen::RpmPackage => {
            server_owned_by(
                state,
                "/usr/bin/yetack",
                DaemonOwner::Package {
                    name: "yetack".to_owned(),
                    format: PackageFormat::Rpm,
                },
            );
        }
        UpdateScreen::Elsewhere => {
            server_owned_by(state, "/opt/tools/yetack", DaemonOwner::Other);
        }
        UpdateScreen::LocalAvailable => {
            local_service_of_another_build(state, desktop);
            daemon_update::open(state, local::THIS);
        }
        UpdateScreen::LocalConfirm => {
            local_service_of_another_build(state, desktop);
            daemon_update::start(state, local::THIS);
        }
        UpdateScreen::LocalWaiting => {
            local_service_of_another_build(state, desktop);
            daemon_update::start(state, local::THIS);
            daemon_update::wait_for_idle(state, local::THIS);
        }
        UpdateScreen::LocalRunning => {
            local_service_of_another_build(state, desktop);
            daemon_update::open(state, local::THIS);
            daemon_update::start_now(state, local::THIS);
            daemon_update::step_started(state, local::THIS, UpdateStep::Start);
        }
        UpdateScreen::LocalNotStopped => failed_restart(
            state,
            desktop,
            RestartFailure::NotStopped(StopFailure {
                reason: "the daemon, process 4242, did not stop within 10 seconds".to_owned(),
                by_hand: Some(HandStop::Process(ProcessId::new(4242))),
            }),
        ),
        UpdateScreen::LocalUnrecorded => failed_restart(
            state,
            desktop,
            RestartFailure::NotStopped(StopFailure {
                reason: format!("{LOCAL_STATE}/serve.lock names no process"),
                by_hand: Some(HandStop::Unrecorded),
            }),
        ),
        UpdateScreen::LocalUnverified => failed_restart(
            state,
            desktop,
            RestartFailure::NotStopped(StopFailure {
                reason: "cannot tell that process 4242 is the daemon".to_owned(),
                by_hand: Some(HandStop::Unverified),
            }),
        ),
        UpdateScreen::LocalNotStarted => failed_restart(
            state,
            desktop,
            RestartFailure::NotStarted {
                error: NOT_STARTED_ERROR.to_owned(),
                log: Some(NOT_STARTED_LOG.to_owned()),
            },
        ),
        UpdateScreen::LocalOtherBuild => {
            local_service_of_another_build(state, desktop);
            daemon_update::open(state, local::THIS);
            daemon_update::start_now(state, local::THIS);
            daemon_update::restart_ended(state, local::THIS, Ok(()));
            daemon_update::connected(state, local::THIS);
        }
        UpdateScreen::LocalConfirmJobs => {
            local_service_of_another_build(state, desktop);
            let holders = first_resting_agent(state);
            daemon_update::jobs_checked(state, local::THIS, holders);
        }
        UpdateScreen::LocalHoldsJobs => {
            let holders = first_resting_agent(state);
            failed_restart(state, desktop, RestartFailure::HoldsJobs(holders));
        }
        UpdateScreen::LocalConfirmUnseen => {
            local_service_refused(state, desktop);
            daemon_update::start(state, local::THIS);
        }
    }
}

/// The first of this computer's agents that rests, as the one that may hold a scheduled job.
fn first_resting_agent(state: &AppState) -> Vec<AgentId> {
    update_offer::resting_agents(state, local::THIS)
        .into_iter()
        .take(1)
        .collect()
}

fn server_plan() -> ServerPlan {
    ServerPlan {
        host: UPDATE_MACHINE.to_owned(),
        remote_command: "/opt/yetack/bin/yetack".to_owned(),
        source_dir: None,
        commit: BuildCommit::new(UPDATE_COMMIT.to_owned()),
        carried: carried_daemons(),
        daemon: None,
    }
}

fn update_plan() -> UpdatePlan {
    UpdatePlan::Server(server_plan())
}

fn older_gap() -> VersionGap {
    VersionGap {
        kind: GapKind::OlderProtocol,
        details: REFUSED_FOR_OLDER.to_owned(),
        daemon: Some(ProgramBuild {
            version: ReleaseVersion::new(LOCAL_OLDER_RELEASE.to_owned()),
            commit: Some(BuildCommit::new(OLDER_COMMIT.to_owned())),
        }),
        protocol: OLDER_PROTOCOL,
    }
}

fn newer_gap() -> VersionGap {
    VersionGap {
        kind: GapKind::NewerProtocol,
        details: format!(
            "the daemon speaks protocol {}, the client {PROTOCOL_VERSION}",
            PROTOCOL_VERSION + 1
        ),
        daemon: None,
        protocol: PROTOCOL_VERSION + 1,
    }
}

/// This computer's daemon, over SSH, refuses the app: the window shows the update screens alone.
fn this_computer_refused(
    state: &mut AppState,
    desktop: &mut DesktopState,
    gap: VersionGap,
    plan: Option<UpdatePlan>,
) {
    let label = ReachLabel::ssh(UPDATE_MACHINE.to_owned());
    no_daemon::show(
        state,
        &mut desktop.local,
        &label,
        format!("the daemon refused the connection: {}", gap.details),
        Absence::Failed,
        None,
    );
    local::set_label(state, &mut desktop.local, label);
    local::this_mut(state).version_gap = Some(gap);
    local::this_mut(state).update_plan = plan;
    local::this_mut(state).daemon_probe = owned_probe();
}

/// A server beside this computer that refuses the app, the demo's agents staying in use.
fn server_refused(state: &mut AppState) -> MachineId {
    // After the demo's server, devbox.
    let machine = MachineId::new(2);
    let mut server = MachineState::new(DaemonLabel::ssh(UPDATE_MACHINE.to_owned()));
    server.connection = ConnectionState::Disconnected {
        error: format!("the daemon refused the connection: {REFUSED_FOR_OLDER}"),
        retry_at: Some(Instant::now() + Duration::from_secs(10)),
    };
    server.version_gap = Some(older_gap());
    server.update_plan = Some(sending_plan());
    server.daemon_probe = owned_probe();
    state.machines.insert(machine, server);
    machine
}

/// The demo's servers run Linux on x86_64, the CPU of the daemon it carries.
const DEMO_SYSTEM: &str = "Linux x86_64";

/// The daemons the demo carries: one for x86_64.
fn carried_daemons() -> CarriedDaemons {
    CarriedDaemons {
        x86_64: Some(PathBuf::from(CARRIED_DAEMON)),
        aarch64: None,
        release: false,
    }
}

/// The update of a server that sends the daemon the app carries.
fn sending_plan() -> UpdatePlan {
    UpdatePlan::Server(ServerPlan {
        daemon: Some(DaemonSource::Carried(PathBuf::from(CARRIED_DAEMON))),
        ..server_plan()
    })
}

/// The send of the demo's daemon, once it ended.
fn all_sent() -> SendProgress {
    SendProgress {
        sent: SENT_SIZE,
        total: SENT_SIZE,
    }
}

/// A server whose daemon the app owns.
fn owned_install() -> ServerInstall {
    ServerInstall {
        system: DEMO_SYSTEM.to_owned(),
        daemon: Some(InstalledDaemon {
            path: SERVER_DAEMON.to_owned(),
            command: SERVER_DAEMON.to_owned(),
            owner: DaemonOwner::App,
            version: format!("yetack {LOCAL_OLDER_RELEASE} ({OLDER_COMMIT})"),
        }),
    }
}

/// The probe of a server whose daemon the app owns.
fn owned_probe() -> DaemonProbe {
    DaemonProbe::Read(owned_install())
}

/// A server that refuses the app, whose daemon at `path` belongs to `owner`, its card open.
fn server_owned_by(state: &mut AppState, path: &str, owner: DaemonOwner) {
    let machine = server_refused(state);
    if let Some(known) = state.machines.get_mut(machine) {
        known.daemon_probe = DaemonProbe::Read(ServerInstall {
            system: DEMO_SYSTEM.to_owned(),
            daemon: Some(InstalledDaemon {
                path: path.to_owned(),
                command: path.to_owned(),
                owner,
                version: format!("yetack {LOCAL_OLDER_RELEASE}"),
            }),
        });
    }
    daemon_update::open(state, machine);
}

/// This computer's agents run in its background service, which runs another build than the app:
/// the demo's agents stay in use, and some of them are busy.
fn local_service_of_another_build(state: &mut AppState, desktop: &mut DesktopState) {
    local::set_label(state, &mut desktop.local, ReachLabel::service());
    let this = local::this_mut(state);
    this.daemon_version = Some(ReleaseVersion::new(LOCAL_OLDER_RELEASE.to_owned()));
    this.daemon_commit = Some(BuildCommit::new(OLDER_COMMIT.to_owned()));
    this.update_plan = Some(UpdatePlan::Service(ServicePlan {
        state_dir: PathBuf::from(LOCAL_STATE),
        log_folder: PathBuf::from(LOCAL_APP_STATE),
    }));
    daemon_update::connected(state, local::THIS);
}

/// This computer's background service runs a daemon of an older protocol, which refuses the app.
fn local_service_refused(state: &mut AppState, desktop: &mut DesktopState) {
    let label = ReachLabel::service();
    no_daemon::show(
        state,
        &mut desktop.local,
        &label,
        format!("the daemon refused the connection: {REFUSED_FOR_OLDER}"),
        Absence::Failed,
        None,
    );
    local::set_label(state, &mut desktop.local, label);
    let this = local::this_mut(state);
    this.version_gap = Some(older_gap());
    this.update_plan = Some(UpdatePlan::Service(ServicePlan {
        state_dir: PathBuf::from(LOCAL_STATE),
        log_folder: PathBuf::from(LOCAL_APP_STATE),
    }));
}

/// The restart of this computer's service ended on `failure`.
fn failed_restart(state: &mut AppState, desktop: &mut DesktopState, failure: RestartFailure) {
    local_service_of_another_build(state, desktop);
    daemon_update::open(state, local::THIS);
    daemon_update::start_now(state, local::THIS);
    if matches!(failure, RestartFailure::NotStarted { .. }) {
        daemon_update::step_started(state, local::THIS, UpdateStep::Start);
    }
    daemon_update::restart_ended(state, local::THIS, Err(failure));
}

/// Starts the update and takes it partway through the build.
fn start_demo_update(state: &mut AppState, machine: MachineId) {
    if daemon_update::start(state, machine).is_none() {
        return;
    }
    let lines: Vec<OutputLine> = UPDATE_OUTPUT
        .iter()
        .take(4)
        .map(|text| OutputLine {
            stream: OutputStream::Stdout,
            text: (*text).to_owned(),
        })
        .collect();
    daemon_update::output(state, machine, lines);
}

/// The update ended on `code`, with what the script said on such a failure.
fn failed_update(
    state: &mut AppState,
    desktop: &mut DesktopState,
    failure: UpdateFailure,
    code: Option<i32>,
) {
    this_computer_refused(state, desktop, older_gap(), Some(update_plan()));
    let machine = local::THIS;
    if daemon_update::start(state, machine).is_none() {
        return;
    }
    if failure == UpdateFailure::Cancelled {
        daemon_update::ask_cancel(state, machine);
    }
    let stderr = |text: &str| OutputLine {
        stream: OutputStream::Stderr,
        text: text.to_owned(),
    };
    let lines = match failure {
        UpdateFailure::Refused => vec![
            stderr("update-daemon: not restarting the daemon, these agents are busy:"),
            stderr("3    working   0    12    Fix the parser"),
            stderr("5    needs_you 1    4     Release notes"),
        ],
        UpdateFailure::Failed => vec![
            stderr("error[E0432]: unresolved import `crate::sampler`"),
            stderr("update-daemon: the build of 3f9c2e1 failed; the daemon was not touched"),
        ],
        UpdateFailure::Cancelled => vec![stderr(
            "update-daemon: the update was cancelled; the daemon was not touched",
        )],
        UpdateFailure::InstallFailed => vec![stderr(
            "update-daemon: the new version did not start: the daemon did not answer within 30 seconds; the previous version did not come back either: the daemon did not answer within 30 seconds",
        )],
        UpdateFailure::RolledBack => vec![stderr(
            "update-daemon: the new version did not start: the daemon did not answer within 30 seconds; the previous version runs again",
        )],
        UpdateFailure::AlreadyRunning => vec![stderr("update-daemon: another update is running")],
        UpdateFailure::Unknown => vec![stderr("Connection to build-box closed by remote host.")],
        // The restart of this computer's service ends otherwise: `failed_restart`.
        UpdateFailure::NotStopped { .. }
        | UpdateFailure::NotStarted
        | UpdateFailure::OtherBuildAnswers
        | UpdateFailure::HoldsJobs => Vec::new(),
    };
    daemon_update::output(state, machine, lines);
    daemon_update::finished(state, machine, code);
}

/// What the demo's servers answer to a probe of their daemon: one the app owns.
pub fn probe_answer() -> ServerInstall {
    owned_install()
}

/// The install script's lines in the demo, the report saying what is left to do.
const SETUP_OUTPUT: &[&str] = &[
    "install-daemon: checking /home/dev/.cache/yetack/sent/yetack.k3v9Qa",
    "install-daemon: installed /home/dev/.local/share/yetack/bin/yetack",
    "install-daemon: starting the service",
    "install-daemon: the daemon runs",
    "install-daemon: linger no",
    "install-daemon: claude missing",
];

/// The install script's lines in the demo on a server without systemd: nothing starts the daemon
/// at boot yet.
const SETUP_OUTPUT_ALONE: &[&str] = &[
    "install-daemon: checking /home/dev/.cache/yetack/sent/yetack.k3v9Qa",
    "install-daemon: installed /home/dev/.local/share/yetack/bin/yetack",
    "install-daemon: starting the daemon",
    "install-daemon: the daemon runs",
    "install-daemon: service none",
    "install-daemon: boot no",
    "install-daemon: start PATH=/home/dev/.local/bin:/usr/local/bin:/usr/bin:/bin /home/dev/.local/share/yetack/bin/yetack serve >>/home/dev/.local/state/yetack/daemon.log 2>&1",
    "install-daemon: cron @reboot PATH=/home/dev/.local/bin:/usr/local/bin:/usr/bin:/bin /home/dev/.local/share/yetack/bin/yetack serve >>/home/dev/.local/state/yetack/daemon.log 2>&1 # yetack: the daemon, which the desktop app starts",
    "install-daemon: claude /home/dev/.local/bin/claude",
];

/// Plays "Start the daemon": after a pause, the server's daemon runs, and the app is connected.
pub async fn play_start(mut state: Signal<AppState>, machine: MachineId, run: StartRun) {
    tokio::time::sleep(UPDATE_LINE_PAUSE * 3).await;
    let mut state = state.write();
    daemon_start::started(&mut state, machine, Ok(()));
    if let Some(known) = state.machines.get_mut(machine) {
        known.connection = ConnectionState::Connected;
    }
    // The demo's server runs no systemd: the Machines page offers the start at boot.
    let report = InstallReport::read(SETUP_OUTPUT_ALONE.iter().copied());
    daemon_start::offer_boot_start(&mut state, machine, &run, report);
}

/// Plays a source machine's Start: the list gives it as starting, then as running, and the app
/// connects to its daemon.
pub async fn play_source_start(mut state: Signal<AppState>, machine: MachineId) {
    let listed = |state: &mut AppState, listed: ListedState| {
        let from = state
            .machines
            .get_mut(machine)
            .and_then(|known| known.source.as_mut());
        if let Some(from) = from {
            from.state = Some(listed.to_string());
        }
    };
    listed(&mut state.write(), ListedState::Starting);
    tokio::time::sleep(UPDATE_LINE_PAUSE * 4).await;
    let mut state = state.write();
    listed(&mut state, ListedState::Running);
    if let Some(known) = state.machines.get_mut(machine) {
        known.connection = ConnectionState::Connected;
        known.caught_up = true;
        known.daemon_version = Some(ReleaseVersion::new(APP_VERSION.to_owned()));
        known.daemon_commit = app_update::app_commit();
    }
}

/// Plays "Add it to my crontab" on a server's row: the crontab starts the daemon now.
pub async fn play_boot_start(mut state: Signal<AppState>, machine: MachineId, run: StartRun) {
    tokio::time::sleep(UPDATE_LINE_PAUSE).await;
    let said: Vec<String> = SETUP_OUTPUT_ALONE
        .iter()
        .map(|line| line.replace("boot no", "boot yes"))
        .collect();
    daemon_start::boot_start_added(&mut state.write(), machine, &run, Ok(said));
}

/// Plays a step of a new server's setup: the server has no daemon, and the install works.
pub async fn play_setup(mut state: Signal<AppState>, run: SetupRun) {
    match run {
        SetupRun::Look { host } => {
            tokio::time::sleep(UPDATE_LINE_PAUSE).await;
            let none = ServerInstall {
                system: DEMO_SYSTEM.to_owned(),
                daemon: None,
            };
            server_setup::looked(&mut state.write(), &host, Ok(none), &carried_daemons());
        }
        SetupRun::Install { host, .. } => {
            for fifth in 1..=5 {
                tokio::time::sleep(UPDATE_LINE_PAUSE / 2).await;
                let sent = SendProgress {
                    sent: SENT_SIZE * fifth / 5,
                    total: SENT_SIZE,
                };
                server_setup::sending(&mut state.write(), &host, sent);
            }
            for line in SETUP_OUTPUT {
                tokio::time::sleep(UPDATE_LINE_PAUSE).await;
                server_setup::output(&mut state.write(), &host, line);
            }
            let said: Vec<String> = SETUP_OUTPUT.iter().map(|line| (*line).to_owned()).collect();
            // The demo adds no server: its machines are the sample's.
            server_setup::installed(&mut state.write(), &host, Some(0), &said);
        }
        SetupRun::Check { host } => {
            tokio::time::sleep(UPDATE_LINE_PAUSE).await;
            let said = vec![
                "install-daemon: linger yes".to_owned(),
                "install-daemon: claude /home/dev/.local/bin/claude".to_owned(),
            ];
            server_setup::checked(&mut state.write(), &host, Ok(said));
        }
        SetupRun::AddBootStart { host } => {
            tokio::time::sleep(UPDATE_LINE_PAUSE).await;
            let said: Vec<String> = SETUP_OUTPUT_ALONE
                .iter()
                .map(|line| line.replace("boot no", "boot yes"))
                .collect();
            server_setup::checked(&mut state.write(), &host, Ok(said));
        }
    }
}

/// Ends the demo's update as its first connection does: the new daemon runs the app's build.
pub fn finish_update(state: &mut AppState, desktop: &mut DesktopState, machine: MachineId) {
    let app = state.app_build.clone();
    if let Some(known) = state.machines.get_mut(machine) {
        known.connection = ConnectionState::Connected;
        known.daemon_version = Some(app.version);
        known.daemon_commit = app.commit;
    }
    daemon_update::connected(state, machine);
    if machine == local::THIS {
        desktop.local.screen = None;
        local::connected(desktop);
    }
}

/// With the demo, puts its machines in one of the states the sidebar and the Machines page
/// show: `--demo-machines trouble`.
const MACHINES_FLAG: &str = "--demo-machines";

/// The states of the demo's machines that `--demo-machines` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum MachinesScene {
    /// Local alone, without the server.
    Alone,
    /// Two more servers: one that does not answer, one that runs an older version.
    Trouble,
    /// The servers of `Trouble`, and the machines of a source: two of an older version, one the
    /// app installs yetack on, and one stopped.
    Cloud,
    /// The server runs the app's release, built from another commit.
    OtherBuild,
    /// Local's daemon stopped answering, and the app tries again.
    LocalDown,
    /// Local's daemon has not answered three attempts yet.
    LocalConnecting,
    /// Local has no daemon yet, beside the server.
    LocalNoDaemon,
    /// "Add a server" found no `yetack` on the server, and offers to install it.
    SetupOffer,
    /// The setup installs the daemon.
    SetupInstalling,
    /// The daemon runs, and two things are left to do.
    SetupInstalled,
    /// The daemon runs on a server without systemd, and nothing starts it at boot yet.
    SetupInstalledAlone,
    /// The server runs another system.
    SetupCannot,
    /// The check of the sent daemon failed.
    SetupFailed,
    /// The server answers SSH, and no daemon runs there.
    ServerStopped,
}

/// The server that does not answer, in `MachinesScene::Trouble`.
const DOWN_SERVER: MachineId = MachineId::new(4);
const DOWN_HOST: &str = "gpu-box";
/// The server of an older version, in `MachinesScene::Trouble`.
const OLDER_SERVER: MachineId = MachineId::new(5);
const OLDER_HOST: &str = "lab";
/// The source of `MachinesScene::Cloud`.
const CLOUD_SOURCE: &str = "Coder";
/// The number of the source's first machine, after the servers of `MachinesScene::Trouble`.
const FIRST_CLOUD_MACHINE: u16 = 6;

/// How long the demo's machines that do not answer wait before the app tries them again.
const DEMO_RETRY: Duration = Duration::from_secs(40);

/// The state `--demo-machines` names, which only the demo takes.
pub fn machines_scene(arguments: &[String]) -> Option<MachinesScene> {
    if !is_requested(arguments) {
        return None;
    }
    command_line::flag_value(arguments, MACHINES_FLAG)?
        .parse()
        .ok()
}

pub fn show_machines(state: &mut AppState, desktop: &mut DesktopState, scene: MachinesScene) {
    let not_answering = |error: &str| ConnectionState::Disconnected {
        error: error.to_owned(),
        retry_at: Some(Instant::now() + DEMO_RETRY),
    };
    match scene {
        MachinesScene::Alone => {
            let servers: Vec<MachineId> = state
                .machines
                .all()
                .map(|(machine, _)| machine)
                .filter(|&machine| machine != local::THIS)
                .collect();
            for server in servers {
                state.machines.remove(server);
            }
            state
                .agents
                .retain(|&agent, _| MachineId::of(agent) == local::THIS);
        }
        MachinesScene::Trouble => {
            let parts = |id, title, status, since| SummaryParts {
                id,
                title,
                folder: GPU_FOLDER,
                status,
                activity: None,
                pending: 0,
                since,
            };
            let agents = [(
                parts(
                    1,
                    "Train the ranking model",
                    AgentStatus::Exited,
                    Duration::from_secs(2 * 3600),
                ),
                [
                    sample::user("Train the ranking model on last week's clicks."),
                    sample::text("Training runs on both GPUs."),
                ],
            )];
            insert_server(state, SystemTime::now(), DOWN_SERVER, DOWN_HOST, agents);
            let agents = [(
                parts(
                    1,
                    "Profile the data loader",
                    AgentStatus::Exited,
                    Duration::from_secs(24 * 3600),
                ),
                [
                    sample::user("Why does the data loader use only one core?"),
                    sample::text("It reads the shards one at a time."),
                ],
            )];
            insert_server(state, SystemTime::now(), OLDER_SERVER, OLDER_HOST, agents);
            if let Some(server) = state.machines.get_mut(DOWN_SERVER) {
                server.connection =
                    not_answering("ssh: connect to host gpu-box port 22: Connection refused");
            }
            if let Some(server) = state.machines.get_mut(OLDER_SERVER) {
                server.connection = not_answering(&format!(
                    "the daemon refused the connection: {REFUSED_FOR_OLDER}"
                ));
                server.version_gap = Some(older_gap());
                server.update_plan = Some(update_plan());
            }
        }
        MachinesScene::Cloud => {
            show_machines(state, desktop, MachinesScene::Trouble);
            show_cloud(state);
        }
        MachinesScene::OtherBuild => {
            if let Some(server) = state.machines.get_mut(SERVER) {
                server.daemon_commit = Some(BuildCommit::new(OLDER_COMMIT.to_owned()));
                server.update_plan = Some(update_plan());
            }
            daemon_update::connected(state, SERVER);
        }
        MachinesScene::LocalDown => {
            local::this_mut(state).connection = not_answering("the daemon stopped answering");
        }
        MachinesScene::LocalConnecting => {
            local::this_mut(state).connection = ConnectionState::Connecting { attempt: 3 };
        }
        MachinesScene::LocalNoDaemon => {
            let label = desktop.local.label.clone();
            no_daemon::show(
                state,
                &mut desktop.local,
                &label,
                "no daemon listens on its socket".to_owned(),
                Absence::NothingRuns,
                None,
            );
        }
        MachinesScene::SetupOffer => setup_at(
            state,
            SetupStage::Offer {
                system: DEMO_SYSTEM.to_owned(),
            },
        ),
        MachinesScene::SetupInstalling => setup_at(
            state,
            SetupStage::Installing {
                step: InstallStep::Start,
                sent: Some(all_sent()),
            },
        ),
        MachinesScene::SetupInstalled => setup_at(
            state,
            SetupStage::Installed(InstallReport {
                linger: Some(false),
                claude: None,
                ..InstallReport::default()
            }),
        ),
        MachinesScene::ServerStopped => {
            if let Some(server) = state.machines.get_mut(SERVER) {
                server.connection = not_answering(&format!(
                    "cannot connect to /home/dev/.local/state/yetack/yetack.sock: {NOT_SERVING_HINT}"
                ));
            }
        }
        MachinesScene::SetupInstalledAlone => setup_at(
            state,
            SetupStage::Installed(InstallReport::read(SETUP_OUTPUT_ALONE.iter().copied())),
        ),
        MachinesScene::SetupCannot => setup_at(
            state,
            SetupStage::CannotInstall {
                system: "Linux aarch64".to_owned(),
            },
        ),
        MachinesScene::SetupFailed => setup_at(
            state,
            SetupStage::Failed {
                step: InstallStep::Check,
                message:
                    "the binary on this machine is not the one the app sent: its checksum differs"
                        .to_owned(),
            },
        ),
    }
}

/// A source of cloud workspaces, which it lists, starts and stops with the `coder` command.
fn cloud_source() -> MachineSourceConfig {
    MachineSourceConfig {
        name: CLOUD_SOURCE.to_owned(),
        list: "coder list --output json".to_owned(),
        host: Some("coder.{name}".to_owned()),
        start: Some("coder start --yes {name}".to_owned()),
        stop: Some("coder stop --yes {name}".to_owned()),
        remote_command: None,
        install: InstallChoice::Auto,
        update: UpdateChoice::Ask,
        claude_command: None,
        default_folder: None,
        ssh_environment: BTreeMap::new(),
    }
}

/// The Machines page, with the setup of the server "lab" at `stage` in the form's place.
fn setup_at(state: &mut AppState, stage: SetupStage) {
    machines::open_machines(state);
    machines::open_add_form(state);
    state.machines.setup = Some(ServerSetup {
        server: NewServer {
            config: MachineConfig {
                name: OLDER_HOST.to_owned(),
                host: OLDER_HOST.to_owned(),
                remote_command: String::new(),
                source_dir: None,
            },
            claude_command: None,
        },
        stage,
    });
}

/// Adds the source of `MachinesScene::Cloud` and its machines, with start and stop commands.
fn show_cloud(state: &mut AppState) {
    state
        .machines
        .sources
        .push(SourceState::new(cloud_source()));
    let machines = [
        ("c3bxu", ListedState::Running),
        ("a7k2m", ListedState::Running),
        ("q9t4p", ListedState::Running),
        ("rrwj6", ListedState::Stopped),
    ];
    for (number, (name, listed)) in (FIRST_CLOUD_MACHINE..).zip(machines) {
        let mut known = MachineState::new(DaemonLabel::ssh(name.to_owned()));
        known.source = Some(SourceMachine {
            source: CLOUD_SOURCE.to_owned(),
            listed: name.to_owned(),
            state: Some(listed.to_string()),
            startable: true,
            stoppable: true,
            stop: None,
            setup: None,
        });
        state.machines.insert(MachineId::new(number), known);
    }
    let older = [FIRST_CLOUD_MACHINE, FIRST_CLOUD_MACHINE + 1];
    for machine in older {
        if let Some(known) = state.machines.get_mut(MachineId::new(machine)) {
            known.connection = ConnectionState::Disconnected {
                error: format!("the daemon refused the connection: {REFUSED_FOR_OLDER}"),
                retry_at: Some(Instant::now() + DEMO_RETRY),
            };
            known.version_gap = Some(older_gap());
            known.update_plan = Some(update_plan());
        }
    }
    let installing = state
        .machines
        .get_mut(MachineId::new(FIRST_CLOUD_MACHINE + 2))
        .and_then(|known| known.source.as_mut());
    if let Some(from) = installing {
        from.setup = Some(ServerSetup {
            server: NewServer {
                config: MachineConfig {
                    name: "q9t4p".to_owned(),
                    host: "coder.q9t4p".to_owned(),
                    remote_command: String::new(),
                    source_dir: None,
                },
                claude_command: None,
            },
            stage: SetupStage::Installing {
                step: InstallStep::Send,
                sent: None,
            },
        });
    }
    // A machine whose agent works, which its Stop asks about.
    let working = MachineId::new(FIRST_CLOUD_MACHINE + 4);
    let agents = [(
        SummaryParts {
            id: 1,
            title: "Migrate the billing tables",
            folder: CLOUD_FOLDER,
            status: AgentStatus::Working,
            activity: Some("Running cargo test"),
            pending: 0,
            since: Duration::from_secs(4 * 60),
        },
        [
            sample::user("Move the billing tables to the new schema."),
            sample::text("The migration runs, and the tests check it."),
        ],
    )];
    insert_server(state, SystemTime::now(), working, "k4w7n", agents);
    if let Some(known) = state.machines.get_mut(working) {
        if let Some(server) = known.server.as_mut() {
            server.host = "coder.k4w7n".to_owned();
        }
        known.source = Some(SourceMachine {
            source: CLOUD_SOURCE.to_owned(),
            listed: "k4w7n".to_owned(),
            state: Some(ListedState::Running.to_string()),
            startable: true,
            stoppable: true,
            stop: None,
            setup: None,
        });
    }
}

/// Plays a source machine's stop: the command takes a moment, then the source lists the machine
/// as stopped.
pub async fn play_source_stop(mut state: Signal<AppState>, machine: MachineId) {
    tokio::time::sleep(UPDATE_LINE_PAUSE * 4).await;
    let mut state = state.write();
    source_stop::stop_ended(&mut state, machine, Ok(()));
    if let Some(known) = state.machines.get_mut(machine) {
        if let Some(from) = known.source.as_mut() {
            from.listed_as(Some(ListedState::Stopped.to_string()));
        }
        known.connection = ConnectionState::Disconnected {
            error: format!("{CLOUD_SOURCE} lists it as not running."),
            retry_at: Some(Instant::now() + DEMO_RETRY),
        };
    }
}

/// With the demo, shows the Settings page's choices of where Local's agents run as on Unix:
/// `--demo-local unix`.
const LOCAL_FLAG: &str = "--demo-local";

/// What `--demo-local` shows of where Local's agents run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum LocalScene {
    /// The choices where the background service runs, the config asking at each start.
    Unix,
    /// The same choices, with a read-only config that refuses each one.
    ReadOnly,
    /// The same choices at a first start: the config names no daemon yet, so the question's
    /// "Use this every time" starts ticked.
    FirstStart,
}

/// What a read-only config says, as a link into the Nix store makes it.
const READ_ONLY_CONFIG: &str =
    "/nix/store/made-up-home-manager-files/.config/yetack/config.toml is read-only";

/// The scene `--demo-local` names, which only the demo takes.
pub fn local_scene(arguments: &[String]) -> Option<LocalScene> {
    if !is_requested(arguments) {
        return None;
    }
    command_line::flag_value(arguments, LOCAL_FLAG)?
        .parse()
        .ok()
}

/// Local as on Unix, where the background service runs, its config asking at each start or
/// naming no daemon yet.
pub fn show_local(local: &mut LocalDaemon, scene: LocalScene) {
    local.service_offered = true;
    local.configured = match scene {
        LocalScene::Unix | LocalScene::ReadOnly => Some(DaemonConfig::default()),
        LocalScene::FirstStart => None,
    };
}

/// How the demo's config answers a choice of where Local's agents run. It writes nothing.
pub fn save_local(scene: Option<LocalScene>) -> Result<(), String> {
    match scene {
        Some(LocalScene::ReadOnly) => Err(READ_ONLY_CONFIG.to_owned()),
        Some(LocalScene::Unix | LocalScene::FirstStart) | None => Ok(()),
    }
}

/// With the demo, opens the app's own update in one of its states: `--demo-app-update offer`.
const APP_UPDATE_FLAG: &str = "--demo-app-update";

/// How long after the start the demo's check finds its made-up release.
pub const APP_RELEASE_DELAY: Duration = Duration::from_secs(2);

/// The pause between two steps of the demo's update of the app.
pub const APP_UPDATE_PAUSE: Duration = Duration::from_millis(300);

/// The program the demo's update puts in place, which nothing starts.
pub const APP_PROGRAM: &str = "yetack-desktop.exe";

/// What the demo's Windows zip weighs, as a release's does.
pub const APP_ZIP_SIZE: u64 = 28_311_552;

/// The states of the app's own update that `--demo-app-update` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum AppUpdateScreen {
    /// The Windows zip's offer.
    Offer,
    Downloading,
    Ready,
    /// The download does not match its checksum.
    Failed,
    /// The offer to an app that apt installed.
    Deb,
    /// The offer to an app that dnf or zypper installed.
    Rpm,
    /// The offer to an app that the tarball's install.sh installed.
    Tarball,
    Nix,
    /// The offer to a build from source.
    Source,
}

/// The state `--demo-app-update` names, which only the demo takes.
pub fn app_update_screen(arguments: &[String]) -> Option<AppUpdateScreen> {
    if !is_requested(arguments) {
        return None;
    }
    command_line::flag_value(arguments, APP_UPDATE_FLAG)?
        .parse()
        .ok()
}

/// The release after this app's, made up: the next minor version, out three days ago.
pub fn app_release() -> Release {
    let mut numbers = APP_VERSION.split('.');
    let major = numbers.next().unwrap_or("0");
    let minor: u32 = numbers
        .next()
        .and_then(|minor| minor.parse().ok())
        .unwrap_or(0);
    let version = ReleaseVersion::new(format!("{major}.{}.0", minor + 1));
    let published = SystemTime::now()
        .checked_sub(app_update::DAY * 3)
        .and_then(Timestamp::from_system_time);
    let asset = |name: String, size: u64| ReleaseAsset {
        url: format!("{}v{version}/{name}", app_update::DOWNLOAD_PREFIX),
        name,
        size,
    };
    let assets = vec![
        asset(app_update::zip_asset_name(&version), APP_ZIP_SIZE),
        asset(
            format!("yetack-desktop-{version}-windows-x64.exe"),
            9_961_472,
        ),
        asset(LinuxCpu::X86_64.release_file_name(&version), 4_823_000),
        asset(LinuxCpu::Aarch64.release_file_name(&version), 4_911_000),
        asset(app_update::CHECKSUMS_NAME.to_owned(), 449),
    ];
    Release {
        notes: format!(
            "## Yetack {version}\n\n- The app tells you when a new release is out, and the Windows app updates itself.\n- Find in the transcript: Ctrl+F searches the selected agent's conversation.\n- The Machines page installs the daemon on a server that has none.\n\nTested with Claude Code 2.1.330.\n\n## Fixes\n\n- A long title no longer pushes the sidebar's buttons out.\n"
        ),
        html_url: format!("{}/tag/v{version}", app_update::RELEASES_URL),
        version,
        published,
        assets,
    }
}

/// The app's own update in the state `screen` names, its card open and the sidebar's note shown.
pub fn show_app_update(desktop: &mut DesktopState, screen: AppUpdateScreen) {
    desktop.app_update.install = match screen {
        AppUpdateScreen::Deb => InstallKind::Deb,
        AppUpdateScreen::Rpm => InstallKind::Rpm,
        AppUpdateScreen::Tarball => InstallKind::Tarball,
        AppUpdateScreen::Nix => InstallKind::Nix,
        AppUpdateScreen::Source => InstallKind::Source,
        AppUpdateScreen::Offer
        | AppUpdateScreen::Downloading
        | AppUpdateScreen::Ready
        | AppUpdateScreen::Failed => InstallKind::Zip,
    };
    app_update::found(desktop, app_release());
    app_update::open_card(desktop);
    let started = match screen {
        AppUpdateScreen::Offer
        | AppUpdateScreen::Deb
        | AppUpdateScreen::Rpm
        | AppUpdateScreen::Tarball
        | AppUpdateScreen::Nix
        | AppUpdateScreen::Source => return,
        AppUpdateScreen::Downloading | AppUpdateScreen::Ready | AppUpdateScreen::Failed => {
            app_update::start(desktop)
        }
    };
    let Some(started) = started else {
        return;
    };
    let id = started.id;
    let total = started.assets.total_size();
    match screen {
        AppUpdateScreen::Downloading => {
            app_update::mark_without_task(desktop, id);
            app_update::downloaded(desktop, id, total * 37 / 100);
        }
        AppUpdateScreen::Ready => {
            app_update::step_started(desktop, id, AppStep::Replace);
            app_update::ready(desktop, id, PathBuf::from(APP_PROGRAM));
        }
        AppUpdateScreen::Failed => {
            app_update::downloaded(desktop, id, total);
            app_update::step_started(desktop, id, AppStep::Check);
            let message = CheckFileError::Mismatch(started.assets.zip.name).to_string();
            app_update::failed(desktop, id, AppStep::Check, message);
        }
        AppUpdateScreen::Offer
        | AppUpdateScreen::Deb
        | AppUpdateScreen::Rpm
        | AppUpdateScreen::Tarball
        | AppUpdateScreen::Nix
        | AppUpdateScreen::Source => {}
    }
}

pub fn is_requested(arguments: &[String]) -> bool {
    arguments.iter().any(|argument| argument == DEMO_FLAG)
}

/// The desktop's own state in the demo: its release check makes one up.
pub fn desktop() -> DesktopState {
    let mut desktop = DesktopState::default();
    desktop.app_update.demo = true;
    desktop
}

/// The sample, as a connected daemon would leave it.
pub fn state(daemon: &ReachLabel) -> AppState {
    let now = SystemTime::now();
    let mut state = local::new_state(daemon);
    local::this_mut(&mut state).connection = ConnectionState::Connected;
    local::this_mut(&mut state).daemon_version = Some(ReleaseVersion::new(APP_VERSION.to_owned()));
    local::this_mut(&mut state).daemon_commit = app_update::app_commit();
    local::this_mut(&mut state).agent_tools = true;
    local::this_mut(&mut state).daemon_id = Some(demo_daemon("laptop"));
    local::this_mut(&mut state).home = Some(PathBuf::from("/home/dev"));
    let agents = sample::agents(now);
    // `YETACK_DEMO_FILL=2000` gives the parser agent and the invoice export agent that many more
    // entries, as a morning of work leaves agents in the app: a check of how the chat copes.
    let fill: u32 = std::env::var(DEMO_FILL_VARIABLE)
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    for mut sample in agents {
        if [1, SIGN_IN_AGENT].contains(&sample.summary.id.get()) {
            sample.items.extend(
                (FILL_FIRST_ID..FILL_FIRST_ID.saturating_add(fill)).map(sample::filled_entry),
            );
        }
        sample::date_messages(&mut sample.items, now);
        let mut entry = AgentEntry::new(sample.summary);
        if entry.id() != AgentId::new(LIVE_AGENT) {
            // The running calls started a little before the window opened, so their timers show.
            let started = Instant::now()
                .checked_sub(RUNNING_CALLS_FOR)
                .unwrap_or_else(Instant::now);
            for item in &sample.items {
                entry.note_call(item, started);
            }
            entry.transcript.merge_page(HistoryPage {
                items: sample.items,
                older_items: OlderItems::None,
                ancestors: Vec::new(),
            });
        }
        entry.details = Loadable::Loaded(sample.details);
        entry.commands = sample::commands();
        state.agents.insert(entry.id(), entry);
    }
    // The bottom agent first: positions grow towards the top.
    for (step, id) in (1_u32..).zip(SIDEBAR_ORDER.into_iter().rev()) {
        if let Some(entry) = state.agents.get_mut(&AgentId::new(id)) {
            entry.summary.position = Position::new(step * POSITION_STEP);
        }
    }
    let agent_profiles = WORK_AGENTS
        .map(|agent| (agent, WORK_PROFILE))
        .into_iter()
        .chain([
            (MAP_AGENT, LAB_PROFILE),
            (SIGN_IN_AGENT, CLIENT_PROFILE),
            (QUESTION_AGENT, CONSOLE_PROFILE),
        ]);
    for (agent, profile) in agent_profiles {
        if let Some(entry) = state.agents.get_mut(&AgentId::new(agent)) {
            entry.summary.profile = ProfileId::new(profile);
        }
    }
    local::this_mut(&mut state).plan_usage = plan_usage(now);
    local::this_mut(&mut state).profiles = profiles();
    local::this_mut(&mut state).other_plan_usage =
        BTreeMap::from([(ProfileId::new(WORK_PROFILE), work_plan_usage(now))]);
    if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
        let prompt = scheduled_prompt(
            now,
            1,
            "Open a pull request for the column fix once the tests pass.",
            188,
        );
        // Its time came while `claude` could not start: the row says why.
        let failed = ScheduledPrompt {
            at: sample::at(now, 20 * 60),
            failed: Some("cannot start claude: the agent's folder is gone".to_owned()),
            ..scheduled_prompt(now, 2, "Rebase on main, then run the parser benchmarks.", 0)
        };
        change_scheduled(entry, |scheduled| scheduled.extend([failed, prompt]));
    }
    state.ui.selected = Some(AgentId::new(1));
    state.ui.unread.insert(AgentId::new(BENCHMARK_AGENT));
    add_server(&mut state, now);
    tasks::add(&mut state, now);
    state
}

/// A server with three agents of its own, which show in a second panel of the sidebar.
fn add_server(state: &mut AppState, now: SystemTime) {
    let parts = |id, title, status, activity, since| SummaryParts {
        id,
        title,
        folder: SERVER_FOLDER,
        status,
        activity,
        pending: 0,
        since,
    };
    // Top first.
    let agents = [
        (
            parts(
                1,
                "Migrate the invoices",
                AgentStatus::Working,
                Some("Running the migration tests"),
                Duration::from_secs(95),
            ),
            [
                sample::user("Move the invoices to the new schema, one table at a time."),
                sample::text("I start with `invoice_lines`, which no other service writes to."),
            ],
        ),
        (
            parts(
                2,
                "Find the slow invoice query",
                AgentStatus::Idle,
                None,
                Duration::from_secs(12 * 60),
            ),
            [
                sample::user("The invoice list takes 4 s to load. Find out why."),
                sample::text(
                    "The list sorts on `issued_at`, which has no index. Adding one brings it to 40 ms.",
                ),
            ],
        ),
        (
            parts(
                3,
                "Watch the invoice errors",
                AgentStatus::Idle,
                None,
                Duration::from_secs(5 * 3600),
            ),
            [
                sample::user(tasks::TRIAGE_ASKED),
                sample::text(tasks::TRIAGE_ANSWER),
            ],
        ),
    ];
    insert_server(state, now, SERVER, SERVER_HOST, agents);
    // The idle agent waits for a message it sends later, which its row shows in place of its time.
    if let Some(entry) = state.agents.get_mut(&SERVER.app_agent(AgentId::new(2))) {
        let prompt = scheduled_prompt(
            now,
            1,
            "Add the index in a migration, then run the invoice tests.",
            128,
        );
        change_scheduled(entry, |scheduled| scheduled.push(prompt));
    }
}

/// Adds a connected server with `agents`, listed top first, each with a short conversation.
fn insert_server<const N: usize>(
    state: &mut AppState,
    now: SystemTime,
    machine: MachineId,
    host: &str,
    agents: [(SummaryParts<'_>, [ItemBody; 2]); N],
) {
    let mut server = MachineState::new(DaemonLabel::ssh(host.to_owned()));
    server.connection = ConnectionState::Connected;
    server.caught_up = true;
    server.daemon_version = Some(ReleaseVersion::new(APP_VERSION.to_owned()));
    server.daemon_commit = app_update::app_commit();
    server.agent_tools = true;
    server.daemon_id = Some(demo_daemon(host));
    server.home = Some(PathBuf::from("/home/dev"));
    server.plan_usage = plan_usage(now);
    server.profiles = profiles().into_iter().take(1).collect();
    server.server = Some(MachineConfig {
        name: host.to_owned(),
        host: format!("dev@{host}"),
        remote_command: "/home/dev/.local/bin/yetack".to_owned(),
        source_dir: None,
    });
    state.machines.insert(machine, server);
    // The bottom agent first: positions grow towards the top.
    let bottom_first = (1_u32..).zip(agents.into_iter().rev());
    for (step, (parts, bodies)) in bottom_first {
        let mut summary = sample::summary(parts, now);
        // Undo finds a closed agent by its session, which this computer's agents use too.
        summary.session = Some(server_session(machine, summary.id));
        summary.id = machine.app_agent(summary.id);
        summary.position = Position::new(step * POSITION_STEP);
        let mut items: Vec<TranscriptItem> = (1..)
            .zip(bodies)
            .map(|(id, body)| sample::item(id, None, body))
            .collect();
        sample::date_messages(&mut items, now);
        let mut entry = AgentEntry::new(summary);
        entry.transcript.merge_page(HistoryPage {
            items,
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        entry.details = Loadable::Loaded(sample::details());
        entry.commands = sample::commands();
        state.agents.insert(entry.id(), entry);
    }
}

/// The Claude session of a server's agent, which no other machine's agent has.
fn server_session(machine: MachineId, agent: AgentId) -> SessionId {
    SessionId::new(format!("demo-session-{}-{}", machine.get(), agent.get()))
}

/// The scene the arguments ask for: `--demo --demo-showcase`, then the scene's name, or
/// `main` when no name follows. An unknown name asks for no showcase.
pub fn showcase_scene(arguments: &[String]) -> Option<Scene> {
    if !is_requested(arguments) {
        return None;
    }
    if !arguments.iter().any(|argument| argument == SHOWCASE_FLAG) {
        return None;
    }
    match command_line::flag_value(arguments, SHOWCASE_FLAG) {
        Some(name) if !name.starts_with("--") => name.parse::<Scene>().ok(),
        Some(_) | None => Some(Scene::Main),
    }
}

/// Trims the demo for one of the README's pictures: two profiles, one agent waiting on this
/// computer, no emoji in titles, an approval on the server, and a third machine. `scene` then
/// arranges the window.
pub fn showcase(state: &mut AppState, drafts: &mut Drafts, scene: Scene) {
    for agent in SHOWCASE_LEFT_OUT {
        state.agents.remove(&AgentId::new(agent));
    }
    let shown_profile =
        |profile: &Profile| profile.id.is_default() || profile.id == ProfileId::new(WORK_PROFILE);
    local::this_mut(state).profiles.retain(shown_profile);
    for entry in state.agents.values_mut() {
        let title = entry
            .summary
            .title
            .trim_start_matches(|character: char| !character.is_alphanumeric());
        entry.summary.title = title.to_owned();
    }
    // It goes on top of the server's three agents.
    if let Some(mut approval) = state.agents.remove(&AgentId::new(APPROVAL_AGENT)) {
        let agent = AgentId::new(4);
        approval.summary.session = Some(server_session(SERVER, agent));
        approval.summary.id = SERVER.app_agent(agent);
        approval.summary.position = Position::new(4 * POSITION_STEP);
        state.agents.insert(approval.id(), approval);
    }
    let profiles = local::this(state).profiles.clone();
    if let Some(server) = state.machines.get_mut(SERVER) {
        server.profiles = profiles;
    }
    if let Some(entry) = state.agents.get_mut(&SERVER.app_agent(AgentId::new(1))) {
        entry.summary.profile = ProfileId::new(WORK_PROFILE);
    }
    let parts = |id, title, status, activity, since| SummaryParts {
        id,
        title,
        folder: GPU_FOLDER,
        status,
        activity,
        pending: 0,
        since,
    };
    let agents = [
        (
            parts(
                1,
                "Train the ranking model",
                AgentStatus::Working,
                Some("Running epoch 3 of 10"),
                Duration::from_secs(4 * 60),
            ),
            [
                sample::user("Train the ranking model on last week's clicks."),
                sample::text(
                    "Training runs on both GPUs. Epoch 2 reached 0.81 NDCG on the validation set.",
                ),
            ],
        ),
        (
            parts(
                2,
                "Profile the data loader",
                AgentStatus::Idle,
                None,
                Duration::from_secs(40 * 60),
            ),
            [
                sample::user("Why does the data loader use only one core?"),
                sample::text(
                    "It reads the shards one at a time. Reading four at once keeps both GPUs busy.",
                ),
            ],
        ),
    ];
    insert_server(state, SystemTime::now(), GPU_SERVER, GPU_HOST, agents);
    // Finished and unread, with nothing left running in the background.
    if let Some(entry) = state.agents.get_mut(&AgentId::new(BENCHMARK_AGENT)) {
        entry.summary.background_running = 0;
        if let Loadable::Loaded(details) = &mut entry.details {
            details.background_tasks.clear();
        }
    }
    if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
        trim_for_notes(entry);
    }
    state.prefs.sidebar.width = Some(SHOWCASE_SIDEBAR_WIDTH);
    match scene {
        Scene::Main => show_projects_and_terminal(state),
        Scene::Machines => show_question_files(state),
        Scene::MachineList => show_machine_list(state),
        Scene::Tasks => show_tasks(state, drafts),
    }
}

/// The agents by project, then by machine in each project, and the selected agent's terminal under
/// its chat.
fn show_projects_and_terminal(state: &mut AppState) {
    let agent = AgentId::new(TERMINAL_AGENT);
    state.prefs.sidebar.group_by = GroupBy::Project;
    state.prefs.sidebar.project_split = ProjectSplit::ByMachine;
    keep_projects(state);
    state.ui.selected = Some(agent);
    state.prefs.terminal.place = Dock::Bottom;
    state.ui.terminal_docks.insert((agent, Dock::Bottom));
    // The terminal takes the chat's height: the folded block leaves the reply's notes room beside
    // their passages.
    state.ui.open_blocks.remove(&Block::Messages);
    if let Some(entry) = state.agents.get_mut(&agent) {
        quiet_chat(entry);
    }
}

/// Leaves out the answered requests (an agent in auto mode makes none), the queued messages but
/// one, and the messages to send later.
fn quiet_chat(entry: &mut AgentEntry) {
    let items: Vec<TranscriptItem> = entry
        .transcript
        .items()
        .filter(|item| !matches!(item.body, ItemBody::Approval(_)))
        .cloned()
        .collect();
    entry.transcript = Default::default();
    entry.transcript.merge_page(HistoryPage {
        items,
        older_items: OlderItems::None,
        ancestors: Vec::new(),
    });
    if let Loadable::Loaded(details) = &mut entry.details {
        details
            .waiting_prompts
            .retain(|prompt| prompt.state == WaitingState::Sent);
    }
    change_scheduled(entry, Vec::clear);
}

/// The server's agent that the error triage task sends its prompt to, with the messages the task
/// sent in its chat, the task's page in the side dock, and the list of the scheduled tasks open.
fn show_tasks(state: &mut AppState, drafts: &mut Drafts) {
    state.ui.selected = Some(SERVER.app_agent(AgentId::new(tasks::TRIAGE_AGENT)));
    let key = TaskKey {
        machine: SERVER,
        task: TaskId::new(tasks::TRIAGE_TASK),
    };
    cockpit_app::state::tasks::open_task(state, drafts, key, SystemTime::now());
    // Opening a page closes the popover.
    state.ui.popover = Some(Popover::Scheduled);
}

/// The Machines page, with the machines of a cloud source under the servers, and one message to
/// send later in the selected agent's chat, which has no other.
fn show_machine_list(state: &mut AppState) {
    add_workspaces(state, SystemTime::now());
    if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
        if let Loadable::Loaded(details) = &mut entry.details {
            details.waiting_prompts.clear();
        }
        change_scheduled(entry, |scheduled| {
            scheduled.retain(|prompt| prompt.failed.is_none());
        });
    }
    machines::open_machines(state);
}

/// The cloud source with four workspaces: three run yetack, two of those with an agent, and one is
/// stopped.
fn add_workspaces(state: &mut AppState, now: SystemTime) {
    let mut source = SourceState::new(cloud_source());
    source.listed_at = Instant::now().checked_sub(Duration::from_secs(2 * 60));
    state.machines.sources.push(source);
    let parts = |title, activity, since| SummaryParts {
        id: 1,
        title,
        folder: CLOUD_FOLDER,
        status: AgentStatus::Working,
        activity,
        pending: 0,
        since,
    };
    let export = (
        parts(
            "Export the invoices as Parquet",
            Some("Running the export tests"),
            Duration::from_secs(6 * 60),
        ),
        [
            sample::user("Add a Parquet export next to the CSV one."),
            sample::text("The export writes one file per month. Running its tests now."),
        ],
    );
    let layout = (
        parts(
            "Lay out the invoice PDF",
            Some("Rendering the sample invoices"),
            Duration::from_secs(12 * 60),
        ),
        [
            sample::user("Put the totals at the bottom of the invoice PDF."),
            sample::text("The totals now close the last page. Rendering the samples."),
        ],
    );
    let running = ["c3bxu", "a7k2m", "q9t4p"];
    let machine = |index: u16| MachineId::new(FIRST_CLOUD_MACHINE + index);
    insert_server(state, now, machine(0), running[0], [export]);
    insert_server(state, now, machine(1), running[1], [layout]);
    insert_server::<0>(state, now, machine(2), running[2], []);
    for (index, name) in (0..).zip(running) {
        if let Some(known) = state.machines.get_mut(machine(index)) {
            known.server = None;
            known.source = Some(workspace(name, ListedState::Running));
        }
    }
    let mut stopped = MachineState::new(DaemonLabel::ssh("rrwj6".to_owned()));
    stopped.source = Some(workspace("rrwj6", ListedState::Stopped));
    state
        .machines
        .insert(MachineId::new(FIRST_CLOUD_MACHINE + 3), stopped);
}

/// A machine of the cloud source, listed as `listed`.
fn workspace(name: &str, listed: ListedState) -> SourceMachine {
    SourceMachine {
        source: CLOUD_SOURCE.to_owned(),
        listed: name.to_owned(),
        state: Some(listed.to_string()),
        startable: true,
        stoppable: true,
        stop: None,
        setup: None,
    }
}

/// Keeps every project under the showcase's names, so that no header offers to keep it.
fn keep_projects(state: &mut AppState) {
    let repositories: Vec<Repository> = projects::shown_projects(state)
        .into_iter()
        .filter_map(|key| match key {
            ProjectKey::Repository(repository) => Some(repository),
            ProjectKey::Kept(_) | ProjectKey::None => None,
        })
        .collect();
    for (name, names) in SHOWCASE_PROJECTS {
        let found = names.iter().filter_map(|wanted| {
            repositories
                .iter()
                .find(|repository| repository.name() == *wanted)
        });
        let mut project = None;
        for repository in found {
            match project {
                None => {
                    let id = projects::keep(state, repository);
                    projects::rename(state, id, name);
                    project = Some(id);
                }
                Some(id) => {
                    projects::add_rule(state, id, ProjectRule::Repository(repository.clone()));
                }
            }
        }
    }
}

/// The question agent, with its folder in the files pane, the changelog it edits in the file view,
/// and the machine's load.
fn show_question_files(state: &mut AppState) {
    let agent = AgentId::new(QUESTION_AGENT);
    state.ui.selected = Some(agent);
    if let Some(entry) = state.agents.get_mut(&agent) {
        for folder in ["docs", "src", "tests"] {
            entry
                .tree
                .expanded
                .insert(sample::in_folder(PARSER_FOLDER, folder));
        }
    }
    // Opens the pane, as the header's files chip does.
    file_tree::toggle_from_changes(state, agent);
    file_tree::set_filter(state, agent, TreeFilter::All);
    actions::open_file(
        state,
        agent,
        sample::in_folder(PARSER_FOLDER, CHANGELOG_FILE),
        None,
    );
    actions::set_view_mode(state, agent, ViewMode::Preview);
    state.ui.popover = Some(Popover::Load);
}

/// Shortens the selected agent's blocks by a task and a running subagent, so that the third
/// comment's note fits under them, and counts the task progress again.
fn trim_for_notes(entry: &mut AgentEntry) {
    let Loadable::Loaded(details) = &mut entry.details else {
        return;
    };
    details
        .background_tasks
        .retain(|task| task.description != FUZZ_TASK);
    details
        .subagents
        .retain(|subagent| subagent.description != FUZZ_TASK);
    if let Some(first_done) = details
        .tasks
        .iter()
        .position(|task| task.status == TaskStatus::Completed)
    {
        details.tasks.remove(first_done);
    }
    let done = details
        .tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Completed)
        .count();
    entry.summary.task_progress = Some(TaskProgress {
        done: u16::try_from(done).unwrap_or(u16::MAX),
        total: u16::try_from(details.tasks.len()).unwrap_or(u16::MAX),
    });
}

/// The demo's drafts: a reply under way to the selected agent, which quotes passages of its
/// answers with a comment beside each.
pub fn drafts() -> Drafts {
    let mut drafts = Drafts::default();
    for quote in DEMO_QUOTES {
        let Some((before, _)) = quote.answer.split_once(quote.passage) else {
            continue;
        };
        let passage = quotes::Passage {
            anchor: quotes::QuoteAnchor {
                item: ItemId::new(quote.item),
                start: Utf16Offset::end_of(before),
                end: Utf16Offset::end_of(&format!("{before}{}", quote.passage)),
            },
            raw: quote.passage.to_owned(),
            text: quote.passage.to_owned(),
            code: false,
        };
        quotes::start(&mut drafts, AgentId::new(1), passage);
        quotes::type_comment(&mut drafts, quote.comment.to_owned());
        quotes::commit(&mut drafts, CommentPlacement::Beside);
    }
    drafts
}

/// How long the demo takes to answer, as a daemon would for the past sessions, the context usage
/// and the conversation's pages, so that their loading states show.
pub fn latency(request: &Request) -> Duration {
    if let Some(latency) = relocation::latency(request) {
        return latency;
    }
    match request {
        Request::SessionsList => Duration::from_millis(900),
        Request::SessionsOlder(_) => Duration::from_millis(700),
        Request::SessionsLookup(_) => Duration::from_millis(400),
        Request::AgentContextUsage(_) => Duration::from_millis(700),
        Request::AgentHistory(_) => Duration::from_millis(300),
        // A daemon on a server: the message shows on its way until this echo.
        Request::AgentPrompt(_) => Duration::from_millis(400),
        // Claude Code tries the server for a moment.
        Request::AgentMcpReconnect(_) => Duration::from_millis(600),
        // Claude Code reads its folders again.
        Request::AgentReloadSkills(_) | Request::AgentReloadPlugins(_) => {
            Duration::from_millis(400)
        }
        // `claude` starts.
        Request::AgentResume(_) | Request::AgentRestart(_) => Duration::from_millis(500),
        // The daemon starts a `claude` to ask it.
        Request::ClaudeDefaults(_) => Duration::from_millis(1200),
        // The daemon starts a `claude` to read the plan.
        Request::ProfilesRefreshUsage(_) => Duration::from_millis(1500),
        // The screen must come after the pane fits the terminal to its box, past its opening. A
        // screen drawn narrower wraps its prompt, and the widening leaves the cursor in the middle
        // of it: the demo has no shell to draw the prompt again.
        Request::TerminalAttach(_) => Duration::from_millis(5 * u64::from(ui::FIT_SETTLE_MS)),
        _ => Duration::ZERO,
    }
}

/// What the daemon's events would change after a request it accepts: a rename shows in the
/// title, a terminal's share and name on its tab, a mark on the row, which a prompt clears
/// unless it is kept, an answered approval and a stopped task show in the agent map, a
/// reconnected MCP server connects, and the profiles change.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    relocation::apply(state, machine, request);
    tasks::apply(state, machine, request);
    harnesses::apply(state, machine, request);
    apply_map_request(state, request);
    apply_profile_request(state, machine, request);
    match request {
        Request::TerminalShare(params) => terminals::apply_update(
            state,
            TerminalUpdate {
                agent: Some(params.agent),
                terminal: params.terminal,
                change: TerminalChange::Shared {
                    shared: params.shared,
                },
            },
        ),
        Request::TerminalRename(params) => {
            // As the daemon does: blanks drop the name, and the rest is trimmed.
            let name = params
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            terminals::apply_update(
                state,
                TerminalUpdate {
                    agent: params.agent,
                    terminal: params.terminal,
                    change: TerminalChange::Renamed { name },
                },
            );
        }
        Request::AgentRename(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.title.clone_from(&params.title);
            }
        }
        Request::AgentMark(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.mark = params.mark;
            }
        }
        Request::AgentChangeFolder(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.folder.clone_from(&params.folder);
                if let Some(profile) = params.profile {
                    entry.summary.profile = profile;
                }
            }
        }
        Request::AgentResume(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.status = AgentStatus::Idle;
                resume::summary_changed(entry);
            }
        }
        Request::AgentStop(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.status = AgentStatus::Exited;
                entry.summary.activity = None;
                resume::summary_changed(entry);
            }
        }
        // `apply_map_request` answers the approvals.
        Request::AgentAnswer(params) => {
            let Some(entry) = state.agents.get_mut(&params.agent) else {
                return;
            };
            let asked = entry.transcript.items().find(|item| match &item.body {
                ItemBody::Question(question) => question.pending == params.pending,
                ItemBody::Plan(plan) => plan.pending == params.pending,
                _ => false,
            });
            let Some(mut item) = asked.cloned() else {
                return;
            };
            match (&mut item.body, &params.answer) {
                (ItemBody::Question(question), Answer::Question { answers }) => {
                    question.answer = AnswerState::Answered(answers.clone());
                }
                (ItemBody::Plan(plan), Answer::Plan(given)) => {
                    plan.answer = AnswerState::Answered(given.clone());
                }
                _ => return,
            }
            entry.transcript.change(item);
        }
        // The demo's server comes back.
        Request::AgentMcpReconnect(params) => {
            let details = state
                .agents
                .get_mut(&params.agent)
                .and_then(|entry| entry.details.loaded_mut());
            if let Some(server) = details.and_then(|details| {
                details
                    .mcp_servers
                    .iter_mut()
                    .find(|server| server.name == params.server)
            }) && server.status != McpServerStatus::NeedsAuth
            {
                // As Claude Code does, a reconnect leaves a server that needs a sign-in as it is.
                server.status = McpServerStatus::Connected;
                server.error = None;
            }
        }
        Request::AgentReloadSkills(params) => {
            add_found_command(state, params.agent, Reload::Skills)
        }
        Request::AgentReloadPlugins(params) => {
            add_found_command(state, params.agent, Reload::Plugins);
        }
        Request::AgentPrompt(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                entry.summary.mark = entry.summary.mark.after_prompt();
                echo_prompt(entry, &params.prompt);
            }
        }
        Request::AgentSchedulePrompt(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                let next = entry
                    .scheduled_prompts()
                    .iter()
                    .map(|prompt| prompt.id.get())
                    .max()
                    .map_or(1, |last| last.saturating_add(1));
                let prompt = ScheduledPrompt {
                    id: ScheduledPromptId::new(next),
                    text: params.prompt.text.clone(),
                    image_count: u32::try_from(params.prompt.images.len()).unwrap_or(u32::MAX),
                    at: params.at,
                    trigger: params.trigger,
                    created_at: sample::at(SystemTime::now(), 0),
                    failed: None,
                    task: None,
                };
                change_scheduled(entry, |scheduled| {
                    scheduled.push(prompt);
                    scheduled.sort_by_key(|prompt| (prompt.at, prompt.id));
                });
            }
        }
        Request::AgentCancelScheduled(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                change_scheduled(entry, |scheduled| {
                    scheduled.retain(|prompt| prompt.id != params.prompt);
                });
            }
        }
        Request::AgentSendScheduled(params) => {
            if let Some(entry) = state.agents.get_mut(&params.agent) {
                let sent = demo_scheduled(entry, params.prompt).map(|prompt| Prompt {
                    text: prompt.text.clone(),
                    images: Vec::new(),
                });
                change_scheduled(entry, |scheduled| {
                    scheduled.retain(|prompt| prompt.id != params.prompt);
                });
                if let Some(sent) = sent {
                    echo_prompt(entry, &sent);
                }
            }
        }
        _ => {}
    }
}

/// Changes the agent's messages to send later, and the soonest time its sidebar row shows.
fn change_scheduled(entry: &mut AgentEntry, change: impl FnOnce(&mut Vec<ScheduledPrompt>)) {
    if let Loadable::Loaded(details) = &mut entry.details {
        change(&mut details.scheduled_prompts);
        entry.summary.next_scheduled_at = details
            .scheduled_prompts
            .iter()
            .find(|prompt| prompt.failed.is_none())
            .map(|prompt| prompt.at);
    }
}

fn demo_scheduled(entry: &AgentEntry, id: ScheduledPromptId) -> Option<&ScheduledPrompt> {
    entry
        .scheduled_prompts()
        .iter()
        .find(|prompt| prompt.id == id)
}

/// A message to send `minutes` from `now`.
fn scheduled_prompt(now: SystemTime, id: u32, text: &str, minutes: u64) -> ScheduledPrompt {
    let moment = now + Duration::from_secs(minutes * 60);
    ScheduledPrompt {
        id: ScheduledPromptId::new(id),
        text: text.to_owned(),
        image_count: 0,
        at: Timestamp::from_system_time(moment).unwrap_or(Timestamp::from_unix_millis(0)),
        trigger: SendTrigger::Time,
        created_at: sample::at(now, 600),
        failed: None,
        task: None,
    }
}

/// The daemon's echo of a sent message: in the chat of an agent between turns, else with the
/// messages Claude has not read.
fn echo_prompt(entry: &mut AgentEntry, prompt: &Prompt) {
    let busy = matches!(
        entry.summary.status,
        AgentStatus::Working | AgentStatus::NeedsYou
    );
    if busy && let Loadable::Loaded(details) = &mut entry.details {
        let next = details
            .waiting_prompts
            .iter()
            .map(|waiting| waiting.id.get())
            .max()
            .map_or(1, |last| last.saturating_add(1));
        details.waiting_prompts.push(WaitingPrompt {
            id: PromptId::new(next),
            text: prompt.text.clone(),
            image_count: u32::try_from(prompt.images.len()).unwrap_or(u32::MAX),
            state: WaitingState::Sent,
            sent_at: Some(sample::at(SystemTime::now(), 0)),
        });
        sending::waiting_changed(entry);
        return;
    }
    let next = entry
        .transcript
        .last_id()
        .map_or(1, |last| last.get().saturating_add(1));
    let item = TranscriptItem {
        id: ItemId::new(next),
        parent: None,
        body: ItemBody::UserMessage(UserMessage {
            text: prompt.text.clone(),
            images: prompt.images.clone(),
            sent_at: Some(sample::at(SystemTime::now(), 0)),
            origin: None,
        }),
    };
    sending::item_appended(entry, &item);
    entry.transcript.append(item);
}

/// What `machine`'s daemon would answer: the server's own answer where it differs from this
/// computer's.
pub fn answer_from(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Result<ResponseBody, RequestError> {
    if let Some(answer) = relocation::answer(state, machine, request) {
        return answer;
    }
    if let Some(answer) = tasks::answer(state, machine, request) {
        return answer;
    }
    if let Some(answer) = harnesses::answer(state, machine, request) {
        return answer;
    }
    if machine == local::THIS {
        return answer(state, request);
    }
    match request {
        Request::SessionsList => Ok(ResponseBody::Sessions {
            sessions: Vec::new(),
            totals: None,
        }),
        Request::FoldersList(params) => list_folders(state, machine, &params.path),
        Request::MachineTerminals => Ok(ResponseBody::MachineTerminals {
            terminals: Vec::new(),
            shells: demo_shells(),
            home: Some(PathBuf::from("/home/dev")),
        }),
        Request::MachineTerminalOpen(_) => {
            Err(refused(ErrorCode::Unsupported, "The demo runs no shell."))
        }
        // The server's demo agents run nothing: its load is the machine's alone.
        Request::MachineLoad => {
            let mut load = machine_load(SystemTime::now());
            load.agents.clear();
            Ok(ResponseBody::MachineLoad(load))
        }
        Request::ProfilesList => Ok(profiles_list(state, machine)),
        Request::ProfilesAdd(_)
        | Request::ProfilesChange(_)
        | Request::ProfilesRemove(_)
        | Request::ProfilesRefreshUsage(_)
        | Request::ProfilesResetSpend(_) => profile_answer(state, machine, request),
        Request::AgentListDir(_) | Request::AgentReadFile(_) | Request::AgentFindFiles(_) => Err(
            refused(ErrorCode::NotFound, "The demo has no files on its server."),
        ),
        _ => answer(state, request),
    }
}

/// The parser agent's speech hints, which the demo reads as a file at its project's top. The other
/// agents have none.
const PARSER_HINTS: &str = "# Names a speech model mishears in this project.\ncalc-parser\nlexer.rs\nunexpected_token\nposition.rs\ncargo test\ntokio\nserde\n";

fn speech_hints(state: &AppState, agent: AgentId) -> ResponseBody {
    let folder = state
        .agents
        .get(&agent)
        .map(|entry| entry.summary.folder.clone())
        .unwrap_or_default();
    let file = (agent == AgentId::new(TERMINAL_AGENT)).then(|| SpeechHintsFile {
        path: voice_hints::new_file(&folder),
        text: PARSER_HINTS.to_owned(),
    });
    ResponseBody::SpeechHints { file, folder }
}

/// What this computer's daemon, holding the sample, would answer.
pub fn answer(state: &AppState, request: &Request) -> Result<ResponseBody, RequestError> {
    if let Request::AgentCancelScheduled(params) = request {
        return state
            .agents
            .get(&params.agent)
            .and_then(|entry| demo_scheduled(entry, params.prompt))
            .map(|prompt| ResponseBody::CancelledPrompt {
                prompt: Prompt {
                    text: prompt.text.clone(),
                    images: Vec::new(),
                },
            })
            .ok_or_else(|| refused(ErrorCode::NotFound, "The demo has no such message."));
    }
    let agent_details = |agent: AgentId| -> Result<AgentDetails, RequestError> {
        state
            .agents
            .get(&agent)
            .and_then(|entry| entry.details.loaded().cloned())
            .ok_or_else(|| refused(ErrorCode::NotFound, "The demo has no such agent."))
    };
    match request {
        Request::AgentDetails(params) => {
            agent_details(params.agent).map(|details| ResponseBody::Details {
                details,
                last_seq: None,
            })
        }
        Request::AgentMcpStatus(params) => {
            agent_details(params.agent).map(|details| ResponseBody::McpServers {
                servers: details.mcp_servers,
            })
        }
        Request::AgentCommands(params) => {
            agent_details(params.agent).map(|_| ResponseBody::Commands {
                commands: sample::commands(),
            })
        }
        Request::AgentReloadSkills(params) => reloaded(state, params.agent, Reload::Skills),
        Request::AgentReloadPlugins(params) => reloaded(state, params.agent, Reload::Plugins),
        Request::AgentContextUsage(params) => agent_details(params.agent)?
            .context
            .map(ResponseBody::ContextUsage)
            .ok_or_else(|| refused(ErrorCode::NotFound, "No context usage in the demo.")),
        Request::AgentReadFile(params) => read_file(&params.path, params.ignored)
            .map(|body| with_edits(state, params.agent, body)),
        Request::AgentSpeechHints(params) => Ok(speech_hints(state, params.agent)),
        Request::AgentListDir(params) => list_dir(&params.path),
        Request::AgentFindFiles(params) => Ok(find_files(&params.name)),
        Request::AgentTerminals(params) => Ok(ResponseBody::Terminals {
            terminals: (params.agent == AgentId::new(TERMINAL_AGENT))
                .then(|| {
                    // A listing again keeps what the user changed.
                    let tab = state
                        .agents
                        .get(&params.agent)
                        .and_then(|entry| entry.terminals.tab(demo_terminal()));
                    TerminalInfo {
                        terminal: demo_terminal(),
                        title: "zsh".to_owned(),
                        exited: None,
                        shared: tab.is_some_and(|tab| tab.shared),
                        name: tab.and_then(|tab| tab.name.clone()),
                    }
                })
                .into_iter()
                .collect(),
            shells: demo_shells(),
        }),
        Request::MachineTerminals => Ok(ResponseBody::MachineTerminals {
            terminals: vec![MachineTerminalInfo {
                info: TerminalInfo {
                    terminal: machine_terminal(),
                    title: "zsh".to_owned(),
                    exited: None,
                    shared: false,
                    name: None,
                },
                folder: PathBuf::from("/home/dev/projects/shop"),
                owner: TerminalOwner {
                    daemon: demo_daemon(SERVER_HOST),
                    agent: AgentId::new(MACHINE_TERMINAL_OWNER),
                },
            }],
            shells: demo_shells(),
            home: Some(PathBuf::from("/home/dev")),
        }),
        Request::TerminalAttach(params) if params.terminal == machine_terminal() => {
            use base64::Engine;
            use base64::engine::general_purpose::STANDARD as BASE64;

            Ok(ResponseBody::TerminalScreen {
                offset: 0,
                data: BASE64.encode(MACHINE_TERMINAL_OUTPUT),
                sizes: Vec::new(),
            })
        }
        Request::TerminalAttach(params) if params.terminal == demo_terminal() => {
            use base64::Engine;
            use base64::engine::general_purpose::STANDARD as BASE64;

            Ok(ResponseBody::TerminalScreen {
                offset: 0,
                data: BASE64.encode(TERMINAL_OUTPUT),
                // The demo runs no PTY, so its terminal never took a size.
                sizes: Vec::new(),
            })
        }
        Request::AgentTerminalOpen(_) | Request::MachineTerminalOpen(_) => {
            Err(refused(ErrorCode::Unsupported, "The demo runs no shell."))
        }
        Request::FoldersList(params) => list_folders(state, local::THIS, &params.path),
        Request::ClaudeDefaults(params) => Ok(ResponseBody::ClaudeDefaults(claude_defaults(
            params.model.as_deref(),
        ))),
        Request::AgentResume(params)
            if state
                .agents
                .get(&params.agent)
                .is_some_and(|entry| entry.summary.folder == Path::new(GONE_FOLDER)) =>
        {
            Err(refused(
                ErrorCode::NotFound,
                &format!("the folder {GONE_FOLDER} no longer exists"),
            ))
        }
        Request::AgentConversation(_) => Ok(ResponseBody::Conversation(ConversationSize {
            bytes: 17 * 1024 * 1024,
            notes: Notes::Apart,
        })),
        Request::AgentFork(_) => Err(refused(
            ErrorCode::InvalidRequest,
            "the demo runs no Claude session to fork",
        )),
        Request::AgentHistory(params) if params.agent == AgentId::new(LIVE_AGENT) => {
            Ok(ResponseBody::History(sample::live_history(params.before)))
        }
        Request::AgentHistory(_) => Ok(ResponseBody::History(HistoryPage {
            items: Vec::new(),
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        })),
        Request::SessionsList => Ok(past_sessions::list(SystemTime::now())),
        Request::SessionsOlder(params) => Ok(past_sessions::older(SystemTime::now(), params)),
        Request::SessionsLookup(params) => Ok(past_sessions::lookup(SystemTime::now(), params)),
        Request::SessionsSearchCancel => Ok(ResponseBody::Done),
        // An exited agent runs no process.
        Request::MachineLoad => {
            let mut load = machine_load(SystemTime::now());
            load.agents.retain(|measured| {
                state
                    .agents
                    .get(&measured.agent)
                    .is_some_and(|entry| entry.summary.status != AgentStatus::Exited)
            });
            Ok(ResponseBody::MachineLoad(load))
        }
        Request::AgentMove(params) => {
            let known = |agent: AgentId| state.agents.contains_key(&agent);
            if known(params.agent) && params.before.is_none_or(known) {
                Ok(ResponseBody::Done)
            } else {
                Err(refused(ErrorCode::NotFound, "The demo has no such agent."))
            }
        }
        Request::AgentStart(_) | Request::SessionsResume(_) => Err(refused(
            ErrorCode::InvalidRequest,
            "The demo does not start agents.",
        )),
        Request::ProfilesList => Ok(profiles_list(state, local::THIS)),
        Request::ProfilesAdd(_)
        | Request::ProfilesChange(_)
        | Request::ProfilesRefreshUsage(_)
        | Request::ProfilesResetSpend(_) => profile_answer(state, local::THIS, request),
        Request::AgentGitStatus(params) => Ok(ResponseBody::GitStatus(demo_git_status(
            state,
            params.agent,
        ))),
        Request::AgentGitFile(params) => Ok(ResponseBody::GitFile(demo_git_file(&params.path))),
        Request::AgentGitBlame(params) => demo_blame(&params.path)
            .map(ResponseBody::GitBlame)
            .ok_or_else(|| refused(ErrorCode::NotFound, "The demo has no commit.")),
        Request::AgentGitLog(params) => Ok(ResponseBody::GitLog {
            entries: demo_log(&params.path),
        }),
        Request::AgentGitShow(params) => demo_commit_file(&params.path, &params.commit)
            .map(ResponseBody::GitCommitFile)
            .ok_or_else(|| refused(ErrorCode::NotFound, "The demo has no such commit.")),
        _ => Ok(ResponseBody::Done),
    }
}

/// What Claude Code gives a new agent in the demo: Opus by default, at a high effort, and a medium
/// one on the other models.
fn claude_defaults(model: Option<&str>) -> ClaudeDefaults {
    let model = match model.unwrap_or(format::OPUS.alias) {
        "fable" => "claude-fable-5-2",
        "opus" => "claude-opus-5-5",
        "sonnet" => "claude-sonnet-5-5",
        "haiku" => "claude-haiku-4-5",
        other => other,
    };
    let effort = if model == "claude-opus-5-5" {
        Effort::High
    } else {
        Effort::Medium
    };
    ClaudeDefaults {
        model: Some(model.to_owned()),
        effort: Some(effort),
    }
}

/// The parser's lexer as its last commit has it: the agent and a formatter changed three lines
/// since.
fn lexer_committed() -> String {
    LEXER_TEXT
        .replace(
            ", so that the parser can point at the token an error is about.",
            ".",
        )
        .replace(
            "an operator, a parenthesis, a comma, or white space between two tokens.",
            "an operator, a parenthesis, or white space.",
        )
        .replace(
            "[char; 12] = ['+', '-', '*', '/', '%', '^', '(', ')', ',', ' ', '\\t', '\\n']",
            "[char; 11] = ['+', '-', '*', '/', '%', '^', '(', ')', ' ', '\\t', '\\n']",
        )
        .replace(LEXER_LINE_AFTER, LEXER_LINE_BEFORE)
}

/// A commit of the demo.
struct DemoCommit {
    hash: &'static str,
    title: &'static str,
    body: &'static str,
    days_ago: u32,
}

/// The demo's commits, newest first.
const DEMO_COMMITS: [DemoCommit; 5] = [
    DemoCommit {
        hash: "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432",
        title: "Split on every operator",
        body: "Adds % and ^ to the separators, so that \"a%b\" gives three tokens.",
        days_ago: 5,
    },
    DemoCommit {
        hash: "4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f",
        title: "Keep the column of each token",
        body: "The parser points at the token an error is about.",
        days_ago: 14,
    },
    DemoCommit {
        hash: "77ab190c2d3e4f5061728394a5b6c7d8e9f0a1b2",
        title: "Count a tab as one column",
        body: "",
        days_ago: 16,
    },
    DemoCommit {
        hash: "3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f",
        title: "Name the token kinds",
        body: "",
        days_ago: 19,
    },
    DemoCommit {
        hash: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
        title: "Add the lexer",
        body: "Splits an expression into tokens: numbers, names and operators, with the line and the column of each.",
        days_ago: 22,
    },
];

/// The commit at `index` in [`DEMO_COMMITS`].
fn demo_commit(index: usize) -> Option<Commit> {
    let &DemoCommit {
        hash,
        title,
        body,
        days_ago,
    } = DEMO_COMMITS.get(index)?;
    let time = SystemTime::now()
        .checked_sub(Duration::from_secs(24 * 3600) * days_ago)
        .and_then(Timestamp::from_system_time)?;
    Some(Commit {
        hash: CommitHash::new(hash)?,
        title: title.to_owned(),
        body: body.to_owned(),
        author: "Robin Hale".to_owned(),
        time,
    })
}

/// The parser's checkout is a worktree on a branch with commits to push and uncommitted files,
/// the agent's and others. Every other agent's folder is on a clean `main`.
fn demo_git_status(state: &AppState, agent: AgentId) -> GitStatus {
    let Some(entry) = state.agents.get(&agent) else {
        return GitStatus {
            checkouts: Vec::new(),
        };
    };
    let folder = entry.summary.folder.clone();
    let parser = folder == Path::new(PARSER_FOLDER);
    let file = |path: &str, change, added, removed| FileStatus {
        path: sample::in_folder(PARSER_FOLDER, path),
        change,
        counts: Some(GitLineCounts { added, removed }),
    };
    let (branch, ahead, files) = if parser {
        let files = vec![
            file(ERROR_FILE, FileChange::Modified, 2, 0),
            file(LEXER_FILE, FileChange::Modified, 3, 3),
            file("src/parser.rs", FileChange::Modified, 5, 2),
            file(TEST_FILE, FileChange::Untracked, 8, 0),
        ];
        ("fix/error-columns", PARSER_UNPUSHED, files)
    } else {
        ("main", 0, Vec::new())
    };
    // The commits to push are the newest ones.
    let unpushed: Vec<CommitHash> = (0..)
        .map_while(demo_commit)
        .take(usize::try_from(ahead).unwrap_or_default())
        .map(|commit| commit.hash)
        .collect();
    let remote = folder.file_name().map(|name| Remote {
        name: "origin".to_owned(),
        repository: Repository::from_remote(&format!("github.com/acme/{}", name.to_string_lossy())),
        unpushed,
        unpushed_completeness: Completeness::Complete,
    });
    GitStatus {
        checkouts: vec![CheckoutState {
            root: folder,
            remote,
            kind: if parser {
                CheckoutKind::LinkedWorktree
            } else {
                CheckoutKind::MainWorktree
            },
            branch: BranchState {
                name: Some(branch.to_owned()),
                head: demo_commit(0),
                upstream: Some(Upstream {
                    name: format!("origin/{branch}"),
                    ahead,
                    behind: 0,
                }),
            },
            files,
            completeness: Completeness::Complete,
        }],
    }
}

fn demo_git_file(path: &Path) -> GitFile {
    let Some(head) = demo_commit(0) else {
        return GitFile::Outside;
    };
    if path == sample::in_folder(PARSER_FOLDER, LEXER_FILE) {
        return GitFile::Committed {
            head,
            text: lexer_committed(),
        };
    }
    if path == sample::in_folder(PARSER_FOLDER, TEST_FILE) {
        return GitFile::New { head: Some(head) };
    }
    match files().into_iter().find(|(file, _)| file == path) {
        Some((_, text)) => GitFile::Committed {
            head,
            text: text.to_owned(),
        },
        None => GitFile::Outside,
    }
}

/// The lexer's lines come from three commits; another file's from the first.
fn demo_blame(path: &Path) -> Option<GitBlame> {
    let run = |start, count, commit| BlameRun {
        start,
        count,
        commit,
    };
    let runs = if path == sample::in_folder(PARSER_FOLDER, LEXER_FILE) {
        vec![
            run(1, 1, 1),
            run(2, 3, 2),
            run(5, 2, 0),
            run(7, 10, 2),
            run(17, 1, 1),
            run(18, 4, 2),
        ]
    } else {
        let lines = match demo_git_file(path) {
            GitFile::Committed { text, .. } => text.lines().count(),
            GitFile::Outside | GitFile::New { .. } | GitFile::NotText { .. } => 0,
        };
        vec![run(1, u32::try_from(lines).unwrap_or(0), 2)]
    };
    Some(GitBlame {
        head: demo_commit(0)?.hash,
        commits: [0, 1, 4].into_iter().filter_map(demo_commit).collect(),
        runs,
    })
}

fn demo_log(path: &Path) -> Vec<LogEntry> {
    let counts: &[(usize, u32, u32)] = if path == sample::in_folder(PARSER_FOLDER, LEXER_FILE) {
        &[(0, 1, 1), (1, 12, 4), (2, 2, 2), (3, 6, 3), (4, 21, 0)]
    } else {
        &[(4, 12, 0)]
    };
    counts
        .iter()
        .filter_map(|&(index, added, removed)| {
            Some(LogEntry {
                commit: Commit {
                    body: String::new(),
                    ..demo_commit(index)?
                },
                counts: Some(GitLineCounts { added, removed }),
            })
        })
        .collect()
}

/// The last commit changed the lexer's separators; the others added the file.
fn demo_commit_file(path: &Path, hash: &CommitHash) -> Option<GitCommitFile> {
    let index = DEMO_COMMITS
        .iter()
        .position(|demo| demo.hash == hash.as_str())?;
    let after = match demo_git_file(path) {
        GitFile::Committed { text, .. } => Some(text),
        GitFile::Outside | GitFile::New { .. } | GitFile::NotText { .. } => None,
    };
    let before = match (index, &after) {
        (0, Some(text)) => Some(text.replace(
            "['+', '-', '*', '/', '%', '^', '(', ')', ' ', '\\t', '\\n']",
            "['+', '-', '*', '/', '(', ')', ' ', '\\t', '\\n']",
        )),
        _ => None,
    };
    let on_remote = if index < usize::try_from(PARSER_UNPUSHED).unwrap_or_default() {
        OnRemote::MayLack
    } else {
        OnRemote::Held
    };
    Some(GitCommitFile {
        commit: demo_commit(index)?,
        texts: CommitTexts::Text { before, after },
        on_remote,
    })
}

/// The parser's newest commits, which its branch has to push.
const PARSER_UNPUSHED: u32 = 2;

/// The demo server: 48 cores and 256 GB, as a build machine.
const DEMO_CORES: u16 = 48;
const GIGABYTE: u64 = 1 << 30;
const DEMO_MEMORY: u64 = 256 * GIGABYTE;
/// The daemon's sampling interval and history length.
const LOAD_INTERVAL_SECONDS: u64 = 3;
const LOAD_SAMPLES: u64 = 100;
/// A sample where this computer's CPU is about 65% busy, under the chip's warning.
const CALM_STEP: u64 = 86;
/// Set for the showcase: the load stays at `CALM_STEP`, so that a picture shows no warning.
static CALM_LOAD: AtomicBool = AtomicBool::new(false);

/// Keeps the load at a calm moment, for the showcase's pictures.
pub fn calm_load() {
    CALM_LOAD.store(true, Ordering::Relaxed);
}
/// The building agent, the testing one, and the waiting and idle ones, which a daemon measures:
/// the exited agent has no process.
const BUILDING_AGENT: u32 = 1;
const TESTING_AGENT: u32 = LIVE_AGENT;
const QUIET_AGENTS: [u32; 4] = [2, 3, 4, 5];

/// What one agent uses at sample `step`, in cores: a release build that ramps up and holds, a
/// test loop that spikes, and quiet agents.
fn demo_cores(agent: u32, step: u64) -> f64 {
    let phase = f64::from(u32::try_from(step % 10_000).unwrap_or(0));
    match agent {
        BUILDING_AGENT => 18.5 + 2.5 * (phase * 0.13).sin() + (phase * 0.71).sin(),
        TESTING_AGENT => 3.5 + 3.0 * (phase * 0.9).sin().abs(),
        3 => 0.1,
        // Idle, yet its `claude` keeps cores busy.
        BENCHMARK_AGENT => 2.4 + 0.2 * (phase * 0.4).sin(),
        _ => 0.0,
    }
}

/// The server's CPU at sample `step`: its agents', and 7 to 17 cores of other processes.
fn demo_server_cores(step: u64) -> f64 {
    let phase = f64::from(u32::try_from(step % 10_000).unwrap_or(0));
    let agents: f64 = [BUILDING_AGENT, TESTING_AGENT]
        .iter()
        .chain(QUIET_AGENTS.iter())
        .map(|&agent| demo_cores(agent, step))
        .sum();
    agents + 12.0 + 5.0 * (phase * 0.05).sin()
}

fn demo_memory(agent: u32) -> u64 {
    match agent {
        BUILDING_AGENT => 22 * GIGABYTE + GIGABYTE / 10,
        TESTING_AGENT => 8 * GIGABYTE + 4 * GIGABYTE / 10,
        3 => 4 * GIGABYTE / 10,
        _ => 3 * GIGABYTE / 10,
    }
}

fn demo_command(pid: u32, command: &str, cores: f64, memory_bytes: u64) -> CommandLoad {
    CommandLoad {
        pid: ProcessId::new(pid),
        command: command.to_owned(),
        cpu: rounded_cores(cores),
        memory_bytes,
    }
}

fn rounded_cores(cores: f64) -> Cores {
    Cores::new((cores * 100.0).round() / 100.0)
}

/// What the agent runs, its heaviest command first, at `cores` for the whole agent.
fn demo_heaviest(agent: u32, cores: f64) -> Vec<CommandLoad> {
    match agent {
        BUILDING_AGENT => vec![
            demo_command(
                41_872,
                "rustc --crate-name calc_parser --edition=2024 src/lib.rs --crate-type lib -C opt-level=3",
                cores * 0.45,
                6 * GIGABYTE,
            ),
            demo_command(
                41_866,
                "rustc --crate-name calc_lexer --edition=2024 src/lib.rs --crate-type lib -C opt-level=3",
                cores * 0.3,
                4 * GIGABYTE + 8 * GIGABYTE / 10,
            ),
            demo_command(41_790, "cargo build --release", 0.3, GIGABYTE / 5),
        ],
        TESTING_AGENT => vec![
            demo_command(
                52_310,
                "calc_stream-9c1d2e0f4b7a8e31 case_ --test-threads=8",
                cores * 0.8,
                3 * GIGABYTE,
            ),
            demo_command(52_288, "cargo test -p calc-stream case_", 0.2, GIGABYTE / 4),
        ],
        3 => vec![demo_command(
            33_402,
            "mdbook serve --port 3000",
            0.1,
            GIGABYTE / 10,
        )],
        _ => Vec::new(),
    }
}

/// The agent's `claude`: what its commands leave of the agent's figures.
fn demo_claude(agent: u32, cores: f64, heaviest: &[CommandLoad]) -> HarnessLoad {
    let commands_cores: f64 = heaviest.iter().map(|command| command.cpu.get()).sum();
    let commands_memory: u64 = heaviest.iter().map(|command| command.memory_bytes).sum();
    let running_seconds = 3600 + u64::from(agent) * 1700;
    HarnessLoad {
        cpu: rounded_cores((cores - commands_cores).max(0.0)),
        memory_bytes: demo_memory(agent).saturating_sub(commands_memory),
        running_seconds,
        cpu_seconds: running_seconds / 9,
    }
}

/// The demo's answer to `machine.load`: the numbers move with the clock, every 3 seconds.
fn machine_load(now: SystemTime) -> MachineLoad {
    let seconds = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let current = if CALM_LOAD.load(Ordering::Relaxed) {
        CALM_STEP
    } else {
        seconds / LOAD_INTERVAL_SECONDS
    };
    let measured: Vec<u32> = [BUILDING_AGENT, TESTING_AGENT]
        .into_iter()
        .chain(QUIET_AGENTS)
        .collect();
    let agents: Vec<AgentLoad> = measured
        .iter()
        .map(|&agent| {
            let cores = demo_cores(agent, current);
            let heaviest = demo_heaviest(agent, cores);
            AgentLoad {
                agent: AgentId::new(agent),
                cpu: rounded_cores(cores),
                memory_bytes: demo_memory(agent),
                processes: u32::try_from(heaviest.len()).unwrap_or(0) + 1,
                harness: Some(demo_claude(agent, cores, &heaviest)),
                heaviest,
            }
        })
        .collect();
    let server_cores = demo_server_cores(current);
    let agents_cores: f64 = agents.iter().map(|agent| agent.cpu.get()).sum();
    let agents_memory: u64 = agents.iter().map(|agent| agent.memory_bytes).sum();
    let memory_used = 160 * GIGABYTE;
    let steps: Vec<u64> = (0..LOAD_SAMPLES)
        .map(|back| current.saturating_sub(LOAD_SAMPLES - 1 - back))
        .collect();
    let history = LoadHistory {
        server: steps
            .iter()
            .map(|&step| ServerPoint {
                taken_at: sample::at(now, (current - step) * LOAD_INTERVAL_SECONDS),
                cpu: rounded_cores(demo_server_cores(step)),
            })
            .collect(),
        agents: measured
            .iter()
            .map(|&agent| AgentHistory {
                agent: AgentId::new(agent),
                cpu: steps
                    .iter()
                    .map(|&step| Some(rounded_cores(demo_cores(agent, step))))
                    .collect(),
            })
            .collect(),
    };
    MachineLoad {
        taken_at: sample::at(now, 0),
        server: ServerLoad {
            cores: DEMO_CORES,
            cpu: rounded_cores(server_cores),
            memory_used_bytes: memory_used,
            memory_total_bytes: DEMO_MEMORY,
            load_average: Some(LoadAverage {
                one_minute: (server_cores * 0.95 * 10.0).round() / 10.0,
                five_minutes: 29.6,
                fifteen_minutes: 24.1,
            }),
        },
        agents,
        others: ResourceUse {
            cpu: rounded_cores(server_cores - agents_cores),
            memory_bytes: memory_used - agents_memory,
        },
        history,
    }
}

/// The command a demo reload finds, a skill or a plugin's command.
fn found_command(reload: Reload) -> SlashCommand {
    let (name, description, kind) = match reload {
        Reload::Skills => (
            "review-migrations",
            "Check the new database migrations against the schema",
            CommandKind::Skill,
        ),
        Reload::Plugins => (
            "notes:search",
            "Search the team notes",
            CommandKind::Command,
        ),
    };
    SlashCommand {
        name: name.to_owned(),
        description: description.to_owned(),
        kind,
    }
}

/// A reload's answer: the first one finds a new command.
fn reloaded(
    state: &AppState,
    agent: AgentId,
    reload: Reload,
) -> Result<ResponseBody, RequestError> {
    let Some(entry) = state.agents.get(&agent) else {
        return Err(refused(ErrorCode::NotFound, "The demo has no such agent."));
    };
    if entry.summary.status == AgentStatus::Exited {
        return Err(refused(ErrorCode::AgentExited, "The agent is not running."));
    }
    let mut commands = if entry.commands.is_empty() {
        sample::commands()
    } else {
        entry.commands.clone()
    };
    let found = found_command(reload);
    let added = if commands.iter().any(|command| command.name == found.name) {
        Vec::new()
    } else {
        let name = found.name.clone();
        commands.push(found);
        vec![name]
    };
    let changes = CommandChanges {
        added,
        removed: Vec::new(),
    };
    let body = match reload {
        Reload::Skills => {
            let skills = commands
                .iter()
                .filter(|command| command.kind == CommandKind::Skill)
                .count();
            ResponseBody::SkillsReloaded {
                skills: u32::try_from(skills).unwrap_or(u32::MAX),
                changes,
            }
        }
        Reload::Plugins => ResponseBody::PluginsReloaded {
            plugins: 3,
            errors: 1,
            changes,
        },
    };
    Ok(body)
}

/// The daemon's `CommandsChanged` after a reload: the agent has the command the reload found.
fn add_found_command(state: &mut AppState, agent: AgentId, reload: Reload) {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    if entry.commands.is_empty() {
        entry.commands = sample::commands();
    }
    let found = found_command(reload);
    if !entry
        .commands
        .iter()
        .any(|command| command.name == found.name)
    {
        entry.commands.push(found);
    }
}

fn refused(code: ErrorCode, message: &str) -> RequestError {
    RequestError::Failed(ErrorBody::new(code, message.to_owned()))
}

/// The sample's files, absolute, with their text.
fn files() -> [(PathBuf, &'static str); 27] {
    [
        (sample::in_folder(PARSER_FOLDER, "Cargo.toml"), CARGO_TEXT),
        (sample::in_folder(PARSER_FOLDER, "README.md"), README_TEXT),
        (sample::in_folder(PARSER_FOLDER, ".gitignore"), "/target\n"),
        (
            sample::in_folder(PARSER_FOLDER, IGNORED_FILE),
            "A build output, which the .gitignore leaves out.\n",
        ),
        (sample::in_folder(PARSER_FOLDER, "src/main.rs"), MAIN_TEXT),
        (
            sample::in_folder(PARSER_FOLDER, "src/parser.rs"),
            PARSER_TEXT,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "src/token.rs"),
            TOKEN_KIND_TEXT,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "benches/eval.rs"),
            BENCH_TEXT,
        ),
        (sample::in_folder(PARSER_FOLDER, ERROR_FILE), ERROR_AFTER),
        (sample::in_folder(PARSER_FOLDER, TEST_FILE), TEST_TEXT),
        (sample::in_folder(PARSER_FOLDER, LEXER_FILE), LEXER_TEXT),
        (sample::in_folder(PARSER_FOLDER, NOTES_FILE), NOTES_TEXT),
        (sample::in_folder(PARSER_FOLDER, LIB_FILE), LIB_TEXT),
        (
            sample::in_folder(PARSER_FOLDER, CHANGELOG_FILE),
            CHANGELOG_TEXT,
        ),
        (sample::in_folder(PARSER_FOLDER, "LICENSE"), LICENSE_TEXT),
        (
            sample::in_folder(PARSER_FOLDER, "docs/grammar.md"),
            GRAMMAR_TEXT,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "docs/grammar.pdf"),
            GRAMMAR_PDF,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "docs/errors.md"),
            ERRORS_DOC_TEXT,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "examples/repl.rs"),
            REPL_TEXT,
        ),
        (sample::in_folder(PARSER_FOLDER, "src/eval.rs"), EVAL_TEXT),
        (sample::in_folder(PARSER_FOLDER, "src/span.rs"), SPAN_TEXT),
        (
            sample::in_folder(PARSER_FOLDER, "tests/errors.rs"),
            ERRORS_TEST_TEXT,
        ),
        (
            sample::in_folder(PARSER_FOLDER, "tests/eval.rs"),
            EVAL_TEST_TEXT,
        ),
        (
            sample::in_folder(PARSER_COLUMNS_WORKTREE, TOKEN_FILE),
            TOKEN_TEXT,
        ),
        (
            sample::in_folder(PARSER_COLUMNS_WORKTREE, POSITION_FILE),
            POSITION_TEXT,
        ),
        (
            sample::in_folder(PARSER_COLUMNS_WORKTREE, WORKTREE_LIB_FILE),
            WORKTREE_LIB_TEXT,
        ),
        (
            sample::in_folder(PARSER_BENCH_WORKTREE, "README.md"),
            NOTES_TEXT,
        ),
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
fn list_dir(path: &Path) -> Result<ResponseBody, RequestError> {
    let folder = sample::in_folder(PARSER_FOLDER, path);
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

/// Folders of the demo server that hold no agent, past session or sample file.
const OTHER_FOLDERS: [&str; 5] = [
    "/home/dev/.config/yetack",
    "/home/dev/.cache",
    "/home/dev/notes",
    "/home/dev/projects/archive/2025-prototypes",
    "/tmp/scratch",
];

/// As the daemon lists the folders in `path` for the new agent page: the folders of the sample's
/// agents, past sessions and files, the folders above them, and a few others.
/// The folders under `path` on `machine`: its home and its agents' folders, and on this computer
/// the past sessions' folders and the sample's.
fn list_folders(
    state: &AppState,
    machine: MachineId,
    path: &Path,
) -> Result<ResponseBody, RequestError> {
    if !PathStyle::Unix.is_absolute(&path.to_string_lossy()) {
        return Err(refused(
            ErrorCode::InvalidRequest,
            &format!("the folder {} is not absolute", path.display()),
        ));
    }
    let mut folders: Vec<PathBuf> = state
        .agents
        .values()
        .filter(|entry| MachineId::of(entry.id()) == machine)
        .map(|entry| entry.summary.folder.clone())
        .chain([PathBuf::from(DEMO_HOME)])
        .collect();
    if machine == local::THIS {
        let past = recent_sessions(SystemTime::now())
            .into_iter()
            .map(|session| session.folder);
        let holding = files()
            .into_iter()
            .filter_map(|(file, _)| file.parent().map(Path::to_owned));
        let others = OTHER_FOLDERS.iter().map(PathBuf::from);
        folders.extend(past.chain(holding).chain(others));
    }
    let mut exists = false;
    let mut names: BTreeSet<String> = BTreeSet::new();
    for folder in folders {
        for above in folder.ancestors() {
            exists |= above == path;
            if above.parent() == Some(path)
                && let Some(name) = above.file_name()
            {
                names.insert(name.to_string_lossy().into_owned());
            }
        }
    }
    if !exists {
        return Err(refused(
            ErrorCode::NotFound,
            &format!("{} does not exist", path.display()),
        ));
    }
    let mut entries: Vec<DirEntry> = names
        .into_iter()
        .map(|name| DirEntry {
            name,
            kind: EntryKind::Folder,
            size: None,
            link: EntryLink::Direct,
            ignore: GitIgnore::Kept,
        })
        .collect();
    entries.sort_by_key(|entry| entry.name.to_lowercase());
    Ok(ResponseBody::Directory(DirListing {
        path: path.to_owned(),
        entries,
        completeness: Completeness::Complete,
    }))
}

/// As the daemon finds files by name: the sample's files whose name holds `name`.
fn find_files(name: &str) -> ResponseBody {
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

/// A file's answer with the edits `agent` made to it, as the daemon gives them: the demo's
/// transcript holds them all.
fn with_edits(state: &AppState, agent: AgentId, body: ResponseBody) -> ResponseBody {
    let (
        ResponseBody::File {
            path: Some(found),
            text,
            ignored,
            ..
        },
        Some(entry),
    ) = (&body, state.agents.get(&agent))
    else {
        return body;
    };
    let folder = &entry.summary.folder;
    let relative = file_edits::relative_path(folder, found);
    let edits = file_edits::edits_for(&entry.transcript, folder, &relative);
    ResponseBody::File {
        path: Some(found.clone()),
        text: text.clone(),
        edits: Some(edits.into_iter().cloned().collect()),
        ignored: *ignored,
    }
}

/// As the daemon answers for the parser agent: the path itself, else the sample's files whose
/// path ends with it, one read or several listed. Any PNG is the app's icon, and a PDF comes as
/// bytes. A name no file has is looked up in [`DEMO_IGNORED_FILE`], the one file git ignores
/// there, which even the quick lookup finds.
fn read_file(path: &Path, ignored: IgnoredSearch) -> Result<ResponseBody, RequestError> {
    if path.extension().is_some_and(|extension| extension == "png") {
        return Ok(ResponseBody::Image {
            path: path.to_owned(),
            image: Image {
                media_type: ImageMediaType::Png,
                data: Base64::encode(crate::ICON_PNG),
            },
            ignored: false,
        });
    }
    let files = files();
    let wanted = sample::in_folder(PARSER_FOLDER, path);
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
        [] if Path::new(DEMO_IGNORED_FILE).ends_with(path) => Ok(ResponseBody::File {
            path: Some(sample::in_folder(PARSER_FOLDER, DEMO_IGNORED_FILE)),
            text: DEMO_IGNORED_TEXT.to_owned(),
            edits: Some(Vec::new()),
            ignored: true,
        }),
        [] => Ok(ResponseBody::FileNotFound {
            ignored: match ignored {
                IgnoredSearch::Quick => IgnoredSearched::Quick,
                IgnoredSearch::All | IgnoredSearch::Longer => IgnoredSearched::All {
                    files: DEMO_IGNORED_FILES,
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

/// Brings back an agent the app closed, as a daemon would from its session: on top of the list,
/// under its old id. Answers `sessions.resume` for a session in `closed`, and nothing else.
pub fn reopen(
    state: &mut AppState,
    closed: &mut Vec<AgentEntry>,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let Request::SessionsResume(params) = request else {
        return None;
    };
    let index = closed
        .iter()
        .position(|entry| entry.summary.session.as_ref() == Some(&params.session))?;
    let mut entry = closed.remove(index);
    let top = state
        .agents
        .values()
        .map(|other| other.summary.position.get())
        .max()
        .unwrap_or(0);
    entry.summary.position = Position::new(top.saturating_add(POSITION_STEP));
    let agent = entry.id();
    state.ui.closing.remove(&agent);
    state.agents.insert(agent, entry);
    Some(Ok(ResponseBody::AgentStarted { agent }))
}

/// What the daemon would change after an answer or a stop in the map's sample: the approval is
/// answered and its subagent runs again, a stopped task's subagent stops.
fn apply_map_request(state: &mut AppState, request: &Request) {
    let now = SystemTime::now();
    match request {
        Request::AgentAnswer(params) => {
            let Some(entry) = state.agents.get_mut(&params.agent) else {
                return;
            };
            let waiting = entry.transcript.items().find(|item| {
                matches!(
                    &item.body,
                    ItemBody::Approval(approval) if approval.pending == params.pending
                )
            });
            let (Some(waiting), Answer::Approval(answer)) = (waiting.cloned(), &params.answer)
            else {
                return;
            };
            let TranscriptItem {
                id,
                parent,
                body: ItemBody::Approval(approval),
            } = waiting
            else {
                return;
            };
            let answered = ItemBody::Approval(Approval {
                answer: AnswerState::Answered(answer.clone()),
                ..approval
            });
            entry.transcript.change(TranscriptItem {
                id,
                parent,
                body: answered,
            });
            if let (Some(parent), Some(details)) = (parent, entry.details.loaded_mut())
                && let Some(subagent) = details
                    .subagents
                    .iter_mut()
                    .find(|subagent| subagent.item == parent)
            {
                subagent.status = SubagentStatus::Running;
            }
            if entry.transcript.waiting().is_none() {
                entry.summary.status = AgentStatus::Working;
                entry.summary.pending_count = 0;
                entry.summary.activity = None;
            }
        }
        Request::AgentStopTask(params) => {
            let Some(details) = state
                .agents
                .get_mut(&params.agent)
                .and_then(|entry| entry.details.loaded_mut())
            else {
                return;
            };
            let ended = Timestamp::from_system_time(now);
            for task in &mut details.background_tasks {
                if task.id == params.task && task.status == BackgroundTaskStatus::Running {
                    task.status = BackgroundTaskStatus::Stopped;
                    task.ended_at = ended;
                }
            }
            let mut stopped: Vec<ItemId> = Vec::new();
            for subagent in &mut details.subagents {
                if subagent.task.as_ref() == Some(&params.task) && subagent.status.is_running() {
                    subagent.status = SubagentStatus::Stopped;
                    subagent.ended_at = ended;
                    stopped.push(subagent.item);
                }
            }
            // A foreground subagent cannot outlive the subagent that started it.
            while let Some(parent) = stopped.pop() {
                for subagent in &mut details.subagents {
                    let under = subagent.parent == Some(parent);
                    if under
                        && subagent.run == SubagentRun::Foreground
                        && subagent.status.is_running()
                    {
                        subagent.status = SubagentStatus::Stopped;
                        subagent.ended_at = ended;
                        stopped.push(subagent.item);
                    }
                }
            }
        }
        _ => {}
    }
}

fn plan_usage(now: SystemTime) -> PlanUsage {
    let mut usage = PlanUsage::default();
    usage.windows.insert(
        UsageWindow::FiveHour,
        WindowUsage {
            utilization: Some(0.42),
            resets_at: Some(sample::in_future(now, 3 * 3600 + 12 * 60)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(sample::at(now, 3 * 60)),
        },
    );
    usage.windows.insert(
        UsageWindow::SevenDay,
        WindowUsage {
            utilization: Some(0.86),
            resets_at: Some(sample::in_future(now, 4 * 24 * 3600)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(sample::at(now, 3 * 60)),
        },
    );
    usage
}

/// The demo user's home folder on the server.
const DEMO_HOME: &str = "/home/dev";

fn profiles() -> Vec<Profile> {
    vec![
        Profile {
            id: ProfileId::DEFAULT,
            name: "Personal".to_owned(),
            folder: PathBuf::from("/home/dev/.claude"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        },
        Profile {
            id: ProfileId::new(WORK_PROFILE),
            name: "Work".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-work"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        },
        Profile {
            id: ProfileId::new(LAB_PROFILE),
            name: "Lab".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-lab"),
            credentials: CredentialSource::Environment,
            harness: HarnessKind::ClaudeCode,
        },
        Profile {
            id: ProfileId::new(CLIENT_PROFILE),
            name: "Client".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-client"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        },
        Profile {
            id: ProfileId::new(CONSOLE_PROFILE),
            name: "Team API".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-team-api"),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
        },
    ]
}

/// Whether `machine`'s demo daemon finds a login. On this computer, the client profile signs in
/// once its card asks again, and an added profile once it is asked a second time: the demo's
/// stand-in for the user running the command in a terminal. On a server, a profile signs in
/// once the server lists it: an added one at the next listing.
fn profile_state(state: &AppState, machine: MachineId, profile: Profile) -> ProfileState {
    let this = machine == local::THIS;
    let known = local::this(state).sign_ins.sign_in(profile.id);
    let card_asks = state.ui.selected == Some(AgentId::new(SIGN_IN_AGENT))
        && state.ui.dialog.is_none()
        && !local::this(state).sign_ins.states.is_empty();
    let listed = state
        .machines
        .get(machine)
        .is_some_and(|known| known.profiles.iter().any(|kept| kept.id == profile.id));
    let signed_in = match profile.id.get() {
        _ if !this => listed,
        CONSOLE_PROFILE => true,
        CLIENT_PROFILE => known == Some(SignIn::SignedIn) || card_asks,
        id if id > CLIENT_PROFILE => known.is_some(),
        _ => true,
    };
    let sign_in = if signed_in {
        SignIn::SignedIn
    } else {
        SignIn::NotSignedIn
    };
    let folder = profile.folder.to_string_lossy().replace('\'', r"'\''");
    let sign_in_command = if profile.id.is_default() {
        "claude auth login".to_owned()
    } else {
        format!("CLAUDE_CONFIG_DIR='{folder}' claude auth login")
    };
    let console_sign_in_command = Some(format!("{sign_in_command} --console"));
    let console = this && profile.id.get() == CONSOLE_PROFILE;
    let login = signed_in.then_some(if console {
        LoginKind::Console
    } else {
        LoginKind::Subscription
    });
    // The count goes on from what the demo kept, as after a reset.
    let spend = console.then(|| {
        local::this(state)
            .sign_ins
            .spend(profile.id)
            .unwrap_or_else(|| ProfileSpend {
                spent: CostUsd::new(CONSOLE_SPENT),
                since: sample::at(SystemTime::now(), CONSOLE_COUNT_AGE.as_secs()),
            })
    });
    // This computer's work profile runs through Amazon Bedrock, which its settings choose.
    let route = if this && profile.id.get() == WORK_PROFILE {
        ClaudeRoute::Bedrock
    } else {
        ClaudeRoute::Anthropic
    };
    ProfileState {
        profile,
        sign_in,
        sign_in_command,
        console_sign_in_command,
        login,
        spend,
        route,
    }
}

/// The list `machine`'s demo daemon answers.
fn profiles_list(state: &AppState, machine: MachineId) -> ResponseBody {
    let profiles = state
        .machines
        .get(machine)
        .map(|known| known.profiles.clone())
        .unwrap_or_default();
    ResponseBody::Profiles {
        profiles: profiles
            .into_iter()
            .map(|profile| profile_state(state, machine, profile))
            .collect(),
        environment_credentials: EnvironmentCredentials::Set,
    }
}

/// What `machine`'s demo daemon answers to a profile's addition or change: the profile, made
/// from that machine's profiles. A plan's refresh fails where a daemon's would, and a removal and a
/// spend's reset need only an answer.
fn profile_answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Result<ResponseBody, RequestError> {
    let profiles = state
        .machines
        .get(machine)
        .map(|known| known.profiles.as_slice())
        .unwrap_or_default();
    match request {
        Request::ProfilesAdd(params) => {
            let id = profiles
                .iter()
                .map(|profile| profile.id)
                .max()
                .and_then(ProfileId::next)
                .unwrap_or(ProfileId::DEFAULT);
            let folder = params.folder.clone().unwrap_or_else(|| {
                sample::in_folder(
                    DEMO_HOME,
                    cockpit_protocol::profile_folder_name(&params.name),
                )
            });
            let profile = Profile {
                id,
                name: params.name.trim().to_owned(),
                folder,
                credentials: params.credentials,
                harness: HarnessKind::ClaudeCode,
            };
            Ok(ResponseBody::Profile(profile_state(
                state, machine, profile,
            )))
        }
        Request::ProfilesChange(params) => {
            let Some(mut profile) = profiles
                .iter()
                .find(|profile| profile.id == params.profile)
                .cloned()
            else {
                return Err(refused(
                    ErrorCode::NotFound,
                    "The demo has no such profile.",
                ));
            };
            if let Some(name) = &params.name {
                profile.name.clone_from(name);
            }
            if let Some(credentials) = params.credentials {
                profile.credentials = credentials;
            }
            Ok(ResponseBody::Profile(profile_state(
                state, machine, profile,
            )))
        }
        // The client profile's `claude` hangs once it signed in, so that its refresh fails.
        Request::ProfilesRefreshUsage(params)
            if machine == local::THIS && params.profile.get() == CLIENT_PROFILE =>
        {
            Err(refused(
                ErrorCode::Timeout,
                "claude did not answer within 15 seconds",
            ))
        }
        Request::ProfilesRefreshUsage(params)
            if profiles::billing(state, machine, params.profile) != Billing::Plan =>
        {
            Err(refused(
                ErrorCode::Unsupported,
                "Claude Code reports no plan usage for this login",
            ))
        }
        _ => Ok(ResponseBody::Done),
    }
}

/// What `machine`'s daemon would change after a profile request: its profiles, and on this
/// computer the agents whose profile signed in.
fn apply_profile_request(state: &mut AppState, machine: MachineId, request: &Request) {
    match request {
        Request::ProfilesList if machine == local::THIS => {
            let signed_in: Vec<ProfileId> = local::this(state)
                .profiles
                .iter()
                .filter(|profile| {
                    profile_state(state, machine, (*profile).clone()).sign_in == SignIn::SignedIn
                })
                .map(|profile| profile.id)
                .collect();
            for entry in state.agents.values_mut() {
                let summary = &mut entry.summary;
                if summary.sign_in_wait == SignInWait::Waiting
                    && signed_in.contains(&summary.profile)
                {
                    summary.sign_in_wait = SignInWait::NotWaiting;
                    summary.status = AgentStatus::Idle;
                }
            }
        }
        Request::ProfilesAdd(_) | Request::ProfilesChange(_) => {
            let Ok(ResponseBody::Profile(added)) = profile_answer(state, machine, request) else {
                return;
            };
            let profile = added.profile;
            let Some(known) = state.machines.get_mut(machine) else {
                return;
            };
            match known.profiles.iter_mut().find(|kept| kept.id == profile.id) {
                Some(kept) => *kept = profile,
                None => known.profiles.push(profile),
            }
        }
        Request::ProfilesRemove(params) => {
            if let Some(known) = state.machines.get_mut(machine) {
                known
                    .profiles
                    .retain(|profile| profile.id != params.profile);
            }
        }
        // Claude Code reads the plan again: its numbers stay, as just updated.
        Request::ProfilesRefreshUsage(params) => {
            let Some(known) = state.machines.get_mut(machine) else {
                return;
            };
            let usage = if params.profile.is_default() {
                Some(&mut known.plan_usage)
            } else {
                known.other_plan_usage.get_mut(&params.profile)
            };
            let Some(usage) = usage else {
                return;
            };
            let now = Timestamp::from_system_time(SystemTime::now());
            for window in usage.windows.values_mut() {
                window.updated_at = now;
            }
        }
        Request::ProfilesResetSpend(params) => {
            let kept = state
                .machines
                .get_mut(machine)
                .and_then(|known| known.sign_ins.states.get_mut(&params.profile));
            if let Some(kept) = kept {
                kept.spend = Some(ProfileSpend {
                    spent: CostUsd::new(0.0),
                    since: sample::at(SystemTime::now(), 0),
                });
            }
        }
        _ => {}
    }
}

fn work_plan_usage(now: SystemTime) -> PlanUsage {
    let mut usage = PlanUsage::default();
    usage.windows.insert(
        UsageWindow::FiveHour,
        WindowUsage {
            utilization: Some(0.81),
            resets_at: Some(sample::in_future(now, 40 * 60)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(sample::at(now, 2 * 3600)),
        },
    );
    usage.windows.insert(
        UsageWindow::SevenDay,
        WindowUsage {
            utilization: Some(0.31),
            resets_at: Some(sample::in_future(now, 6 * 24 * 3600)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(sample::at(now, 2 * 3600)),
        },
    );
    usage
}

/// The newest past sessions, whose folders the new agent page offers.
fn recent_sessions(now: SystemTime) -> Vec<PastSession> {
    // Long folders used more recently than the agents', so the new agent page lists six of them.
    let long_folders = [
        (
            "services/billing/reconciliation-worker",
            "Reconcile late payments",
        ),
        ("services/billing/invoice-pdf-renderer", "Invoice PDF fonts"),
        (
            "frontends/customer-portal/packages/checkout-flow",
            "Checkout address form",
        ),
        (
            "infrastructure/terraform/modules/object-storage",
            "Bucket lifecycle rules",
        ),
        (
            "tools/release-automation/changelog-generator",
            "Changelog from commits",
        ),
        (
            "services/search/indexer-backfill-jobs",
            "Backfill the search index",
        ),
    ];
    let mut sessions: Vec<PastSession> = Vec::new();
    for (index, (folder, title)) in (1_u64..).zip(long_folders) {
        sessions.push(PastSession {
            id: SessionId::new(format!("demo-past-long-{index}")),
            title: title.to_owned(),
            folder: sample::in_folder(PLATFORM_FOLDER, folder),
            last_activity: sample::at(now, index * 7 * 60),
            turns: 12,
            first_prompt: Some(format!(
                "Pick up where we left off: {}",
                title.to_lowercase()
            )),
            // Every third one ran with the lab's API key.
            profile: ProfileId::new(if index % 3 == 0 {
                LAB_PROFILE
            } else {
                WORK_PROFILE
            }),
        });
    }
    sessions.extend([
        PastSession {
            id: SessionId::new("demo-past-1".to_owned()),
            title: "Tokenizer speedup".to_owned(),
            folder: PathBuf::from(PARSER_FOLDER),
            last_activity: sample::at(now, 3 * 3600),
            turns: 37,
            first_prompt: Some(
                "Make the tokenizer faster on long expressions, without a new dependency."
                    .to_owned(),
            ),
            profile: ProfileId::DEFAULT,
        },
        PastSession {
            id: SessionId::new("demo-past-2".to_owned()),
            title: "Error page redesign".to_owned(),
            folder: PathBuf::from("/home/dev/projects/docs-site"),
            last_activity: sample::at(now, 3 * 24 * 3600),
            turns: 22,
            first_prompt: Some("Redesign the error page so it says what to do next.".to_owned()),
            profile: ProfileId::DEFAULT,
        },
    ]);
    sessions
}

#[cfg(test)]
mod tests {
    use cockpit_app::prefs;
    use cockpit_app::sample::{
        CHANGELOG_HEADING_AFTER, CHANGELOG_HEADING_BEFORE, LIVE_PAGE_FIRST_ID, LIVE_TICK_FIRST_ID,
    };
    use cockpit_app::state::daemon_update::{DaemonUpdate, FailedUpdate};
    use cockpit_app::state::{Dialog, HistoryState, WaitingKind};
    use cockpit_protocol::{
        AgentParams, AnswerParams, ClaudeDefaultsParams, FileEdit, FoldersListParams,
        HistoryParams, Mark, MarkParams, PathOrigin, PendingId, PlanAnswer, PlanDecision,
        ProfileParams, PromptDelivery, PromptParams, ReadFileParams, RenameParams,
        TerminalOpenParams, TerminalParams, TerminalSize, ToolCallStatus,
    };

    use super::*;
    use crate::desktop_state::DesktopDialog;

    #[test]
    fn the_demo_names_a_high_default_effort_for_opus_alone() {
        let state = state(&label());
        let ask = |model: Option<&str>| {
            let request = Request::ClaudeDefaults(ClaudeDefaultsParams {
                profile: ProfileId::DEFAULT,
                folder: PathBuf::from("/home/dev/projects/shop"),
                model: model.map(str::to_owned),
            });
            match answer(&state, &request) {
                Ok(ResponseBody::ClaudeDefaults(defaults)) => (defaults.model, defaults.effort),
                other => panic!("expected the defaults, got {other:?}"),
            }
        };

        assert_eq!(
            ask(None),
            (Some("claude-opus-5-5".to_owned()), Some(Effort::High))
        );
        assert_eq!(ask(Some("opus")), ask(None));
        assert_eq!(
            ask(Some("sonnet")),
            (Some("claude-sonnet-5-5".to_owned()), Some(Effort::Medium))
        );
    }

    #[test]
    fn an_update_screen_needs_the_demo() {
        let arguments = |words: &[&str]| -> Vec<String> {
            words.iter().map(|word| (*word).to_owned()).collect()
        };

        assert_eq!(update_screen(&arguments(&["--demo-update", "older"])), None);
        assert_eq!(
            update_screen(&arguments(&["--demo", "--demo-update"])),
            None
        );
        assert_eq!(
            update_screen(&arguments(&["--demo", "--demo-update", "older"])),
            Some(UpdateScreen::Older)
        );
        assert_eq!(
            update_screen(&arguments(&["--demo", "--demo-update", "unknown"])),
            None
        );
    }

    #[test]
    fn the_update_screens_are_named_in_kebab_case() {
        let names: Vec<&str> = UpdateScreen::VARIANTS
            .iter()
            .map(|&screen| screen.into())
            .collect();

        assert_eq!(
            names,
            [
                "older",
                "no-commit",
                "newer",
                "running",
                "refused",
                "failed",
                "cancelled",
                "install-failed",
                "rolled-back",
                "already-running",
                "lost",
                "sidebar",
                "dialog",
                "local-available",
                "local-confirm",
                "local-waiting",
                "local-running",
                "local-not-stopped",
                "local-unrecorded",
                "local-unverified",
                "local-not-started",
                "local-other-build",
                "local-confirm-jobs",
                "local-holds-jobs",
                "local-confirm-unseen",
                "sending",
                "check-failed",
                "nix",
                "package",
                "rpm-package",
                "elsewhere",
            ]
        );
    }

    #[test]
    fn the_scheduled_job_screens_show_what_they_name() {
        let shown = |screen| {
            let mut state = state(&label());
            show_update_screen(&mut state, &mut desktop(), screen);
            state
        };

        let jobs = shown(UpdateScreen::LocalConfirmJobs);
        assert_eq!(jobs.ui.dialog, Some(Dialog::ConfirmUpdate(local::THIS)));
        assert_eq!(local::this(&jobs).job_holders.len(), 1);
        assert!(
            update_offer::busy_agents(&jobs, local::THIS)
                .contains(&local::this(&jobs).job_holders[0])
        );

        let refused = shown(UpdateScreen::LocalHoldsJobs);
        assert!(matches!(
            local::this(&refused).update,
            Some(DaemonUpdate::Failed(FailedUpdate {
                failure: UpdateFailure::HoldsJobs,
                ..
            }))
        ));
        let Some(DaemonUpdate::Failed(failed)) = &local::this(&refused).update else {
            panic!("expected a failure");
        };
        assert_eq!(
            daemon_update::failure_agents(&refused, local::THIS, failed),
            local::this(&refused).job_holders,
            "the demo's working agents are left out"
        );
        assert!(!update_offer::running_agents(&refused, local::THIS).is_empty());

        let unseen = shown(UpdateScreen::LocalConfirmUnseen);
        assert_eq!(unseen.ui.dialog, Some(Dialog::ConfirmUpdate(local::THIS)));
        assert!(daemon_update::agents_unseen(local::this(&unseen)));
        let asked = daemon_update::confirmation(&unseen, local::THIS, "Local").unwrap();
        assert!(
            asked.list_note.is_some(),
            "the demo's agents are from before"
        );
    }

    #[test]
    fn the_demo_load_moves_with_the_clock_and_adds_up() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let later = now + Duration::from_secs(LOAD_INTERVAL_SECONDS);

        let first = machine_load(now);
        let second = machine_load(later);

        assert_ne!(first.server.cpu, second.server.cpu);
        assert_eq!(first.history.server.len(), 100);
        assert!(
            first
                .history
                .agents
                .iter()
                .all(|agent| agent.cpu.len() == 100)
        );
        assert!(first.others.cpu.get() > 0.0);
        assert!(first.server.cpu.get() < f64::from(first.server.cores));
        let building = first.agents.first().unwrap();
        assert_eq!(building.agent, AgentId::new(BUILDING_AGENT));
        assert!(building.cpu.get() > 8.0);
    }

    #[test]
    fn the_demo_lists_made_up_folders_as_the_daemon_would() {
        let state = state(&label());
        let list = |path: &str| {
            answer(
                &state,
                &Request::FoldersList(FoldersListParams {
                    path: PathBuf::from(path),
                }),
            )
        };
        let names = |path: &str| match list(path) {
            Ok(ResponseBody::Directory(listing)) => listing
                .entries
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<String>>(),
            other => panic!("a listing of {path}, not {other:?}"),
        };

        assert_eq!(names("/"), ["home", "tmp"]);
        assert_eq!(
            names("/home/dev/"),
            [".cache", ".config", "notes", "projects"]
        );
        assert!(names("/home/dev/projects").contains(&"calc-parser".to_owned()));
        assert!(names("/home/dev/projects/calc-parser").contains(&"src".to_owned()));
        assert!(list("/home/dev/nowhere").is_err());
        assert!(list("~/projects").is_err());
    }

    #[test]
    fn this_computers_profiles_copy_to_the_demo_server() {
        use cockpit_app::state::pages::Page;
        use cockpit_app::state::profiles::{self, ProfilesPage, ProfilesView};
        use cockpit_app::state::{Drafts, apply_response, profile_copy};

        let mut state = state(&label());
        let mut drafts = Drafts::default();
        state
            .ui
            .pages
            .open(Page::Profiles(ProfilesPage::List(ProfilesView {
                machine: local::THIS,
                expanded: None,
                machine_menu: false,
                login: None,
            })));
        profile_copy::open(&mut state);

        // As the demo's connection runs each request.
        for outgoing in profile_copy::copy(&mut state) {
            let machine = outgoing.to;
            let result = answer_from(&state, machine, &outgoing.request);
            if result.is_ok() {
                apply(&mut state, machine, &outgoing.request);
            }
            let method = outgoing.request.method();
            apply_response(
                &mut state,
                &mut drafts,
                method,
                outgoing.purpose,
                result,
                machine,
            );
        }
        let names: Vec<String> = profiles::labels(&state, SERVER)
            .into_iter()
            .map(|label| label.name)
            .collect();
        let errors: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();

        assert_eq!(names, ["Personal", "Work", "Lab", "Client", "Team API"]);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn the_demos_plans_refresh_and_its_console_count_resets() {
        use cockpit_app::state::profile_usage::{self, UsageRefresh};
        use cockpit_app::state::{Outgoing, apply_response};

        let mut state = state(&label());
        let mut drafts = Drafts::default();
        // As the demo's connection runs each request.
        let mut run = |state: &mut AppState, sent: Vec<Outgoing>| {
            for outgoing in sent {
                let machine = outgoing.to;
                let result = answer_from(state, machine, &outgoing.request);
                if result.is_ok() {
                    apply(state, machine, &outgoing.request);
                }
                let method = outgoing.request.method();
                apply_response(
                    state,
                    &mut drafts,
                    method,
                    outgoing.purpose,
                    result,
                    machine,
                );
            }
        };
        let console = ProfileId::new(CONSOLE_PROFILE);
        let client = ProfileId::new(CLIENT_PROFILE);
        let list = profiles::list_request(&mut state, local::THIS);
        run(&mut state, list.into_iter().collect());
        let updated = |state: &AppState| {
            profiles::plan_usage(state, local::THIS, ProfileId::DEFAULT)
                .and_then(profiles::updated_at)
        };
        let before = updated(&state);
        let spent_before = profiles::spend(&state, local::THIS, console).map(|spend| spend.spent);

        let every_plan = profile_usage::refresh_every_plan(&mut state, local::THIS);
        let refreshed: Vec<Request> = every_plan
            .iter()
            .map(|outgoing| outgoing.request.clone())
            .collect();
        run(&mut state, every_plan);
        let client_refresh = profile_usage::refresh(&mut state, local::THIS, client);
        run(&mut state, client_refresh);
        run(&mut state, profile_usage::reset_spend(local::THIS, console));

        assert_eq!(
            refreshed,
            [Request::ProfilesRefreshUsage(ProfileParams {
                profile: ProfileId::DEFAULT
            })]
        );
        assert!(updated(&state) > before);
        assert_eq!(
            profile_usage::refresh_state(&state, local::THIS, ProfileId::DEFAULT),
            None
        );
        assert_eq!(
            profile_usage::refresh_state(&state, local::THIS, client),
            Some(&UsageRefresh::Failed(
                "claude did not answer within 15 seconds".to_owned()
            ))
        );
        assert_eq!(spent_before, Some(CostUsd::new(CONSOLE_SPENT)));
        assert_eq!(
            profiles::spend(&state, local::THIS, console).map(|spend| spend.spent),
            Some(CostUsd::new(0.0))
        );
    }

    #[test]
    fn a_rename_shows_in_the_demo_title() {
        let mut state = state(&label());
        let agent = AgentId::new(LIVE_AGENT);
        let rename = Request::AgentRename(RenameParams {
            agent,
            title: "🚀 Stream the input".to_owned(),
        });

        assert!(answer(&state, &rename).is_ok());
        apply(&mut state, local::THIS, &rename);

        assert_eq!(state.agents[&agent].summary.title, "🚀 Stream the input");
    }

    #[test]
    fn the_demo_lists_no_terminal_and_refuses_to_open_one() {
        let state = state(&label());
        let agent = AgentId::new(LIVE_AGENT);
        let list = Request::AgentTerminals(AgentParams { agent });
        let open = Request::AgentTerminalOpen(TerminalOpenParams {
            agent,
            size: TerminalSize { cols: 80, rows: 24 },
            shell: None,
        });

        assert_eq!(
            answer(&state, &list).unwrap(),
            ResponseBody::Terminals {
                terminals: Vec::new(),
                shells: demo_shells(),
            }
        );
        assert!(answer(&state, &open).is_err());
    }

    #[test]
    fn the_terminal_agent_lists_one_terminal_whose_screen_is_the_demos_output() {
        use base64::Engine;
        use base64::engine::general_purpose::STANDARD as BASE64;

        let state = state(&label());
        let agent = AgentId::new(TERMINAL_AGENT);
        let list = Request::AgentTerminals(AgentParams { agent });
        let attach = Request::TerminalAttach(TerminalParams {
            agent: Some(agent),
            terminal: demo_terminal(),
        });

        let ResponseBody::Terminals { terminals, .. } = answer(&state, &list).unwrap() else {
            panic!("expected the terminals");
        };
        assert_eq!(
            terminals
                .iter()
                .map(|info| info.terminal)
                .collect::<Vec<_>>(),
            [demo_terminal()]
        );
        let ResponseBody::TerminalScreen { offset, data, .. } = answer(&state, &attach).unwrap()
        else {
            panic!("expected the terminal's screen");
        };
        assert_eq!(offset, 0);
        assert_eq!(BASE64.decode(data).unwrap(), TERMINAL_OUTPUT.as_bytes());
    }

    /// The card would keep its buttons disabled, its answer on its way, until the app restarts.
    #[test]
    fn an_answered_plan_closes_in_the_demo() {
        let mut state = state(&label());
        let agent = AgentId::new(PLAN_AGENT);
        let accept = Request::AgentAnswer(AnswerParams {
            agent,
            pending: PendingId::new("demo-plan".to_owned()),
            answer: Answer::Plan(PlanAnswer {
                decision: PlanDecision::AcceptEdits,
                message: None,
            }),
        });

        assert!(answer(&state, &accept).is_ok());
        apply(&mut state, local::THIS, &accept);

        assert!(state.agents[&agent].transcript.waiting().is_none());
    }

    #[test]
    fn a_demo_prompt_clears_only_a_mark_until_a_message() {
        let mut state = state(&label());
        let agent = AgentId::new(LIVE_AGENT);
        let mark_then_prompt = |state: &mut AppState, mark: Mark| {
            apply(
                state,
                local::THIS,
                &Request::AgentMark(MarkParams { agent, mark }),
            );
            apply(
                state,
                local::THIS,
                &Request::AgentPrompt(PromptParams {
                    agent,
                    prompt: Prompt {
                        text: "go on".to_owned(),
                        images: Vec::new(),
                    },
                    delivery: PromptDelivery::Steer,
                }),
            );
            state.agents[&agent].summary.mark
        };

        let until_message = mark_then_prompt(&mut state, Mark::ToHandle);
        let kept = mark_then_prompt(&mut state, Mark::ToHandleKept);

        assert_eq!(until_message, Mark::Unmarked);
        assert_eq!(kept, Mark::ToHandleKept);
    }

    #[test]
    fn the_live_agent_starts_a_command_finishes_it_then_adds_entries() {
        let mut state = state(&label());
        let agent = AgentId::new(LIVE_AGENT);
        let status = |state: &AppState| match state.agents[&agent]
            .transcript
            .get(ItemId::new(LIVE_TICK_FIRST_ID))
            .map(|item| &item.body)
        {
            Some(ItemBody::ToolCall(call)) => Some((call.status, call.output.is_some())),
            _ => None,
        };
        let count = |state: &AppState| state.agents[&agent].transcript.items().count();
        let before = count(&state);

        sample::live_tick(&mut state, 0);
        let started = status(&state);
        sample::live_tick(&mut state, 1);
        let finished = status(&state);
        sample::live_tick(&mut state, 2);
        sample::live_tick(&mut state, 3);

        assert_eq!(started, Some((ToolCallStatus::Running, false)));
        assert_eq!(finished, Some((ToolCallStatus::Done, true)));
        assert_eq!(count(&state), before + 3);
    }

    #[test]
    fn the_live_agent_loads_a_long_conversation_when_it_opens() {
        let state = state(&label());
        let agent = AgentId::new(LIVE_AGENT);
        let request = Request::AgentHistory(HistoryParams {
            agent,
            before: None,
            limit: 100,
        });

        let Ok(ResponseBody::History(page)) = answer(&state, &request) else {
            panic!("the live agent answers its history");
        };

        assert_eq!(
            state.agents[&agent].transcript.history(),
            &HistoryState::NotLoaded
        );
        assert_eq!(page.items.len(), 140);
        assert_eq!(page.older_items, OlderItems::Exist);
    }

    #[test]
    fn the_live_agent_has_an_older_page_to_load() {
        let state = state(&label());
        let request = Request::AgentHistory(HistoryParams {
            agent: AgentId::new(LIVE_AGENT),
            before: Some(ItemId::new(LIVE_PAGE_FIRST_ID)),
            limit: 100,
        });

        let Ok(ResponseBody::History(page)) = answer(&state, &request) else {
            panic!("the live agent answers its history");
        };

        assert_eq!(page.items.len(), 40);
        assert_eq!(page.older_items, OlderItems::None);
    }

    /// `src/error.rs` before the sample's edit.
    const ERROR_BEFORE: &str = "/// A parse error, with where it happened.
pub struct ParseError {
    pub line: u32,
    pub message: String,
}
";

    fn label() -> ReachLabel {
        ReachLabel::ssh("demo".to_owned())
    }

    #[test]
    fn every_waiting_agent_has_its_card() {
        let state = state(&label());

        let kinds: Vec<Option<WaitingKind>> = state
            .agents
            .values()
            .map(|entry| entry.transcript.waiting().map(|waiting| waiting.kind))
            .collect();

        assert_eq!(
            kinds,
            [
                None,
                Some(WaitingKind::Question),
                Some(WaitingKind::Approval),
                Some(WaitingKind::Plan),
                None,
                None,
                None,
                Some(WaitingKind::Approval),
                // Its profile waits for a sign-in: no answer is asked.
                None,
                // The server's agents ask nothing.
                None,
                None,
                None,
                // The nightly task's run of yesterday waits for an approval, and the one before ended.
                Some(WaitingKind::Approval),
                None,
            ]
        );
        let sign_in = state.agents.get(&AgentId::new(SIGN_IN_AGENT)).unwrap();
        assert_eq!(sign_in.summary.sign_in_wait, SignInWait::Waiting);
        assert!(cockpit_app::state::profiles::sign_in_turn(sign_in).is_some());
    }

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
        let position = sample::in_folder(PARSER_COLUMNS_WORKTREE, POSITION_FILE);
        let lib = sample::in_folder(PARSER_FOLDER, LIB_FILE);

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
                    files: DEMO_IGNORED_FILES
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

    #[test]
    fn undo_brings_back_an_agent_the_demo_closed() {
        let mut state = state(&label());
        let mut drafts = cockpit_app::state::Drafts::default();
        let closing =
            cockpit_app::state::actions::request_close(&mut state, &mut drafts, AgentId::new(5));
        let mut closed: Vec<AgentEntry> = closing
            .iter()
            .filter_map(|outgoing| match &outgoing.purpose {
                cockpit_app::state::Purpose::Close { entry } => Some(entry.as_ref().clone()),
                _ => None,
            })
            .collect();
        let undo = cockpit_app::state::actions::undo_close(&mut state);

        let reopened = undo
            .first()
            .and_then(|outgoing| reopen(&mut state, &mut closed, &outgoing.request));

        assert!(matches!(
            reopened,
            Some(Ok(ResponseBody::AgentStarted { agent })) if agent == AgentId::new(5)
        ));
        assert!(state.agents.contains_key(&AgentId::new(5)));
        assert!(closed.is_empty());
    }

    #[test]
    fn the_sidebar_shows_the_order_the_user_set() {
        let state = state(&label());

        let order: Vec<u32> = state
            .agents_in_order()
            .iter()
            .filter(|entry| MachineId::of(entry.id()) == local::THIS)
            .map(|entry| entry.id().get())
            .collect();

        assert_eq!(order, SIDEBAR_ORDER);
    }

    #[test]
    fn the_changed_file_undoes_to_its_original() {
        let state = state(&label());
        let entry = &state.agents[&AgentId::new(1)];
        let request = Request::AgentReadFile(ReadFileParams {
            agent: entry.id(),
            path: PathBuf::from(ERROR_FILE),
            ignored: IgnoredSearch::Quick,
            origin: PathOrigin::Text,
        });

        let Ok(ResponseBody::File { text, edits, .. }) = answer(&state, &request) else {
            panic!("the demo answers with the file");
        };
        let edits: Vec<&FileEdit> = edits.iter().flatten().collect();

        assert_eq!(
            file_edits::original_text(&text, &edits).as_deref(),
            Some(ERROR_BEFORE)
        );
    }

    #[test]
    fn the_changelog_undoes_to_its_unreleased_heading() {
        let state = state(&label());
        let request = Request::AgentReadFile(ReadFileParams {
            agent: AgentId::new(QUESTION_AGENT),
            path: PathBuf::from(CHANGELOG_FILE),
            ignored: IgnoredSearch::Quick,
            origin: PathOrigin::Text,
        });

        let Ok(ResponseBody::File { text, edits, .. }) = answer(&state, &request) else {
            panic!("the demo answers with the file");
        };
        let edits: Vec<&FileEdit> = edits.iter().flatten().collect();

        assert_eq!(edits.len(), 1);
        assert_eq!(
            file_edits::original_text(&text, &edits),
            Some(CHANGELOG_TEXT.replacen(CHANGELOG_HEADING_AFTER, CHANGELOG_HEADING_BEFORE, 1))
        );
    }

    #[test]
    fn a_server_shows_its_own_agents_in_order() {
        let state = state(&label());

        let server = state.machines.get(SERVER).unwrap();
        let titles: Vec<&str> = state
            .agents_in_order()
            .into_iter()
            .filter(|entry| MachineId::of(entry.id()) == SERVER)
            // A run agent's title ends with its day.
            .map(|entry| entry.summary.title.split(", ").next().unwrap_or_default())
            .collect();

        assert!(server.is_connected());
        assert_eq!(server.daemon.machine, SERVER_HOST);
        assert_eq!(
            titles,
            [
                "Migrate the invoices",
                "Find the slow invoice query",
                "Watch the invoice errors",
                "Deps update",
                "Deps update",
            ]
        );
    }

    #[test]
    fn the_draft_quotes_each_passage_of_the_answers_with_its_comment() {
        let drafts = drafts();

        let draft = drafts.draft(AgentId::new(1)).unwrap();
        let shown: Vec<(ItemId, Option<&str>, &str)> = draft
            .quotes
            .iter()
            .zip(DEMO_QUOTES)
            .map(|(quote, demo)| {
                let anchor = quote.passage.anchor;
                let quoted = demo.answer.get(
                    anchor.start.byte_offset(demo.answer)..anchor.end.byte_offset(demo.answer),
                );
                (anchor.item, quoted, quote.comment.as_str())
            })
            .collect();
        let expected: Vec<(ItemId, Option<&str>, &str)> = DEMO_QUOTES
            .iter()
            .map(|demo| (ItemId::new(demo.item), Some(demo.passage), demo.comment))
            .collect();

        assert_eq!(draft.quotes.len(), DEMO_QUOTES.len());
        assert_eq!(shown, expected);
        assert!(
            draft
                .quotes
                .iter()
                .all(|quote| quote.placement == CommentPlacement::Beside)
        );
        assert!(drafts.quote_editor.is_none());
    }

    #[test]
    fn the_server_answers_with_its_own_sessions_folders_profiles_and_no_files() {
        let state = state(&label());
        let ask = |request: Request| answer_from(&state, SERVER, &request);
        let agent = SERVER.app_agent(AgentId::new(1));

        let sessions = ask(Request::SessionsList);
        let folders = ask(Request::FoldersList(FoldersListParams {
            path: PathBuf::from("/home/dev/"),
        }));
        let profiles = ask(Request::ProfilesList);
        let file = ask(Request::AgentReadFile(ReadFileParams {
            agent,
            path: PathBuf::from(SERVER_FOLDER).join("README.md"),
            ignored: IgnoredSearch::Quick,
            origin: PathOrigin::Text,
        }));

        assert!(
            matches!(sessions, Ok(ResponseBody::Sessions { sessions, .. }) if sessions.is_empty())
        );
        let Ok(ResponseBody::Directory(listing)) = folders else {
            panic!("a listing, not {folders:?}");
        };
        let names: Vec<String> = listing
            .entries
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["services"]);
        let Ok(ResponseBody::Profiles { profiles, .. }) = profiles else {
            panic!("the profiles, not {profiles:?}");
        };
        assert_eq!(profiles.len(), 1);
        assert!(file.is_err());
    }

    #[test]
    fn a_server_shows_no_agent_of_this_computer_in_its_load() {
        let state = state(&label());

        let load = answer_from(&state, SERVER, &Request::MachineLoad);

        let Ok(ResponseBody::MachineLoad(load)) = load else {
            panic!("the load, not {load:?}");
        };
        assert!(load.agents.is_empty());
    }

    #[test]
    fn a_machine_without_agents_still_lists_its_home() {
        let state = state(&label());
        let empty = MachineId::new(2);
        let names = |path: &str| {
            let listed = answer_from(
                &state,
                empty,
                &Request::FoldersList(FoldersListParams {
                    path: PathBuf::from(path),
                }),
            );
            let Ok(ResponseBody::Directory(listing)) = listed else {
                panic!("a listing of {path}, not {listed:?}");
            };
            listing
                .entries
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<String>>()
        };

        assert_eq!(names("/"), ["home"]);
        assert_eq!(names("/home"), ["dev"]);
    }

    #[test]
    fn no_two_agents_share_a_session() {
        let state = state(&label());

        let sessions: BTreeSet<&SessionId> = state
            .agents
            .values()
            .filter_map(|entry| entry.summary.session.as_ref())
            .collect();

        assert_eq!(sessions.len(), state.agents.len());
    }

    #[test]
    fn the_machines_scene_needs_the_demo_and_takes_its_name() {
        let scene = |list: &[&str]| {
            let arguments: Vec<String> = list.iter().map(|&argument| argument.to_owned()).collect();
            machines_scene(&arguments)
        };
        let names: Vec<&str> = MachinesScene::VARIANTS
            .iter()
            .map(|&scene| scene.into())
            .collect();

        assert_eq!(
            names,
            [
                "alone",
                "trouble",
                "cloud",
                "other-build",
                "local-down",
                "local-connecting",
                "local-no-daemon",
                "setup-offer",
                "setup-installing",
                "setup-installed",
                "setup-installed-alone",
                "setup-cannot",
                "setup-failed",
                "server-stopped",
            ]
        );
        assert_eq!(
            scene(&[DEMO_FLAG, MACHINES_FLAG, "trouble"]),
            Some(MachinesScene::Trouble)
        );
        assert_eq!(scene(&[MACHINES_FLAG, "trouble"]), None);
        assert_eq!(scene(&[DEMO_FLAG, MACHINES_FLAG]), None);
    }

    #[test]
    fn the_app_update_screens_need_the_demo_and_take_their_names() {
        let screen = |list: &[&str]| {
            let arguments: Vec<String> = list.iter().map(|&argument| argument.to_owned()).collect();
            app_update_screen(&arguments)
        };
        let names: Vec<&str> = AppUpdateScreen::VARIANTS
            .iter()
            .map(|&screen| screen.into())
            .collect();

        assert_eq!(
            names,
            [
                "offer",
                "downloading",
                "ready",
                "failed",
                "deb",
                "rpm",
                "tarball",
                "nix",
                "source"
            ]
        );
        assert_eq!(
            screen(&[DEMO_FLAG, APP_UPDATE_FLAG, "ready"]),
            Some(AppUpdateScreen::Ready)
        );
        assert_eq!(screen(&[APP_UPDATE_FLAG, "ready"]), None);
        assert_eq!(screen(&[DEMO_FLAG, APP_UPDATE_FLAG]), None);
    }

    #[test]
    fn each_app_update_screen_opens_its_card_with_the_note() {
        for &screen in AppUpdateScreen::VARIANTS {
            let mut desktop = super::desktop();

            show_app_update(&mut desktop, screen);

            assert_eq!(desktop.dialog, Some(DesktopDialog::AppUpdate), "{screen:?}");
            assert!(app_update::notice(&desktop).is_some(), "{screen:?}");
            let release = app_update::offered(&desktop).unwrap();
            assert!(release.windows_assets().is_some(), "{screen:?}");
            assert!(desktop.app_update.demo);
        }
    }

    #[test]
    fn cancel_ends_the_downloading_screens_run() {
        let mut desktop = super::desktop();
        show_app_update(&mut desktop, AppUpdateScreen::Downloading);

        app_update::cancel(&mut desktop);

        assert_eq!(desktop.app_update.run, None);
        assert!(!app_update::is_stopping(&desktop));
    }

    #[test]
    fn the_local_scene_needs_the_demo_and_only_its_read_only_config_refuses() {
        let scene = |list: &[&str]| {
            let arguments: Vec<String> = list.iter().map(|&argument| argument.to_owned()).collect();
            local_scene(&arguments)
        };
        let names: Vec<&str> = LocalScene::VARIANTS
            .iter()
            .map(|&scene| scene.into())
            .collect();

        assert_eq!(names, ["unix", "read-only", "first-start"]);
        assert_eq!(
            scene(&[DEMO_FLAG, LOCAL_FLAG, "read-only"]),
            Some(LocalScene::ReadOnly)
        );
        assert_eq!(scene(&[LOCAL_FLAG, "unix"]), None);
        assert_eq!(save_local(Some(LocalScene::Unix)), Ok(()));
        assert_eq!(save_local(Some(LocalScene::FirstStart)), Ok(()));
        assert_eq!(save_local(None), Ok(()));
        assert_eq!(
            save_local(Some(LocalScene::ReadOnly)),
            Err(READ_ONLY_CONFIG.to_owned())
        );
    }

    #[test]
    fn only_the_first_start_ticks_the_questions_box() {
        let ticked = |scene| {
            let mut state = state(&ReachLabel::socket());
            let mut desktop = desktop();
            show_machines(&mut state, &mut desktop, MachinesScene::LocalNoDaemon);
            show_local(&mut desktop.local, scene);
            no_daemon::every_time(&desktop.local)
        };

        assert!(ticked(LocalScene::FirstStart));
        assert!(!ticked(LocalScene::Unix));
        assert!(!ticked(LocalScene::ReadOnly));
    }

    #[test]
    fn the_trouble_scene_adds_a_server_that_does_not_answer_and_an_older_one() {
        let mut state = state(&ReachLabel::in_app());

        show_machines(&mut state, &mut desktop(), MachinesScene::Trouble);

        let lines: Vec<&str> = [DOWN_SERVER, OLDER_SERVER]
            .into_iter()
            .filter_map(|machine| state.machines.get(machine))
            .filter_map(|known| cockpit_app::state::machine_status::status(known).line)
            .map(|line| line.text)
            .collect();
        assert_eq!(lines, ["Not connected.", "Runs an older version."]);
    }

    #[test]
    fn the_cloud_scene_merges_the_older_machines_in_the_strip_and_leaves_the_stopped_one_out() {
        let mut state = state(&ReachLabel::in_app());
        state.prefs.sidebar.group_by = GroupBy::Project;

        show_machines(&mut state, &mut desktop(), MachinesScene::Cloud);

        let lines: Vec<(String, &str)> =
            cockpit_app::state::machine_status::strip_lines(&state, |_, known| {
                cockpit_app::state::machine_status::status(known)
            })
            .into_iter()
            .map(|strip| (strip.name(), strip.line.text))
            .collect();
        assert_eq!(
            lines,
            [
                ("gpu-box".to_owned(), "Not connected."),
                ("3 machines".to_owned(), "Older version."),
                ("q9t4p".to_owned(), "Installing yetack"),
            ]
        );
    }

    #[test]
    fn the_other_build_scene_runs_the_apps_release_from_another_commit_on_the_server() {
        let mut state = state(&ReachLabel::in_app());
        state.app_build.commit = Some(BuildCommit::new(UPDATE_COMMIT.to_owned()));

        show_machines(&mut state, &mut desktop(), MachinesScene::OtherBuild);

        let line = state
            .machines
            .get(SERVER)
            .and_then(|known| cockpit_app::state::machine_status::status(known).line)
            .map(|line| line.text);
        assert_eq!(line, Some("Runs another build."));
    }

    #[test]
    fn the_showcase_needs_the_demo_and_takes_a_scene_by_name() {
        let scene = |list: &[&str]| {
            let arguments: Vec<String> = list.iter().map(|&argument| argument.to_owned()).collect();
            showcase_scene(&arguments)
        };
        let names: Vec<&str> = Scene::VARIANTS.iter().map(|&scene| scene.into()).collect();

        assert_eq!(names, ["main", "machines", "machine_list", "tasks"]);
        assert_eq!(scene(&[DEMO_FLAG, SHOWCASE_FLAG]), Some(Scene::Main));
        assert_eq!(
            scene(&[DEMO_FLAG, SHOWCASE_FLAG, "machines"]),
            Some(Scene::Machines)
        );
        assert_eq!(
            scene(&[SHOWCASE_FLAG, DEMO_FLAG]),
            Some(Scene::Main),
            "the demo's flag may come after"
        );
        assert_eq!(scene(&[DEMO_FLAG, SHOWCASE_FLAG, "gallery"]), None);
        assert_eq!(scene(&[SHOWCASE_FLAG, "machines"]), None);
    }

    #[test]
    fn the_main_scene_groups_by_project_then_machine_and_shows_a_terminal() {
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::Main);

        let agent = AgentId::new(TERMINAL_AGENT);
        assert_eq!(state.ui.selected, Some(agent));
        assert_eq!(state.prefs.sidebar.group_by, GroupBy::Project);
        assert_eq!(state.prefs.sidebar.project_split, ProjectSplit::ByMachine);
        assert!(cockpit_app::state::terminals::pane_open(&state));
        let entry = &state.agents[&agent];
        assert!(
            entry
                .transcript
                .items()
                .all(|item| !matches!(item.body, ItemBody::Approval(_))),
            "an agent in auto mode makes no request"
        );
        assert_eq!(entry.waiting_prompts().len(), 1);
        let shown: Vec<(String, usize)> = projects::shown_projects(&state)
            .iter()
            .map(|key| {
                assert!(matches!(key, ProjectKey::Kept(_)), "{key} is kept");
                let agents = state
                    .agents
                    .values()
                    .filter(|entry| projects::project_of(&state, entry) == *key)
                    .count();
                (projects::look(&state, key).name, agents)
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Calc parser".to_owned(), 4),
                ("Billing".to_owned(), 6),
                ("Ranking".to_owned(), 2)
            ]
        );
        assert!(prefs::is_sidebar_width(SHOWCASE_SIDEBAR_WIDTH));
    }

    #[test]
    fn the_machines_scene_shows_the_question_agent_with_its_files_and_the_load() {
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::Machines);

        let agent = AgentId::new(QUESTION_AGENT);
        assert_eq!(state.ui.selected, Some(agent));
        assert_eq!(state.prefs.sidebar.group_by, GroupBy::Machine);
        assert!(file_tree::pane_open(&state, agent));
        assert_eq!(
            state
                .ui
                .file_view(agent)
                .map(|view| (view.path.clone(), view.mode)),
            Some((PathBuf::from(CHANGELOG_FILE), ViewMode::Preview))
        );
        assert!(prefs::is_sidebar_width(SHOWCASE_SIDEBAR_WIDTH));
        assert_eq!(
            state.ui.popover,
            Some(Popover::Load),
            "the machine's load shows"
        );
    }

    #[test]
    fn the_machine_list_scene_opens_the_machines_page_with_a_source_of_four_machines() {
        use cockpit_app::state::machine_sources;
        use cockpit_app::state::pages::PageKey;
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::MachineList);

        assert!(state.ui.pages.contains(&PageKey::Machines));
        let cards = machine_sources::cards(&state);
        let [card] = cards.as_slice() else {
            panic!("expected one source, got {cards:?}");
        };
        assert_eq!(
            (card.machines.len(), card.connected, card.not_running),
            (4, 3, 1)
        );
        assert!(card.listed_at.is_some(), "the source says when it listed");
    }

    #[test]
    fn the_tasks_scene_shows_the_agent_a_task_sends_to_its_page_and_the_scheduled_list() {
        use cockpit_app::state::pages::{PageKey, TaskTab};
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::Tasks);

        let agent = SERVER.app_agent(AgentId::new(tasks::TRIAGE_AGENT));
        assert_eq!(state.ui.selected, Some(agent));
        assert_eq!(state.ui.popover, Some(Popover::Scheduled));
        let key = TaskKey {
            machine: SERVER,
            task: TaskId::new(tasks::TRIAGE_TASK),
        };
        assert!(state.ui.pages.contains(&PageKey::Task(TaskTab::Saved(key))));
    }

    /// `PathBuf::join` writes a backslash on Windows, and a folder written so matches none of
    /// the tree's: its files never show.
    #[test]
    fn the_machines_scene_opens_its_folders_by_their_unix_paths() {
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::Machines);

        let mut expanded: Vec<String> = state.agents[&AgentId::new(QUESTION_AGENT)]
            .tree
            .expanded
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        expanded.sort();
        assert_eq!(
            expanded,
            ["docs", "src", "tests"].map(|folder| format!("{PARSER_FOLDER}/{folder}"))
        );
    }

    #[test]
    fn the_showcase_waits_on_one_agent_per_machine_with_two_profiles() {
        let mut state = state(&label());

        showcase(&mut state, &mut Drafts::default(), Scene::Machines);

        let waiting_on = |machine: MachineId| {
            state
                .agents
                .values()
                .filter(|entry| MachineId::of(entry.id()) == machine)
                .filter(|entry| entry.summary.status == AgentStatus::NeedsYou)
                .count()
        };
        let titles_start_with_a_letter = state.agents.values().all(|entry| {
            entry
                .summary
                .title
                .starts_with(|character: char| character.is_alphanumeric())
        });
        let no_two_sessions: BTreeSet<&SessionId> = state
            .agents
            .values()
            .filter_map(|entry| entry.summary.session.as_ref())
            .collect();
        assert_eq!(waiting_on(local::THIS), 1);
        assert_eq!(waiting_on(SERVER), 1);
        assert_eq!(state.machines.len(), 3);
        assert_eq!(local::this(&state).profiles.len(), 2);
        assert!(titles_start_with_a_letter);
        assert_eq!(no_two_sessions.len(), state.agents.len());
        assert!(
            state.agents.contains_key(&AgentId::new(1)),
            "the showcase keeps agent 1, which the demo selects and its draft quotes"
        );
    }
}
