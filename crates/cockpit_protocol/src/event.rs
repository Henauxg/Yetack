//! What changed in the daemon. Every connected client gets every event.

use serde::{Deserialize, Serialize};

use crate::agent::AgentSummary;
use crate::details::{AgentDetails, SlashCommand};
use crate::details_change::DetailsChange;
use crate::ids::{AgentId, ProfileId, Seq};
use crate::profile::{Profile, ProfileSpend};
use crate::settings::Settings;
use crate::transcript::TranscriptItem;
use crate::usage::{PlanUsage, ProfilePlanUsage};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    AgentAdded(AgentSummary),
    /// Replaces the agent's summary.
    AgentUpdated(AgentSummary),
    AgentRemoved {
        agent: AgentId,
    },
    TranscriptAppended {
        agent: AgentId,
        item: TranscriptItem,
    },
    /// Replaces the item with the same id, such as a tool call that finished.
    TranscriptChanged {
        agent: AgentId,
        item: TranscriptItem,
    },
    /// Replaces the agent's details whole, its subagents included. The daemon sends it as the
    /// agent's first details event, and a replay sends the latest details this way, in place of
    /// the events that changed them.
    DetailsChanged {
        agent: AgentId,
        details: AgentDetails,
    },
    /// Changes the parts of the agent's details that changed since its last details event.
    DetailsUpdated {
        agent: AgentId,
        changes: Vec<DetailsChange>,
    },
    /// Replaces the agent's slash commands and skills, for the palette.
    CommandsChanged {
        agent: AgentId,
        commands: Vec<SlashCommand>,
    },
    /// The default profile's plan usage changed. An app that predates profiles reads this one
    /// alone.
    PlanUsageChanged(PlanUsage),
    SettingsChanged(Settings),
    /// The plan usage of a profile other than the default one changed.
    #[serde(alias = "account_plan_usage_changed")]
    ProfilePlanUsageChanged(ProfilePlanUsage),
    /// What a profile's agents spent changed, at a turn's end or a reset.
    #[serde(alias = "account_spend_changed")]
    ProfileSpendChanged {
        #[serde(alias = "account")]
        profile: ProfileId,
        spend: ProfileSpend,
    },
    /// Replaces the profiles. The daemon also sends it when a profile signs in or out, so that
    /// clients ask `profiles.list` again.
    #[serde(alias = "accounts_changed")]
    ProfilesChanged {
        #[serde(alias = "accounts")]
        profiles: Vec<Profile>,
    },
    /// A sign-in that `profiles.sign_in` started ended by itself: `error` says why it failed. A
    /// sign-in given up tells nothing.
    ProfileSignInEnded {
        profile: ProfileId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The Claude command the daemon runs `claude` with, `None` once unset. An app of this
    /// protocol that predates it skips it, as any message that does not decode.
    ClaudeCommandChanged {
        command: Option<String>,
    },
}

/// An event with its sequence number, as the daemon sends it and logs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    pub seq: Seq,
    pub event: Event,
}
