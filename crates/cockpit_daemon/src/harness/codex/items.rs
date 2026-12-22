//! What the transcript shows of Codex's commands, changes and calls.

use std::path::{Path, PathBuf};

use cockpit_protocol::{EditTexts, FileEdit, McpToolId, ToolCall, ToolCallStatus, ToolKind};
use codex_protocol::{
    ChangeKind, CollabCall, CommandAction, CommandRun, FileChange, ItemStatus, McpCall, OpenWord,
    WebSearch, WebSearchAction,
};
use serde_json::{Value, json};

use crate::harness::codex::shell_command;
use crate::transcript::tools::{
    ELLIPSIS, MAX_OUTPUT_BYTES, one_line, truncate, without_large_texts,
};

pub(crate) const COMMAND_TOOL: &str = "Shell";
pub(crate) const EDIT_TOOL: &str = "Edit";
const WEB_TOOL: &str = "WebSearch";
const SUBAGENT_TOOL: &str = "Agent";
/// The field of a command's input that holds its text.
const COMMAND_FIELD: &str = "command";

/// How a finished item ends its call.
pub(crate) struct Ending {
    pub(crate) status: ToolCallStatus,
    pub(crate) output: Option<String>,
    pub(crate) exit_code: Option<i32>,
}

pub(crate) fn call_status(status: &OpenWord<ItemStatus>) -> ToolCallStatus {
    match status {
        OpenWord::Known(ItemStatus::InProgress) => ToolCallStatus::Running,
        OpenWord::Known(ItemStatus::Failed | ItemStatus::Declined) => ToolCallStatus::Failed,
        OpenWord::Known(ItemStatus::Completed) | OpenWord::Unknown(_) => ToolCallStatus::Done,
    }
}

fn running(tool: String, summary: String, kind: ToolKind, input: Value) -> ToolCall {
    ToolCall {
        tool,
        summary,
        kind: Some(kind),
        input,
        status: ToolCallStatus::Running,
        output: None,
        exit_code: None,
        edit: None,
    }
}

pub(crate) fn command_call(run: &CommandRun) -> ToolCall {
    let command = shell_command::inner(&run.command);
    let kind = match run.command_actions.as_slice() {
        [CommandAction::Read { path }] => ToolKind::FileRead {
            path: run.cwd.join(path),
        },
        [] => ToolKind::Command,
        actions
            if actions.iter().all(|action| {
                matches!(action, CommandAction::Search | CommandAction::ListFiles)
            }) =>
        {
            ToolKind::Search
        }
        _ => ToolKind::Command,
    };
    let input = command_input(&command, Some(&run.cwd));
    running(COMMAND_TOOL.to_owned(), one_line(&command), kind, input)
}

pub(crate) fn command_input(command: &str, cwd: Option<&Path>) -> Value {
    json!({COMMAND_FIELD: command, "cwd": cwd})
}

/// The text of the command that `call` runs.
pub(crate) fn shown_command(call: &ToolCall) -> Option<&str> {
    call.input.get(COMMAND_FIELD)?.as_str()
}

pub(crate) fn command_ending(run: &CommandRun) -> Ending {
    Ending {
        status: call_status(&run.status),
        output: run
            .aggregated_output
            .clone()
            .map(|output| truncate(output, MAX_OUTPUT_BYTES)),
        exit_code: run.exit_code,
    }
}

/// One call per file: a call's kind and edit name one.
pub(crate) fn change_call(change: &FileChange, folder: &Path) -> ToolCall {
    let edit = file_edit(change);
    let path = edit.path.clone();
    let shown = path.strip_prefix(folder).unwrap_or(&path);
    let summary = one_line(&shown.display().to_string());
    let input = json!({"file_path": path});
    ToolCall {
        edit: Some(without_large_texts(edit)),
        ..running(
            EDIT_TOOL.to_owned(),
            summary,
            ToolKind::FileEdit { path },
            input,
        )
    }
}

/// The edit with its texts whatever their size, under the file's new path when it moves. An update
/// holds its hunks alone: Codex does not give the rest of the file.
pub(crate) fn file_edit(change: &FileChange) -> FileEdit {
    let (path, old_text, new_text) = match &change.kind {
        ChangeKind::Add => (change.path.clone(), String::new(), change.diff.clone()),
        ChangeKind::Delete => (change.path.clone(), change.diff.clone(), String::new()),
        ChangeKind::Update { move_path } => {
            let path: PathBuf = move_path.clone().unwrap_or_else(|| change.path.clone());
            let (old_text, new_text) = hunk_texts(&change.diff);
            (path, old_text, new_text)
        }
    };
    FileEdit {
        path,
        old_text,
        new_text,
        texts: EditTexts::Kept,
    }
}

/// The text before and after a unified diff, its hunks parted by a line that says text is left
/// out.
fn hunk_texts(diff: &str) -> (String, String) {
    let mut old_text = String::new();
    let mut new_text = String::new();
    let mut in_hunk = false;
    for line in diff.split_inclusive('\n') {
        if line.starts_with("@@") {
            if in_hunk {
                for text in [&mut old_text, &mut new_text] {
                    text.push(ELLIPSIS);
                    text.push('\n');
                }
            }
            in_hunk = true;
        } else if !in_hunk {
            // The names of the files, before the first hunk.
        } else if let Some(added) = line.strip_prefix('+') {
            new_text.push_str(added);
        } else if let Some(removed) = line.strip_prefix('-') {
            old_text.push_str(removed);
        } else if let Some(kept) = line.strip_prefix(' ') {
            old_text.push_str(kept);
            new_text.push_str(kept);
        } else if line == "\n" {
            // An empty line that lost its space.
            old_text.push('\n');
            new_text.push('\n');
        }
    }
    (old_text, new_text)
}

