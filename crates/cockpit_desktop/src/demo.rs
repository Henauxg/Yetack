//! `--demo`: the window filled with made-up agents and no daemon, to look at the interface. The
//! requests that read data are answered from the sample; the others do nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::machine_config::{
    InstallChoice, MachineConfig, MachineSourceConfig, UpdateChoice,
};
use cockpit_app::path_style::PathStyle;
use cockpit_app::prefs::{CommentPlacement, Dock, GroupBy, ProjectRule, ProjectSplit};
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
use cockpit_app::state::projects::{self, ProjectKey};
use cockpit_app::state::reload::Reload;
use cockpit_app::state::server_setup::{
    self, InstallReport, InstallStep, ServerSetup, SetupRun, SetupStage,
};
use cockpit_app::state::update_offer::{self, GapKind, ProgramBuild, VersionGap};
use cockpit_app::state::update_plan::{
    CarriedDaemons, DaemonSource, SendProgress, ServerPlan, ServicePlan, UpdatePlan, UpdateStep,
};
use cockpit_app::state::{
    AgentEntry, AppState, Block, ConnectionState, Drafts, Loadable, MachineState, Popover,
    Utf16Offset, ViewMode, actions, claude_code_version, file_edits, machines, quotes, resume,
    sending, source_stop, terminals,
};
use cockpit_client::RequestError;
use cockpit_protocol::{
    Account, AccountId, AccountState, AgentDetails, AgentHistory, AgentId, AgentLoad, AgentStatus,
    AgentSummary, Answer, AnswerState, Approval, ApprovalAnswer, ApprovalDecision, AskedQuestion,
    BackgroundTask, BackgroundTaskId, BackgroundTaskKind, BackgroundTaskStatus, Base64, BlameRun,
    BranchState, BuildCommit, ChangedFile, CheckoutKind, CheckoutState, ClaudeCodeVersion,
    ClaudeDefaults, ClaudeLoad, ClaudeRoute, ClaudeSessionId, CommandChanges, CommandKind,
    CommandLoad, Commit, CommitHash, CommitTexts, Completeness, ContextCategory, ContextUsage,
    ConversationSize, Cores, CostUsd, CredentialSource, DaemonId, DirEntry, DirListing, EditTexts,
    Effort, EffortSource, EntryKind, EntryLink, EnvironmentCredentials, ErrorBody, ErrorCode,
    FileChange, FileEdit, FileStatus, GitBlame, GitCommitFile, GitFile, GitIgnore, GitStatus,
    HistoryPage, IgnoredSearch, IgnoredSearched, Image, ImageMediaType, ItemBody, ItemId,
    LineCounts as GitLineCounts, LoadAverage, LoadHistory, LogEntry, MachineLoad,
    MachineTerminalInfo, Mark, McpScope, McpServer, McpServerStatus, McpTool, McpTransport,
    NOT_SERVING_HINT, Notes, NoticeKind, OlderItems, OnRemote, PROTOCOL_VERSION, PastSession,
    PendingId, PermissionMode, Plan, PlanUsage, Position, ProcessId, Prompt, PromptId, Question,
    QuestionAnswer, QuestionOption, RateLimitStatus, ReleaseVersion, Remote, Repository, Request,
    ResourceUse, ResponseBody, ScheduledPrompt, ScheduledPromptId, Selection, SendTrigger,
    ServerLoad, ServerPoint, SessionUse, ShellChoice, SignIn, SignInWait, SlashCommand,
    SpeechHintsFile, Subagent, SubagentRun, SubagentStatus, SubagentToolCall, TaskListItem,
    TaskProgress, TaskStatus, TerminalChange, TerminalId, TerminalInfo, TerminalOwner,
    TerminalUpdate, Timestamp, TokenUsage, ToolCall, ToolCallStatus, TranscriptItem, TurnEnd,
    TurnOutcome, Upstream, UsageWindow, UserMessage, WaitingPrompt, WaitingState, WindowUsage,
    is_pdf_name,
};
use dioxus::prelude::{Signal, WritableExt};
use serde_json::Value;
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::app_update::{self, APP_VERSION, AppStep, InstallKind, Release, ReleaseAsset};
use crate::config::DaemonConfig;
use crate::desktop_state::DesktopState;
use crate::local::LocalDaemon;
use crate::no_daemon::{self, Absence};
use crate::reach_label::ReachLabel;
use crate::self_update::CheckFileError;
use crate::{command_line, local, ui, voice_hints};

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
    /// The update of a server's daemon under way.
    Update,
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
/// The agent that asks which changes go in the release notes.
const QUESTION_AGENT: u32 = 2;
/// The agent that waits for an approval, which the showcase moves to the server.
const APPROVAL_AGENT: u32 = 3;
/// The agent that waits for its plan to be approved.
const PLAN_AGENT: u32 = 4;
/// The agent that finished its benchmark while the user looked elsewhere.
const BENCHMARK_AGENT: u32 = 5;
/// A subagent the selected agent runs in the background, which the showcase leaves out.
const FUZZ_TASK: &str = "Write fuzz inputs with unicode";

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

const PARSER_FOLDER: &str = "/home/dev/projects/calc-parser";
/// The files git ignores in the parser's folder, as a full search counts them.
const DEMO_IGNORED_FILES: u32 = 1_284;
/// A file in a folder git ignores, which a link by name opens.
const DEMO_IGNORED_FILE: &str = ".scratch/bench-notes.md";
const DEMO_IGNORED_TEXT: &str = "Parse times on the large sample, before and after the cache.\n";
const SERVICE_FOLDER: &str = "/home/dev/projects/calc-service";
const PLATFORM_FOLDER: &str = "/home/dev/projects/acme-platform";
const STREAM_FOLDER: &str = "/home/dev/projects/calc-stream";
/// The exited agent's folder, gone as after a rename: its Resume is refused until it moves.
const GONE_FOLDER: &str = "/home/dev/projects/legacy-db";

/// The agent whose conversation grows while the demo runs, to try the chat's scrolling. Its
/// conversation is long, and it loads when the agent first opens, as a daemon's would.
const LIVE_AGENT: u32 = 7;

/// How long the demo's running tool calls have run when the window opens.
const RUNNING_CALLS_FOR: Duration = Duration::from_secs(48);
/// A second Claude account, which the service's agents and the platform's past sessions use.
const WORK_ACCOUNT: u32 = 1;
/// The agents of the work account.
const WORK_AGENTS: [u32; 2] = [PLAN_AGENT, BENCHMARK_AGENT];
/// An account that bills the daemon's API key, which the map's agent uses.
const LAB_ACCOUNT: u32 = 2;
/// An account no one signed in to yet, whose agent waits for the sign-in.
const CLIENT_ACCOUNT: u32 = 3;
const SIGN_IN_AGENT: u32 = 9;
const SIGN_IN_FOLDER: &str = "/home/dev/projects/billing";

/// The screenshot of the failing test, in a message of the selected agent.
const FAILING_TEST_PNG: &[u8] = include_bytes!("../assets/demo-failing-test.png");

/// A one-page PDF in the parser's folder, written by hand in plain ASCII.
const GRAMMAR_PDF: &str = include_str!("../assets/demo-grammar.pdf");

/// The second machine: a server with agents of its own.
const SERVER: MachineId = MachineId::new(1);
const SERVER_HOST: &str = "devbox";
const SERVER_FOLDER: &str = "/home/dev/services/invoices";

/// The selected agent's explanation of the failing test, and its last answer.
const COUNT_ITEM: u32 = 15;
const COUNT_ANSWER: &str = "The test expects the column to count from 1, and the lexer counts from 0. See `tests/columns.rs:6`. I am fixing the lexer.";
const LOOKUP_ITEM: u32 = 20;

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

/// The live agent's entries: the older page that "Load older messages" brings, the first page,
/// then the live ones, one id per tick.
const LIVE_OLDER_FIRST_ID: u32 = 60;
const LIVE_PAGE_FIRST_ID: u32 = 100;
const LIVE_PAGE_LAST_ID: u32 = 239;
const LIVE_TICK_FIRST_ID: u32 = 1000;

/// Names the number of entries the demo adds to two agents, to check how the chat copes with a
/// long morning of work.
const DEMO_FILL_VARIABLE: &str = "YETACK_DEMO_FILL";
/// The first id of those entries, after every other demo entry.
const FILL_FIRST_ID: u32 = 10_000;

/// Other git worktrees of the parser, beside its folder, where the parser agent also edited files.
const PARSER_COLUMNS_WORKTREE: &str =
    "/home/dev/projects/calc-parser_GH42Q-report-the-column-of-every-unexpected-token";
const PARSER_BENCH_WORKTREE: &str = "/home/dev/projects/calc-parser_benchmarks-for-large-inputs";

/// Files of the columns worktree: one the agent changed, one it only read, and a name the parser's
/// own folder has too.
const TOKEN_FILE: &str = "crates/calc-lexer/src/tokens/unexpected_token.rs";
const POSITION_FILE: &str = "crates/calc-lexer/src/position.rs";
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

/// Plain `name:line` references, which the daemon looks up: a file the agent read, one it
/// changed, a name two files share, and one that matches nothing.
const LOOKUP_ANSWER: &str = "In the columns worktree, the column math is in position.rs:12-20 and the token type in unexpected_token.rs:4. Both crates re-export it from lib.rs:4. The old cache.rs:10 is gone.";

/// How long the working agent's turn has run when the demo starts.
const TURN_ELAPSED: Duration = Duration::from_secs(4 * 60 + 12);

const ERROR_FILE: &str = "src/error.rs";
const TEST_FILE: &str = "tests/columns.rs";
const LEXER_FILE: &str = "src/lexer.rs";
const NOTES_FILE: &str = "AGENTS.md";

const ERROR_AFTER: &str = "/// A parse error, with where it happened.
pub struct ParseError {
    pub line: u32,
    /// Counted from 1, as editors show it.
    pub column: u32,
    pub message: String,
}
";

const TEST_TEXT: &str = "use calc_parser::parse;

