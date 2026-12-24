//! An agent as clients see it, whatever its harness: [`AgentView`] holds its transcript items,
//! details and summary. A harness reads its process's lines into it (module `harness`). The helpers
//! here build parts of the view: the details' lists, the subagents, and what each tool call does.

mod agent_view;
pub(crate) mod details;
mod past_view;
mod subagents;
pub(crate) mod tools;

#[cfg(test)]
pub(crate) use agent_view::UNREAD_PROMPT_NOTICE;
pub(crate) use agent_view::{
    ANSWER_KIND_MISMATCH, AgentView, AnswerError, Asked, CLEARED_NOTICE, COMPACTED_NOTICE,
    FollowUp, SUMMARY_TITLE, SubagentStart, TurnEnding, user_message,
};
#[cfg(test)]
pub(crate) use past_view::{LAST_PAST_ID, LEFT_OUT_NOTICE};
pub(crate) use past_view::{MAX_PAST_ITEMS, PastView};
pub(crate) use subagents::TaskCounts;
pub(crate) use tools::finished_edits;
