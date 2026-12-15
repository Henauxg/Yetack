//! The "Resume a session" tab's requests beyond `sessions.list`: a search in the text of an
//! account's sessions (`sessions.search`), a session by its id (`sessions.lookup`), and the
//! sessions older than those listed (`sessions.older`).
//!
//! A search sends its progress to the client that asked, and to no other, as
//! [`SessionSearchProgress`] messages: unnumbered and unlogged, as a move's progress. The request's
//! answer, [`SessionSearchEnd`], comes once the search ends, and holds every match again, so a
//! client that lost a progress message or reads it after the answer still has them all.

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::ids::{AccountId, ClaudeSessionId};
use crate::response::PastSession;
use crate::time::Timestamp;

/// The shortest query a search takes, in characters once trimmed: a shorter one matches too much
/// to help.
pub const MIN_SEARCH_QUERY_CHARS: usize = 3;
/// The longest query a search takes, in characters once trimmed.
pub const MAX_SEARCH_QUERY_CHARS: usize = 200;

/// A search, numbered by the client, so that its progress names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionSearchId(u32);

impl SessionSearchId {
    #[must_use]
    pub fn new(raw: u32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }

    /// The id after this one, back to 0 past `u32::MAX`.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// What a search reads of each session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum SearchScope {
    /// The user's prompts.
    Prompts,
    /// The user's prompts and Claude's answers: its text, not its thinking or its tool calls.
    PromptsAndAnswers,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchParams {
    pub search: SessionSearchId,
    /// The account whose sessions are searched: all of them, newest first.
    pub account: AccountId,
    /// Matched without regard to case, once trimmed and with its whitespace collapsed. The daemon
    /// refuses one shorter than [`MIN_SEARCH_QUERY_CHARS`] or longer than
    /// [`MAX_SEARCH_QUERY_CHARS`].
    pub query: String,
    pub scope: SearchScope,
}

/// Who wrote a line that matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    User,
    Claude,
}

/// The part of a message around a match, on one line: its whitespace collapsed, cut around the
/// match. `before` starts with "…" and `after` ends with "…" where the message goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchedLine {
    pub speaker: Speaker,
    pub before: String,
    /// The query as the message writes it, whatever its case.
    pub matched: String,
    pub after: String,
}

/// A session whose text holds the query, with its first match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMatch {
    pub session: PastSession,
    pub line: MatchedLine,
}

/// How far a search is, sent to the client that asked while it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchProgress {
    pub search: SessionSearchId,
    /// The sessions read so far.
    pub searched: u32,
    /// The account's sessions.
    pub total: u32,
    /// The matches found since the last progress, newest session first.
    pub found: Vec<SessionMatch>,
}

/// The answer to `sessions.search`, once the search ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchEnd {
    pub search: SessionSearchId,
    pub searched: u32,
    pub total: u32,
    /// Every match, newest session first.
    pub found: Vec<SessionMatch>,
    pub outcome: SearchOutcome,
}

/// Why a search ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SearchOutcome {
    /// Every session was read.
    Complete,
    /// The search stopped at its time limit of `seconds` seconds.
    TimeLimit { seconds: u32 },
    /// The search stopped at its limit of `matches` matches.
    MatchLimit { matches: u32 },
    /// A new search, `sessions.search_cancel` or the end of the connection stopped it.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLookupParams {
    /// The daemon refuses an id that is not a UUID.
    pub session: ClaudeSessionId,
}

/// Where a list of sessions stops: its oldest session. The sessions go newest first, by their
/// last activity, then by their id, from last to first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCursor {
    pub last_activity: Timestamp,
    pub id: ClaudeSessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsOlderParams {
    pub account: AccountId,
    /// The sessions come after this one. `None` starts from the account's newest session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<SessionCursor>,
}

/// How many sessions an account has: every session file of its folder, each copy of a session
/// counted once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCount {
    pub account: AccountId,
    pub sessions: u32,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_search_outcome_is_tagged() {
        let outcomes = [
            SearchOutcome::Complete,
            SearchOutcome::TimeLimit { seconds: 20 },
            SearchOutcome::MatchLimit { matches: 100 },
            SearchOutcome::Cancelled,
        ];

        let written: Vec<serde_json::Value> = outcomes
            .iter()
            .map(|outcome| serde_json::to_value(outcome).unwrap())
            .collect();

        assert_eq!(
            written,
            [
                json!({"outcome": "complete"}),
                json!({"outcome": "time_limit", "seconds": 20}),
                json!({"outcome": "match_limit", "matches": 100}),
                json!({"outcome": "cancelled"}),
            ]
        );
    }
}