pub(crate) fn mcp_tool(call: &McpCall) -> McpToolId {
    McpToolId {
        server: call.server.clone(),
        tool: call.tool.clone(),
    }
}

/// The name the app reads the server and the tool from.
pub(crate) fn mcp_tool_name(id: &McpToolId) -> String {
    format!("mcp__{}__{}", id.server, id.tool)
}

pub(crate) fn mcp_call(call: &McpCall) -> ToolCall {
    let id = mcp_tool(call);
    let name = mcp_tool_name(&id);
    running(
        name,
        String::new(),
        ToolKind::Mcp(id),
        call.arguments.clone(),
    )
}

pub(crate) fn mcp_ending(call: &McpCall) -> Ending {
    let text = |block: &Value| {
        block
            .get("text")
            .and_then(Value::as_str)
            .map_or_else(|| block.to_string(), str::to_owned)
    };
    let output = match (&call.error, &call.result) {
        (Some(error), _) => Some(error.message.clone()),
        (None, Some(result)) => {
            let blocks: Vec<String> = result.content.iter().map(text).collect();
            Some(blocks.join("\n"))
        }
        (None, None) => None,
    };
    Ending {
        status: call_status(&call.status),
        output: output.map(|output| truncate(output, MAX_OUTPUT_BYTES)),
        exit_code: None,
    }
}

pub(crate) fn web_call(search: &WebSearch) -> ToolCall {
    let summary = web_summary(search);
    let input = json!({"query": summary});
    running(WEB_TOOL.to_owned(), summary, ToolKind::Web, input)
}

/// The search or the address. Codex tells it once the search ended.
pub(crate) fn web_summary(search: &WebSearch) -> String {
    let told = match &search.action {
        Some(WebSearchAction::Search { query, queries }) => {
            query.clone().or_else(|| queries.first().cloned())
        }
        Some(WebSearchAction::OpenPage { url } | WebSearchAction::FindInPage { url, .. }) => {
            url.clone()
        }
        Some(WebSearchAction::Other) | None => None,
    };
    one_line(&told.unwrap_or_else(|| search.query.clone()))
}

pub(crate) fn subagent_call(spawn: &CollabCall) -> ToolCall {
    let task = spawn.prompt.clone().unwrap_or_default();
    let summary = one_line(&task);
    let input = json!({"prompt": task});
    running(SUBAGENT_TOOL.to_owned(), summary, ToolKind::Subagent, input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, actions: Vec<CommandAction>) -> CommandRun {
        serde_json::from_value::<CommandRun>(json!({
            "id": "item-1", "command": command, "cwd": "/srv/shop",
            "commandActions": [], "status": "inProgress",
        }))
        .map(|run| CommandRun {
            command_actions: actions,
            ..run
        })
        .unwrap()
    }

    #[test]
    fn a_command_says_what_it_does() {
        let read = CommandAction::Read {
            path: PathBuf::from("src/cart.rs"),
        };
        let kind = |actions| command_call(&run("ls", actions)).kind.unwrap();

        assert_eq!(kind(Vec::new()), ToolKind::Command);
        assert_eq!(
            kind(vec![read.clone()]),
            ToolKind::FileRead {
                path: Path::new("/srv/shop").join("src/cart.rs")
            }
        );
        assert_eq!(
            kind(vec![CommandAction::ListFiles, CommandAction::Search]),
            ToolKind::Search
        );
        assert_eq!(kind(vec![read, CommandAction::Other]), ToolKind::Command);
        assert_eq!(kind(vec![CommandAction::Other]), ToolKind::Command);
    }

    #[test]
    fn a_command_shows_without_its_shell() {
        let call = command_call(&run("/bin/bash -lc 'cargo test\necho done'", Vec::new()));

        assert_eq!(call.summary, "cargo test");
        assert_eq!(
            call.input.get("command"),
            Some(&json!("cargo test\necho done"))
        );
    }

    fn change(kind: ChangeKind, diff: &str) -> FileChange {
        FileChange {
            path: PathBuf::from("/srv/shop/src/cart.rs"),
            kind,
            diff: diff.to_owned(),
        }
    }

    #[test]
    fn an_update_keeps_its_hunks() {
        let diff = "--- a\n+++ b\n@@ -1,2 +1,2 @@\n fn total() {\n-    1\n+    2\n@@ -9 +9 @@\n-old\n+new\n\\ No newline at end of file\n";
        let edit = file_edit(&change(ChangeKind::Update { move_path: None }, diff));

        assert_eq!(edit.old_text, "fn total() {\n    1\n…\nold\n");
        assert_eq!(edit.new_text, "fn total() {\n    2\n…\nnew\n");
    }

    #[test]
    fn a_new_a_deleted_and_a_moved_file() {
        let folder = Path::new("/srv/shop");
        let added = change_call(&change(ChangeKind::Add, "Done\n"), folder);
        let deleted = file_edit(&change(ChangeKind::Delete, "Old\n"));
        let to = PathBuf::from("/srv/shop/src/basket.rs");
        let moved = file_edit(&change(
            ChangeKind::Update {
                move_path: Some(to.clone()),
            },
            "",
        ));

        let edit = added.edit.unwrap();
        assert_eq!(Path::new(&added.summary), Path::new("src").join("cart.rs"));
        assert_eq!(
            (edit.old_text.as_str(), edit.new_text.as_str()),
            ("", "Done\n")
        );
        assert_eq!(
            (deleted.old_text.as_str(), deleted.new_text.as_str()),
            ("Old\n", "")
        );
        assert_eq!(moved.path, to);
    }
}
