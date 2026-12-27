//! What Claude Code's tool calls hold: their summary, their edit, their output, what each tool
//! does, and what Claude Code's record of a call says.

use std::path::{Path, PathBuf};

use claude_protocol::{ContentBlock, TaskId, ToolInput};
use cockpit_protocol::{EditTexts, FileEdit, McpServer, McpToolId, ToolKind};
use serde_json::{Map, Value};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::transcript::tools::{MAX_OUTPUT_BYTES, one_line, truncate};

/// The tools that run a subagent. Claude Code has called it both names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString)]
enum SubagentTool {
    Task,
    Agent,
}

/// The tools whose input names a file the agent reads or changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
enum FileTool {
    Read,
    Edit,
    MultiEdit,
    Write,
    NotebookEdit,
}

/// The input fields a summary shows: the first one present wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
enum SummaryField {
    Command,
    FilePath,
    NotebookPath,
    Pattern,
    Url,
    Query,
    Description,
    Prompt,
    Skill,
}

/// The tools that run a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
enum CommandTool {
    Bash,
    BashOutput,
    KillShell,
}

/// The tools that search the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
enum SearchTool {
    Grep,
    Glob,
    #[strum(serialize = "LS")]
    Ls,
}

/// The tools that reach the web.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
enum WebTool {
    WebFetch,
    WebSearch,
}

const SKILL_TOOL: &str = "Skill";
/// Claude Code names an MCP tool `mcp__<server>__<tool>`.
const MCP_TOOL_PREFIX: &str = "mcp__";
const MCP_TOOL_SEPARATOR: &str = "__";

/// Claude Code's record of a `Write` call holds the file as it was before.
const ORIGINAL_FILE_FIELD: &str = "originalFile";

/// The field of Claude Code's record of an `Agent` call that says how the subagent started.
const LAUNCH_STATUS_FIELD: &str = "status";

/// What [`LAUNCH_STATUS_FIELD`] holds when the call started the subagent in the background and
/// returned at once.
const ASYNC_LAUNCHED: &str = "async_launched";

/// The field of Claude Code's record of an `Agent` call that names the subagent's task.
const AGENT_ID_FIELD: &str = "agentId";

/// The field of Claude Code's record of an `Agent` call that holds the report the subagent handed
/// back, in [`REPORT_TEXT_FIELD`]. The call's result only says that the report was delivered.
const REPORT_FIELD: &str = "handbackReport";
const REPORT_TEXT_FIELD: &str = "text";

/// How Claude Code starts the output of a command that failed.
const EXIT_CODE_PREFIX: &str = "Exit code ";
const IMAGE_PLACEHOLDER: &str = "[image]";

pub(crate) fn is_subagent(tool: &str) -> bool {
    tool.parse::<SubagentTool>().is_ok()
}

/// One line for the card's title: the command, the file path (relative to the agent's folder
/// when inside it), the pattern, the URL.
pub(crate) fn summary(input: &Map<String, Value>, folder: &Path) -> String {
    for &field in SummaryField::VARIANTS {
        let key: &str = field.into();
        let Some(Value::String(text)) = input.get(key) else {
            continue;
        };
        let shown = if matches!(field, SummaryField::FilePath | SummaryField::NotebookPath) {
            Path::new(text)
                .strip_prefix(folder)
                .map_or_else(|_| text.clone(), |relative| relative.display().to_string())
        } else {
            text.clone()
        };
        return one_line(&shown);
    }
    String::new()
}

/// What a call of `tool` with `input` does. An MCP tool's name is read against `servers`, the
/// agent's MCP servers, since a server's name may hold the separator.
pub(crate) fn tool_kind(tool: &str, input: &Value, servers: &[McpServer]) -> ToolKind {
    if let Ok(file_tool) = tool.parse::<FileTool>() {
        let path = [SummaryField::FilePath, SummaryField::NotebookPath]
            .into_iter()
            .find_map(|field| input.get(<&str>::from(field))?.as_str())
            .map(PathBuf::from);
        return match (file_tool, path) {
            (FileTool::Read, Some(path)) => ToolKind::FileRead { path },
            (_, Some(path)) => ToolKind::FileEdit { path },
            (_, None) => ToolKind::Other,
        };
    }
    if is_subagent(tool) {
        ToolKind::Subagent
    } else if tool.parse::<CommandTool>().is_ok() {
        ToolKind::Command
    } else if tool.parse::<SearchTool>().is_ok() {
        ToolKind::Search
    } else if tool.parse::<WebTool>().is_ok() {
        ToolKind::Web
    } else if tool == SKILL_TOOL {
        ToolKind::Skill
    } else if let Some(id) = mcp_tool_id(tool, servers) {
        ToolKind::Mcp(id)
    } else {
        ToolKind::Other
    }
}

