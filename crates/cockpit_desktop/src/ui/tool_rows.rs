//! The views of the rows that stand for more than one item (`chat_rows::Row`): a skill's call
//! with the instructions that follow it, and a run of reads and searches folded into one line.

use std::collections::BTreeSet;
use std::path::PathBuf;

use cockpit_app::format;
use cockpit_app::state::call_stage::CallStage;
use cockpit_app::state::tool_shape::{self, ToolAction};
use cockpit_app::state::{chat_rows, work_runs};
use cockpit_protocol::{AgentId, ItemBody, ItemId, ToolCall, TranscriptItem};
use dioxus::prelude::*;

use crate::ui::find_folds::{FoldChip, FoldKey};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::kept_folds::use_kept_fold;
use crate::ui::markdown::MarkdownView;
use crate::ui::transcript::{self, CompactItem, RunningMeta};

/// A skill's call on one line: the skill and its arguments. A click shows its instructions.
#[component]
pub fn SkillView(
    agent: AgentId,
    folder: PathBuf,
    id: ItemId,
    call: ToolCall,
    stage: CallStage,
    instructions: Option<String>,
) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Item(id));
    let open = decided.decided().unwrap_or(false) && instructions.is_some();
    let skill = chat_rows::skill_name(&call);
    let args = chat_rows::skill_args(&call);
    let meta = transcript::tool_meta(&call, stage);
    let head = rsx! {
        span { class: "tool-name", "{call.tool}" }
        code { class: "tool-summary", "/{skill}" }
        if let Some(args) = args {
            span { class: "call-description", "{args}" }
        }
        if stage == CallStage::Running {
            RunningMeta { agent, item: id }
        } else if !meta.is_empty() {
            span { class: "tool-meta", "{meta}" }
        }
    };
    rsx! {
        div { class: transcript::stage_class(stage),
            match instructions {
                Some(markdown) => rsx! {
                    button {
                        class: "fold-button tool-head",
                        aria_expanded: open,
                        title: if open { "Hide the skill's instructions" } else { "Show the skill's instructions" },
                        onclick: move |_| decided.set(!open),
                        {head}
                        if !open {
                            FoldChip { fold: FoldKey::Item(id) }
                        }
                        span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
                    }
                    if open {
                        div { class: decided.body_class("notice-detail"),
                            MarkdownView { agent, folder, markdown }
                        }
                    }
                },
                None => rsx! {
                    div { class: "tool-head", {head} }
                },
            }
        }
    }
}

/// The words of a skill's line, as `SkillView` shows them, for the find to count.
pub fn skill_line(call: &ToolCall, stage: CallStage) -> Vec<String> {
    let mut words = vec![
        call.tool.clone(),
        format!("/{}", chat_rows::skill_name(call)),
    ];
    words.extend(chat_rows::skill_args(call));
    // A running call's time changes every second, and the find leaves it out.
    if stage != CallStage::Running {
        words.push(transcript::tool_meta(call, stage));
    }
    words
}

/// The words of a run of reads' line, as `ExploredView` shows them, for the find to count.
pub fn explored_line<'item>(calls: impl IntoIterator<Item = &'item TranscriptItem>) -> Vec<String> {
    let summary = ExploredSummary::of(calls);
    let mut words = vec![summary.title().to_owned(), summary.description()];
    if summary.running.is_none() && summary.failed > 0 {
        words.push(format!("{} failed", summary.failed));
    }
    words
}

