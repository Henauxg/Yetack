//! What the transcript shows of an agent's tool calls.

use std::path::{Path, PathBuf};

use acp_protocol::{
    Content, OpenWord, ToolCall as ToldCall, ToolCallContent, ToolCallStatus as Told,
    ToolKind as ToldKind,
};
use cockpit_protocol::{EditTexts, FileEdit, ToolCall, ToolCallStatus, ToolKind};
use serde_json::{Value, json};

use crate::transcript::tools::{
    COMMAND_FIELD, FILE_FIELD, MAX_OUTPUT_BYTES, one_line, truncate, without_large_texts,
};

const COMMAND_TOOL: &str = "Shell";
const READ_TOOL: &str = "Read";
const EDIT_TOOL: &str = "Edit";
const DELETE_TOOL: &str = "Delete";
const MOVE_TOOL: &str = "Move";
const SEARCH_TOOL: &str = "Search";
const WEB_TOOL: &str = "Fetch";
const OTHER_TOOL: &str = "Tool";
const SUBAGENT_TOOL: &str = "Agent";
/// How opencode names its tool that starts a subagent, with the fields that say what it is for
/// and which kind of agent it is.
const SUBAGENT_NAME: &str = "subagent";
const DESCRIPTION_FIELD: &str = "description";
const AGENT_FIELD: &str = "agent";
/// Set in a call that writes to a subagent that exists.
const SESSION_FIELD: &str = "sessionID";

/// Applies the fields `change` tells to `call`. A list replaces the last one as a whole, but for
/// the changes of files: opencode shows a file it writes in its permission request alone, and its
/// result tells only a text.
pub(crate) fn merge(call: &mut ToldCall, mut change: ToldCall) {
    fn set<T>(field: &mut Option<T>, told: Option<T>) {
        if told.is_some() {
            *field = told;
        }
    }
    let is_diff = |part: &ToolCallContent| matches!(part, ToolCallContent::Diff { .. });
    if let (Some(told), Some(last)) = (&mut change.content, &mut call.content)
        && !told.iter().any(is_diff)
    {
        told.extend(last.drain(..).filter(is_diff));
    }
    set(&mut call.title, change.title);
    set(&mut call.name, change.name);
    set(&mut call.kind, change.kind);
    set(&mut call.status, change.status);
    set(&mut call.content, change.content);
    set(&mut call.locations, change.locations);
    if !change.raw_input.is_null() {
        call.raw_input = change.raw_input;
    }
}

/// A status of a newer agent counts as running: the turn's end settles it.
pub(crate) fn status(call: &ToldCall) -> ToolCallStatus {
    match &call.status {
        Some(OpenWord::Known(Told::Completed)) => ToolCallStatus::Done,
        Some(OpenWord::Known(Told::Failed)) => ToolCallStatus::Failed,
        Some(OpenWord::Known(Told::Pending | Told::InProgress) | OpenWord::Unknown(_)) | None => {
            ToolCallStatus::Running
        }
    }
}

/// The call as the transcript shows it, in an agent that works in `folder`.
pub(crate) fn shown(call: &ToldCall, folder: &Path) -> ToolCall {
    let edit = edits(call, folder).into_iter().next();
    let kind = kind(call, edit.as_ref(), folder);
    let title = one_line(call.title.as_deref().unwrap_or_default());
    let file = |path: &Path| {
        let short = path.strip_prefix(folder).unwrap_or(path);
        let input = json!({FILE_FIELD: path});
        (one_line(&short.display().to_string()), input)
    };
    let (tool, (summary, input)) = match &kind {
        ToolKind::Command => {
            let command = call.raw_input.get(COMMAND_FIELD).and_then(Value::as_str);
            let command = command.unwrap_or(call.title.as_deref().unwrap_or_default());
            let input = json!({COMMAND_FIELD: command});
            (COMMAND_TOOL, (one_line(command), input))
        }
        ToolKind::FileRead { path } => (READ_TOOL, file(path)),
        ToolKind::FileEdit { path } => (change_tool(call), file(path)),
        ToolKind::Search => (SEARCH_TOOL, (title, call.raw_input.clone())),
        ToolKind::Web => (WEB_TOOL, (title, call.raw_input.clone())),
        ToolKind::Subagent => {
            let summary = subagent_description(call).map_or(title, one_line);
            (SUBAGENT_TOOL, (summary, call.raw_input.clone()))
        }
        ToolKind::Mcp(_) | ToolKind::Skill | ToolKind::Other => {
            let name = call.name.as_deref().unwrap_or(OTHER_TOOL);
            (name, (title, call.raw_input.clone()))
        }
    };
    ToolCall {
        tool: tool.to_owned(),
        summary,
        kind: Some(kind),
        input,
        status: status(call),
        output: output(call),
        exit_code: None,
        edit: edit.map(without_large_texts),
    }
}