/// The server and the tool of an MCP tool's name: the longest server's name it starts with, else
/// the name up to the first separator.
fn mcp_tool_id(tool: &str, servers: &[McpServer]) -> Option<McpToolId> {
    let rest = tool.strip_prefix(MCP_TOOL_PREFIX)?;
    let known = servers
        .iter()
        .filter_map(|server| {
            let after = rest.strip_prefix(server.name.as_str())?;
            let name = after.strip_prefix(MCP_TOOL_SEPARATOR)?;
            Some((server.name.as_str(), name))
        })
        .max_by_key(|(server, _)| server.len());
    let (server, name) = known.or_else(|| rest.split_once(MCP_TOOL_SEPARATOR))?;
    Some(McpToolId {
        server: server.to_owned(),
        tool: name.to_owned(),
    })
}

/// For `Edit` and `Write`. A `Write` starts with no old text: the result may tell it later.
pub(crate) fn file_edit(input: &ToolInput) -> Option<FileEdit> {
    match input {
        ToolInput::Edit(edit) => Some(FileEdit {
            path: edit.file_path.clone(),
            old_text: edit.old_string.clone(),
            new_text: edit.new_string.clone(),
            texts: EditTexts::Kept,
        }),
        ToolInput::Write(write) => Some(FileEdit {
            path: write.file_path.clone(),
            old_text: String::new(),
            new_text: write.content.clone(),
            texts: EditTexts::Kept,
        }),
        ToolInput::TodoWrite(_)
        | ToolInput::AskUserQuestion(_)
        | ToolInput::ExitPlanMode(_)
        | ToolInput::Bash(_)
        | ToolInput::Read(_)
        | ToolInput::Skill(_)
        | ToolInput::Agent(_)
        | ToolInput::SubagentHandback(_)
        | ToolInput::Unknown => None,
    }
}

/// The edit of a tool call from its raw input, with its texts whatever their size.
pub(crate) fn input_edit(tool: &str, input: &Value) -> Option<FileEdit> {
    let parsed = ToolInput::parse(tool, input.as_object()?).ok()?;
    file_edit(&parsed)
}

/// The skill a `Skill` call loads, such as `review`.
pub(crate) fn loaded_skill(tool: &str, input: &Value) -> Option<String> {
    let Ok(ToolInput::Skill(skill)) = ToolInput::parse(tool, input.as_object()?) else {
        return None;
    };
    Some(skill.skill)
}

/// The file before a `Write`, from Claude Code's record of the call.
pub(crate) fn original_file(tool_use_result: Option<&Value>) -> Option<String> {
    tool_use_result?
        .get(ORIGINAL_FILE_FIELD)?
        .as_str()
        .map(str::to_owned)
}

/// Whether Claude Code's record of an `Agent` call says the subagent started in the background.
/// Its input may not ask for it: without `run_in_background`, Claude Code may still start it there.
pub(crate) fn launched_in_background(tool_use_result: Option<&Value>) -> bool {
    tool_use_result
        .and_then(|record| record.get(LAUNCH_STATUS_FIELD))
        .and_then(Value::as_str)
        == Some(ASYNC_LAUNCHED)
}

/// The task of the subagent that an `Agent` call started, from Claude Code's record of the call.
pub(crate) fn subagent_task(tool_use_result: Option<&Value>) -> Option<TaskId> {
    tool_use_result?
        .get(AGENT_ID_FIELD)?
        .as_str()
        .map(|id| TaskId::new(id.to_owned()))
}

/// The report that the subagent of an `Agent` call handed back, from Claude Code's record of the
/// call.
pub(crate) fn handed_back_report(tool_use_result: Option<&Value>) -> Option<String> {
    tool_use_result?
        .get(REPORT_FIELD)?
        .get(REPORT_TEXT_FIELD)?
        .as_str()
        .map(str::to_owned)
}

