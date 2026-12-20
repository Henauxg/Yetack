//! What the transcript shows of a tool call, whatever the harness: what the call does, its
//! output cut to size, its edit's line counts, and the files the agent touched.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use cockpit_protocol::{
    ChangedFile, EditTexts, FileEdit, ItemBody, ItemId, ToolCallStatus, TranscriptItem,
};

/// The most characters of a summary line.
pub(crate) const SUMMARY_MAX_CHARS: usize = 200;
pub(crate) const TRUNCATED_MARK: &str = "\n[truncated]";
pub(crate) const ELLIPSIS: char = '…';

/// The most of a tool's output a transcript item keeps, so that a history page stays small.
pub(crate) const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// An edit whose old or new text is longer loses both, so that its item stays far below the
/// framing maximum: a `Write` over a large file copies the whole file into the old text.
const MAX_EDIT_TEXT_BYTES: usize = 1024 * 1024;

/// Lines added and removed by an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChangedLines {
    pub(crate) added: u32,
    pub(crate) removed: u32,
}

/// What a tool call does, whatever its harness calls the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolKind {
    Command,
    FileRead(PathBuf),
    FileEdit(PathBuf),
    Search,
    Web,
    Mcp(McpToolId),
    Subagent,
    Skill,
    Other,
}

/// An MCP server's tool.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct McpToolId {
    pub(crate) server: String,
    pub(crate) tool: String,
}

impl ToolKind {
    /// The file the call reads or changes.
    fn file(&self) -> Option<&Path> {
        match self {
            Self::FileRead(path) | Self::FileEdit(path) => Some(path),
            Self::Command
            | Self::Search
            | Self::Web
            | Self::Mcp(_)
            | Self::Subagent
            | Self::Skill
            | Self::Other => None,
        }
    }
}

/// The files the agent read or changed, most recent first, each once: the files of its finished
/// file calls, subagents' included, then its changed files. Any path that is not absolute, or
/// that climbs with `..`, is left out.
pub(crate) fn touched_files(
    items: &[TranscriptItem],
    kinds: &HashMap<ItemId, ToolKind>,
    changed: &[ChangedFile],
) -> Vec<PathBuf> {
    let from_calls = items.iter().rev().filter_map(|item| match &item.body {
        ItemBody::ToolCall(call) if call.status == ToolCallStatus::Done => {
            kinds.get(&item.id)?.file().map(Path::to_path_buf)
        }
        _ => None,
    });
    let from_changes = changed.iter().map(|file| file.path.clone());
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut files = Vec::new();
    for path in from_calls.chain(from_changes) {
        let plain = path.is_absolute()
            && path
                .components()
                .all(|component| !matches!(component, Component::ParentDir));
        if plain && seen.insert(path.clone()) {
            files.push(path);
        }
    }
    files
}

/// The edits of the finished calls, oldest first, subagents' included.
pub(crate) fn finished_edits(
    items: &[TranscriptItem],
) -> impl DoubleEndedIterator<Item = &FileEdit> {
    items.iter().filter_map(|item| match &item.body {
        ItemBody::ToolCall(call) | ItemBody::Subagent(call)
            if call.status == ToolCallStatus::Done =>
        {
            call.edit.as_ref()
        }
        _ => None,
    })
}

/// The edit as a transcript item keeps it: its path only, marked [`EditTexts::TooLarge`], when a
/// text is over [`MAX_EDIT_TEXT_BYTES`].
pub(crate) fn without_large_texts(mut edit: FileEdit) -> FileEdit {
    if edit.old_text.len() > MAX_EDIT_TEXT_BYTES || edit.new_text.len() > MAX_EDIT_TEXT_BYTES {
        edit.old_text = String::new();
        edit.new_text = String::new();
        edit.texts = EditTexts::TooLarge;
    }
    edit
}