/// A run of reads and searches on one line, which says how many files it read and how many
/// searches it ran. A click lists each call.
#[component]
pub fn ExploredView(
    agent: AgentId,
    folder: PathBuf,
    /// The call that names the run, and its fold.
    name: ItemId,
    calls: Vec<TranscriptItem>,
) -> Element {
    let decided = use_kept_fold(agent, FoldKey::Explored(name));
    let extended = calls
        .first()
        .is_some_and(|first| work_runs::is_extended(name, first.id));
    let opens = decided.opens_by_row(extended);
    let open = decided.decided().unwrap_or(opens);
    let summary = ExploredSummary::of(&calls);
    let title = summary.title();
    rsx! {
        div { class: transcript::stage_class(summary.stage()),
            button {
                class: "fold-button tool-head",
                aria_expanded: open,
                onclick: move |_| decided.set(!open),
                span { class: "tool-name", "{title}" }
                span { class: "call-description", "{summary.description()}" }
                if let Some(item) = summary.running {
                    RunningMeta { agent, item }
                } else if summary.failed > 0 {
                    span { class: "tool-meta", "{summary.failed} failed" }
                }
                if !open {
                    FoldChip { fold: FoldKey::Explored(name) }
                }
                span { class: if open { "chevron open" } else { "chevron" }, Icon { kind: IconKind::ChevronRight, size: 12 } }
            }
            if open {
                // `chat_scroll::GROUP_ROWS_ATTRIBUTE`, written out: an attribute name takes no constant.
                div { class: decided.body_class("subagent-body"), "data-group-rows": "true",
                    for call in calls {
                        CompactItem { key: "{call.id.get()}", agent, folder: folder.clone(), item: call, nested: Vec::new(), awaits_approval: false }
                    }
                }
            }
        }
    }
}

/// What a run of reads and searches did.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExploredSummary {
    /// The files it read, each once: a read that failed read nothing.
    files: usize,
    searches: usize,
    failed: usize,
    /// A call of the run that still runs.
    running: Option<ItemId>,
}

impl ExploredSummary {
    fn of<'item>(calls: impl IntoIterator<Item = &'item TranscriptItem>) -> Self {
        let mut files = BTreeSet::new();
        let mut summary = Self {
            files: 0,
            searches: 0,
            failed: 0,
            running: None,
        };
        for item in calls {
            let ItemBody::ToolCall(call) = &item.body else {
                continue;
            };
            let stage = CallStage::new(call, false);
            if ToolAction::of(call) != ToolAction::Read {
                summary.searches += 1;
            } else if stage == CallStage::Done {
                files.insert(tool_shape::read_file(call));
            }
            match stage {
                CallStage::Running | CallStage::AwaitsApproval => {
                    summary.running = summary.running.or(Some(item.id));
                }
                CallStage::Failed => summary.failed += 1,
                CallStage::Done => {}
            }
        }
        summary.files = files.len();
        summary
    }

    fn title(&self) -> &'static str {
        if self.running.is_some() {
            "Exploring"
        } else {
            "Explored"
        }
    }

    /// "2 files read, 1 search".
    fn description(&self) -> String {
        let mut parts = Vec::new();
        if self.files > 0 {
            parts.push(format::count(self.files, "file read", "files read"));
        }
        if self.searches > 0 {
            parts.push(format::count(self.searches, "search", "searches"));
        }
        parts.join(", ")
    }

    /// The run's color: running while a call runs, failed when one failed.
    fn stage(&self) -> CallStage {
        if self.running.is_some() {
            CallStage::Running
        } else if self.failed > 0 {
            CallStage::Failed
        } else {
            CallStage::Done
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::ToolCallStatus;
    use serde_json::json;

    use super::*;

    fn call(id: u32, tool: &str, summary: &str, status: ToolCallStatus) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body: ItemBody::ToolCall(ToolCall {
                tool: tool.to_owned(),
                summary: summary.to_owned(),
                kind: None,
                input: json!({}),
                status,
                output: None,
                exit_code: None,
                edit: None,
            }),
        }
    }

    fn read(id: u32, path: &str) -> TranscriptItem {
        call(id, "Read", path, ToolCallStatus::Done)
    }

    #[test]
    fn a_run_counts_each_file_once_its_searches_and_its_failures() {
        let calls = [
            read(1, "src/lexer.rs"),
            read(2, "src/lexer.rs"),
            call(3, "Glob", "tests/*.rs", ToolCallStatus::Done),
            call(4, "Read", "src/gone.rs", ToolCallStatus::Failed),
        ];

        let summary = ExploredSummary::of(&calls);
        let running = ExploredSummary::of(&[call(5, "Grep", "x", ToolCallStatus::Running)]);

        assert_eq!(summary.description(), "1 file read, 1 search");
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.stage(), CallStage::Failed);
        assert_eq!(running.running, Some(ItemId::new(5)));
        assert_eq!(running.stage(), CallStage::Running);
    }
}