/// A deletion must not pass for an edit: the user allows what the card names.
fn change_tool(call: &ToldCall) -> &'static str {
    match &call.kind {
        Some(OpenWord::Known(ToldKind::Delete)) => DELETE_TOOL,
        Some(OpenWord::Known(ToldKind::Move)) => MOVE_TOOL,
        _ => EDIT_TOOL,
    }
}

/// The parameters of a change of a file whose lines the agent did not tell, or of a command it
/// gives without its text: they alone say what the call does. `None` for any other call, and for
/// parameters with a `command` as a text, which apps take for a shell's.
pub(crate) fn untold_parameters(call: &ToldCall) -> Option<Value> {
    let mut content = call.content.iter().flatten();
    let is_untold = match &call.kind {
        Some(OpenWord::Known(ToldKind::Edit | ToldKind::Delete | ToldKind::Move)) => {
            !content.any(|part| matches!(part, ToolCallContent::Diff { .. }))
        }
        Some(OpenWord::Known(ToldKind::Execute)) => true,
        _ => false,
    };
    let parameters = call.raw_input.as_object()?;
    let names_command = parameters.get(COMMAND_FIELD).is_some_and(Value::is_string);
    let tells = is_untold && !parameters.is_empty() && !names_command;
    tells.then(|| call.raw_input.clone())
}

fn starts_subagent(call: &ToldCall) -> bool {
    call.name.as_deref() == Some(SUBAGENT_NAME) && call.raw_input.get(SESSION_FIELD).is_none()
}

/// What the subagent that `call` starts is for. `None` for another call, and until the call tells.
pub(crate) fn subagent_description(call: &ToldCall) -> Option<&str> {
    let told = call
        .raw_input
        .get(DESCRIPTION_FIELD)
        .and_then(Value::as_str);
    told.filter(|told| starts_subagent(call) && !told.trim().is_empty())
}

/// The kind of agent that `call` starts, in the program's words.
pub(crate) fn subagent_type(call: &ToldCall) -> Option<String> {
    let told = call.raw_input.get(AGENT_FIELD).and_then(Value::as_str);
    told.map(str::to_owned)
}

/// The call that starts a subagent of this name, for a program that tells of none.
pub(crate) fn subagent_call(name: &str) -> ToolCall {
    ToolCall {
        tool: SUBAGENT_TOOL.to_owned(),
        summary: one_line(name),
        kind: Some(ToolKind::Subagent),
        input: json!({DESCRIPTION_FIELD: one_line(name)}),
        // The subagent runs on by itself.
        status: ToolCallStatus::Done,
        output: None,
        exit_code: None,
        edit: None,
    }
}

/// A finished change of one file, for each file after the first that a call changed: a call's
/// kind and edit name one.
pub(crate) fn more_changes(call: &ToldCall, folder: &Path) -> Vec<ToolCall> {
    let rest = edits(call, folder).into_iter().skip(1);
    rest.map(|edit| {
        let short = edit.path.strip_prefix(folder).unwrap_or(&edit.path);
        ToolCall {
            tool: EDIT_TOOL.to_owned(),
            summary: one_line(&short.display().to_string()),
            kind: Some(ToolKind::FileEdit {
                path: edit.path.clone(),
            }),
            input: json!({FILE_FIELD: edit.path}),
            status: ToolCallStatus::Done,
            output: None,
            exit_code: None,
            edit: Some(without_large_texts(edit)),
        }
    })
    .collect()
}

