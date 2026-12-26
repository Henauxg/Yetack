//! The demo's sample agents: their summaries, conversations and details, which both apps' `--demo`
//! show, and what a daemon holding them answers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentDetails, AgentId, AgentStatus, AgentSummary, AllowOnce, AnswerState, Approval,
    ApprovalAnswer, ApprovalDecision, AskedQuestion, BackgroundTask, BackgroundTaskId,
    BackgroundTaskKind, BackgroundTaskStatus, Base64, Capability, ChangedFile, CommandKind,
    ContextCategory, ContextUsage, CostUsd, Decline, EditTexts, Effort, EffortSource, ErrorBody,
    ErrorCode, FileEdit, FreeText, HarnessInfo, HarnessKind, HarnessModel, HarnessModels,
    HarnessVersion, HistoryPage, Image, ImageMediaType, ItemBody, ItemId, Mark, McpScope,
    McpServer, McpServerStatus, McpTool, McpTransport, NoticeKind, OlderItems, PendingId,
    PermissionMode, Plan, PlanUsage, Position, ProfileId, PromptId, Question, QuestionAnswer,
    QuestionOption, RELEASE_VERSION, RateLimitStatus, Repository, Request, Requirement,
    ResponseBody, Selection, SessionId, SessionUse, SignInWait, SlashCommand, Subagent,
    SubagentRun, SubagentStatus, SubagentToolCall, TaskListItem, TaskProgress, TaskStatus,
    Timestamp, TokenUsage, ToolCall, ToolCallStatus, ToolKind, TranscriptItem, TurnEnd,
    TurnOutcome, UsageWindow, UserMessage, WaitingPrompt, WaitingState, WindowUsage,
};
use serde_json::Value;

use crate::path_style::PathStyle;
use crate::state::{AppState, claude_code_version};

pub mod acp;
pub mod agent_changes;
pub mod files;
pub mod model_servers;
pub mod profiles;
pub mod relocation;
pub mod terminals;

/// The image of a message the approval agent got: the app's icon.
const ICON_PNG: &[u8] = include_bytes!("../assets/sample-icon.png");

/// The agent that asks which changes go in the release notes.
pub const QUESTION_AGENT: u32 = 2;

/// The agent that waits for an approval, which the showcase moves to the server.
pub const APPROVAL_AGENT: u32 = 3;

/// The agent that waits for its plan to be approved.
pub const PLAN_AGENT: u32 = 4;

/// The agent that finished its benchmark while the user looked elsewhere.
pub const BENCHMARK_AGENT: u32 = 5;

/// A subagent the selected agent runs in the background, which the showcase leaves out.
pub const FUZZ_TASK: &str = "Write fuzz inputs with unicode";

/// The folders of the parser agent, the benchmark agent and the live agent.
pub const PARSER_FOLDER: &str = "/home/dev/projects/calc-parser";
const SERVICE_FOLDER: &str = "/home/dev/projects/calc-service";
const STREAM_FOLDER: &str = "/home/dev/projects/calc-stream";

/// The exited agent's folder, gone as after a rename: its Resume is refused until it moves.
pub const GONE_FOLDER: &str = "/home/dev/projects/legacy-db";

/// The agent whose conversation grows while the demo runs, to try the chat's scrolling. Its
/// conversation is long, and it loads when the agent first opens, as a daemon's would.
pub const LIVE_AGENT: u32 = 7;

/// The agent that runs in Codex and waits for an approval, one of [`codex_agents`].
pub const CODEX_AGENT: u32 = 10;
/// The agent that runs in Codex and answered.
pub const CODEX_IDLE_AGENT: u32 = 11;
const REPORT_FOLDER: &str = "/home/dev/projects/calc-report";

/// The agent whose profile waits for a sign-in, and its folder.
pub const SIGN_IN_AGENT: u32 = 9;
const SIGN_IN_FOLDER: &str = "/home/dev/projects/billing";

/// The screenshot of the failing test, in a message of the selected agent.
pub const FAILING_TEST_PNG: &[u8] = include_bytes!("../assets/sample-failing-test.png");

/// The selected agent's explanation of the failing test, and its last answer.
pub const COUNT_ITEM: u32 = 15;
pub const COUNT_ANSWER: &str = "The test expects the column to count from 1, and the lexer counts from 0. See `tests/columns.rs:6`. I am fixing the lexer.";
pub const LOOKUP_ITEM: u32 = 20;

/// Other git worktrees of the parser, beside its folder, where the parser agent also edited files.
pub const PARSER_COLUMNS_WORKTREE: &str =
    "/home/dev/projects/calc-parser_GH42Q-report-the-column-of-every-unexpected-token";