#[test]
fn an_unexpected_token_reports_its_column() {
    let error = parse(\"1 + * 2\").unwrap_err();
    assert_eq!(error.column, 5);
    assert_eq!(error.message, \"unexpected `*`\");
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

const LEXER_LINE_BEFORE: &str = "        tokens.push(Token { kind: TokenKind::from_char(character), line, column: column - 1, offset, text: input[offset..offset + character.len_utf8()].to_owned() });\n";

const LEXER_LINE_AFTER: &str = "        tokens.push(Token { kind: TokenKind::from_char(character), line, column, offset, text: input[offset..offset + character.len_utf8()].to_owned() });\n";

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

/// The release notes agent's file, which it reads and then edits: its heading names the version.
const CHANGELOG_FILE: &str = "CHANGELOG.md";

const CHANGELOG_HEADING_BEFORE: &str = "## Unreleased\n";

const CHANGELOG_HEADING_AFTER: &str =
    "## 0.4.0\n\nThe columns release: every error says where it is.\n";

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

/// How long ago a working agent of the demo last wrote, which its Working line says.
const DEMO_QUIET_SECONDS: u64 = 57;

/// The parser agent's running command, and its call, which the command's task names.
const PARSER_TESTS_COMMAND: &str = "cargo test parser";
const PARSER_TESTS_CALL: u32 = 23;
/// The body of a report another session sent the selected agent.
const PEER_REPORT: &str = "The columns worktree builds, and its 31 lexer tests pass.\n\n\
    - `unexpected_token.rs` counts columns from 1.\n\
    - Nothing is committed there yet.";

/// Markdown links to files of the agent's folder: relative, at a line, and absolute.
const FIX_ANSWER: &str = "Fixed in [the lexer](src/lexer.rs#L17): columns now count from 1, as [AGENTS.md](AGENTS.md) asks. The [error type](/home/dev/projects/calc-parser/src/error.rs) stays as it is. Running the tests again.";

const FAILED_TEST_OUTPUT: &str = "running 4 tests
test lexer::tests::counts_lines ... ok
test parser::tests::parses_a_sum ... ok
test parser::tests::reports_the_line ... ok
test an_unexpected_token_reports_its_column ... FAILED

failures:

---- an_unexpected_token_reports_its_column stdout ----
assertion `left == right` failed
  left: 4
 right: 5

test result: FAILED. 3 passed; 1 failed; 0 ignored";

const FINDINGS: &str = "### What the subagent found

The parser builds every error at `src/error.rs:2`. The lexer already counts the column of each token.

| Place | What it does |
| --- | --- |
| `src/error.rs:2` | Declares the error |
| `tests/columns.rs:4` | New: checks the column |

- The column is a `u32` on `Token`.
- No new dependency is needed.";

/// A command as long as the ones agents write against a database: a few lines, some of them
/// very long.
const MEDIANS_COMMAND: &str = r#"psql "$CI_DATABASE_URL" --no-psqlrc --tuples-only --no-align --field-separator '|' --command "SELECT b.case_name, r.branch, percentile_cont(0.5) WITHIN GROUP (ORDER BY b.nanoseconds) AS median_ns, count(*) AS samples FROM bench_results b JOIN ci_runs r ON r.id = b.run_id WHERE r.finished_at > now() - interval '7 days' AND r.project = 'calc-service' GROUP BY b.case_name, r.branch ORDER BY median_ns DESC" \
  | jq --raw-input --slurp 'split("\n") | map(select(length > 0) | split("|")) | map({case: .[0], branch: .[1], median_ms: ((.[2] | tonumber) / 1000000), samples: (.[3] | tonumber)})' \
  > bench-medians.json
jq --arg branch main '[.[] | select(.branch == $branch)] | sort_by(-.median_ms) | .[:3]' bench-medians.json > main-medians.json
jq --arg branch cache-layer '[.[] | select(.branch == $branch)] | sort_by(-.median_ms) | .[:3]' bench-medians.json > branch-medians.json
curl --silent --fail --request POST "https://ci.example.com/api/v2/annotations" --header "Content-Type: application/json" --data '{"project": "calc-service", "kind": "benchmark-comparison", "window": "7d", "baseline": "main", "candidate": "cache-layer"}'
jq --slurp '[.[0], .[1]] | transpose | map({case: .[0].case, main_ms: .[0].median_ms, branch_ms: .[1].median_ms, change_percent: (((.[1].median_ms / .[0].median_ms) - 1) * 100 | round)})' main-medians.json branch-medians.json"#;

const MEDIANS_OUTPUT: &str = r#"{"annotation": {"id": 4812, "project": "calc-service", "kind": "benchmark-comparison", "created_at": "2026-03-02T10:14:07Z"}}
[
  {
    "case": "deep_nesting",
    "main_ms": 2.61,
    "branch_ms": 2.41,
    "change_percent": -8
  },
  {
    "case": "long_sum",
    "main_ms": 1.08,
    "branch_ms": 1.1,
    "change_percent": 2
  },
  {
    "case": "many_parentheses",
    "main_ms": 0.93,
    "branch_ms": 0.9,
    "change_percent": -3
  }
]"#;

/// The instructions Claude Code adds after a `Skill` call loads the skill.
const BENCH_COMPARE_SKILL: &str = "# /bench-compare — compare two benchmark runs

Compare the medians of two saved runs, and say whether the difference is noise.

## Steps

1. Save a baseline on `main` with `cargo bench -- --save-baseline main`.
2. Run the branch against it with `cargo bench -- --baseline main`.
3. Report each case whose median moved by more than its noise threshold.

## Rules

- Never compare runs from two machines.
- Quote the medians, not the means.
";

const BENCHMARK_ANSWER: &str = "The benchmark runs in CI now. The slowest cases, against `main`:

| Case | `main` | This branch | Change | Samples | Slowest input |
| --- | --- | --- | --- | --- | --- |
| deep_nesting | 2.61 ms | 2.41 ms | -7.7% | 100 | `((((((((((1+2)*3)-4)/5)+6)*7)-8)/9)+10)*11)-12` |
| long_sum | 1.08 ms | 1.10 ms | +1.9% | 100 | `1+2+3+4+5+6+7+8+9+10+11+12+13+14+15+16+17+18+19+20` |
| many_parentheses | 0.93 ms | 0.90 ms | -3.2% | 100 | `((((((((((((((((((((1))))))))))))))))))))` |

To compare two runs by hand:

```bash
# Run both versions and keep the medians
cargo bench --bench eval -- --save-baseline before
git switch cache-layer
cargo bench --bench eval -- --baseline before
```

The CI job fails when a case gets **10%** slower than on `main`.

![The last run's chart](/home/dev/projects/calc-parser/target/criterion/report.png)

The CI run is at https://ci.example.org/calc-parser/runs/812.";

/// A long request, which the chat folds to its first lines.
const MIGRATION_REQUEST: &str = "Write the migration that adds the archive table.

The table keeps the orders closed for more than a year:

- `id`, the order's id, as the primary key.
- `closed_at`, a timestamp, indexed.
- `payload`, the order as JSON.

Move the rows in batches of 1000, so that the lock on `orders` stays short. Keep the old rows until the copy is checked, then delete them in a second migration.

The migration must run on the staging copy first. Write down how long it takes there, and the size of both tables before and after.

Add a down migration that moves the rows back, and a test that runs both ways on a small sample.";

const TICKETS_OUTPUT: &str = "#41 Errors point at the wrong column (open, label: errors)
#57 Column is off by one after a tab (open, label: errors)";

const PLAN_TEXT: &str = "## Add a result cache

1. Add a `Cache` type in `src/cache.rs`, keyed by the normalized expression.
2. Look the expression up before evaluating it in `src/server.rs`.
3. Drop entries older than ten minutes.
4. Add a test that evaluates the same expression twice.";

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
                    user("Train the ranking model on last week's clicks."),
                    text("Training runs on both GPUs."),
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
                    user("Why does the data loader use only one core?"),
                    text("It reads the shards one at a time."),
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
        .push(SourceState::new(MachineSourceConfig {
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
        }));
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
            user("Move the billing tables to the new schema."),
            text("The migration runs, and the tests check it."),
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
    let agents = [
        parser_agent(now),
        question_agent(now),
        approval_agent(now),
        plan_agent(now),
        benchmark_agent(now),
        exited_agent(now),
        live_agent(now),
        map_agent(now),
        sign_in_agent(now),
    ];
    // `YETACK_DEMO_FILL=2000` gives the parser agent and the invoice export agent that many more
    // entries, as a morning of work leaves agents in the app: a check of how the chat copes.
    let fill: u32 = std::env::var(DEMO_FILL_VARIABLE)
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    for mut sample in agents {
        if [1, SIGN_IN_AGENT].contains(&sample.summary.id.get()) {
            sample
                .items
                .extend((FILL_FIRST_ID..FILL_FIRST_ID.saturating_add(fill)).map(filled_entry));
        }
        date_messages(&mut sample.items, now);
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
        entry.commands = commands();
        state.agents.insert(entry.id(), entry);
    }
    // The bottom agent first: positions grow towards the top.
    for (step, id) in (1_u32..).zip(SIDEBAR_ORDER.into_iter().rev()) {
        if let Some(entry) = state.agents.get_mut(&AgentId::new(id)) {
            entry.summary.position = Position::new(step * POSITION_STEP);
        }
    }
    let agent_accounts = WORK_AGENTS
        .map(|agent| (agent, WORK_ACCOUNT))
        .into_iter()
        .chain([(MAP_AGENT, LAB_ACCOUNT), (SIGN_IN_AGENT, CLIENT_ACCOUNT)]);
    for (agent, account) in agent_accounts {
        if let Some(entry) = state.agents.get_mut(&AgentId::new(agent)) {
            entry.summary.account = AccountId::new(account);
        }
    }
    local::this_mut(&mut state).plan_usage = plan_usage(now);
    local::this_mut(&mut state).accounts = accounts();
    local::this_mut(&mut state).other_plan_usage =
        BTreeMap::from([(AccountId::new(WORK_ACCOUNT), work_plan_usage(now))]);
    if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
        let prompt = scheduled_prompt(
            now,
            1,
            "Open a pull request for the column fix once the tests pass.",
            188,
        );
        // Its time came while `claude` could not start: the row says why.
        let failed = ScheduledPrompt {
            at: at(now, 20 * 60),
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
                user("Move the invoices to the new schema, one table at a time."),
                text("I start with `invoice_lines`, which no other service writes to."),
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
                user("The invoice list takes 4 s to load. Find out why."),
                text(
                    "The list sorts on `issued_at`, which has no index. Adding one brings it to 40 ms.",
                ),
            ],
        ),
        (
            parts(
                3,
                "Renew the staging certificates",
                AgentStatus::Idle,
                None,
                Duration::from_secs(5 * 3600),
            ),
            [
                user("Renew the staging certificates before Friday."),
                text("Renewed. They now expire on 9 February."),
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
    server.plan_usage = plan_usage(now);
    server.accounts = accounts().into_iter().take(1).collect();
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
        let mut summary = summary(parts, now);
        // Undo finds a closed agent by its session, which this computer's agents use too.
        summary.session = Some(server_session(machine, summary.id));
        summary.id = machine.app_agent(summary.id);
        summary.position = Position::new(step * POSITION_STEP);
        let mut items: Vec<TranscriptItem> = (1..)
            .zip(bodies)
            .map(|(id, body)| item(id, None, body))
            .collect();
        date_messages(&mut items, now);
        let mut entry = AgentEntry::new(summary);
        entry.transcript.merge_page(HistoryPage {
            items,
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        });
        entry.details = Loadable::Loaded(details());
        entry.commands = commands();
        state.agents.insert(entry.id(), entry);
    }
}

/// The Claude session of a server's agent, which no other machine's agent has.
fn server_session(machine: MachineId, agent: AgentId) -> ClaudeSessionId {
    ClaudeSessionId::new(format!("demo-session-{}-{}", machine.get(), agent.get()))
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

/// Trims the demo for one of the README's pictures: two accounts, one agent waiting on this
/// computer, no emoji in titles, an approval on the server, and a third machine. `scene` then
/// arranges the window.
pub fn showcase(state: &mut AppState, scene: Scene) {
    for agent in SHOWCASE_LEFT_OUT {
        state.agents.remove(&AgentId::new(agent));
    }
    let shown_account =
        |account: &Account| account.id.is_default() || account.id == AccountId::new(WORK_ACCOUNT);
    local::this_mut(state).accounts.retain(shown_account);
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
    let accounts = local::this(state).accounts.clone();
    if let Some(server) = state.machines.get_mut(SERVER) {
        server.accounts = accounts;
    }
    if let Some(entry) = state.agents.get_mut(&SERVER.app_agent(AgentId::new(1))) {
        entry.summary.account = AccountId::new(WORK_ACCOUNT);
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
                user("Train the ranking model on last week's clicks."),
                text(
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
                user("Why does the data loader use only one core?"),
                text(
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
        Scene::Update => show_update(state),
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

/// Leaves out the answered requests, which an agent in auto mode does not make, and the messages
/// still queued, so that one message waits.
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
}

/// The update of gpu-box's daemon under way: the app sent its daemon, the server checked it, and
/// the daemon restarts.
fn show_update(state: &mut AppState) {
    let machine = GPU_SERVER;
    if let Some(server) = state.machines.get_mut(machine) {
        // An older daemon refuses the app, which then sees none of its agents at work.
        server.connection = ConnectionState::Disconnected {
            error: format!("the daemon refused the connection: {REFUSED_FOR_OLDER}"),
            retry_at: Some(Instant::now() + Duration::from_secs(10)),
        };
        server.version_gap = Some(older_gap());
        server.update_plan = Some(sending_plan());
        server.daemon_probe = owned_probe();
    }
    if daemon_update::start(state, machine).is_some() {
        daemon_update::sending(state, machine, all_sent());
        let lines = SENT_OUTPUT
            .iter()
            .take(2)
            .map(|text| OutputLine {
                stream: OutputStream::Stderr,
                text: (*text).to_owned(),
            })
            .collect();
        daemon_update::output(state, machine, lines);
        daemon_update::step_started(state, machine, UpdateStep::Restart);
    }
    daemon_update::open(state, machine);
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
            entry.tree.expanded.insert(in_folder(PARSER_FOLDER, folder));
        }
    }
    // Opens the pane, as the header's files chip does.
    file_tree::toggle_from_changes(state, agent);
    file_tree::set_filter(state, agent, TreeFilter::All);
    actions::open_file(state, agent, in_folder(PARSER_FOLDER, CHANGELOG_FILE), None);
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
        Request::AgentResume(_) => Duration::from_millis(500),
        // The daemon starts a `claude` to ask it.
        Request::ClaudeDefaults(_) => Duration::from_millis(1200),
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
/// reconnected MCP server connects, and the accounts change.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    relocation::apply(state, machine, request);
    tasks::apply(state, machine, request);
    apply_map_request(state, request);
    apply_account_request(state, machine, request);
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
                if let Some(account) = params.account {
                    entry.summary.account = account;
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
                    created_at: at(SystemTime::now(), 0),
                    failed: None,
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
        created_at: at(now, 600),
        failed: None,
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
            sent_at: Some(at(SystemTime::now(), 0)),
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
            sent_at: Some(at(SystemTime::now(), 0)),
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
        Request::AccountsList => Ok(accounts_list(state, machine)),
        Request::AccountsAdd(_) | Request::AccountsChange(_) | Request::AccountsRemove(_) => {
            account_answer(state, machine, request)
        }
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
                commands: commands(),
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
            let page = match params.before {
                None => HistoryPage {
                    items: live_page(),
                    older_items: OlderItems::Exist,
                    ancestors: Vec::new(),
                },
                Some(before) => HistoryPage {
                    items: (LIVE_OLDER_FIRST_ID..before.get())
                        .map(|id| item(id, None, live_entry(id)))
                        .collect(),
                    older_items: OlderItems::None,
                    ancestors: Vec::new(),
                },
            };
            Ok(ResponseBody::History(page))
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
        Request::AccountsList => Ok(accounts_list(state, local::THIS)),
        Request::AccountsAdd(_) | Request::AccountsChange(_) => {
            account_answer(state, local::THIS, request)
        }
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
        path: in_folder(PARSER_FOLDER, path),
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
    if path == in_folder(PARSER_FOLDER, LEXER_FILE) {
        return GitFile::Committed {
            head,
            text: lexer_committed(),
        };
    }
    if path == in_folder(PARSER_FOLDER, TEST_FILE) {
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
    let runs = if path == in_folder(PARSER_FOLDER, LEXER_FILE) {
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
    let counts: &[(usize, u32, u32)] = if path == in_folder(PARSER_FOLDER, LEXER_FILE) {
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
fn demo_claude(agent: u32, cores: f64, heaviest: &[CommandLoad]) -> ClaudeLoad {
    let commands_cores: f64 = heaviest.iter().map(|command| command.cpu.get()).sum();
    let commands_memory: u64 = heaviest.iter().map(|command| command.memory_bytes).sum();
    let running_seconds = 3600 + u64::from(agent) * 1700;
    ClaudeLoad {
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
    let current = seconds / LOAD_INTERVAL_SECONDS;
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
                claude: Some(demo_claude(agent, cores, &heaviest)),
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
                taken_at: at(now, (current - step) * LOAD_INTERVAL_SECONDS),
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
        taken_at: at(now, 0),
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
        commands()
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
        entry.commands = commands();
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

/// `path` in the made-up folder `folder`, with `/` as the demo's Linux daemon writes it, also
/// on Windows.
fn in_folder(folder: &str, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref().to_string_lossy();
    if PathStyle::Unix.is_absolute(&path) {
        PathBuf::from(path.as_ref())
    } else {
        PathBuf::from(PathStyle::Unix.join(folder, &path))
    }
}

/// The sample's files, absolute, with their text.
fn files() -> [(PathBuf, &'static str); 27] {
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
fn list_dir(path: &Path) -> Result<ResponseBody, RequestError> {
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
        [] if Path::new(DEMO_IGNORED_FILE).ends_with(path) => Ok(ResponseBody::File {
            path: Some(in_folder(PARSER_FOLDER, DEMO_IGNORED_FILE)),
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

fn at(now: SystemTime, seconds_ago: u64) -> Timestamp {
    let moment = now
        .checked_sub(Duration::from_secs(seconds_ago))
        .unwrap_or(now);
    Timestamp::from_system_time(moment).unwrap_or(Timestamp::from_unix_millis(0))
}

fn in_future(now: SystemTime, seconds: u64) -> Timestamp {
    let moment = now.checked_add(Duration::from_secs(seconds)).unwrap_or(now);
    Timestamp::from_system_time(moment).unwrap_or(Timestamp::from_unix_millis(0))
}

struct SummaryParts<'text> {
    id: u32,
    title: &'text str,
    folder: &'text str,
    status: AgentStatus,
    activity: Option<&'text str>,
    pending: u16,
    /// How long the turn has run for a working agent, else how long ago the agent last did
    /// something.
    since: Duration,
}

fn summary(parts: SummaryParts<'_>, now: SystemTime) -> AgentSummary {
    let since = parts.since.as_secs();
    let (last_activity, turn_started) = match parts.status {
        AgentStatus::Working => (since, Some(since)),
        AgentStatus::NeedsYou => (since, Some(since + 3 * 60)),
        AgentStatus::Idle | AgentStatus::Exited => (since, None),
    };
    AgentSummary {
        id: AgentId::new(parts.id),
        title: parts.title.to_owned(),
        folder: PathBuf::from(parts.folder),
        status: parts.status,
        activity: parts.activity.map(str::to_owned),
        pending_count: parts.pending,
        model: Some("claude-opus-5-5".to_owned()),
        effort: Some(Effort::High),
        effort_source: EffortSource::Chosen,
        mode: PermissionMode::Default,
        task_progress: None,
        context_percent: Some(31),
        cache_expires_at: Some(in_future(now, 6 * 60)),
        turns: 9,
        cost: CostUsd::new(1.84),
        started_at: at(now, since + 3600),
        last_activity_at: Some(at(now, last_activity)),
        quiet_since: turn_started.map(|_| at(now, DEMO_QUIET_SECONDS)),
        turn_started_at: turn_started.map(|seconds| at(now, seconds)),
        session: Some(ClaudeSessionId::new(format!("demo-session-{}", parts.id))),
        session_use: SessionUse::Own,
        position: Position::default(),
        account: AccountId::DEFAULT,
        sign_in_wait: SignInWait::NotWaiting,
        background_running: 0,
        mark: Mark::Unmarked,
        repository: demo_repository(parts.folder),
        claude_code_version: Some(ClaudeCodeVersion::new(
            claude_code_version::TESTED_VERSION.to_owned(),
        )),
        next_scheduled_at: None,
        task: None,
    }
}

/// A made-up remote for a demo folder, named after the folder without a worktree's suffix.
fn demo_repository(folder: &str) -> Option<Repository> {
    let name = folder.rsplit('/').next()?;
    let name = name.split('_').next().unwrap_or(name);
    (!name.is_empty()).then(|| Repository::from_remote(&format!("example.com/acme/{name}")))
}

fn item(id: u32, parent: Option<u32>, body: ItemBody) -> TranscriptItem {
    TranscriptItem {
        id: ItemId::new(id),
        parent: parent.map(ItemId::new),
        body,
    }
}

/// The demo's messages were sent minutes apart, the last one 3 minutes ago. The agent's texts and
/// the turn's end follow the message before them, 40 seconds apart, and never later than `now`.
fn date_messages(items: &mut [TranscriptItem], now: SystemTime) {
    let messages = items
        .iter_mut()
        .rev()
        .filter_map(|item| match &mut item.body {
            ItemBody::UserMessage(message) => Some(message),
            _ => None,
        });
    for (message, minutes_ago) in messages.zip((3..).step_by(7)) {
        message.sent_at = Some(at(now, minutes_ago * 60));
    }
    let latest = at(now, 0);
    let mut sent: Option<Timestamp> = None;
    let mut answers: u64 = 0;
    for item in items.iter_mut() {
        let time = match &mut item.body {
            ItemBody::UserMessage(message) => {
                sent = message.sent_at;
                answers = 0;
                continue;
            }
            ItemBody::AssistantText { sent_at, .. } => sent_at,
            ItemBody::TurnEnd(end) => &mut end.ended_at,
            _ => continue,
        };
        answers = answers.saturating_add(1);
        *time = sent.map(|sent| {
            let millis = sent
                .unix_millis()
                .saturating_add(answers.saturating_mul(40_000));
            Timestamp::from_unix_millis(millis).min(latest)
        });
    }
}

fn user(text: &str) -> ItemBody {
    ItemBody::UserMessage(UserMessage {
        text: text.to_owned(),
        images: Vec::new(),
        sent_at: None,
    })
}

/// A message with a PNG screenshot attached.
fn user_with_image(text: &str, png: &[u8]) -> ItemBody {
    ItemBody::UserMessage(UserMessage {
        text: text.to_owned(),
        images: vec![Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(png),
        }],
        sent_at: None,
    })
}

fn text(markdown: &str) -> ItemBody {
    ItemBody::AssistantText {
        markdown: markdown.to_owned(),
        sent_at: None,
    }
}

fn call(tool: &str, summary: &str, status: ToolCallStatus, output: Option<&str>) -> ToolCall {
    ToolCall {
        tool: tool.to_owned(),
        summary: summary.to_owned(),
        input: Value::Null,
        status,
        output: output.map(str::to_owned),
        exit_code: None,
        edit: None,
    }
}

/// A `Bash` call with the description Claude Code sends with it.
fn bash(
    description: &str,
    command: &str,
    status: ToolCallStatus,
    output: Option<&str>,
) -> ToolCall {
    ToolCall {
        input: serde_json::json!({"command": command, "description": description}),
        ..call("Bash", command, status, output)
    }
}

/// A `Read` of an absolute path, as Claude Code writes its input.
fn read_call(path: &Path) -> ToolCall {
    let shown = path.display().to_string();
    ToolCall {
        input: serde_json::json!({ "file_path": shown }),
        ..call(
            "Read",
            &shown,
            ToolCallStatus::Done,
            Some(&read_output(1, 28)),
        )
    }
}

/// What Claude Code's `Read` returns for `count` lines from `first`: each line after its number.
fn read_output(first: u32, count: u32) -> String {
    (first..first + count)
        .map(|line| format!("{line:>6}\u{2192}    let line_{line} = {line};\n"))
        .collect()
}

/// A benchmark's output, whose warnings differ only in the field they name.
const BENCH_OUTPUT: &str = "   Compiling calc-service v0.3.0 (/home/dev/projects/calc-service)
warning: field `retries` is never read
warning: field `timeout` is never read
warning: field `backoff` is never read
warning: field `jitter` is never read
    Finished `bench` profile [optimized] target(s) in 41.20s
     Running benches/eval.rs
eval/shallow        time: [412.1 \u{b5}s 415.3 \u{b5}s 418.9 \u{b5}s]
eval/wide_sum       time: [1.02 ms 1.04 ms 1.05 ms]
eval/deep_nesting   time: [2.38 ms 2.41 ms 2.44 ms]";

fn edit_call(tool: &str, path: &str, old_text: &str, new_text: &str) -> ItemBody {
    ItemBody::ToolCall(ToolCall {
        edit: Some(FileEdit {
            path: in_folder(PARSER_FOLDER, path),
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            texts: EditTexts::Kept,
        }),
        ..call(tool, path, ToolCallStatus::Done, None)
    })
}

fn tool(name: &str, description: &str, read_only: bool, destructive: bool, calls: u32) -> McpTool {
    McpTool {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        read_only,
        destructive,
        open_world: false,
        calls,
    }
}

fn mcp_servers() -> Vec<McpServer> {
    vec![
        McpServer {
            name: "search".to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: Some("search-server 1.4.0".to_owned()),
            transport: Some(McpTransport::Stdio {
                command: "search-server --index ./docs".to_owned(),
            }),
            scope: Some(McpScope::User),
            tools: vec![
                tool(
                    "search_docs",
                    "Finds pages in the docs index",
                    true,
                    false,
                    2,
                ),
                tool("fetch_page", "Reads one page of the docs", true, false, 0),
                tool("reindex", "Rebuilds the docs index", false, true, 0),
            ],
        },
        McpServer {
            name: "tickets".to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: Some("tickets 0.9.2".to_owned()),
            transport: Some(McpTransport::Http {
                url: "https://tickets.example.com/mcp".to_owned(),
            }),
            scope: Some(McpScope::Project),
            tools: vec![
                tool("list_tickets", "Lists the open tickets", true, false, 1),
                tool("close_ticket", "Closes a ticket", false, true, 0),
            ],
        },
        // The daemon's own server, which it gives every agent on `claude`'s command line.
        McpServer {
            name: "yetack".to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: Some(format!("yetack {APP_VERSION}")),
            transport: Some(McpTransport::Stdio {
                command:
                    "/home/dev/.local/bin/yetack --state-dir /home/dev/.local/state/yetack mcp"
                        .to_owned(),
            }),
            scope: None,
            tools: vec![
                tool(
                    "list_terminals",
                    "Lists the terminals the user shares with you",
                    true,
                    false,
                    1,
                ),
                tool(
                    "read_terminal",
                    "Reads a terminal the user shares with you",
                    true,
                    false,
                    2,
                ),
            ],
        },
        McpServer {
            name: "metrics".to_owned(),
            status: McpServerStatus::Failed,
            error: Some(
                "Connection closed during the handshake. The server process exited with status 1."
                    .to_owned(),
            ),
            version: None,
            transport: Some(McpTransport::Stdio {
                command: "metrics-server --port 0".to_owned(),
            }),
            scope: Some(McpScope::User),
            tools: Vec::new(),
        },
        McpServer {
            name: "calendar".to_owned(),
            status: McpServerStatus::NeedsAuth,
            error: None,
            version: None,
            transport: Some(McpTransport::Http {
                url: "https://calendar.example.com/mcp".to_owned(),
            }),
            scope: Some(McpScope::ClaudeAi),
            tools: Vec::new(),
        },
    ]
}

fn commands() -> Vec<SlashCommand> {
    let command = |name: &str, description: &str, kind: CommandKind| SlashCommand {
        name: name.to_owned(),
        description: description.to_owned(),
        kind,
    };
    vec![
        command(
            "review",
            "Review the changes on the branch",
            CommandKind::Skill,
        ),
        command("changelog", "Draft the changelog entry", CommandKind::Skill),
        command(
            "summarize-open-pull-requests",
            "List the open pull requests with their review state, the checks that fail and who waits on whom",
            CommandKind::Skill,
        ),
        command(
            "update-dependency-lockfiles",
            "Bump the locked versions of every dependency, run the tests and list what changed",
            CommandKind::Skill,
        ),
        command(
            "write-release-notes-from-tags",
            "Write the release notes from the commits between the last two tags",
            CommandKind::Skill,
        ),
        command(
            "explain-failing-ci-job",
            "Read the log of the last failed CI job and explain why it failed",
            CommandKind::Skill,
        ),
        command("benchmark-hot-paths", "", CommandKind::Skill),
        command(
            "compact",
            "Summarize the conversation to free context",
            CommandKind::Command,
        ),
        command(
            "context",
            "Show what fills the context",
            CommandKind::Command,
        ),
        command("model", "Change the model", CommandKind::Command),
        command("effort", "Change the effort level", CommandKind::Command),
        command(
            "clear",
            "Clear the conversation history and free up context",
            CommandKind::Command,
        ),
    ]
}

fn details() -> AgentDetails {
    AgentDetails {
        mcp_servers: mcp_servers(),
        ..AgentDetails::default()
    }
}

/// Three running tasks among many finished ones, in the order they started, as the daemon lists
/// them: the block shows the running ones first and folds the older finished ones.
fn parser_background_tasks(now: SystemTime) -> Vec<BackgroundTask> {
    use BackgroundTaskKind::{Agent, Command};
    use BackgroundTaskStatus::{Done, Failed, Running, Stopped};
    // Kind, description, status, started and ended so many seconds ago, tool calls.
    #[rustfmt::skip]
    let tasks = [
        (Agent, "Map where the lexer builds tokens", Done, 1500, Some(1380), 14),
        (Agent, "List the parser's error messages", Done, 1460, Some(1300), 9),
        (Command, "cargo build --all-targets", Done, 1400, Some(1340), 0),
        (Agent, "Check the grammar for ambiguous rules", Failed, 1350, Some(1200), 21),
        (Agent, "Review the error type for missing cases", Running, 1290, None, 5),
        (Agent, "Find tests that assert on columns", Done, 1250, Some(1050), 12),
        (Command, "cargo clippy --all-targets", Done, 1210, Some(1150), 0),
        (Agent, "Compare with the column rules of other parsers", Done, 1100, Some(800), 18),
        (Command, "cargo test lexer", Stopped, 980, Some(950), 0),
        (Agent, "Draft the changelog entry", Done, 900, Some(700), 6),
        (Agent, "Look for callers of Token::column", Done, 860, Some(640), 11),
        (Agent, FUZZ_TASK, Running, 600, None, 8),
        (Command, "cargo doc --no-deps", Done, 420, Some(380), 0),
        (Agent, "Check the docs for column examples", Done, 300, Some(150), 7),
        (Agent, "Summarize the error type review", Done, 200, Some(90), 4),
        (Command, PARSER_TESTS_COMMAND, Running, 12, None, 0),
    ];
    (1_u32..)
        .zip(tasks)
        .map(
            |(index, (kind, description, status, started, ended, tool_calls))| BackgroundTask {
                id: BackgroundTaskId::new(format!("demo-task-{index}")),
                kind,
                description: description.to_owned(),
                status,
                started_at: at(now, started),
                ended_at: ended.map(|ended| at(now, ended)),
                tool_calls,
                call: (description == PARSER_TESTS_COMMAND).then(|| ItemId::new(PARSER_TESTS_CALL)),
            },
        )
        .collect()
}

struct Sample {
    summary: AgentSummary,
    items: Vec<TranscriptItem>,
    details: AgentDetails,
}

fn parser_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: 1,
            title: "Parser error columns",
            folder: PARSER_FOLDER,
            status: AgentStatus::Working,
            activity: Some("Running cargo test parser"),
            pending: 0,
            since: TURN_ELAPSED,
        },
        now,
    );
    summary.task_progress = Some(TaskProgress { done: 3, total: 5 });
    summary.context_percent = Some(56);
    summary.cache_expires_at = Some(in_future(now, 48 * 60));
    summary.mode = PermissionMode::Auto;
    summary.effort = Some(Effort::Xhigh);
    summary.turns = 19;
    summary.cost = CostUsd::new(3.4);
    let failed = ToolCall {
        exit_code: Some(101),
        ..bash(
            "Run the parser tests",
            "cargo test parser",
            ToolCallStatus::Failed,
            Some(FAILED_TEST_OUTPUT),
        )
    };
    let tickets = ToolCall {
        input: serde_json::json!({"project": "calc-parser", "label": "errors", "state": "open"}),
        ..call(
            "mcp__tickets__list_tickets",
            "",
            ToolCallStatus::Done,
            Some(TICKETS_OUTPUT),
        )
    };
    let position_read = read_call(&in_folder(PARSER_COLUMNS_WORKTREE, POSITION_FILE));
    let items = vec![
        item(
            1,
            None,
            user(
                "Make the parser report the column of an unexpected token:\n\n- count columns from 1, as editors do\n- add a test for it in `tests/columns.rs`",
            ),
        ),
        item(
            2,
            None,
            ItemBody::Thinking {
                text: "The lexer knows each token's column. The question is where the parser builds its errors, and whether one place builds them all.".to_owned(),
            },
        ),
        item(
            3,
            None,
            text("I will have a subagent map where the errors are built first."),
        ),
        item(
            4,
            None,
            ItemBody::Subagent(call(
                "Task",
                "Find where the parser builds its errors",
                ToolCallStatus::Done,
                Some(
                    "Errors are built in one place. The lexer keeps the column, but the parser drops it.",
                ),
            )),
        ),
        item(
            5,
            Some(4),
            ItemBody::ToolCall(call("Read", "src/parser.rs", ToolCallStatus::Done, None)),
        ),
        item(
            6,
            Some(4),
            ItemBody::ToolCall(call(
                "Grep",
                "ParseError in src/",
                ToolCallStatus::Done,
                Some("3 matches"),
            )),
        ),
        item(
            7,
            Some(4),
            ItemBody::ToolCall(bash(
                "Count the places that build an error",
                "rg -c 'ParseError \\{' src/",
                ToolCallStatus::Done,
                Some("src/parser.rs:3"),
            )),
        ),
        item(
            8,
            Some(4),
            ItemBody::ToolCall(call("Read", ERROR_FILE, ToolCallStatus::Done, None)),
        ),
        item(9, None, ItemBody::ToolCall(tickets)),
        item(10, None, text(FINDINGS)),
        item(
            11,
            None,
            edit_call(
                "Edit",
                ERROR_FILE,
                "    pub line: u32,\n",
                "    pub line: u32,\n    /// Counted from 1, as editors show it.\n    pub column: u32,\n",
            ),
        ),
        item(12, None, edit_call("Write", TEST_FILE, "", TEST_TEXT)),
        item(13, None, ItemBody::ToolCall(failed)),
        item(
            14,
            None,
            user_with_image(
                "Fix the count in the lexer, not in the parser. The test says:",
                FAILING_TEST_PNG,
            ),
        ),
        item(COUNT_ITEM, None, text(COUNT_ANSWER)),
        item(
            16,
            None,
            edit_call("Edit", LEXER_FILE, LEXER_LINE_BEFORE, LEXER_LINE_AFTER),
        ),
        item(17, None, text(FIX_ANSWER)),
        item(
            18,
            None,
            user("Is the column math the same in the columns worktree?"),
        ),
        item(19, None, ItemBody::ToolCall(position_read)),
        item(LOOKUP_ITEM, None, text(LOOKUP_ANSWER)),
        item(
            21,
            None,
            ItemBody::Notice {
                text: "Agent \"Benchmark the lexer\" finished".to_owned(),
                detail: None,
                kind: NoticeKind::TaskDone,
            },
        ),
        item(
            22,
            None,
            ItemBody::Notice {
                text: "The columns worktree builds, and its 31 lexer tests pass.".to_owned(),
                detail: Some(PEER_REPORT.to_owned()),
                kind: NoticeKind::Message,
            },
        ),
        item(
            PARSER_TESTS_CALL,
            None,
            ItemBody::ToolCall(bash(
                "Run the parser tests again",
                PARSER_TESTS_COMMAND,
                ToolCallStatus::Running,
                None,
            )),
        ),
        // Answered requests: the allowed one shows on its call's line, the denied one alone.
        item(
            24,
            None,
            answered_approval(
                "parser-tests",
                PARSER_TESTS_COMMAND,
                ApprovalDecision::Allow,
                None,
                Some(ItemId::new(PARSER_TESTS_CALL)),
            ),
        ),
        item(
            25,
            None,
            answered_approval(
                "clean-build",
                "cargo clean && cargo build --release",
                ApprovalDecision::Deny,
                Some("Keep the build cache: run the tests alone."),
                None,
            ),
        ),
    ];
    let task = |content: &str, status: TaskStatus| TaskListItem {
        content: content.to_owned(),
        status,
        active_form: String::new(),
    };
    let details = AgentDetails {
        tasks: vec![
            task("Find where errors are built", TaskStatus::Completed),
            task("Add the column to the error", TaskStatus::Completed),
            task("Write the column test", TaskStatus::Completed),
            task("Fix the failing test", TaskStatus::InProgress),
            task("Cover a token at the end of the input", TaskStatus::Pending),
        ],
        background_tasks: parser_background_tasks(now),
        subagents: parser_subagents(now),
        waiting_prompts: vec![
            WaitingPrompt {
                id: PromptId::new(1),
                text: "Also cover a token at the end of the input.".to_owned(),
                image_count: 0,
                state: WaitingState::Sent,
                sent_at: Some(at(now, 120)),
            },
            WaitingPrompt {
                id: PromptId::new(2),
                text:
                    "Then add a line about the column fix to the changelog, under the next version."
                        .to_owned(),
                image_count: 1,
                state: WaitingState::Queued,
                sent_at: Some(at(now, 60)),
            },
        ],
        changed_files: vec![
            ChangedFile {
                path: in_folder(PARSER_FOLDER, ERROR_FILE),
                lines_added: 2,
                lines_removed: 0,
            },
            ChangedFile {
                path: in_folder(PARSER_FOLDER, TEST_FILE),
                lines_added: 8,
                lines_removed: 0,
            },
            ChangedFile {
                path: in_folder(PARSER_FOLDER, LEXER_FILE),
                lines_added: 1,
                lines_removed: 1,
            },
            ChangedFile {
                path: in_folder(
                    PARSER_COLUMNS_WORKTREE,
                    "crates/calc-lexer/src/tokens/unexpected_token.rs",
                ),
                lines_added: 31,
                lines_removed: 4,
            },
            ChangedFile {
                path: in_folder(
                    PARSER_COLUMNS_WORKTREE,
                    "crates/calc-lexer/tests/columns_of_unexpected_tokens.rs",
                ),
                lines_added: 24,
                lines_removed: 0,
            },
            ChangedFile {
                path: in_folder(PARSER_BENCH_WORKTREE, "benches/lexer_on_large_inputs.rs"),
                lines_added: 12,
                lines_removed: 2,
            },
        ],
        context: Some(ContextUsage {
            tokens: 112_000,
            max_tokens: 200_000,
            percent: 56,
            categories: [
                ("System prompt", 3_400),
                ("System tools", 14_200),
                ("MCP tools", 5_800),
                ("MCP server instructions", 900),
                ("Custom agents", 1_300),
                ("Memory files", 6_100),
                ("Skills", 2_000),
                ("Messages", 78_300),
                ("Autocompact buffer", 45_000),
                ("Free space", 43_000),
            ]
            .into_iter()
            .map(|(name, tokens)| ContextCategory {
                name: name.to_owned(),
                tokens,
            })
            .collect(),
        }),
        ..details()
    };
    Sample {
        summary,
        items,
        details,
    }
}

fn question_agent(now: SystemTime) -> Sample {
    let summary = summary(
        SummaryParts {
            id: QUESTION_AGENT,
            title: "📝 Release notes",
            folder: PARSER_FOLDER,
            status: AgentStatus::NeedsYou,
            activity: Some("Asks which changes to include"),
            pending: 1,
            since: Duration::from_secs(40),
        },
        now,
    );
    let option = |label: &str, description: &str| QuestionOption {
        label: label.to_owned(),
        description: description.to_owned(),
    };
    let items = vec![
        item(
            1,
            None,
            user("Draft the release notes for the next version."),
        ),
        item(
            2,
            None,
            ItemBody::ToolCall(bash(
                "List the commits since the last release",
                "git log --oneline v0.3.0..",
                ToolCallStatus::Done,
                Some("12 commits"),
            )),
        ),
        item(
            3,
            None,
            ItemBody::ToolCall(read_call(&in_folder(PARSER_FOLDER, CHANGELOG_FILE))),
        ),
        item(
            4,
            None,
            ItemBody::Question(Question {
                pending: PendingId::new("demo-version".to_owned()),
                questions: vec![AskedQuestion {
                    header: "Version".to_owned(),
                    text: "Which version do these notes announce?".to_owned(),
                    options: vec![
                        option("0.4.0", "A minor release: new features and fixes"),
                        option("1.0.0", "The first stable release"),
                    ],
                    selection: Selection::Single,
                }],
                answer: AnswerState::Answered(vec![QuestionAnswer {
                    selected: vec!["0.4.0".to_owned()],
                    other: None,
                }]),
            }),
        ),
        item(
            5,
            None,
            edit_call(
                "Edit",
                CHANGELOG_FILE,
                CHANGELOG_HEADING_BEFORE,
                CHANGELOG_HEADING_AFTER,
            ),
        ),
        item(
            6,
            None,
            ItemBody::Question(Question {
                pending: PendingId::new("demo-question".to_owned()),
                questions: vec![
                    AskedQuestion {
                        header: "Scope".to_owned(),
                        text: "Which changes should the notes cover?".to_owned(),
                        options: vec![
                            option("User-facing only", "Leave out refactors and test changes"),
                            option("Everything", "List every merged change"),
                            option("Breaking changes first", "Start with what needs action"),
                        ],
                        selection: Selection::Single,
                    },
                    AskedQuestion {
                        header: "Sections".to_owned(),
                        text: "Which sections should the notes have?".to_owned(),
                        options: vec![
                            option("Features", "New things you can do"),
                            option("Fixes", "Bugs that are gone"),
                            option("Performance", "What got faster"),
                            option("Upgrade notes", "Steps to take before updating"),
                        ],
                        selection: Selection::Multiple,
                    },
                    AskedQuestion {
                        header: "Tone".to_owned(),
                        text: "How should the notes read?".to_owned(),
                        options: vec![
                            option("Neutral", "Plain statements of what changed"),
                            option("Friendly", "Short and warm, with a thank-you"),
                        ],
                        selection: Selection::Single,
                    },
                ],
                answer: AnswerState::Waiting,
            }),
        ),
    ];
    Sample {
        summary,
        items,
        details: AgentDetails {
            changed_files: vec![ChangedFile {
                path: in_folder(PARSER_FOLDER, CHANGELOG_FILE),
                lines_added: 3,
                lines_removed: 1,
            }],
            ..details()
        },
    }
}

fn approval_agent(now: SystemTime) -> Sample {
    let summary = summary(
        SummaryParts {
            id: APPROVAL_AGENT,
            title: "Docs preview",
            folder: "/home/dev/projects/docs-site",
            status: AgentStatus::NeedsYou,
            activity: Some("Waits for approval: git push"),
            pending: 1,
            since: Duration::from_secs(12),
        },
        now,
    );
    let items = vec![
        item(
            1,
            None,
            user_with_image(
                "Fix the broken links and push a preview. Here is what I see:",
                crate::ICON_PNG,
            ),
        ),
        item(
            2,
            None,
            ItemBody::ToolCall(bash(
                "Check the links",
                "npm run check-links",
                ToolCallStatus::Done,
                Some("0 broken links"),
            )),
        ),
        item(
            3,
            None,
            ItemBody::ToolCall(bash(
                "Push the branch so the preview builds",
                "git push -u origin fix-links",
                ToolCallStatus::Running,
                None,
            )),
        ),
        item(
            4,
            None,
            ItemBody::Approval(Approval {
                pending: PendingId::new("demo-approval".to_owned()),
                tool: "Bash".to_owned(),
                summary: "git push -u origin fix-links".to_owned(),
                input: Value::Null,
                edit: None,
                reason: Some("Push the branch so the preview builds.".to_owned()),
                answer: AnswerState::Waiting,
                tool_call: None,
            }),
        ),
    ];
    Sample {
        summary,
        items,
        details: details(),
    }
}

/// A request for a command, answered.
fn answered_approval(
    pending: &str,
    command: &str,
    decision: ApprovalDecision,
    message: Option<&str>,
    tool_call: Option<ItemId>,
) -> ItemBody {
    ItemBody::Approval(Approval {
        pending: PendingId::new(pending.to_owned()),
        tool: "Bash".to_owned(),
        summary: command.to_owned(),
        input: serde_json::json!({ "command": command }),
        edit: None,
        reason: None,
        answer: AnswerState::Answered(ApprovalAnswer {
            decision,
            message: message.map(str::to_owned),
        }),
        tool_call,
    })
}

fn plan_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: PLAN_AGENT,
            title: "🧭 Cache layer plan",
            folder: SERVICE_FOLDER,
            status: AgentStatus::NeedsYou,
            activity: Some("Waits for plan approval"),
            pending: 1,
            since: Duration::from_secs(2 * 60 + 30),
        },
        now,
    );
    summary.mode = PermissionMode::Plan;
    let items = vec![
        item(1, None, user("Plan a cache for repeated expressions.")),
        item(
            2,
            None,
            ItemBody::ToolCall(call("Read", "src/server.rs", ToolCallStatus::Done, None)),
        ),
        item(
            3,
            None,
            ItemBody::Plan(Plan {
                pending: PendingId::new("demo-plan".to_owned()),
                markdown: PLAN_TEXT.to_owned(),
                answer: AnswerState::Waiting,
            }),
        ),
    ];
    Sample {
        summary,
        items,
        details: details(),
    }
}

fn benchmark_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: BENCHMARK_AGENT,
            title: "⏱\u{fe0f} Benchmark in CI",
            folder: SERVICE_FOLDER,
            status: AgentStatus::Idle,
            activity: None,
            pending: 0,
            since: Duration::from_secs(2 * 3600),
        },
        now,
    );
    summary.background_running = 1;
    summary.task_progress = Some(TaskProgress { done: 4, total: 4 });
    summary.model = Some("claude-sonnet-5-5".to_owned());
    summary.mode = PermissionMode::AcceptEdits;
    summary.claude_code_version = Some(ClaudeCodeVersion::new("2.3.1".to_owned()));
    let items = vec![
        item(
            1,
            None,
            user("Run the benchmark in CI and tell me how to compare two runs."),
        ),
        item(
            2,
            None,
            ItemBody::ToolCall(ToolCall {
                input: serde_json::json!({"skill": "bench-compare", "args": "main against the branch"}),
                ..call(
                    "Skill",
                    "bench-compare",
                    ToolCallStatus::Done,
                    Some("Launching skill: bench-compare"),
                )
            }),
        ),
        item(
            3,
            None,
            ItemBody::Notice {
                text: "Skill instructions: /bench-compare".to_owned(),
                detail: Some(BENCH_COMPARE_SKILL.to_owned()),
                kind: NoticeKind::Plain,
            },
        ),
        item(
            4,
            None,
            ItemBody::ToolCall(bash(
                "Run the benchmark",
                "cargo bench --bench eval",
                ToolCallStatus::Done,
                Some(BENCH_OUTPUT),
            )),
        ),
        item(
            5,
            None,
            ItemBody::ToolCall(bash(
                "Compare the last week's medians of main and the branch",
                MEDIANS_COMMAND,
                ToolCallStatus::Done,
                Some(MEDIANS_OUTPUT),
            )),
        ),
        item(6, None, text(BENCHMARK_ANSWER)),
        item(
            7,
            None,
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_secs(252),
                cost: CostUsd::new(0.62),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::Completed,
                error: None,
                ended_at: None,
            }),
        ),
    ];
    let details = AgentDetails {
        background_tasks: vec![BackgroundTask {
            id: BackgroundTaskId::new("demo-task-3".to_owned()),
            kind: BackgroundTaskKind::Command,
            description: "cargo bench --bench eval -- --save-baseline before".to_owned(),
            status: BackgroundTaskStatus::Running,
            started_at: at(now, 900),
            ended_at: None,
            tool_calls: 0,
            call: None,
        }],
        ..details()
    };
    Sample {
        summary,
        items,
        details,
    }
}

fn exited_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: 6,
            title: "🏗\u{fe0f} Schema migration",
            folder: GONE_FOLDER,
            status: AgentStatus::Exited,
            activity: None,
            pending: 0,
            since: Duration::from_secs(3 * 24 * 3600 + 5 * 3600),
        },
        now,
    );
    summary.cache_expires_at = Some(at(now, 600));
    summary.mark = Mark::ToHandle;
    let items = vec![
        item(1, None, user(MIGRATION_REQUEST)),
        item(
            2,
            None,
            text("The migration is written and tested. The branch is ready for review."),
        ),
        item(
            3,
            None,
            ItemBody::Notice {
                text: "claude exited with status 0".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        ),
    ];
    Sample {
        summary,
        items,
        details: details(),
    }
}

/// An agent of the client account, whose first message found no login.
fn sign_in_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: SIGN_IN_AGENT,
            title: "Invoice export",
            folder: SIGN_IN_FOLDER,
            status: AgentStatus::NeedsYou,
            activity: None,
            pending: 0,
            since: Duration::from_secs(60),
        },
        now,
    );
    summary.sign_in_wait = SignInWait::Waiting;
    summary.turn_started_at = None;
    summary.turns = 1;
    summary.cost = CostUsd::new(0.0);
    let items = vec![
        item(
            1,
            None,
            user("Add a CSV export to the invoices page, with the same columns as the table. Keep the totals row out of it."),
        ),
        item(
            2,
            None,
            ItemBody::Notice {
                text: "The account Client is not signed in, or its login expired. Run this command in a terminal on the daemon's machine to sign in, then send your message again: CLAUDE_CONFIG_DIR='/home/dev/.claude-client' claude auth login".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            },
        ),
        item(
            3,
            None,
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_millis(900),
                cost: CostUsd::new(0.0),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::NotSignedIn,
                error: Some("The account is not signed in".to_owned()),
                ended_at: None,
            }),
        ),
    ];
    Sample {
        summary,
        items,
        details: details(),
    }
}