/// Every change of a file the call tells, its texts whatever their size.
pub(crate) fn edits(call: &ToldCall, folder: &Path) -> Vec<FileEdit> {
    let content = call.content.iter().flatten();
    content
        .filter_map(|part| match part {
            ToolCallContent::Diff {
                path,
                old_text,
                new_text,
            } => Some(FileEdit {
                path: folder.join(path),
                old_text: old_text.clone().unwrap_or_default(),
                new_text: new_text.clone(),
                texts: EditTexts::Kept,
            }),
            ToolCallContent::Content(_) | ToolCallContent::Other(_) => None,
        })
        .collect()
}

fn kind(call: &ToldCall, edit: Option<&FileEdit>, folder: &Path) -> ToolKind {
    if let Some(edit) = edit {
        return ToolKind::FileEdit {
            path: edit.path.clone(),
        };
    }
    if starts_subagent(call) {
        return ToolKind::Subagent;
    }
    let path = || -> Option<PathBuf> {
        let first = call.locations.as_ref()?.first()?;
        Some(folder.join(&first.path))
    };
    let Some(OpenWord::Known(told)) = &call.kind else {
        return ToolKind::Other;
    };
    match told {
        ToldKind::Read => path().map_or(ToolKind::Other, |path| ToolKind::FileRead { path }),
        ToldKind::Edit | ToldKind::Delete | ToldKind::Move => {
            path().map_or(ToolKind::Other, |path| ToolKind::FileEdit { path })
        }
        ToldKind::Search => ToolKind::Search,
        ToldKind::Execute => ToolKind::Command,
        ToldKind::Fetch => ToolKind::Web,
        ToldKind::Think | ToldKind::SwitchMode | ToldKind::Other => ToolKind::Other,
    }
}

