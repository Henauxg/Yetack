//! What an agent does now, in the words of its row and of the last line of its chat.

use std::time::SystemTime;

use cockpit_protocol::{AgentStatus, AgentSummary, ModelWait, Timestamp};

use crate::format;
use crate::state::app_state::{AgentEntry, AppState, TurnStart};
use crate::state::product::Product;

/// The line that ends the chat of an agent at work, or whose program starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkLine {
    /// Its program loads, which can take minutes. It comes before a turn that waits for it.
    Starting {
        program: Product,
        since: Timestamp,
    },
    /// The model server of its profile starts, and its messages wait for it.
    StartingModel {
        since: Timestamp,
    },
    Working {
        since: Option<TurnStart>,
    },
}

/// Since when the agent's model server or its program starts. Both can start at once, and the
/// model takes longer.
pub fn starting_since(summary: &AgentSummary) -> Option<Timestamp> {
    match summary.model_wait {
        Some(ModelWait::Starting { since }) => Some(since),
        _ => summary.starting_since,
    }
}

impl WorkLine {
    pub fn of(state: &AppState, entry: &AgentEntry) -> Option<Self> {
        let summary = &entry.summary;
        if let Some(ModelWait::Starting { since }) = summary.model_wait {
            return Some(Self::StartingModel { since });
        }
        if let Some(since) = summary.starting_since {
            let program = Product::of_summary(state, summary);
            return Some(Self::Starting { program, since });
        }
        (summary.status == AgentStatus::Working).then(|| Self::Working {
            since: entry.turn_start(),
        })
    }

    /// Whether it is a start, which can end with nothing in its place.
    pub fn is_start(self) -> bool {
        matches!(self, Self::Starting { .. } | Self::StartingModel { .. })
    }

    /// "Starting opencode", or "Working".
    pub fn words(self) -> String {
        match self {
            Self::Starting { program, .. } => format!("Starting {}", program.named()),
            Self::StartingModel { .. } => "Starting the model".to_owned(),
            Self::Working { .. } => "Working".to_owned(),
        }
    }

    /// The words with the time so far: "Working, 3 min 12 s".
    pub fn text(self, now: SystemTime) -> String {
        let elapsed = match self {
            Self::Starting { since, .. } | Self::StartingModel { since } => {
                Some(format::since(since, now))
            }
            Self::Working { since } => since.map(|start| start.elapsed(now)),
        };
        let words = self.words();
        match elapsed {
            Some(elapsed) => format!("{words}, {}", format::duration(elapsed)),
            None => words,
        }
    }
}

/// What the agent does now, or what its status says when it reports nothing. An idle agent with
/// nothing running says nothing: its hollow dot shows it is idle.
pub fn activity_line(state: &AppState, entry: &AgentEntry) -> String {
    let summary = &entry.summary;
    if let Some(line) = WorkLine::of(state, entry).filter(|line| line.is_start()) {
        return line.words();
    }
    if let Some(ModelWait::Failed(_)) = summary.model_wait {
        return "The model did not start".to_owned();
    }
    if let Some(activity) = &summary.activity {
        return activity.clone();
    }
    match summary.status {
        AgentStatus::Exited => "Process ended".to_owned(),
        AgentStatus::Idle if summary.background_running == 0 => String::new(),
        _ => format::agent_status_label(summary),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::AgentId;

    use super::*;
    use crate::state::fixtures::{acp_state, state_with, summary};

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis(seconds * 1000)
    }

    #[test]
    fn a_program_that_starts_is_named_with_its_time() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_012);
        for status in [AgentStatus::Idle, AgentStatus::Working] {
            let mut starting = summary(1, status);
            starting.starting_since = Some(at(1_000));
            starting.activity = Some("Running cargo test".to_owned());
            let mut state = acp_state("opencode acp", vec![starting]);
            let shown = |state: &AppState| {
                let entry = &state.agents[&AgentId::new(1)];
                let line = WorkLine::of(state, entry).map(|line| line.text(now));
                (line, activity_line(state, entry))
            };

            assert_eq!(
                shown(&state),
                (
                    Some("Starting opencode, 12 s".to_owned()),
                    "Starting opencode".to_owned()
                )
            );

            let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
            entry.summary.starting_since = None;
            let (line, row) = shown(&state);
            let works = status == AgentStatus::Working;
            assert_eq!(line.as_deref(), works.then_some("Working"));
            assert_eq!(row, "Running cargo test");
        }
    }

    #[test]
    fn a_row_says_what_the_agent_does_or_its_status() {
        let line = |status, background_running| {
            let mut summary = summary(1, status);
            summary.background_running = background_running;
            let state = state_with(vec![summary]);
            activity_line(&state, &state.agents[&AgentId::new(1)])
        };

        assert_eq!(line(AgentStatus::Exited, 0), "Process ended");
        assert_eq!(line(AgentStatus::Idle, 0), "");
        assert_eq!(line(AgentStatus::Working, 0), "Working");
        assert_eq!(
            line(AgentStatus::Idle, 2),
            "Idle, 2 running in the background"
        );
    }

    /// The model takes longer than the program, and both can start at once.
    #[test]
    fn a_model_that_starts_shows_before_the_program() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let entry = state.agents.get_mut(&AgentId::new(1)).unwrap();
        entry.summary.starting_since = Some(at(1_000));
        entry.summary.model_wait = Some(ModelWait::Starting { since: at(2_000) });
        assert_eq!(starting_since(&entry.summary), Some(at(2_000)));
        let entry = &state.agents[&AgentId::new(1)];

        let line = WorkLine::of(&state, entry).unwrap();

        assert_eq!(line, WorkLine::StartingModel { since: at(2_000) });
        assert_eq!(activity_line(&state, entry), "Starting the model");
    }
}