pub const PARSER_BENCH_WORKTREE: &str =
    "/home/dev/projects/calc-parser_benchmarks-for-large-inputs";

/// A file of the columns worktree, which the parser agent only read.
pub const POSITION_FILE: &str = "crates/calc-lexer/src/position.rs";

/// Plain `name:line` references, which the daemon looks up: a file the agent read, one it
/// changed, a name two files share, and one that matches nothing.
pub const LOOKUP_ANSWER: &str = "In the columns worktree, the column math is in position.rs:12-20 and the token type in unexpected_token.rs:4. Both crates re-export it from lib.rs:4. The old cache.rs:10 is gone.";

/// How long the working agent's turn has run when the demo starts.
const TURN_ELAPSED: Duration = Duration::from_secs(4 * 60 + 12);

/// Files of the parser's folder.
pub const ERROR_FILE: &str = "src/error.rs";
pub const TEST_FILE: &str = "tests/columns.rs";
pub const LEXER_FILE: &str = "src/lexer.rs";

pub const TEST_TEXT: &str = "use calc_parser::parse;

#[test]
fn an_unexpected_token_reports_its_column() {
    let error = parse(\"1 + * 2\").unwrap_err();
    assert_eq!(error.column, 5);
    assert_eq!(error.message, \"unexpected `*`\");
}
";

pub const LEXER_LINE_BEFORE: &str = "        tokens.push(Token { kind: TokenKind::from_char(character), line, column: column - 1, offset, text: input[offset..offset + character.len_utf8()].to_owned() });\n";

pub const LEXER_LINE_AFTER: &str = "        tokens.push(Token { kind: TokenKind::from_char(character), line, column, offset, text: input[offset..offset + character.len_utf8()].to_owned() });\n";

/// The release notes agent's file, which it reads and then edits: its heading names the version.
pub const CHANGELOG_FILE: &str = "CHANGELOG.md";

pub const CHANGELOG_HEADING_BEFORE: &str = "## Unreleased\n";

pub const CHANGELOG_HEADING_AFTER: &str =
    "## 0.4.0\n\nThe columns release: every error says where it is.\n";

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

/// `path` in the made-up folder `folder`, with `/` as the demo's Linux daemon writes it, also
/// on Windows.
pub fn in_folder(folder: &str, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref().to_string_lossy();
    if PathStyle::Unix.is_absolute(&path) {
        PathBuf::from(path.as_ref())
    } else {
        PathBuf::from(PathStyle::Unix.join(folder, &path))
    }
}

/// The moment `seconds_ago` before `now`.
pub fn at(now: SystemTime, seconds_ago: u64) -> Timestamp {
    let moment = now
        .checked_sub(Duration::from_secs(seconds_ago))
        .unwrap_or(now);
    Timestamp::from_system_time(moment).unwrap_or(Timestamp::from_unix_millis(0))
}

/// The moment `seconds` after `now`.
pub fn in_future(now: SystemTime, seconds: u64) -> Timestamp {
    let moment = now.checked_add(Duration::from_secs(seconds)).unwrap_or(now);
    Timestamp::from_system_time(moment).unwrap_or(Timestamp::from_unix_millis(0))
}

/// What sets a sample agent apart in its summary.
pub struct SummaryParts<'text> {
    pub id: u32,
    pub title: &'text str,
    pub folder: &'text str,
    pub status: AgentStatus,
    pub activity: Option<&'text str>,
    pub pending: u16,
    /// How long the turn has run for a working agent, else how long ago the agent last did
    /// something.
    pub since: Duration,
}

/// A sample agent's summary, its times counted back from `now`.
pub fn summary(parts: SummaryParts<'_>, now: SystemTime) -> AgentSummary {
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
        session: Some(SessionId::new(format!("demo-session-{}", parts.id))),
        session_use: SessionUse::Own,
        position: Position::default(),
        profile: ProfileId::DEFAULT,
        harness: HarnessKind::ClaudeCode,
        sign_in_wait: SignInWait::NotWaiting,
        background_running: 0,
        mark: Mark::Unmarked,
        repository: demo_repository(parts.folder),
        harness_version: Some(HarnessVersion::new(
            claude_code_version::TESTED_VERSION.to_owned(),
        )),
        fork_support: None,
        starting_since: None,
        next_scheduled_at: None,
        task: None,
        model_wait: None,
    }
}