fn live_agent(now: SystemTime) -> Sample {
    let summary = summary(
        SummaryParts {
            id: LIVE_AGENT,
            title: "Stream the parser's input",
            folder: STREAM_FOLDER,
            status: AgentStatus::Working,
            activity: Some("Running the case tests"),
            pending: 0,
            since: TURN_ELAPSED,
        },
        now,
    );
    Sample {
        summary,
        items: Vec::new(),
        details: details(),
    }
}

/// The live agent's latest page, which `agent.history` answers.
fn live_page() -> Vec<TranscriptItem> {
    let first = item(
        LIVE_PAGE_FIRST_ID,
        None,
        user("Make the parser read its input as a stream, and run every case test."),
    );
    let page =
        (LIVE_PAGE_FIRST_ID + 1..=LIVE_PAGE_LAST_ID).map(|id| item(id, None, live_entry(id)));
    std::iter::once(first).chain(page).collect()
}

/// The kinds of the live agent's entries, as `live_entry` makes them.
const LIVE_TEXT: u32 = 0;
const LIVE_READ: u32 = 2;

/// How many kinds of entries `live_entry_of` makes.
const LIVE_KINDS: u32 = 6;

/// One of the entries `YETACK_DEMO_FILL` adds: the live agent's, with a test output a dozen
/// times longer, as real ones are.
fn filled_entry(id: u32) -> TranscriptItem {
    let body = match live_entry(id) {
        ItemBody::ToolCall(call) if call.tool == "Bash" => ItemBody::ToolCall(ToolCall {
            output: Some(live_test_output(id).repeat(12)),
            ..call
        }),
        other => other,
    };
    item(id, None, body)
}