/// Cuts `text` to at most `max_bytes` at a character boundary, and says so.
pub(crate) fn truncate(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes.saturating_sub(TRUNCATED_MARK.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(TRUNCATED_MARK);
    text
}

/// Lines added and removed from `old` to `new`, after their common first and last lines.
pub(crate) fn changed_lines(old: &str, new: &str) -> ChangedLines {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let common_start = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(old, new)| old == new)
        .count();
    let old_rest = old_lines.get(common_start..).unwrap_or_default();
    let new_rest = new_lines.get(common_start..).unwrap_or_default();
    let common_end = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(old, new)| old == new)
        .count();
    let added = new_rest.len() - common_end;
    let removed = old_rest.len() - common_end;
    ChangedLines {
        added: u32::try_from(added).unwrap_or(u32::MAX),
        removed: u32::try_from(removed).unwrap_or(u32::MAX),
    }
}

/// The first line that is not blank, cut to a summary's length.
pub(crate) fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= SUMMARY_MAX_CHARS {
        return line.to_owned();
    }
    let mut shortened: String = line.chars().take(SUMMARY_MAX_CHARS - 1).collect();
    shortened.push(ELLIPSIS);
    shortened
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::ToolCall;
    use serde_json::Value;

    use super::*;

    #[test]
    fn changed_lines_skip_the_common_lines() {
        assert_eq!(
            changed_lines("a\nb\nc\n", "a\nB\nc\n"),
            ChangedLines {
                added: 1,
                removed: 1
            }
        );
        assert_eq!(
            changed_lines("", "one\ntwo\n"),
            ChangedLines {
                added: 2,
                removed: 0
            }
        );
        assert_eq!(
            changed_lines("a\nb\n", "a\nb\nc\n"),
            ChangedLines {
                added: 1,
                removed: 0
            }
        );
        assert_eq!(
            changed_lines("same", "same"),
            ChangedLines {
                added: 0,
                removed: 0
            }
        );
    }

    #[test]
    fn an_edit_over_the_limit_loses_its_texts_and_says_so() {
        let edit = |old_text: String, new_text: String| FileEdit {
            path: PathBuf::from("/work/app/prices.csv"),
            old_text,
            new_text,
            texts: EditTexts::Kept,
        };
        let at_limit = edit("a".repeat(MAX_EDIT_TEXT_BYTES), "b".to_owned());
        let large_old = edit("a".repeat(MAX_EDIT_TEXT_BYTES + 1), "b".to_owned());
        let large_new = edit("a".to_owned(), "b".repeat(MAX_EDIT_TEXT_BYTES + 1));
        let too_large = FileEdit {
            texts: EditTexts::TooLarge,
            ..edit(String::new(), String::new())
        };

        assert_eq!(without_large_texts(at_limit.clone()), at_limit);
        assert_eq!(without_large_texts(large_old), too_large);
        assert_eq!(without_large_texts(large_new), too_large);
    }

    #[test]
    fn finished_edits_leave_out_failed_and_running_calls() {
        let call = |id: u32, status: ToolCallStatus| TranscriptItem {
            id: cockpit_protocol::ItemId::new(id),
            parent: None,
            body: ItemBody::ToolCall(ToolCall {
                tool: "Edit".to_owned(),
                summary: String::new(),
                input: Value::Null,
                status,
                output: None,
                exit_code: None,
                edit: Some(FileEdit {
                    path: PathBuf::from("/work/app/notes.txt"),
                    old_text: "old".to_owned(),
                    new_text: id.to_string(),
                    texts: EditTexts::Kept,
                }),
            }),
        };
        let items = [
            call(1, ToolCallStatus::Done),
            call(2, ToolCallStatus::Failed),
            call(3, ToolCallStatus::Running),
            call(4, ToolCallStatus::Done),
        ];

        let new_texts: Vec<&str> = finished_edits(&items)
            .map(|edit| edit.new_text.as_str())
            .collect();

        assert_eq!(new_texts, ["1", "4"]);
    }
}
