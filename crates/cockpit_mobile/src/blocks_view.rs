//! What an agent's menu and its blocks' screen show: its usage, the head of each block with
//! something to show, and the messages Claude has not read yet.

use std::collections::BTreeSet;
use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::background_tasks::BackgroundHead;
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::mcp_servers::ServersSummary;
use cockpit_app::state::task_list::TaskCount;
use cockpit_app::state::{
    AgentEntry, AppState, Block, Loadable, blocks_view, send_later, sent_messages, usage_words,
};
use cockpit_protocol::{AgentId, AgentStatus, PromptId, ScheduledPromptId};

use crate::phone_state::PhoneState;

/// What the servers' summary says until the agent's details come.
const LOADING: &str = "…";

/// A row of the agent's menu, and the head of a block's card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockHead {
    pub block: Block,
    pub title: &'static str,
    /// "2 of 4", "2 running", "1 failed".
    pub summary: String,
    /// Work runs: its icon shows it.
    pub running: bool,
    /// Something in it failed.
    pub alert: bool,
}

/// The heads of the agent's blocks that have something to show, in order.
pub fn heads(state: &AppState, agent: AgentId) -> Vec<BlockHead> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let shown = state.prefs.blocks.order().into_iter();
    shown
        .filter(|block| blocks_view::has_content(state, entry, *block))
        .map(|block| head(state, entry, block))
        .collect()
}

fn head(state: &AppState, entry: &AgentEntry, block: Block) -> BlockHead {
    let details = entry.details.loaded();
    let quiet = |title, summary| BlockHead {
        block,
        title,
        summary,
        running: false,
        alert: false,
    };
    match block {
        Block::Tasks => {
            let tasks = details.map_or(&[][..], |details| &details.tasks);
            quiet("Tasks", TaskCount::of(tasks).summary())
        }
        Block::Running => {
            let tasks = details.map_or(&[][..], |details| &details.background_tasks);
            let head = BackgroundHead::new(tasks);
            BlockHead {
                running: head.running,
                ..quiet(head.title, head.summary)
            }
        }
        Block::Mcp => {
            let ServersSummary { failed, text } = servers_summary(state, entry);
            BlockHead {
                alert: failed,
                ..quiet("MCP servers", text)
            }
        }
        Block::Messages => {
            let sent = entry.transcript.sent_messages().count();
            quiet("Messages", sent_messages::summary(sent))
        }
    }
}

fn servers_summary(state: &AppState, entry: &AgentEntry) -> ServersSummary {
    let alive = entry.summary.status != AgentStatus::Exited;
    let servers = match &entry.details {
        Loadable::Loaded(details) => details.mcp_servers.as_slice(),
        Loadable::NotRequested | Loadable::Loading if alive => {
            return ServersSummary {
                failed: false,
                text: LOADING.to_owned(),
            };
        }
        Loadable::NotRequested | Loadable::Loading | Loadable::Failed(_) => &[],
    };
    let none = BTreeSet::new();
    let hidden = match state.machines.get(MachineId::of(entry.id())) {
        Some(known) => &known.settings.hidden_mcp_servers,
        None => &none,
    };
    ServersSummary::of(alive, servers, hidden)
}

/// "Context 61% · Plan 42% · Load 41%".
pub fn usage(
    state: &AppState,
    phone: &PhoneState,
    agent: AgentId,
    now: SystemTime,
) -> Option<String> {
    // The last load of a machine that is away says nothing of now.
    let load = phone.loads.get(&MachineId::of(agent));
    let load = load.filter(|_| state.reaches_agent(agent));
    usage_words::line(state, agent, load.unwrap_or(&LoadView::Waiting), now)
}

/// Names a message Claude has not read yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKey {
    /// The daemon or Claude has it.
    Waiting(PromptId),
    /// The daemon sends it at its time.
    Scheduled(ScheduledPromptId),
}

/// A message Claude has not read yet, after the ones sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRow {
    pub key: PromptKey,
    pub text: String,
    /// "You · not read yet", "You · at 17:00".
    pub meta: String,
    /// When it was sent, or how long until it is.
    pub time: Option<String>,
    /// The daemon could not send it.
    pub failed: bool,
}