/// A made-up entry of the live agent, picked by its id.
fn live_entry(id: u32) -> ItemBody {
    live_entry_of(id % LIVE_KINDS, id)
}

/// An entry of the live agent of the `kind` (0 to 5) about the case `id`.
fn live_entry_of(kind: u32, id: u32) -> ItemBody {
    match kind {
        LIVE_TEXT => text(&format!(
            "Case {id} passes: the stream splits the input at each separator and keeps every token's column. On to the next case."
        )),
        1 => ItemBody::ToolCall(bash(
            "Run one case test",
            &format!("cargo test -p calc-stream case_{id}"),
            ToolCallStatus::Done,
            Some(&live_test_output(id)),
        )),
        LIVE_READ => ItemBody::ToolCall(call(
            "Read",
            &format!("src/stream/case_{id}.rs"),
            ToolCallStatus::Done,
            Some(&read_output(1, 24)),
        )),
        4 => text(&format!(
            "Case {id} needed one change: the reader kept a partial token across two chunks.\n\n- The chunk boundary falls inside a number.\n- The column comes from the token's start, not the chunk's.\n\n```rust\nfn case_{id}() {{\n    let mut stream = Stream::new(Chunks::of(\"12 + 3\", 2));\n    assert_eq!(stream.next(), Some(Token::number(12, 1)));\n    assert_eq!(stream.next(), Some(Token::plus(4)));\n}}\n```"
        )),
        5 => ItemBody::ToolCall(ToolCall {
            edit: Some(FileEdit {
                path: in_folder(STREAM_FOLDER, format!("src/stream/case_{id}.rs")),
                old_text: format!("    let input = \"case {id}\";\n    let chunks = 1;\n"),
                new_text: format!(
                    "    let input = \"case {id}\";\n    let chunks = 4;\n    let keep_partial = true;\n"
                ),
                texts: EditTexts::Kept,
            }),
            ..call(
                "Edit",
                &format!("src/stream/case_{id}.rs"),
                ToolCallStatus::Done,
                None,
            )
        }),
        _ => ItemBody::ToolCall(call(
            "Grep",
            &format!("fn case_{id}"),
            ToolCallStatus::Done,
            Some(&format!("src/stream/case_{id}.rs:12")),
        )),
    }
}

