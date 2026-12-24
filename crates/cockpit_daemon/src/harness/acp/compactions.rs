//! The compactions of a session, which the agent tells piece by piece.

use acp_protocol::{
    Compaction as ToldCompaction, CompactionId, CompactionStatus, OpenWord, SummaryChunk,
};
use cockpit_protocol::{ItemId, NoticeKind};

use crate::harness::acp::notices::{self, Notice};
use crate::harness::acp::recent::Recent;
use crate::harness::acp::told_text::ToldText;
use crate::transcript::tools::one_line;
use crate::transcript::{AgentView, COMPACTED_NOTICE, SUMMARY_TITLE};

const ACTIVITY: &str = "Compacting the conversation";
const FAILED: &str = "The conversation was not compacted";
const CANCELLED: &str = "The compaction was stopped";

#[derive(Debug, Default)]
struct Compaction {
    summary: ToldText,
    error: Option<String>,
    /// `None` while it runs.
    end: Option<End>,
    /// The notice of its end, and the one of its summary.
    end_item: Option<ItemId>,
    summary_item: Option<ItemId>,
}

#[derive(Debug, Clone, Copy)]
enum End {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Default)]
pub(super) struct Compactions(Recent<CompactionId, Compaction>);

impl Compactions {
    /// Reads what a session tells of a compaction, whose items run under `parent`.
    pub(super) fn told(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        told: ToldCompaction,
    ) {
        self.0.change(told.id, |compaction| {
            compaction.summary.apply(told.summary);
            told.error.apply(&mut compaction.error);
            let end = match told.status {
                OpenWord::Known(CompactionStatus::Completed) => Some(End::Completed),
                OpenWord::Known(CompactionStatus::Failed) => Some(End::Failed),
                OpenWord::Known(CompactionStatus::Cancelled) => Some(End::Cancelled),
                OpenWord::Known(CompactionStatus::InProgress) | OpenWord::Unknown(_) => None,
            };
            // One that ended does not start again.
            compaction.end = end.or(compaction.end);
            compaction.show(view, parent);
        });
    }

    pub(super) fn summary_told(
        &mut self,
        view: &mut AgentView,
        parent: Option<ItemId>,
        piece: SummaryChunk,
    ) {
        self.0.change(piece.compaction_id, |compaction| {
            compaction.summary.add(piece.content);
            compaction.show(view, parent);
        });
    }
}

impl Compaction {
    /// Between two turns, nothing would end an activity. A subagent has none, and what waits for
    /// the user goes first.
    fn show(&mut self, view: &mut AgentView, parent: Option<ItemId>) {
        let Some(end) = self.end else {
            if parent.is_none() && view.is_working() && !view.waits_for_user() {
                view.set_activity(Some(ACTIVITY.to_owned()));
            }
            return;
        };
        if parent.is_none() && self.end_item.is_none() && !view.waits_for_user() {
            view.set_activity(None);
        }
        let error = one_line(self.error.as_deref().unwrap_or_default());
        let text = match end {
            End::Completed => COMPACTED_NOTICE.to_owned(),
            End::Failed if error.is_empty() => FAILED.to_owned(),
            End::Failed => format!("{FAILED}: {error}"),
            End::Cancelled => CANCELLED.to_owned(),
        };
        notices::put(view, &mut self.end_item, parent, plain(text, None));
        if matches!(end, End::Completed)
            && let Some(summary) = self.summary.shown()
        {
            let notice = plain(SUMMARY_TITLE.to_owned(), Some(summary));
            notices::put(view, &mut self.summary_item, parent, notice);
        }
    }
}

fn plain(text: String, detail: Option<String>) -> Notice {
    Notice {
        text,
        detail,
        kind: NoticeKind::Plain,
    }
}
