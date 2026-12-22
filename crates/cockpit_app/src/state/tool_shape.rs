//! What a tool call's title line and its IN block show, by the kind of tool, in each app's chat.

use std::path::PathBuf;

use cockpit_protocol::{Approval, ToolCall, ToolKind};
use serde_json::Value;

use super::file_edits;
use crate::path_style::PathStyle;
use crate::render::SearchTool;

/// Claude Code's shell tool. Without its input, its summary is the command's first line.
const BASH_TOOL: &str = "Bash";
/// Claude Code's tool that reads a file.
const READ_TOOL: &str = "Read";
/// Claude Code's tool that starts a skill.
const SKILL_TOOL: &str = "Skill";

/// The prefix and separator of an MCP tool's name, as in `mcp__server__tool`.
const MCP_TOOL_PREFIX: &str = "mcp__";
const MCP_TOOL_SEPARATOR: &str = "__";

/// The input fields of a shell command, as Claude Code's `Bash` tool sends them.
pub(super) const COMMAND_FIELD: &str = "command";
const DESCRIPTION_FIELD: &str = "description";

/// The input field of the line `Read` starts at.
const OFFSET_FIELD: &str = "offset";

/// What a call does, as far as the chat groups, counts and folds calls by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAction {
    Command,
    Read,
    Search,
    Skill,
    Other,
}

impl ToolAction {
    /// The call's kind says it. A call of an event log saved before kinds existed has none: the
    /// name of its tool in Claude Code says it.
    pub fn of(call: &ToolCall) -> Self {
        match &call.kind {
            Some(ToolKind::Command) => Self::Command,
            Some(ToolKind::FileRead { .. }) => Self::Read,
            Some(ToolKind::Search) => Self::Search,
            Some(ToolKind::Skill) => Self::Skill,
            Some(
                ToolKind::FileEdit { .. }
                | ToolKind::Web
                | ToolKind::Mcp(_)
                | ToolKind::Subagent
                | ToolKind::Other,
            ) => Self::Other,
            None if call.tool == BASH_TOOL => Self::Command,
            None if call.tool == READ_TOOL => Self::Read,
            None if call.tool.parse::<SearchTool>().is_ok() => Self::Search,
            None if call.tool == SKILL_TOOL => Self::Skill,
            None => Self::Other,
        }
    }
}

/// Whether the file view shows what the call read, so that the chat leaves its output out. Codex
/// reads files with shell commands, whose output shows as any command's.
pub fn reads_in_file_view(call: &ToolCall) -> bool {
    ToolAction::of(call) == ToolAction::Read
        && !matches!(ToolShape::new(call), ToolShape::Command { .. })
}

/// Whether a call's line in a subagent or a run of reads opens on its output, which shows nowhere
/// else: a search, or a read by a command.
pub fn opens_on_output(call: &ToolCall) -> bool {
    match ToolAction::of(call) {
        ToolAction::Search => true,
        ToolAction::Read => !reads_in_file_view(call),
        ToolAction::Command | ToolAction::Skill | ToolAction::Other => false,
    }
}

/// The file a call reads or changes, as its kind or its input names it.
pub(super) fn file_path(call: &ToolCall) -> Option<PathBuf> {
    let path = match &call.kind {
        Some(ToolKind::FileRead { path } | ToolKind::FileEdit { path }) => path.clone(),
        _ => file_edits::FILE_FIELDS
            .iter()
            .find_map(|field| call.input.get(field)?.as_str())
            .map(PathBuf::from)?,
    };
    Some(without_dots(path))
}

/// The file a read reads, for a count of the files read.
pub fn read_file(call: &ToolCall) -> PathBuf {
    file_path(call).unwrap_or_else(|| PathBuf::from(&call.summary))
}

/// `path` where it leads. Codex joins a command's folder with the path the command names, which
/// may climb with `..`.
fn without_dots(path: PathBuf) -> PathBuf {
    let style = PathStyle::of(&path);
    let text = path.to_string_lossy();
    if style.is_absolute(&text) && style.goes_up(&text) {
        PathBuf::from(style.resolve(&text, ""))
    } else {
        path
    }
}

/// Whether an approval asks to run a command. An approval has no kind: its input says it.
pub(super) fn asks_for_command(approval: &Approval) -> bool {
    let has_command = approval
        .input
        .get(COMMAND_FIELD)
        .is_some_and(Value::is_string);
    approval.tool == BASH_TOOL || (has_command && named_mcp_parts(&approval.tool).is_none())
}

