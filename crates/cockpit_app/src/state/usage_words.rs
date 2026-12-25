//! An agent's usage in few words: its context, its profile's plan and its machine's load.

use std::time::SystemTime;

use cockpit_protocol::AgentId;

use super::app_state::{AgentEntry, AppState};
use super::machine_load::{self, LoadView};
use super::profiles::{self, PlanChip};
use crate::format;
use crate::machine::MachineId;

/// A percent that is not known.
const UNKNOWN: &str = "?";

/// How full the agent's context is, as Claude Code last said.
pub fn context_percent(entry: &AgentEntry) -> Option<u8> {
    let reported = entry
        .details
        .loaded()
        .and_then(|details| details.context.as_ref())
        .map(|context| context.percent);
    reported.or(entry.summary.context_percent)
}

/// "61%", or "?".
pub fn percent_text(percent: Option<u8>) -> String {
    percent.map_or_else(|| UNKNOWN.to_owned(), |percent| format!("{percent}%"))
}

/// What the plan's chip says: "Plan 42%", "API $5.47", "API key", "Bedrock".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanWords {
    pub key: &'static str,
    pub value: Option<String>,
}

impl PlanWords {
    pub fn of(chip: PlanChip) -> Self {
        let (key, value) = match chip {
            PlanChip::Percent(percent) => ("Plan", Some(percent_text(percent))),
            PlanChip::Console(spent) => ("API", spent.map(format::cost)),
            PlanChip::Environment => ("API key", None),
            PlanChip::NotSignedIn => ("Plan", Some(UNKNOWN.to_owned())),
            PlanChip::Provider(route) => (format::route_short_label(route), None),
            PlanChip::OwnModels => ("Usage", None),
            PlanChip::ModelServer => ("Model server", None),
        };
        Self { key, value }
    }
}

/// How busy the server's CPU is: "41%", "…" while it is measured, or "unknown".
pub fn load_text(load: &LoadView) -> String {
    match load {
        LoadView::Known(load) => format!("{}%", machine_load::cpu_percent(&load.server)),
        LoadView::Waiting => "…".to_owned(),
        LoadView::Unknown(_) => "unknown".to_owned(),
    }
}

/// "Context 61% · Plan 42% · Load 41%". `None` for an agent that is gone.
pub fn line(state: &AppState, agent: AgentId, load: &LoadView, now: SystemTime) -> Option<String> {
    let entry = state.agents.get(&agent)?;
    let context = percent_text(context_percent(entry));
    let chip = profiles::plan_chip(state, MachineId::of(agent), entry.summary.profile, now);
    let PlanWords { key, value } = PlanWords::of(chip);
    let plan = match value {
        Some(value) => format!("{key} {value}"),
        None => key.to_owned(),
    };
    let load = load_text(load);
    Some(format!(
        "Context {context} \u{b7} {plan} \u{b7} Load {load}"
    ))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, ClaudeRoute, CostUsd};

    use super::*;
    use crate::state::{state_with, summary};

    #[test]
    fn the_plan_says_who_bills_the_agent() {
        let words = |chip| {
            let PlanWords { key, value } = PlanWords::of(chip);
            (key, value)
        };

        assert_eq!(
            words(PlanChip::Percent(Some(42))),
            ("Plan", Some("42%".to_owned()))
        );
        assert_eq!(
            words(PlanChip::Percent(None)),
            ("Plan", Some("?".to_owned()))
        );
        assert_eq!(
            words(PlanChip::Console(Some(CostUsd::new(5.47)))),
            ("API", Some("$5.47".to_owned()))
        );
        assert_eq!(words(PlanChip::Console(None)), ("API", None));
        assert_eq!(words(PlanChip::Environment), ("API key", None));
        assert_eq!(
            words(PlanChip::Provider(ClaudeRoute::Bedrock)),
            ("Bedrock", None)
        );
    }

    #[test]
    fn the_line_says_what_is_not_known() {
        let state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let line = |agent, load: &LoadView| {
            line(&state, AgentId::new(agent), load, SystemTime::UNIX_EPOCH)
        };

        assert_eq!(
            line(1, &LoadView::Waiting).as_deref(),
            Some("Context ? \u{b7} Plan ? \u{b7} Load …")
        );
        assert_eq!(
            line(1, &LoadView::Unknown(None)).as_deref(),
            Some("Context ? \u{b7} Plan ? \u{b7} Load unknown")
        );
        assert_eq!(line(2, &LoadView::Waiting), None);
    }
}