/// A made-up remote for a demo folder, named after the folder without a worktree's suffix.
fn demo_repository(folder: &str) -> Option<Repository> {
    let name = folder.rsplit('/').next()?;
    let name = name.split('_').next().unwrap_or(name);
    (!name.is_empty()).then(|| Repository::from_remote(&format!("example.com/acme/{name}")))
}

pub fn item(id: u32, parent: Option<u32>, body: ItemBody) -> TranscriptItem {
    TranscriptItem {
        id: ItemId::new(id),
        parent: parent.map(ItemId::new),
        body,
    }
}

/// The demo's messages were sent minutes apart, the last one 3 minutes ago. The agent's texts and
/// the turn's end follow the message before them, 40 seconds apart, and never later than `now`.
pub fn date_messages(items: &mut [TranscriptItem], now: SystemTime) {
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

pub fn user(text: &str) -> ItemBody {
    ItemBody::UserMessage(UserMessage {
        text: text.to_owned(),
        images: Vec::new(),
        sent_at: None,
        origin: None,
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
        origin: None,
    })
}

pub fn text(markdown: &str) -> ItemBody {
    ItemBody::AssistantText {
        markdown: markdown.to_owned(),
        sent_at: None,
    }
}

fn call(tool: &str, summary: &str, status: ToolCallStatus, output: Option<&str>) -> ToolCall {
    ToolCall {
        tool: tool.to_owned(),
        summary: summary.to_owned(),
        kind: None,
        input: Value::Null,
        status,
        output: output.map(str::to_owned),
        exit_code: None,
        edit: None,
    }
}

/// A `Bash` call with the description Claude Code sends with it.
pub fn bash(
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

/// What a tool says it does with what it reaches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolEffect {
    Reads,
    Changes,
    Destroys,
}

fn tool(name: &str, description: &str, effect: ToolEffect, calls: u32) -> McpTool {
    McpTool {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        read_only: effect == ToolEffect::Reads,
        destructive: effect == ToolEffect::Destroys,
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
                    ToolEffect::Reads,
                    2,
                ),
                tool(
                    "fetch_page",
                    "Reads one page of the docs",
                    ToolEffect::Reads,
                    0,
                ),
                tool(
                    "reindex",
                    "Rebuilds the docs index",
                    ToolEffect::Destroys,
                    0,
                ),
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
                tool(
                    "list_tickets",
                    "Lists the open tickets",
                    ToolEffect::Reads,
                    1,
                ),
                tool(
                    "read_ticket",
                    "Reads one ticket and its comments",
                    ToolEffect::Reads,
                    0,
                ),
                tool(
                    "search_tickets",
                    "Finds tickets by their text",
                    ToolEffect::Reads,
                    0,
                ),
                tool(
                    "comment",
                    "Adds a comment to a ticket",
                    ToolEffect::Changes,
                    0,
                ),
                tool(
                    "assign_ticket",
                    "Gives a ticket to someone",
                    ToolEffect::Changes,
                    0,
                ),
                tool(
                    "label_ticket",
                    "Sets the labels of a ticket",
                    ToolEffect::Changes,
                    0,
                ),
                tool("close_ticket", "Closes a ticket", ToolEffect::Destroys, 0),
            ],
        },
        // The daemon's own server, which it gives every agent on `claude`'s command line.
        McpServer {
            name: "yetack".to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: Some(format!("yetack {RELEASE_VERSION}")),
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
                    ToolEffect::Reads,
                    1,
                ),
                tool(
                    "read_terminal",
                    "Reads a terminal the user shares with you",
                    ToolEffect::Reads,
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

/// The slash commands of the sample agents that run in `harness`.
pub fn commands_of(harness: HarnessKind) -> Vec<SlashCommand> {
    let mut commands = commands();
    match harness {
        HarnessKind::ClaudeCode => {}
        // Its skills, and the two commands the daemon gives it.
        HarnessKind::Codex => commands.retain(|command| {
            command.kind == CommandKind::Skill
                || matches!(command.name.as_str(), "compact" | "clear")
        }),
        HarnessKind::Acp => commands.clear(),
    }
    commands
}

/// The slash commands of the sample agents that run in Claude Code.
pub fn commands() -> Vec<SlashCommand> {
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

/// The details of a sample agent with nothing of its own: the MCP servers they all have.
pub fn details() -> AgentDetails {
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

/// The default profile's plan: "42%" of its 5 hours, and a week close to its limit.
pub fn plan_usage(now: SystemTime) -> PlanUsage {
    let window = |utilization: f64, resets_in: u64| WindowUsage {
        utilization: Some(utilization),
        resets_at: Some(in_future(now, resets_in)),
        status: RateLimitStatus::Allowed,
        updated_at: Some(at(now, 3 * 60)),
    };
    let mut usage = PlanUsage::default();
    usage
        .windows
        .insert(UsageWindow::FiveHour, window(0.42, 3 * 3600 + 12 * 60));
    usage
        .windows
        .insert(UsageWindow::SevenDay, window(0.86, 4 * 24 * 3600));
    usage
}

/// A sample agent: what its daemon would list, its conversation, and its details.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleAgent {
    pub summary: AgentSummary,
    pub items: Vec<TranscriptItem>,
    pub details: AgentDetails,
}

/// The sample agents of this computer, by id, with their messages dated from `now`. The live
/// agent's conversation comes in pages (`live_history`) and grows by ticks (`live_tick`).
pub fn agents(now: SystemTime) -> Vec<SampleAgent> {
    let mut agents = vec![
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
    for agent in &mut agents {
        date_messages(&mut agent.items, now);
    }
    agents
}

/// The programs the demo's daemons run agents in, with what each offers, as a daemon's welcome
/// lists them.
pub fn harnesses() -> Vec<HarnessInfo> {
    vec![
        HarnessInfo {
            kind: HarnessKind::ClaudeCode,
            capabilities: vec![
                Capability::Fork,
                Capability::ChangeFolder,
                Capability::Transfer,
                Capability::PastSessions,
                Capability::SessionSearch,
                Capability::PlanMode,
                Capability::PlanUsage,
                Capability::McpServers,
                Capability::McpToggle,
                Capability::McpSignIn,
                Capability::McpRemove,
                Capability::ReloadSkills,
                Capability::ReloadPlugins,
                Capability::Defaults,
                Capability::SlashCommands,
                Capability::StopTask,
                Capability::Cost,
            ],
        },
        HarnessInfo {
            kind: HarnessKind::Codex,
            capabilities: vec![
                Capability::Fork,
                Capability::ChangeFolder,
                Capability::Transfer,
                Capability::PastSessions,
                Capability::PlanUsage,
                Capability::McpServers,
                Capability::ReloadSkills,
                Capability::SlashCommands,
                Capability::StopTask,
                Capability::CodeSignIn,
                Capability::ModelList,
            ],
        },
        HarnessInfo {
            kind: HarnessKind::Acp,
            capabilities: vec![
                Capability::Fork,
                Capability::PastSessions,
                Capability::SlashCommands,
                Capability::StopTask,
            ],
        },
    ]
}

/// The models of the demo's Codex, made up.
pub fn codex_models() -> HarnessModels {
    let model = |model: &str, name: &str, efforts: &[Effort]| HarnessModel {
        model: model.to_owned(),
        name: name.to_owned(),
        efforts: efforts.to_vec(),
        default_effort: Some(Effort::Medium),
    };
    HarnessModels {
        models: vec![
            model(
                CODEX_MODEL,
                "GPT Large",
                &[Effort::Low, Effort::Medium, Effort::High, Effort::Ultra],
            ),
            model(
                "gpt-small",
                "GPT Small",
                &[Effort::Low, Effort::Medium, Effort::High],
            ),
        ],
        default_model: Some(CODEX_MODEL.to_owned()),
        default_effort: None,
    }
}

const CODEX_MODEL: &str = "gpt-large";

/// The sample agents that run in Codex, by id, as [`agents`] gives the others.
pub fn codex_agents(now: SystemTime) -> Vec<SampleAgent> {
    let mut agents = vec![codex_agent(now), codex_idle_agent(now)];
    for agent in &mut agents {
        date_messages(&mut agent.items, now);
    }
    agents
}

/// A sample agent's summary, for one that runs in Codex.
fn codex_summary(parts: SummaryParts<'_>, now: SystemTime) -> AgentSummary {
    AgentSummary {
        harness: HarnessKind::Codex,
        harness_version: Some(HarnessVersion::new("0.180.0".to_owned())),
        model: Some(CODEX_MODEL.to_owned()),
        mode: PermissionMode::Auto,
        cache_expires_at: None,
        cost: CostUsd::new(0.0),
        ..summary(parts, now)
    }
}

/// A command as Codex's transcript shows it: `kind` says that it reads a file or searches.
fn shell(command: &str, kind: ToolKind, status: ToolCallStatus, output: Option<&str>) -> ItemBody {
    ItemBody::ToolCall(ToolCall {
        kind: Some(kind),
        input: serde_json::json!({"command": command, "cwd": REPORT_FOLDER}),
        exit_code: (status == ToolCallStatus::Done).then_some(0),
        ..call("Shell", command, status, output)
    })
}

/// A change of one file, as the transcript of a program without Claude Code's tools shows it.
fn file_edit(folder: &str, path: &str, old_text: &str, new_text: &str) -> ItemBody {
    let whole = in_folder(folder, path);
    ItemBody::ToolCall(ToolCall {
        kind: Some(ToolKind::FileEdit {
            path: whole.clone(),
        }),
        input: serde_json::json!({ "file_path": whole }),
        edit: Some(FileEdit {
            path: whole,
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            texts: EditTexts::Kept,
        }),
        ..call("Edit", path, ToolCallStatus::Done, None)
    })
}

/// Codex tells how full the window is, and not what fills it. It does not say which program runs
/// an MCP server, nor which settings name it.
fn codex_details(tokens: u32, changed_files: Vec<ChangedFile>) -> AgentDetails {
    const WINDOW: u32 = 400_000;
    AgentDetails {
        changed_files,
        context: Some(ContextUsage {
            tokens,
            max_tokens: WINDOW,
            percent: u8::try_from(tokens / (WINDOW / 100)).unwrap_or(100),
            categories: Vec::new(),
        }),
        mcp_servers: vec![
            McpServer {
                name: "tickets".to_owned(),
                status: McpServerStatus::Connected,
                error: None,
                version: Some("0.9.2".to_owned()),
                transport: Some(McpTransport::Http {
                    url: "https://tickets.example.com/mcp".to_owned(),
                }),
                scope: None,
                tools: vec![
                    tool(
                        "list_tickets",
                        "Lists the open tickets",
                        ToolEffect::Reads,
                        0,
                    ),
                    tool("close_ticket", "Closes a ticket", ToolEffect::Destroys, 0),
                ],
            },
            McpServer {
                name: "metrics".to_owned(),
                status: McpServerStatus::Failed,
                error: Some("The server did not start within 10 seconds.".to_owned()),
                version: None,
                transport: None,
                scope: None,
                tools: Vec::new(),
            },
            McpServer {
                name: "wiki".to_owned(),
                status: McpServerStatus::NeedsAuth,
                error: None,
                version: None,
                transport: Some(McpTransport::Http {
                    url: "https://wiki.example.com/mcp".to_owned(),
                }),
                scope: None,
                tools: Vec::new(),
            },
        ],
        ..AgentDetails::default()
    }
}

fn codex_agent(now: SystemTime) -> SampleAgent {
    const PUSH: &str = "git push -u origin csv-export";
    const CSV_FILE: &str = "src/csv.rs";
    const REPORT_FILE: &str = "src/report.rs";
    let summary = codex_summary(
        SummaryParts {
            id: CODEX_AGENT,
            title: "Export the report as CSV",
            folder: REPORT_FOLDER,
            status: AgentStatus::NeedsYou,
            activity: Some("Waits for approval: git push"),
            pending: 1,
            since: Duration::from_secs(48),
        },
        now,
    );
    let read = ToolKind::FileRead {
        path: in_folder(REPORT_FOLDER, REPORT_FILE),
    };
    let done = ToolCallStatus::Done;
    let bodies = [
        user("Add a CSV export to the report, with the totals on the last line."),
        text("I read how the report builds its lines first."),
        shell(
            "cat src/report.rs",
            read,
            done,
            Some(
                "pub struct Line {\n    pub label: String,\n    pub amount: i64,\n}\n\npub fn total(lines: &[Line]) -> i64 {\n    lines.iter().map(|line| line.amount).sum()\n}\n",
            ),
        ),
        shell(
            "rg 'total\\(' src",
            ToolKind::Search,
            done,
            Some(
                "src/report.rs:6:pub fn total(lines: &[Line]) -> i64 {\nsrc/main.rs:21:    let sum = total(&lines);",
            ),
        ),
        text("`total` gives what the last line needs. The export goes in a module of its own."),
        file_edit(
            REPORT_FOLDER,
            CSV_FILE,
            "",
            "use crate::report::{Line, total};\n\n/// One line per entry, then the total.\npub fn export(lines: &[Line]) -> String {\n    let mut csv = String::from(\"label,amount\\n\");\n    for line in lines {\n        csv.push_str(&format!(\"{},{}\\n\", line.label, line.amount));\n    }\n    csv.push_str(&format!(\"Total,{}\\n\", total(lines)));\n    csv\n}\n",
        ),
        file_edit(
            REPORT_FOLDER,
            "src/main.rs",
            "mod report;\n",
            "mod csv;\nmod report;\n",
        ),
        shell(
            "cargo test csv",
            ToolKind::Command,
            done,
            Some(
                "running 1 test\ntest csv::tests::the_total_comes_last ... ok\n\ntest result: ok. 1 passed; 0 failed",
            ),
        ),
        text("The export works and its test passes. I push the branch, so that you can try it."),
        shell(PUSH, ToolKind::Command, ToolCallStatus::Running, None),
    ];
    let mut items: Vec<TranscriptItem> = (1..)
        .zip(bodies)
        .map(|(id, body)| item(id, None, body))
        .collect();
    let push = items.last().map(|call| call.id);
    let id = u32::try_from(items.len()).unwrap_or(u32::MAX);
    items.push(item(
        id.saturating_add(1),
        None,
        ItemBody::Approval(Approval {
            pending: PendingId::new("demo-codex-approval".to_owned()),
            tool: "Shell".to_owned(),
            summary: PUSH.to_owned(),
            input: serde_json::json!({"command": PUSH, "cwd": REPORT_FOLDER}),
            edit: None,
            reason: Some("The push needs the network, which the sandbox blocks.".to_owned()),
            answer: AnswerState::Waiting,
            tool_call: push,
            always: Vec::new(),
            allow_once: AllowOnce::Offered,
        }),
    ));
    let changed = |path: &str, lines_added| ChangedFile {
        path: in_folder(REPORT_FOLDER, path),
        lines_added,
        lines_removed: 0,
    };
    SampleAgent {
        summary,
        items,
        details: codex_details(
            88_000,
            vec![changed(CSV_FILE, 11), changed("src/main.rs", 1)],
        ),
    }
}

fn codex_idle_agent(now: SystemTime) -> SampleAgent {
    let summary = codex_summary(
        SummaryParts {
            id: CODEX_IDLE_AGENT,
            title: "Explain the rounding",
            folder: REPORT_FOLDER,
            status: AgentStatus::Idle,
            activity: None,
            pending: 0,
            since: Duration::from_secs(35 * 60),
        },
        now,
    );
    let read = ToolKind::FileRead {
        path: in_folder(REPORT_FOLDER, "src/round.rs"),
    };
    let items = vec![
        item(1, None, user("Why does 0.125 show as 0.12 and not 0.13?")),
        item(
            2,
            None,
            shell(
                "cat src/round.rs",
                read,
                ToolCallStatus::Done,
                Some(
                    "/// Rounds half to even.\npub fn round(cents: f64) -> i64 {\n    cents.round_ties_even() as i64\n}\n",
                ),
            ),
        ),
        item(
            3,
            None,
            text(
                "The report rounds a half to the even digit, so 0.125 gives 0.12 and 0.135 gives 0.14. Over many lines, the totals then lean neither up nor down.",
            ),
        ),
        item(
            4,
            None,
            ItemBody::TurnEnd(TurnEnd {
                duration: Duration::from_secs(14),
                cost: CostUsd::new(0.0),
                usage: TokenUsage::default(),
                outcome: TurnOutcome::Completed,
                error: None,
                ended_at: None,
            }),
        ),
    ];
    SampleAgent {
        summary,
        items,
        details: codex_details(24_000, Vec::new()),
    }
}

/// A conversation as a daemon pages it: the last `limit` items before `before`, or the latest
/// ones, with the calls they run under from older pages. `items` are in id order.
pub fn history(items: &[TranscriptItem], before: Option<ItemId>, limit: u16) -> HistoryPage {
    let end = before.map_or(items.len(), |before| {
        items.partition_point(|item| item.id < before)
    });
    let start = end.saturating_sub(usize::from(limit));
    let older = items.get(..start).unwrap_or_default();
    let page = items.get(start..end).unwrap_or_default().to_vec();
    let mut ancestors: Vec<TranscriptItem> = Vec::new();
    let mut wanted: Vec<ItemId> = page.iter().filter_map(|item| item.parent).collect();
    while let Some(id) = wanted.pop() {
        let found = older.iter().find(|item| item.id == id);
        if let Some(found) = found
            && !ancestors.contains(found)
        {
            wanted.extend(found.parent);
            ancestors.push(found.clone());
        }
    }
    ancestors.sort_by_key(|item| item.id);
    HistoryPage {
        items: page,
        older_items: if start > 0 {
            OlderItems::Exist
        } else {
            OlderItems::None
        },
        ancestors,
    }
}

/// The live agent's pages: the latest, then the older one before `before`.
pub fn live_history(before: Option<ItemId>) -> HistoryPage {
    match before {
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
    }
}

/// What a daemon holding `samples`, by the app's agent ids, answers to an agent's history,
/// details and commands, and about its files. `None` for any other request.
pub fn answer(
    samples: &BTreeMap<AgentId, SampleAgent>,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let sample = |agent: &AgentId| {
        samples.get(agent).ok_or_else(|| {
            RequestError::Failed(ErrorBody::new(
                ErrorCode::NotFound,
                "The demo has no such agent.".to_owned(),
            ))
        })
    };
    let answer = match request {
        Request::AgentHistory(params) => sample(&params.agent).map(|sample| {
            ResponseBody::History(history(&sample.items, params.before, params.limit))
        }),
        Request::AgentDetails(params) => {
            sample(&params.agent).map(|sample| ResponseBody::Details {
                details: Box::new(sample.details.clone()),
                last_seq: None,
            })
        }
        Request::AgentCommands(params) => {
            sample(&params.agent).map(|sample| ResponseBody::Commands {
                commands: commands_of(sample.summary.harness),
            })
        }
        Request::ProfilesModels(_) => Ok(ResponseBody::Models(codex_models())),
        Request::AgentListDir(params) => {
            sample(&params.agent).and_then(|_| files::list_dir(&params.path))
        }
        Request::AgentFindFiles(params) => {
            sample(&params.agent).map(|_| files::find_files(&params.name))
        }
        Request::AgentLocateFiles(params) => {
            sample(&params.agent).map(|_| files::locate(&params.paths))
        }
        Request::AgentReadFile(params) => sample(&params.agent).and_then(|sample| {
            let read = files::read_file(&params.path, params.ignored)?;
            Ok(files::with_edits(
                &sample.summary.folder,
                sample.items.iter(),
                read,
            ))
        }),
        _ => return None,
    };
    Some(answer)
}

fn parser_agent(now: SystemTime) -> SampleAgent {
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
    SampleAgent {
        summary,
        items,
        details,
    }
}

fn question_agent(now: SystemTime) -> SampleAgent {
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
                    requirement: Requirement::Required,
                    free_text: FreeText::Accepted,
                    default_answer: None,
                }],
                answer: AnswerState::Answered(vec![QuestionAnswer {
                    selected: vec!["0.4.0".to_owned()],
                    other: None,
                }]),
                decline: Decline::Unavailable,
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
                        requirement: Requirement::Required,
                        free_text: FreeText::Accepted,
                        default_answer: None,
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
                        requirement: Requirement::Required,
                        free_text: FreeText::Accepted,
                        default_answer: None,
                    },
                    AskedQuestion {
                        header: "Tone".to_owned(),
                        text: "How should the notes read?".to_owned(),
                        options: vec![
                            option("Neutral", "Plain statements of what changed"),
                            option("Friendly", "Short and warm, with a thank-you"),
                        ],
                        selection: Selection::Single,
                        requirement: Requirement::Required,
                        free_text: FreeText::Accepted,
                        default_answer: None,
                    },
                ],
                answer: AnswerState::Waiting,
                decline: Decline::Unavailable,
            }),
        ),
    ];
    SampleAgent {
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

fn approval_agent(now: SystemTime) -> SampleAgent {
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
                ICON_PNG,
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
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        ),
    ];
    SampleAgent {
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
            always: None,
        }),
        tool_call,
        always: Vec::new(),
        allow_once: AllowOnce::Offered,
    })
}