/// What a tool call's title line and its IN block show, by the kind of tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolShape {
    /// A shell command: the description Claude Code sends with it on the title line, the command
    /// in the IN block.
    Command {
        description: Option<String>,
        command: String,
    },
    /// An MCP tool, as "Search [find_pages]": its server and its name on the title line, its
    /// input as JSON in the IN block.
    Mcp {
        server: String,
        tool: String,
        input: Option<String>,
    },
    /// A tool that names a file, such as `Read`: its summary opens the file view, at the line
    /// the call starts at.
    File { path: PathBuf, line: Option<u32> },
    /// Any other tool: its name and summary (a path, a pattern, a URL) on the title line.
    Other,
}
impl ToolShape {
    pub fn new(call: &ToolCall) -> Self {
        if let Some((server, tool)) = mcp_parts(call) {
            let input = match &call.input {
                Value::Object(fields) if !fields.is_empty() => {
                    serde_json::to_string_pretty(&call.input).ok()
                }
                _ => None,
            };
            return Self::Mcp {
                server: capitalized(server),
                tool: tool.to_owned(),
                input,
            };
        }
        let field = |name: &str| {
            call.input
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let command = field(COMMAND_FIELD).or_else(|| {
            (ToolAction::of(call) == ToolAction::Command && !call.summary.is_empty())
                .then(|| call.summary.clone())
        });
        if let Some(command) = command {
            return Self::Command {
                description: field(DESCRIPTION_FIELD),
                command,
            };
        }
        match file_edits::FILE_FIELDS.iter().find_map(|name| field(name)) {
            Some(path) => Self::File {
                path: PathBuf::from(path),
                line: call
                    .input
                    .get(OFFSET_FIELD)
                    .and_then(Value::as_u64)
                    .and_then(|line| u32::try_from(line).ok())
                    .filter(|&line| line > 0),
            },
            None => Self::Other,
        }
    }

    /// The text of the IN block.
    pub fn input(&self) -> Option<&str> {
        match self {
            Self::Command { command, .. } => Some(command),
            Self::Mcp { input, .. } => input.as_deref(),
            Self::File { .. } | Self::Other => None,
        }
    }
}
/// "search" reads "Search".
fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
/// A call's name as a message's row says it: `Bash`, or an MCP tool's server, as `Tickets`.
pub fn call_name(call: &ToolCall) -> String {
    mcp_parts(call).map_or_else(|| call.tool.clone(), |(server, _)| capitalized(server))
}
/// The server and the tool of an MCP call.
fn mcp_parts(call: &ToolCall) -> Option<(&str, &str)> {
    match &call.kind {
        Some(ToolKind::Mcp(id)) => Some((&id.server, &id.tool)),
        _ => named_mcp_parts(&call.tool),
    }
}
/// The server and the tool of an MCP tool's name, as `tickets` and `list` in
/// `mcp__tickets__list`.
fn named_mcp_parts(tool: &str) -> Option<(&str, &str)> {
    let name = tool.strip_prefix(MCP_TOOL_PREFIX)?;
    Some(name.split_once(MCP_TOOL_SEPARATOR).unwrap_or((name, "")))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{McpToolId, ToolCallStatus};

    use super::*;

    fn call(tool: &str, summary: &str, status: ToolCallStatus) -> ToolCall {
        ToolCall {
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            kind: None,
            input: serde_json::Value::Null,
            status,
            output: None,
            exit_code: None,
            edit: None,
        }
    }

    #[test]
    fn a_call_is_named_by_its_tool_or_its_mcp_server() {
        let name = |tool: &str| call_name(&call(tool, "", ToolCallStatus::Done));

        assert_eq!(name("Bash"), "Bash");
        assert_eq!(name("mcp__tickets__list_tickets"), "Tickets");
        assert_eq!(name("mcp__notes"), "Notes");
        let of_kind = ToolCall {
            kind: Some(ToolKind::Mcp(McpToolId {
                server: "my__notes".to_owned(),
                tool: "list".to_owned(),
            })),
            ..call("mcp__my__notes__list", "", ToolCallStatus::Done)
        };
        assert_eq!(call_name(&of_kind), "My__notes");
    }

    fn shell(command: &str, kind: ToolKind) -> ToolCall {
        ToolCall {
            kind: Some(kind),
            input: serde_json::json!({"command": command, "cwd": "/work/app"}),
            ..call("Shell", command, ToolCallStatus::Done)
        }
    }

    fn read_of(path: &str) -> ToolKind {
        ToolKind::FileRead {
            path: PathBuf::from(path),
        }
    }

    #[test]
    fn a_calls_kind_says_what_it_does_and_an_older_logs_call_goes_by_its_name() {
        let named = |tool: &str| ToolAction::of(&call(tool, "", ToolCallStatus::Done));

        assert_eq!(
            ToolAction::of(&shell("cargo test", ToolKind::Command)),
            ToolAction::Command
        );
        assert_eq!(
            ToolAction::of(&shell("cat a.rs", read_of("/work/app/a.rs"))),
            ToolAction::Read
        );
        assert_eq!(
            ToolAction::of(&shell("rg total", ToolKind::Search)),
            ToolAction::Search
        );
        assert_eq!(named("Bash"), ToolAction::Command);
        assert_eq!(named("Read"), ToolAction::Read);
        assert_eq!(named("Grep"), ToolAction::Search);
        assert_eq!(named("Skill"), ToolAction::Skill);
        assert_eq!(named("Shell"), ToolAction::Other);
    }

    #[test]
    fn a_read_by_a_command_keeps_its_output() {
        let by_command = shell("cat a.rs", read_of("/work/app/a.rs"));
        let by_tool = call("Read", "a.rs", ToolCallStatus::Done);

        assert!(!reads_in_file_view(&by_command) && opens_on_output(&by_command));
        assert!(reads_in_file_view(&by_tool) && !opens_on_output(&by_tool));
    }

    #[test]
    fn a_call_names_the_file_its_kind_names() {
        let read = shell("cat ../lib/a.rs", read_of("/work/app/../lib/a.rs"));

        assert_eq!(file_path(&read), Some(PathBuf::from("/work/lib/a.rs")));
        assert_eq!(file_path(&shell("ls", ToolKind::Search)), None);
    }

    #[test]
    fn a_command_shows_its_description_and_its_command() {
        let with_input = |input: serde_json::Value| ToolCall {
            input,
            ..call("Bash", "cargo test", ToolCallStatus::Done)
        };

        assert_eq!(
            ToolShape::new(&with_input(serde_json::json!({
                "command": "cargo test\n--quiet",
                "description": "Run the tests",
            }))),
            ToolShape::Command {
                description: Some("Run the tests".to_owned()),
                command: "cargo test\n--quiet".to_owned(),
            }
        );
        assert_eq!(
            ToolShape::new(&with_input(serde_json::Value::Null)),
            ToolShape::Command {
                description: None,
                command: "cargo test".to_owned(),
            }
        );
        assert_eq!(
            ToolShape::new(&call("Read", "src/main.rs", ToolCallStatus::Done)),
            ToolShape::Other
        );
    }
    #[test]
    fn a_tool_that_names_a_file_links_to_it_at_its_first_line() {
        let read = |input: Value| {
            ToolShape::new(&ToolCall {
                input,
                ..call("Read", "src/main.rs", ToolCallStatus::Done)
            })
        };

        assert_eq!(
            read(serde_json::json!({"file_path": "/work/src/main.rs", "offset": 40})),
            ToolShape::File {
                path: PathBuf::from("/work/src/main.rs"),
                line: Some(40),
            }
        );
        assert_eq!(
            read(serde_json::json!({"file_path": "/work/src/main.rs", "offset": 0})),
            ToolShape::File {
                path: PathBuf::from("/work/src/main.rs"),
                line: None,
            }
        );
        assert_eq!(
            read(serde_json::json!({"notebook_path": "/work/plot.ipynb"})),
            ToolShape::File {
                path: PathBuf::from("/work/plot.ipynb"),
                line: None,
            }
        );
        assert_eq!(
            read(serde_json::json!({"file_path": "/work/shots/sheet05.JPG"})),
            ToolShape::File {
                path: PathBuf::from("/work/shots/sheet05.JPG"),
                line: None,
            }
        );
    }
    #[test]
    fn an_mcp_tool_shows_its_server_its_name_and_its_input() {
        let search = ToolCall {
            input: serde_json::json!({"query": "columns"}),
            ..call("mcp__search__find_pages", "columns", ToolCallStatus::Done)
        };
        let bare = call("mcp__search__list", "", ToolCallStatus::Done);

        assert_eq!(
            ToolShape::new(&search),
            ToolShape::Mcp {
                server: "Search".to_owned(),
                tool: "find_pages".to_owned(),
                input: Some("{\n  \"query\": \"columns\"\n}".to_owned()),
            }
        );
        assert_eq!(
            ToolShape::new(&bare),
            ToolShape::Mcp {
                server: "Search".to_owned(),
                tool: "list".to_owned(),
                input: None,
            }
        );
    }
}
