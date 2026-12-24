//! The line under a turn that ended, for each program: Codex reports no cost.

use cockpit_protocol::{AgentId, Capability, TurnEnd, TurnOutcome};

use super::app_state::AppState;
use super::harnesses;
use crate::format;

/// Whether the agent's program says what its turns cost at API prices.
pub fn shows_cost(state: &AppState, agent: AgentId) -> bool {
    !harnesses::agent_lacks(state, agent, Capability::Cost)
}

/// The line, such as "Turn done at 15:12, in 6 min 12 s, $0.62 at API prices". `ended` is when the
/// turn ended, as [`format::moment_in_sentence`] gives it: "at 15:12". `shows_cost` adds the cost,
/// as [`shows_cost`] says.
pub fn text(end: &TurnEnd, ended: Option<&str>, shows_cost: bool) -> String {
    let duration = format::duration(end.duration);
    let cost = if shows_cost {
        format!(", {} at API prices", format::cost(end.cost))
    } else {
        String::new()
    };
    let error = end.error.as_deref().unwrap_or_default();
    match (end.outcome, ended) {
        (TurnOutcome::Failed | TurnOutcome::NotSignedIn, Some(ended)) => {
            format!("The turn failed {ended}, after {duration}: {error}")
        }
        (TurnOutcome::Failed | TurnOutcome::NotSignedIn, None) => {
            format!("The turn failed after {duration}: {error}")
        }
        (TurnOutcome::Stopped, Some(ended)) => format!("Stopped {ended}, after {duration}{cost}"),
        (TurnOutcome::Stopped, None) => format!("Stopped after {duration}{cost}"),
        (TurnOutcome::Completed, Some(ended)) => format!("Turn done {ended}, in {duration}{cost}"),
        (TurnOutcome::Completed, None) => format!("Turn done in {duration}{cost}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::{AgentStatus, CostUsd, TokenUsage};

    use super::*;
    use crate::state::fixtures::{codex_state, state_with, summary};

    fn end(outcome: TurnOutcome) -> TurnEnd {
        TurnEnd {
            outcome,
            duration: Duration::from_secs(12),
            cost: CostUsd::new(0.0),
            usage: TokenUsage::default(),
            error: None,
            ended_at: None,
        }
    }

    #[test]
    fn the_turns_last_line_says_when_it_ended_once_the_time_is_known() {
        let end = |outcome: TurnOutcome, error: Option<&str>| TurnEnd {
            duration: Duration::from_secs(372),
            cost: CostUsd::new(0.62),
            error: error.map(str::to_owned),
            ..end(outcome)
        };
        let done = end(TurnOutcome::Completed, None);
        let stopped = end(TurnOutcome::Stopped, None);
        let failed = end(TurnOutcome::Failed, Some("overloaded"));

        assert_eq!(
            text(&done, Some("at 15:12"), true),
            "Turn done at 15:12, in 6 min 12 s, $0.62 at API prices"
        );
        assert_eq!(
            text(&done, None, true),
            "Turn done in 6 min 12 s, $0.62 at API prices"
        );
        assert_eq!(
            text(&stopped, Some("yesterday at 15:12"), true),
            "Stopped yesterday at 15:12, after 6 min 12 s, $0.62 at API prices"
        );
        assert_eq!(
            text(&stopped, None, true),
            "Stopped after 6 min 12 s, $0.62 at API prices"
        );
        assert_eq!(
            text(&failed, Some("at 15:12"), true),
            "The turn failed at 15:12, after 6 min 12 s: overloaded"
        );
        assert_eq!(
            text(&failed, None, true),
            "The turn failed after 6 min 12 s: overloaded"
        );
    }

    #[test]
    fn a_turn_without_a_cost_leaves_it_out() {
        let line = |outcome, ended| text(&end(outcome), ended, false);

        assert_eq!(
            line(TurnOutcome::Completed, Some("at 15:12")),
            "Turn done at 15:12, in 12 s"
        );
        assert_eq!(line(TurnOutcome::Completed, None), "Turn done in 12 s");
        assert_eq!(
            line(TurnOutcome::Stopped, Some("at 15:12")),
            "Stopped at 15:12, after 12 s"
        );
        assert_eq!(line(TurnOutcome::Stopped, None), "Stopped after 12 s");
    }

    #[test]
    fn a_codex_agent_shows_no_cost() {
        let agent = AgentId::new(1);
        let idle = || vec![summary(1, AgentStatus::Idle)];

        assert!(shows_cost(&state_with(idle()), agent));
        assert!(!shows_cost(&codex_state(idle()), agent));
    }
}