/// The messages Claude has not read yet, oldest first, then the ones to send later.
pub fn prompts(state: &AppState, agent: AgentId, now: SystemTime) -> Vec<PromptRow> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let folder = &entry.summary.folder;
    let waiting = entry.waiting_prompts().iter().map(|prompt| PromptRow {
        key: PromptKey::Waiting(prompt.id),
        text: sent_messages::counted_text(&prompt.text, prompt.image_count, folder),
        meta: sent_messages::NOT_READ_YET.to_owned(),
        time: prompt.sent_at.map(|sent_at| format::ago(sent_at, now)),
        failed: false,
    });
    let scheduled = entry.scheduled_prompts().iter().map(|prompt| {
        let failed = prompt.failed.is_some();
        PromptRow {
            key: PromptKey::Scheduled(prompt.id),
            text: sent_messages::counted_text(&prompt.text, prompt.image_count, folder),
            meta: send_later::message_meta(prompt, now),
            time: (!failed).then(|| format::time_until(prompt.at, now)),
            failed,
        }
    });
    waiting.chain(scheduled).collect()
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample;
    use cockpit_app::state::ConnectionState;
    use cockpit_protocol::{ScheduledPrompt, SendTrigger};

    use super::*;
    use crate::demo;

    fn summaries(state: &AppState, agent: AgentId) -> Vec<(&'static str, String)> {
        let heads = heads(state, agent).into_iter();
        heads.map(|head| (head.title, head.summary)).collect()
    }

    #[test]
    fn the_heads_count_what_each_block_holds() {
        let (state, _, agent) = demo::opened();

        let heads = heads(&state, agent);

        assert_eq!(
            summaries(&state, agent),
            [
                ("Tasks", "3 of 5".to_owned()),
                ("Running", "3 running".to_owned()),
                ("MCP servers", "1 failed".to_owned()),
                ("Messages", "3 sent".to_owned()),
            ]
        );
        let marks: Vec<(bool, bool)> = heads
            .iter()
            .map(|head| (head.running, head.alert))
            .collect();
        assert_eq!(
            marks,
            [(false, false), (true, false), (false, true), (false, false)]
        );
    }

    #[test]
    fn the_load_of_a_machine_that_is_away_is_not_known() {
        let (mut state, phone, agent) = demo::opened();
        let line = |state: &AppState| usage(state, &phone, agent, SystemTime::now()).unwrap();

        let connected = line(&state);
        if let Some(known) = state.machines.get_mut(MachineId::of(agent)) {
            known.connection = ConnectionState::Connecting { attempt: 1 };
        }

        assert!(connected.ends_with("Load 41%"), "{connected}");
        assert!(line(&state).ends_with("Load …"));
    }

    #[test]
    fn the_servers_have_no_count_before_the_details_come() {
        let (mut state, _) = demo::agents();
        let agent = demo::first_agent();
        let loading = summaries(&state, agent);
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.summary.status = AgentStatus::Exited;
        }

        assert_eq!(loading, [("MCP servers", "…".to_owned())]);
        assert_eq!(
            summaries(&state, agent),
            [("MCP servers", "not running".to_owned())]
        );
    }

    #[test]
    fn a_hidden_server_that_failed_leaves_the_summary() {
        let (mut state, _, agent) = demo::opened();
        let machine = MachineId::of(agent);
        if let Some(known) = state.machines.get_mut(machine) {
            let hidden = &mut known.settings.hidden_mcp_servers;
            hidden.insert("metrics".to_owned());
        }

        let summary = summaries(&state, agent)
            .into_iter()
            .find(|(title, _)| *title == "MCP servers");

        assert_eq!(summary, Some(("MCP servers", "3 connected".to_owned())));
    }

    #[test]
    fn the_messages_not_read_yet_come_before_the_ones_to_send_later() {
        let (mut state, _, agent) = demo::opened();
        let now = SystemTime::now();
        let later = |id: u32, failed: Option<&str>| ScheduledPrompt {
            id: ScheduledPromptId::new(id),
            text: "Then **tag** it.".to_owned(),
            image_count: 0,
            at: sample::in_future(now, 30 * 60),
            trigger: SendTrigger::Time,
            created_at: sample::at(now, 0),
            failed: failed.map(str::to_owned),
            task: None,
        };
        if let Some(entry) = state.agents.get_mut(&agent)
            && let Some(details) = entry.details.loaded_mut()
        {
            details.scheduled_prompts = vec![later(1, None), later(2, Some("The agent exited."))];
        }

        let prompts = prompts(&state, agent, now);

        let waiting = &prompts[0];
        assert_eq!(waiting.meta, "You \u{b7} not read yet");
        assert_eq!(waiting.text, "Also cover a token at the end of the input.");
        assert_eq!(waiting.time.as_deref(), Some("2 min ago"));
        let [.., scheduled, failed] = prompts.as_slice() else {
            panic!("{prompts:?}");
        };
        assert_eq!(scheduled.text, "Then tag it.");
        assert!(scheduled.meta.starts_with("You \u{b7} at "));
        assert!(scheduled.time.is_some());
        assert_eq!(failed.meta, "You \u{b7} not sent");
        assert_eq!((failed.failed, &failed.time), (true, &None));
    }
}