fn output(call: &ToldCall) -> Option<String> {
    let content = call.content.iter().flatten();
    let texts: Vec<&str> = content
        .filter_map(|part| match part {
            ToolCallContent::Content(Content::Text(text) | Content::Resource { text, .. }) => {
                Some(text.as_str())
            }
            ToolCallContent::Content(Content::Link { uri, .. }) => Some(uri.as_str()),
            ToolCallContent::Content(Content::Other(_))
            | ToolCallContent::Diff { .. }
            | ToolCallContent::Other(_) => None,
        })
        .collect();
    (!texts.is_empty()).then(|| truncate(texts.join("\n"), MAX_OUTPUT_BYTES))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(fields: Value) -> ToldCall {
        let mut fields = fields;
        fields["toolCallId"] = json!("call-1");
        serde_json::from_value(fields).unwrap()
    }

    fn show(fields: Value) -> ToolCall {
        shown(&told(fields), Path::new("/srv/shop"))
    }

    #[test]
    fn a_call_says_what_it_does() {
        let at = |file: &str| Path::new("/srv/shop").join(file);
        let kind = |word: &str| {
            let locations = json!([{"path": "/srv/shop/src/cart.rs"}]);
            show(json!({"title": "It", "kind": word, "locations": locations})).kind
        };
        let cart = at("src/cart.rs");

        assert_eq!(
            kind("read"),
            Some(ToolKind::FileRead { path: cart.clone() })
        );
        for word in ["edit", "delete", "move"] {
            assert_eq!(kind(word), Some(ToolKind::FileEdit { path: cart.clone() }));
        }
        assert_eq!(kind("execute"), Some(ToolKind::Command));
        assert_eq!(kind("search"), Some(ToolKind::Search));
        assert_eq!(kind("fetch"), Some(ToolKind::Web));
        assert_eq!(kind("think"), Some(ToolKind::Other));
        assert_eq!(kind("browse"), Some(ToolKind::Other));
        // A read that names no file.
        assert_eq!(show(json!({"kind": "read"})).kind, Some(ToolKind::Other));
    }

    #[test]
    fn a_command_shows_the_command_that_runs() {
        let named = show(json!({"title": "Run the tests", "kind": "execute",
            "rawInput": {"command": "cargo test\necho done"}}));
        let titled = show(json!({"title": "cargo test", "kind": "execute"}));

        assert_eq!(
            (named.tool.as_str(), named.summary.as_str()),
            ("Shell", "cargo test")
        );
        assert_eq!(named.input, json!({"command": "cargo test\necho done"}));
        assert_eq!(titled.input, json!({"command": "cargo test"}));
    }

    #[test]
    fn a_tool_of_no_known_kind_goes_by_its_name_or_title() {
        let named = show(json!({"title": "List the issues", "name": "list_issues"}));
        let unnamed = show(json!({"title": "List the issues"}));

        assert_eq!(
            (named.tool.as_str(), named.summary.as_str()),
            ("list_issues", "List the issues")
        );
        assert_eq!(unnamed.tool, "Tool");
    }

    #[test]
    fn a_change_shows_its_file_whatever_its_kind() {
        let call = told(json!({"title": "Patch", "content": [
            {"type": "content", "content": {"type": "text", "text": "Patched"}},
            {"type": "diff", "path": "src/cart.rs", "oldText": "a", "newText": "b"},
            {"type": "diff", "path": "src/tax.rs", "newText": "c"},
        ]}));
        let folder = Path::new("/srv/shop");

        let first = shown(&call, folder);
        let more = more_changes(&call, folder);

        assert_eq!(first.tool, "Edit");
        assert_eq!(Path::new(&first.summary), Path::new("src/cart.rs"));
        assert_eq!(first.output.as_deref(), Some("Patched"));
        assert_eq!(first.edit.unwrap().new_text, "b");
        let [tax] = more.as_slice() else {
            panic!("one more file");
        };
        assert_eq!(tax.edit.as_ref().unwrap().old_text, "");
        assert_eq!(tax.edit.as_ref().unwrap().path, folder.join("src/tax.rs"));
    }

    #[test]
    fn a_change_the_user_saw_stays_when_the_result_tells_only_a_text() {
        let diff = |text: &str| json!({"type": "diff", "path": "src/cart.rs", "newText": text});
        let done = json!({"type": "content", "content": {"type": "text", "text": "Created"}});
        let mut call = told(json!({"title": "write", "kind": "edit", "content": [diff("a")]}));

        merge(
            &mut call,
            told(json!({"status": "completed", "content": [done]})),
        );
        let kept = shown(&call, Path::new("/srv/shop"));
        merge(&mut call, told(json!({"content": [diff("b")]})));
        let replaced = edits(&call, Path::new("/srv/shop"));

        assert_eq!(kept.output.as_deref(), Some("Created"));
        assert_eq!(kept.edit.map(|edit| edit.new_text), Some("a".to_owned()));
        let texts: Vec<&str> = replaced.iter().map(|edit| edit.new_text.as_str()).collect();
        assert_eq!(texts, ["b"]);
    }

    #[test]
    fn an_update_changes_only_what_it_tells() {
        let mut call = told(json!({"title": "cargo test", "kind": "execute",
            "rawInput": {"command": "cargo test"}, "status": "in_progress"}));

        merge(
            &mut call,
            told(json!({"status": "completed", "title": null,
                "content": [{"type": "content", "content": {"type": "text", "text": "ok"}}]})),
        );

        let shown = shown(&call, Path::new("/srv/shop"));
        assert_eq!(shown.summary, "cargo test");
        assert_eq!(shown.status, ToolCallStatus::Done);
        assert_eq!(shown.output.as_deref(), Some("ok"));
    }
}