/// The text of a tool result, cut at [`MAX_OUTPUT_BYTES`].
pub(crate) fn result_text(blocks: &[ContentBlock]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text(text) => parts.push(&text.text),
            ContentBlock::Image(_) => parts.push(IMAGE_PLACEHOLDER),
            ContentBlock::Thinking(_)
            | ContentBlock::ToolUse(_)
            | ContentBlock::ToolResult(_)
            | ContentBlock::Unknown(_) => {}
        }
    }
    truncate(parts.join("\n"), MAX_OUTPUT_BYTES)
}

/// The exit code of a failed command: Claude Code starts its output with "Exit code 2".
pub(crate) fn exit_code(output: &str) -> Option<i32> {
    let first_line = output.lines().next()?;
    first_line
        .strip_prefix(EXIT_CODE_PREFIX)?
        .trim()
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use claude_protocol::TextBlock;
    use cockpit_protocol::McpServerStatus;
    use serde_json::json;

    use super::*;
    use crate::transcript::tools::{ELLIPSIS, SUMMARY_MAX_CHARS, TRUNCATED_MARK};

    fn input(value: Value) -> Map<String, Value> {
        let Value::Object(map) = value else {
            panic!("not an object");
        };
        map
    }

    #[test]
    fn summaries_pick_the_telling_field() {
        let folder = Path::new("/srv/work/app");

        let bash = summary(
            &input(json!({"command": "cargo test\n--quiet", "description": "Run the tests"})),
            folder,
        );
        let read = summary(
            &input(json!({"file_path": "/srv/work/app/src/main.rs"})),
            folder,
        );
        let outside = summary(&input(json!({"file_path": "/etc/hosts"})), folder);
        let grep = summary(&input(json!({"pattern": "fn main", "path": "src"})), folder);
        let nothing = summary(&input(json!({"count": 3})), folder);

        assert_eq!(bash, "cargo test");
        assert_eq!(read, "src/main.rs");
        assert_eq!(outside, "/etc/hosts");
        assert_eq!(grep, "fn main");
        assert_eq!(nothing, "");
    }

    #[test]
    fn file_tools_are_pinned() {
        let tools: Vec<&str> = FileTool::VARIANTS.iter().map(|&tool| tool.into()).collect();

        assert_eq!(
            tools,
            ["Read", "Edit", "MultiEdit", "Write", "NotebookEdit"]
        );
    }

    #[test]
    fn command_search_and_web_tools_are_pinned() {
        let commands: Vec<&str> = CommandTool::VARIANTS
            .iter()
            .map(|&tool| tool.into())
            .collect();
        let searches: Vec<&str> = SearchTool::VARIANTS
            .iter()
            .map(|&tool| tool.into())
            .collect();
        let webs: Vec<&str> = WebTool::VARIANTS.iter().map(|&tool| tool.into()).collect();

        assert_eq!(commands, ["Bash", "BashOutput", "KillShell"]);
        assert_eq!(searches, ["Grep", "Glob", "LS"]);
        assert_eq!(webs, ["WebFetch", "WebSearch"]);
    }

    #[test]
    fn summary_fields_are_pinned() {
        let fields: Vec<&str> = SummaryField::VARIANTS
            .iter()
            .map(|&field| field.into())
            .collect();

        assert_eq!(
            fields,
            [
                "command",
                "file_path",
                "notebook_path",
                "pattern",
                "url",
                "query",
                "description",
                "prompt",
                "skill"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn touched_files_come_most_recent_first_from_finished_file_tools() {
        use cockpit_protocol::{
            ChangedFile, ItemBody, ItemId, ToolCall, ToolCallStatus, TranscriptItem,
        };

        use crate::transcript::tools::touched_files;

        let call = |id: u32, tool: &str, status: ToolCallStatus, input: Value| TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::ToolCall(ToolCall {
                tool: tool.to_owned(),
                summary: String::new(),
                kind: Some(tool_kind(tool, &input, &[])),
                input,
                status,
                output: None,
                exit_code: None,
                edit: None,
            }),
        };
        let done = ToolCallStatus::Done;
        let items = [
            call(1, "Read", done, json!({"file_path": "/work/app/src/a.rs"})),
            call(
                2,
                "Bash",
                done,
                json!({"command": "cat /work/app/src/b.rs"}),
            ),
            call(
                3,
                "NotebookEdit",
                done,
                json!({"notebook_path": "/work/app/n.ipynb"}),
            ),
            call(
                4,
                "Read",
                ToolCallStatus::Failed,
                json!({"file_path": "/work/app/gone.rs"}),
            ),
            call(5, "Read", done, json!({"file_path": "src/relative.rs"})),
            call(
                6,
                "Read",
                done,
                json!({"file_path": "/work/app/../secret.txt"}),
            ),
            call(7, "Read", done, json!({"file_path": "/work/app/src/a.rs"})),
        ];
        let changed = [ChangedFile {
            path: PathBuf::from("/work/app_feature/src/lib.rs"),
            lines_added: 1,
            lines_removed: 0,
        }];

        let files = touched_files(&items, &changed);

        assert_eq!(
            files,
            [
                PathBuf::from("/work/app/src/a.rs"),
                PathBuf::from("/work/app/n.ipynb"),
                PathBuf::from("/work/app_feature/src/lib.rs"),
            ]
        );
    }

    #[test]
    fn a_long_summary_is_shortened() {
        let long = "x".repeat(500);

        let shown = summary(&input(json!({ "command": long })), Path::new("/"));

        assert_eq!(shown.chars().count(), SUMMARY_MAX_CHARS);
        assert!(shown.ends_with(ELLIPSIS));
    }

    #[test]
    fn subagent_tools_are_recognized() {
        assert!(is_subagent("Task"));
        assert!(is_subagent("Agent"));
        assert!(!is_subagent("Bash"));
    }

    #[test]
    fn exit_codes_come_from_the_first_line() {
        assert_eq!(exit_code("Exit code 2\nerror: no such file"), Some(2));
        assert_eq!(exit_code("all good"), None);
    }

    #[test]
    fn long_output_is_cut_at_a_character_boundary() {
        let text = "é".repeat(MAX_OUTPUT_BYTES);
        let blocks = vec![ContentBlock::Text(TextBlock { text })];

        let output = result_text(&blocks);

        assert!(output.len() <= MAX_OUTPUT_BYTES);
        assert!(output.ends_with(TRUNCATED_MARK));
    }

    #[test]
    fn the_original_file_comes_from_the_record() {
        let record = json!({"type": "update", "originalFile": "old text"});

        assert_eq!(original_file(Some(&record)).as_deref(), Some("old text"));
        assert_eq!(original_file(Some(&json!("Done"))), None);
    }

    #[test]
    fn each_tool_says_what_it_does() {
        let kind = |tool: &str, input: Value| tool_kind(tool, &input, &[]);

        assert_eq!(kind("Bash", json!({"command": "ls"})), ToolKind::Command);
        assert_eq!(
            kind("Read", json!({"file_path": "/w/a.rs"})),
            ToolKind::FileRead {
                path: PathBuf::from("/w/a.rs")
            }
        );
        assert_eq!(
            kind("NotebookEdit", json!({"notebook_path": "/w/n.ipynb"})),
            ToolKind::FileEdit {
                path: PathBuf::from("/w/n.ipynb")
            }
        );
        assert_eq!(kind("Edit", json!({})), ToolKind::Other);
        assert_eq!(kind("Grep", json!({"pattern": "x"})), ToolKind::Search);
        assert_eq!(kind("LS", json!({})), ToolKind::Search);
        assert_eq!(kind("WebFetch", json!({})), ToolKind::Web);
        assert_eq!(kind("Agent", json!({})), ToolKind::Subagent);
        assert_eq!(kind("Skill", json!({"skill": "review"})), ToolKind::Skill);
        assert_eq!(kind("TodoWrite", json!({})), ToolKind::Other);
    }

    #[test]
    fn an_mcp_tool_names_its_server_even_when_the_name_holds_the_separator() {
        let server = |name: &str| McpServer {
            name: name.to_owned(),
            status: McpServerStatus::Connected,
            error: None,
            version: None,
            transport: None,
            scope: None,
            tools: Vec::new(),
        };
        let id = |server: &str, tool: &str| {
            ToolKind::Mcp(McpToolId {
                server: server.to_owned(),
                tool: tool.to_owned(),
            })
        };
        let servers = [server("notes"), server("my__notes")];

        assert_eq!(
            tool_kind("mcp__my__notes__search", &Value::Null, &servers),
            id("my__notes", "search")
        );
        assert_eq!(
            tool_kind("mcp__notes__search", &Value::Null, &servers),
            id("notes", "search")
        );
        assert_eq!(
            tool_kind("mcp__other__list_items", &Value::Null, &servers),
            id("other", "list_items")
        );
    }
}