fn plan_agent(now: SystemTime) -> SampleAgent {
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
    SampleAgent {
        summary,
        items,
        details: details(),
    }
}

fn benchmark_agent(now: SystemTime) -> SampleAgent {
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
    summary.harness_version = Some(HarnessVersion::new("2.3.1".to_owned()));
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
    SampleAgent {
        summary,
        items,
        details,
    }
}

fn exited_agent(now: SystemTime) -> SampleAgent {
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
    SampleAgent {
        summary,
        items,
        details: details(),
    }
}

/// An agent of the client profile, whose first message found no login.
fn sign_in_agent(now: SystemTime) -> SampleAgent {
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
                text: "The profile Client is not signed in, or its login expired. Run this command in a terminal on the daemon's machine to sign in, then send your message again: CLAUDE_CONFIG_DIR='/home/dev/.claude-client' claude auth login".to_owned(),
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
                error: Some("The profile is not signed in".to_owned()),
                ended_at: None,
            }),
        ),
    ];
    SampleAgent {
        summary,
        items,
        details: details(),
    }
}

fn live_agent(now: SystemTime) -> SampleAgent {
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
    SampleAgent {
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
pub fn filled_entry(id: u32) -> TranscriptItem {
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

/// The agent of the agent map's sample, as the mockup draws it: subagents in the foreground and in
/// the background, nested two deep, one failed, one stopped, one waiting for you, and four of
/// earlier turns.
pub const MAP_AGENT: u32 = 8;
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

fn map_agent(now: SystemTime) -> SampleAgent {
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
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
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
    SampleAgent {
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

/// The live agent's entries: the older page that "Load older messages" brings, the first page,
/// then the live ones, one id per tick.
const LIVE_OLDER_FIRST_ID: u32 = 60;
pub const LIVE_PAGE_FIRST_ID: u32 = 100;
const LIVE_PAGE_LAST_ID: u32 = 239;
pub const LIVE_TICK_FIRST_ID: u32 = 1000;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sample_lists_its_rows_in_the_order_the_transcript_shows_them() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        for sample in agents(now) {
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
    fn every_program_of_the_demo_stops_a_subagent() {
        for harness in harnesses() {
            assert!(
                harness.capabilities.contains(&Capability::StopTask),
                "{:?}",
                harness.kind
            );
        }
    }

    #[test]
    fn a_conversation_pages_the_items_before_the_one_asked() {
        let items: Vec<TranscriptItem> = (1..=4).map(|id| item(id, None, text("a step"))).collect();
        let ids = |page: &HistoryPage| -> Vec<u32> {
            page.items.iter().map(|item| item.id.get()).collect()
        };

        let all = history(&items, None, 100);
        let latest = history(&items, None, 2);
        let older = history(&items, Some(ItemId::new(3)), 2);

        assert_eq!(all.items, items);
        assert_eq!(all.older_items, OlderItems::None);
        assert_eq!(ids(&latest), [3, 4]);
        assert_eq!(latest.older_items, OlderItems::Exist);
        assert_eq!(ids(&older), [1, 2]);
        assert_eq!(older.older_items, OlderItems::None);
    }

    /// A page that starts inside a subagent's work brings the call it runs under, as a daemon's.
    #[test]
    fn a_page_brings_the_calls_its_items_run_under() {
        let items = vec![
            item(1, None, text("the call")),
            item(2, Some(1), text("its step")),
            item(3, Some(2), text("a nested step")),
            item(4, None, text("after it")),
        ];

        let page = history(&items, None, 2);

        let ancestors: Vec<u32> = page.ancestors.iter().map(|item| item.id.get()).collect();
        assert_eq!(ancestors, [1, 2]);
    }

    #[test]
    fn the_samples_answer_what_an_agents_page_asks_and_nothing_else() {
        use cockpit_protocol::{AgentParams, HistoryParams};

        let parser = agents(SystemTime::UNIX_EPOCH).swap_remove(0);
        let known = parser.summary.id;
        let samples = BTreeMap::from([(known, parser.clone())]);
        let history_of = |agent| {
            Request::AgentHistory(HistoryParams {
                agent,
                before: None,
                limit: 100,
            })
        };

        let history = answer(&samples, &history_of(known));
        let details = answer(
            &samples,
            &Request::AgentDetails(AgentParams { agent: known }),
        );
        let commands = answer(
            &samples,
            &Request::AgentCommands(AgentParams { agent: known }),
        );
        let unknown = answer(&samples, &history_of(AgentId::new(99)));

        assert!(
            matches!(history, Some(Ok(ResponseBody::History(page))) if page.items == parser.items)
        );
        assert!(
            matches!(details, Some(Ok(ResponseBody::Details { details, .. })) if *details == parser.details)
        );
        assert!(
            matches!(commands, Some(Ok(ResponseBody::Commands { commands: listed })) if listed == super::commands())
        );
        assert!(
            matches!(unknown, Some(Err(RequestError::Failed(body))) if body.code == ErrorCode::NotFound)
        );
        assert!(answer(&samples, &Request::MachineLoad).is_none());
    }

    #[test]
    fn a_file_comes_with_the_edits_its_agent_made() {
        use cockpit_protocol::{IgnoredSearch, PathOrigin, ReadFileParams};

        let parser = agents(SystemTime::UNIX_EPOCH).swap_remove(0);
        let known = parser.summary.id;
        let samples = BTreeMap::from([(known, parser)]);
        let edits = |path: &str| {
            let read = Request::AgentReadFile(ReadFileParams {
                agent: known,
                path: path.into(),
                ignored: IgnoredSearch::Quick,
                origin: PathOrigin::Text,
            });
            match answer(&samples, &read) {
                Some(Ok(ResponseBody::File { edits, .. })) => edits.unwrap().len(),
                other => panic!("{other:?}"),
            }
        };

        assert_eq!(edits(LEXER_FILE), 1);
        assert_eq!(edits("README.md"), 0);
    }
}