fn live_test_output(id: u32) -> String {
    format!(
        "running 1 test\ntest case_{id}::splits_at_separators ... ok\ntest case_{id}::keeps_columns ... ok\ntest case_{id}::reads_in_chunks ... ok\ntest case_{id}::ends_cleanly ... ok\ntest case_{id}::reports_offsets ... ok\n\ntest result: ok. 5 passed; 0 failed"
    )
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

/// One step of the live agent, as its daemon would send it: tick by tick, a test command starts,
/// then ends with its output, which makes its entry taller, then a line of text, then a read.
pub fn live_tick(state: &mut AppState, tick: u32) {
    let Some(entry) = state.agents.get_mut(&AgentId::new(LIVE_AGENT)) else {
        return;
    };
    let id = LIVE_TICK_FIRST_ID.saturating_add(tick);
    let command = |id: u32, status, output: Option<&str>| {
        ItemBody::ToolCall(bash(
            "Run one case test",
            &format!("cargo test -p calc-stream case_{id}"),
            status,
            output,
        ))
    };
    match tick % 4 {
        0 => entry
            .transcript
            .append(item(id, None, command(id, ToolCallStatus::Running, None))),
        1 => {
            let started = id.saturating_sub(1);
            let output = live_test_output(started);
            let done = command(started, ToolCallStatus::Done, Some(&output));
            entry.transcript.change(item(started, None, done));
        }
        2 => entry
            .transcript
            .append(item(id, None, live_entry_of(LIVE_TEXT, id))),
        _ => entry
            .transcript
            .append(item(id, None, live_entry_of(LIVE_READ, id))),
    }
}

/// The agent of the agent map's sample, as the mockup draws it: subagents in the foreground and in
/// the background, nested two deep, one failed, one stopped, one waiting for you, and four of
/// earlier turns.
const MAP_AGENT: u32 = 8;
const MAP_FOLDER: &str = "/home/dev/projects/parcel-api";
/// The approval a subagent of the map's agent waits for.
const MAP_APPROVAL: &str = "demo-map-approval";

/// A subagent of the map's sample, before its times are set from now.
struct DemoSubagent {
    item: u32,
    parent: Option<u32>,
    description: &'static str,
    agent_type: &'static str,
    run: SubagentRun,
    status: SubagentStatus,
    /// Started and ended so many seconds ago.
    started: u64,
    ended: Option<u64>,
    tokens: u64,
    tool_calls: u32,
    turn: u32,
}

impl DemoSubagent {
    fn subagent(&self, now: SystemTime) -> Subagent {
        Subagent {
            item: ItemId::new(self.item),
            parent: self.parent.map(ItemId::new),
            description: self.description.to_owned(),
            agent_type: Some(self.agent_type.to_owned()),
            run: self.run,
            status: self.status,
            started_at: at(now, self.started),
            ended_at: self.ended.map(|ended| at(now, ended)),
            tokens: Some(self.tokens),
            tool_calls: self.tool_calls,
            last_tool: None,
            error: None,
            turn: self.turn,
            task: None,
        }
    }
}

/// A subagent's call, as its item shows it.
fn agent_call(
    description: &str,
    agent_type: &str,
    prompt: &str,
    status: ToolCallStatus,
    output: Option<&str>,
) -> ItemBody {
    ItemBody::Subagent(ToolCall {
        input: serde_json::json!({
            "description": description,
            "prompt": prompt,
            "subagent_type": agent_type,
        }),
        ..call("Agent", description, status, output)
    })
}

fn map_subagents(now: SystemTime) -> Vec<Subagent> {
    use SubagentRun::{Background, Foreground};
    use SubagentStatus::{Done, Failed, NeedsYou, Running, Stopped};
    let demo = |item,
                parent,
                description,
                agent_type,
                run,
                status,
                started,
                ended,
                tokens,
                tool_calls,
                turn| {
        DemoSubagent {
            item,
            parent,
            description,
            agent_type,
            run,
            status,
            started,
            ended,
            tokens,
            tool_calls,
            turn,
        }
    };
    #[rustfmt::skip]
    let sample = [
        demo(10, None, "Survey the upload handlers", "Explore", Foreground, Done, 3900, Some(3820), 21_300, 9, 1),
        demo(20, None, "List the config options", "Explore", Foreground, Done, 3880, Some(3850), 6_200, 3, 1),
        demo(30, None, "Find the rate limit crates in use", "Explore", Foreground, Done, 2400, Some(2340), 8_800, 4, 2),
        demo(40, None, "Check the existing upload tests", "general-purpose", Foreground, Done, 2390, Some(2280), 15_100, 6, 2),
        demo(103, None, "Map the upload request path", "Explore", Foreground, Done, 460, Some(388), 18_400, 4, 3),
        demo(105, None, "Benchmark uploads before the change", "general-purpose", Background, Stopped, 380, Some(198), 40_100, 2, 3),
        demo(106, None, "Implement the token bucket", "general-purpose", Background, Running, 368, None, 54_100, 5, 3),
        demo(151, Some(106), "Find existing clock abstractions", "Explore", Foreground, Done, 340, Some(302), 9_100, 3, 3),
        demo(154, Some(106), "Write property tests for the bucket", "general-purpose", Foreground, Running, 163, None, 22_300, 7, 3),
        demo(171, Some(154), "Check the proptest version in the lockfile", "Explore", Foreground, Done, 158, Some(146), 3_400, 2, 3),
        demo(107, None, "Review the auth middleware change", "code-reviewer", Foreground, Failed, 364, Some(204), 27_900, 3, 3),
        demo(108, None, "Check the upload limits in the deploy config", "Explore", Foreground, NeedsYou, 120, None, 4_700, 2, 3),
    ];
    let mut subagents: Vec<Subagent> = sample.iter().map(|demo| demo.subagent(now)).collect();
    let last_tool = |item: u32, tool: &str, summary: &str| SubagentToolCall {
        item: Some(ItemId::new(item)),
        tool: tool.to_owned(),
        summary: summary.to_owned(),
    };
    for subagent in &mut subagents {
        match subagent.item.get() {
            105 => subagent.task = Some(BackgroundTaskId::new("demo-map-task-1".to_owned())),
            106 => {
                subagent.task = Some(BackgroundTaskId::new("demo-map-task-2".to_owned()));
                subagent.last_tool = Some(last_tool(
                    154,
                    "Agent",
                    "Write property tests for the bucket",
                ));
            }
            154 => subagent.last_tool = Some(last_tool(178, "Edit", "tests/bucket_props.rs")),
            107 => subagent.error = Some("API error 529: overloaded".to_owned()),
            108 => {
                subagent.last_tool = Some(last_tool(
                    196,
                    "Bash",
                    "kubectl get configmap uploads -o yaml",
                ));
            }
            _ => {}
        }
    }
    subagents
}

const BUCKET_TEST_OUTPUT: &str = "running 6 tests
test never_exceeds_capacity ... FAILED
minimal failing input: refill = 0, takes = [1, 1]
assertion failed: taken <= capacity (left: 21, right: 20)

test result: FAILED. 5 passed; 1 failed";

fn map_agent(now: SystemTime) -> Sample {
    let mut summary = summary(
        SummaryParts {
            id: MAP_AGENT,
            title: "Rate limits for uploads",
            folder: MAP_FOLDER,
            status: AgentStatus::NeedsYou,
            activity: Some("Waits for approval: Bash"),
            pending: 1,
            since: Duration::from_secs(25),
        },
        now,
    );
    summary.turns = 2;
    summary.task_progress = Some(TaskProgress { done: 2, total: 5 });
    let done = ToolCallStatus::Done;
    let read_text = read_output(40, 64);
    let read =
        |path: &str| ItemBody::ToolCall(call("Read", path, ToolCallStatus::Done, Some(&read_text)));
    let grep = |pattern: &str, output: &str| {
        ItemBody::ToolCall(call("Grep", pattern, ToolCallStatus::Done, Some(output)))
    };
    let failed_test = ToolCall {
        exit_code: Some(101),
        ..bash(
            "Run the bucket's property tests",
            "cargo test -q -p parcel-limit --test bucket_props",
            ToolCallStatus::Failed,
            Some(BUCKET_TEST_OUTPUT),
        )
    };
    let edit =
        |path: &str, status: ToolCallStatus| ItemBody::ToolCall(call("Edit", path, status, None));
    let items = vec![
        item(
            101,
            None,
            user(
                "Add per-client rate limits to the upload endpoint. Use a token bucket, make the limits configurable, add tests, and benchmark before and after.",
            ),
        ),
        item(
            102,
            None,
            text("I'll map the request path first, then build the limiter."),
        ),
        item(
            103,
            None,
            agent_call(
                "Map the upload request path",
                "Explore",
                "Trace an upload request from the router to the storage write. Name each function it passes through, and say where the client id is first known.",
                done,
                Some(
                    "Uploads go through auth, then the size check, then storage. The client id is known right after auth, in `AuthLayer::call`.",
                ),
            ),
        ),
        item(131, Some(103), read("src/routes/upload.rs")),
        item(132, Some(103), grep("fn upload", "src/routes/upload.rs:14")),
        item(133, Some(103), read("src/auth/mod.rs")),
        item(134, Some(103), read("src/middleware.rs")),
        item(
            104,
            None,
            text(
                "Auth already knows the client id, so the limiter can sit right after it. I'll run the baseline benchmark and the implementation in the background, and get a review of the auth change meanwhile.",
            ),
        ),
        item(
            105,
            None,
            agent_call(
                "Benchmark uploads before the change",
                "general-purpose",
                "Run the upload benchmarks on `main` and save the results to `target/bench-baseline.json`.",
                done,
                Some("Started in the background."),
            ),
        ),
        item(141, Some(105), read("benches/uploads.rs")),
        item(
            142,
            Some(105),
            ItemBody::ToolCall(bash(
                "Run the upload benchmarks",
                "cargo bench --bench uploads -- --save-baseline main",
                ToolCallStatus::Failed,
                Some("Stopped."),
            )),
        ),
        item(
            106,
            None,
            agent_call(
                "Implement the token bucket",
                "general-purpose",
                "Implement a per-client token bucket in `src/limit/bucket.rs`, with the capacity and the refill rate read from the config. Use the clock abstraction the code already has. Write property tests, run them, and fix what fails.",
                done,
                Some("Started in the background."),
            ),
        ),
        item(150, Some(106), read("src/limit/mod.rs")),
        item(
            151,
            Some(106),
            agent_call(
                "Find existing clock abstractions",
                "Explore",
                "Find how the code reads the time, and whether tests can fake it.",
                done,
                Some("There is a `Clock` trait in `src/clock.rs`, with a `FakeClock` for tests."),
            ),
        ),
        item(160, Some(151), grep("Instant::now", "src/clock.rs:8")),
        item(161, Some(151), read("src/clock.rs")),
        item(162, Some(151), read("src/limit/mod.rs")),
        item(
            152,
            Some(106),
            ItemBody::ToolCall(call("Write", "src/limit/bucket.rs", done, None)),
        ),
        item(
            153,
            Some(106),
            ItemBody::ToolCall(bash(
                "Check that it builds",
                "cargo check -q -p parcel-limit",
                done,
                Some(""),
            )),
        ),
        item(
            154,
            Some(106),
            agent_call(
                "Write property tests for the bucket",
                "general-purpose",
                "Write property tests for `Bucket` in `src/limit/bucket.rs` with proptest. Cover: a client never takes more than the capacity in a burst; after waiting `n / refill` seconds, `n` more takes succeed; clients do not share tokens. Use `FakeClock`. Run the tests and fix the bucket if a property fails.",
                ToolCallStatus::Running,
                None,
            ),
        ),
        item(
            170,
            Some(154),
            text("I'll check which proptest version the lockfile pins before writing the tests."),
        ),
        item(
            171,
            Some(154),
            agent_call(
                "Check the proptest version in the lockfile",
                "Explore",
                "Which proptest version does Cargo.lock pin?",
                done,
                Some("proptest 1.5.0"),
            ),
        ),
        item(180, Some(171), read("Cargo.lock")),
        item(181, Some(171), grep("proptest", "Cargo.lock:1204")),
        item(172, Some(154), read("src/limit/bucket.rs")),
        item(
            173,
            Some(154),
            ItemBody::ToolCall(call("Write", "tests/bucket_props.rs", done, None)),
        ),
        item(174, Some(154), ItemBody::ToolCall(failed_test)),
        item(
            175,
            Some(154),
            text(
                "`try_take` checks the count before it subtracts, so one take passes over the capacity. I'll fix the comparison and rerun.",
            ),
        ),
        item(176, Some(154), edit("src/limit/bucket.rs", done)),
        item(
            177,
            Some(154),
            ItemBody::ToolCall(bash(
                "Run the bucket's property tests",
                "cargo test -q -p parcel-limit --test bucket_props",
                done,
                Some("test result: ok. 6 passed; 0 failed"),
            )),
        ),
        item(
            178,
            Some(154),
            edit("tests/bucket_props.rs", ToolCallStatus::Running),
        ),
        item(
            107,
            None,
            agent_call(
                "Review the auth middleware change",
                "code-reviewer",
                "Review the change to `src/auth/middleware.rs` on this branch for correctness and for requests that skip auth.",
                ToolCallStatus::Failed,
                Some("API error 529: overloaded"),
            ),
        ),
        item(190, Some(107), read("src/auth/middleware.rs")),
        item(
            191,
            Some(107),
            ItemBody::ToolCall(bash(
                "Show the change",
                "git diff main -- src/auth",
                done,
                Some("+    let client = ClientId::from_token(&token)?;"),
            )),
        ),
        item(192, Some(107), read("src/auth/token.rs")),
        item(
            108,
            None,
            agent_call(
                "Check the upload limits in the deploy config",
                "Explore",
                "Read the upload limits the deployment sets today, so the new defaults match them.",
                ToolCallStatus::Running,
                None,
            ),
        ),
        item(195, Some(108), read("deploy/uploads.toml")),
        item(
            196,
            Some(108),
            ItemBody::ToolCall(bash(
                "Read the live upload config",
                "kubectl get configmap uploads -o yaml",
                ToolCallStatus::Running,
                None,
            )),
        ),
        item(
            197,
            Some(108),
            ItemBody::Approval(Approval {
                pending: PendingId::new(MAP_APPROVAL.to_owned()),
                tool: "Bash".to_owned(),
                summary: "kubectl get configmap uploads -o yaml".to_owned(),
                input: serde_json::json!({"command": "kubectl get configmap uploads -o yaml", "description": "Read the live upload config"}),
                edit: None,
                reason: Some("The command reads the cluster's configuration".to_owned()),
                answer: AnswerState::Waiting,
                tool_call: Some(ItemId::new(196)),
            }),
        ),
        item(
            109,
            None,
            text("The review stopped on an API error. I'll retry it once the bucket lands."),
        ),
    ];
    let background =
        |id: &str, kind, description: &str, status, started, ended: Option<u64>, tool_calls| {
            BackgroundTask {
                id: BackgroundTaskId::new(id.to_owned()),
                kind,
                description: description.to_owned(),
                status,
                started_at: at(now, started),
                ended_at: ended.map(|ended| at(now, ended)),
                tool_calls,
                call: None,
            }
        };
    let details = AgentDetails {
        background_tasks: vec![
            background(
                "demo-map-task-1",
                BackgroundTaskKind::Agent,
                "Benchmark uploads before the change",
                BackgroundTaskStatus::Stopped,
                380,
                Some(198),
                2,
            ),
            background(
                "demo-map-task-2",
                BackgroundTaskKind::Agent,
                "Implement the token bucket",
                BackgroundTaskStatus::Running,
                368,
                None,
                5,
            ),
            background(
                "demo-map-task-3",
                BackgroundTaskKind::Command,
                "cargo watch -x check",
                BackgroundTaskStatus::Running,
                423,
                None,
                0,
            ),
        ],
        subagents: map_subagents(now),
        ..details()
    };
    Sample {
        summary,
        items,
        details,
    }
}

/// The parser agent's background agents as the map shows them, with its foreground subagent:
/// more than the map lists before it folds the oldest ended ones.
fn parser_subagents(now: SystemTime) -> Vec<Subagent> {
    let tasks = parser_background_tasks(now);
    let foreground = Subagent {
        item: ItemId::new(4),
        parent: None,
        description: "Find where the parser builds its errors".to_owned(),
        agent_type: Some("Explore".to_owned()),
        run: SubagentRun::Foreground,
        status: SubagentStatus::Done,
        started_at: at(now, 1600),
        ended_at: Some(at(now, 1540)),
        tokens: Some(11_800),
        tool_calls: 4,
        last_tool: None,
        error: None,
        turn: 20,
        task: None,
    };
    let background = tasks
        .into_iter()
        .filter(|task| task.kind == BackgroundTaskKind::Agent)
        .zip(200_u32..)
        .map(|(task, item)| Subagent {
            item: ItemId::new(item),
            parent: None,
            description: task.description,
            agent_type: Some("general-purpose".to_owned()),
            run: SubagentRun::Background,
            status: match task.status {
                BackgroundTaskStatus::Running => SubagentStatus::Running,
                BackgroundTaskStatus::Done => SubagentStatus::Done,
                BackgroundTaskStatus::Failed => SubagentStatus::Failed,
                BackgroundTaskStatus::Stopped => SubagentStatus::Stopped,
            },
            started_at: task.started_at,
            ended_at: task.ended_at,
            tokens: Some(u64::from(task.tool_calls) * 2_300),
            tool_calls: task.tool_calls,
            last_tool: None,
            error: (task.status == BackgroundTaskStatus::Failed)
                .then(|| "The grammar file did not parse: unexpected `|` on line 41".to_owned()),
            turn: 20,
            task: Some(task.id),
        });
    std::iter::once(foreground).chain(background).collect()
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
            resets_at: Some(in_future(now, 3 * 3600 + 12 * 60)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(at(now, 3 * 60)),
        },
    );
    usage.windows.insert(
        UsageWindow::SevenDay,
        WindowUsage {
            utilization: Some(0.86),
            resets_at: Some(in_future(now, 4 * 24 * 3600)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(at(now, 3 * 60)),
        },
    );
    usage
}

/// The demo user's home folder on the server.
const DEMO_HOME: &str = "/home/dev";

fn accounts() -> Vec<Account> {
    vec![
        Account {
            id: AccountId::DEFAULT,
            name: "Personal".to_owned(),
            folder: PathBuf::from("/home/dev/.claude"),
            credentials: CredentialSource::SignIn,
        },
        Account {
            id: AccountId::new(WORK_ACCOUNT),
            name: "Work".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-work"),
            credentials: CredentialSource::SignIn,
        },
        Account {
            id: AccountId::new(LAB_ACCOUNT),
            name: "Lab".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-lab"),
            credentials: CredentialSource::Environment,
        },
        Account {
            id: AccountId::new(CLIENT_ACCOUNT),
            name: "Client".to_owned(),
            folder: PathBuf::from("/home/dev/.claude-client"),
            credentials: CredentialSource::SignIn,
        },
    ]
}

/// Whether `machine`'s demo daemon finds a login. On this computer, the client account signs in
/// once its card asks again, and an added account once it is asked a second time: the demo's
/// stand-in for the user running the command in a terminal. On a server, an account signs in
/// once the server lists it: an added one at the next listing.
fn account_state(state: &AppState, machine: MachineId, account: Account) -> AccountState {
    let this = machine == local::THIS;
    let known = local::this(state).sign_ins.sign_in(account.id);
    let card_asks = state.ui.selected == Some(AgentId::new(SIGN_IN_AGENT))
        && state.ui.dialog.is_none()
        && !local::this(state).sign_ins.states.is_empty();
    let listed = state
        .machines
        .get(machine)
        .is_some_and(|known| known.accounts.iter().any(|kept| kept.id == account.id));
    let signed_in = match account.id.get() {
        _ if !this => listed,
        CLIENT_ACCOUNT => known == Some(SignIn::SignedIn) || card_asks,
        id if id > CLIENT_ACCOUNT => known.is_some(),
        _ => true,
    };
    let sign_in = if signed_in {
        SignIn::SignedIn
    } else {
        SignIn::NotSignedIn
    };
    let folder = account.folder.to_string_lossy().replace('\'', r"'\''");
    let sign_in_command = if account.id.is_default() {
        "claude auth login".to_owned()
    } else {
        format!("CLAUDE_CONFIG_DIR='{folder}' claude auth login")
    };
    // This computer's work account runs through Amazon Bedrock, which its settings choose.
    let route = if this && account.id.get() == WORK_ACCOUNT {
        ClaudeRoute::Bedrock
    } else {
        ClaudeRoute::Anthropic
    };
    AccountState {
        account,
        sign_in,
        sign_in_command,
        route,
    }
}

/// The list `machine`'s demo daemon answers.
fn accounts_list(state: &AppState, machine: MachineId) -> ResponseBody {
    let accounts = state
        .machines
        .get(machine)
        .map(|known| known.accounts.clone())
        .unwrap_or_default();
    ResponseBody::Accounts {
        accounts: accounts
            .into_iter()
            .map(|account| account_state(state, machine, account))
            .collect(),
        environment_credentials: EnvironmentCredentials::Set,
    }
}

/// What `machine`'s demo daemon answers to an account's addition or change: the account, made
/// from that machine's accounts. A removal needs only an answer.
fn account_answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Result<ResponseBody, RequestError> {
    let accounts = state
        .machines
        .get(machine)
        .map(|known| known.accounts.as_slice())
        .unwrap_or_default();
    match request {
        Request::AccountsAdd(params) => {
            let id = accounts
                .iter()
                .map(|account| account.id)
                .max()
                .and_then(AccountId::next)
                .unwrap_or(AccountId::DEFAULT);
            let folder = params.folder.clone().unwrap_or_else(|| {
                in_folder(
                    DEMO_HOME,
                    cockpit_protocol::account_folder_name(&params.name),
                )
            });
            let account = Account {
                id,
                name: params.name.trim().to_owned(),
                folder,
                credentials: params.credentials,
            };
            Ok(ResponseBody::Account(account_state(
                state, machine, account,
            )))
        }
        Request::AccountsChange(params) => {
            let Some(mut account) = accounts
                .iter()
                .find(|account| account.id == params.account)
                .cloned()
            else {
                return Err(refused(
                    ErrorCode::NotFound,
                    "The demo has no such account.",
                ));
            };
            if let Some(name) = &params.name {
                account.name.clone_from(name);
            }
            if let Some(credentials) = params.credentials {
                account.credentials = credentials;
            }
            Ok(ResponseBody::Account(account_state(
                state, machine, account,
            )))
        }
        _ => Ok(ResponseBody::Done),
    }
}

/// What `machine`'s daemon would change after an account request: its accounts, and on this
/// computer the agents whose account signed in.
fn apply_account_request(state: &mut AppState, machine: MachineId, request: &Request) {
    match request {
        Request::AccountsList if machine == local::THIS => {
            let signed_in: Vec<AccountId> = local::this(state)
                .accounts
                .iter()
                .filter(|account| {
                    account_state(state, machine, (*account).clone()).sign_in == SignIn::SignedIn
                })
                .map(|account| account.id)
                .collect();
            for entry in state.agents.values_mut() {
                let summary = &mut entry.summary;
                if summary.sign_in_wait == SignInWait::Waiting
                    && signed_in.contains(&summary.account)
                {
                    summary.sign_in_wait = SignInWait::NotWaiting;
                    summary.status = AgentStatus::Idle;
                }
            }
        }
        Request::AccountsAdd(_) | Request::AccountsChange(_) => {
            let Ok(ResponseBody::Account(added)) = account_answer(state, machine, request) else {
                return;
            };
            let account = added.account;
            let Some(known) = state.machines.get_mut(machine) else {
                return;
            };
            match known.accounts.iter_mut().find(|kept| kept.id == account.id) {
                Some(kept) => *kept = account,
                None => known.accounts.push(account),
            }
        }
        Request::AccountsRemove(params) => {
            if let Some(known) = state.machines.get_mut(machine) {
                known
                    .accounts
                    .retain(|account| account.id != params.account);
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
            resets_at: Some(in_future(now, 40 * 60)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(at(now, 2 * 3600)),
        },
    );
    usage.windows.insert(
        UsageWindow::SevenDay,
        WindowUsage {
            utilization: Some(0.31),
            resets_at: Some(in_future(now, 6 * 24 * 3600)),
            status: RateLimitStatus::Allowed,
            updated_at: Some(at(now, 2 * 3600)),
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
            id: ClaudeSessionId::new(format!("demo-past-long-{index}")),
            title: title.to_owned(),
            folder: in_folder(PLATFORM_FOLDER, folder),
            last_activity: at(now, index * 7 * 60),
            turns: 12,
            first_prompt: Some(format!(
                "Pick up where we left off: {}",
                title.to_lowercase()
            )),
            // Every third one ran with the lab's API key.
            account: AccountId::new(if index % 3 == 0 {
                LAB_ACCOUNT
            } else {
                WORK_ACCOUNT
            }),
        });
    }
    sessions.extend([
        PastSession {
            id: ClaudeSessionId::new("demo-past-1".to_owned()),
            title: "Tokenizer speedup".to_owned(),
            folder: PathBuf::from(PARSER_FOLDER),
            last_activity: at(now, 3 * 3600),
            turns: 37,
            first_prompt: Some(
                "Make the tokenizer faster on long expressions, without a new dependency."
                    .to_owned(),
            ),
            account: AccountId::DEFAULT,
        },
        PastSession {
            id: ClaudeSessionId::new("demo-past-2".to_owned()),
            title: "Error page redesign".to_owned(),
            folder: PathBuf::from("/home/dev/projects/docs-site"),
            last_activity: at(now, 3 * 24 * 3600),
            turns: 22,
            first_prompt: Some("Redesign the error page so it says what to do next.".to_owned()),
            account: AccountId::DEFAULT,
        },
    ]);
    sessions
}

#[cfg(test)]
mod tests {
    use cockpit_app::prefs;
    use cockpit_app::state::daemon_update::{DaemonUpdate, FailedUpdate};
    use cockpit_app::state::{Dialog, HistoryState, WaitingKind};
    use cockpit_protocol::{
        AgentParams, AnswerParams, ClaudeDefaultsParams, FoldersListParams, HistoryParams,
        MarkParams, PlanAnswer, PlanDecision, PromptDelivery, PromptParams, ReadFileParams,
        RenameParams, TerminalOpenParams, TerminalParams, TerminalSize,
    };

    use super::*;
    use crate::desktop_state::DesktopDialog;

    #[test]
    fn the_demo_names_a_high_default_effort_for_opus_alone() {
        let state = state(&label());
        let ask = |model: Option<&str>| {
            let request = Request::ClaudeDefaults(ClaudeDefaultsParams {
                account: AccountId::DEFAULT,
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
    fn each_sample_lists_its_rows_in_the_order_the_transcript_shows_them() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let samples = [
            parser_agent(now),
            question_agent(now),
            approval_agent(now),
            plan_agent(now),
            benchmark_agent(now),
            exited_agent(now),
            live_agent(now),
            map_agent(now),
            sign_in_agent(now),
        ];

        for sample in samples {
            let ids: Vec<ItemId> = sample
                .items
                .iter()
                .filter(|item| item.parent.is_none())
                .map(|item| item.id)
                .collect();
            assert!(
                ids.is_sorted_by(|before, after| before < after),
                "agent {}: {ids:?}",
                sample.summary.id.get()
            );
        }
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
    fn this_computers_accounts_copy_to_the_demo_server() {
        use cockpit_app::state::accounts::{self, AccountsPage, AccountsView};
        use cockpit_app::state::pages::Page;
        use cockpit_app::state::{Drafts, account_copy, apply_response};

        let mut state = state(&label());
        let mut drafts = Drafts::default();
        state
            .ui
            .pages
            .open(Page::Accounts(AccountsPage::List(AccountsView {
                machine: local::THIS,
                expanded: None,
                machine_menu: false,
            })));
        account_copy::open(&mut state);

        // As the demo's connection runs each request.
        for outgoing in account_copy::copy(&mut state) {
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
        let names: Vec<String> = accounts::labels(&state, SERVER)
            .into_iter()
            .map(|label| label.name)
            .collect();
        let errors: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();

        assert_eq!(names, ["Personal", "Work", "Lab", "Client"]);
        assert!(errors.is_empty(), "{errors:?}");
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

        live_tick(&mut state, 0);
        let started = status(&state);
        live_tick(&mut state, 1);
        let finished = status(&state);
        live_tick(&mut state, 2);
        live_tick(&mut state, 3);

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
                // Its account waits for a sign-in: no answer is asked.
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
        assert!(cockpit_app::state::accounts::sign_in_turn(sign_in).is_some());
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
                "Renew the staging certificates",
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
    fn the_server_answers_with_its_own_sessions_folders_accounts_and_no_files() {
        let state = state(&label());
        let ask = |request: Request| answer_from(&state, SERVER, &request);
        let agent = SERVER.app_agent(AgentId::new(1));

        let sessions = ask(Request::SessionsList);
        let folders = ask(Request::FoldersList(FoldersListParams {
            path: PathBuf::from("/home/dev/"),
        }));
        let accounts = ask(Request::AccountsList);
        let file = ask(Request::AgentReadFile(ReadFileParams {
            agent,
            path: PathBuf::from(SERVER_FOLDER).join("README.md"),
            ignored: IgnoredSearch::Quick,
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
        let Ok(ResponseBody::Accounts { accounts, .. }) = accounts else {
            panic!("the accounts, not {accounts:?}");
        };
        assert_eq!(accounts.len(), 1);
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

        let sessions: BTreeSet<&ClaudeSessionId> = state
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

        assert_eq!(names, ["main", "machines", "update"]);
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

        showcase(&mut state, Scene::Main);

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

        showcase(&mut state, Scene::Machines);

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
    fn the_update_scene_shows_gpu_box_restarting_a_daemon_it_received_and_checked() {
        let mut state = state(&label());

        showcase(&mut state, Scene::Update);

        assert_eq!(daemon_update::shown(&state), Some(GPU_SERVER));
        let Some(DaemonUpdate::Running(progress)) = state
            .machines
            .get(GPU_SERVER)
            .and_then(|server| server.update.as_ref())
        else {
            panic!("expected gpu-box's update under way");
        };
        assert_eq!(progress.step, UpdateStep::Restart);
        assert_eq!(progress.sent, Some(all_sent()));
    }

    /// `PathBuf::join` writes a backslash on Windows, and a folder written so matches none of
    /// the tree's: its files never show.
    #[test]
    fn the_machines_scene_opens_its_folders_by_their_unix_paths() {
        let mut state = state(&label());

        showcase(&mut state, Scene::Machines);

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
    fn the_showcase_waits_on_one_agent_per_machine_with_two_accounts() {
        let mut state = state(&label());

        showcase(&mut state, Scene::Machines);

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
        let no_two_sessions: BTreeSet<&ClaudeSessionId> = state
            .agents
            .values()
            .filter_map(|entry| entry.summary.session.as_ref())
            .collect();
        assert_eq!(waiting_on(local::THIS), 1);
        assert_eq!(waiting_on(SERVER), 1);
        assert_eq!(state.machines.len(), 3);
        assert_eq!(local::this(&state).accounts.len(), 2);
        assert!(titles_start_with_a_letter);
        assert_eq!(no_two_sessions.len(), state.agents.len());
        assert!(
            state.agents.contains_key(&AgentId::new(1)),
            "the showcase keeps agent 1, which the demo selects and its draft quotes"
        );
    }
}
