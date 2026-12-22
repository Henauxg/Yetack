//! The messages not sent yet, which the app keeps in its folder: Android ends an app that is behind
//! whenever it needs the memory.

use std::collections::BTreeMap;

use cockpit_app::machine::MachineId;
use cockpit_app::prefs::CommentPlacement;
use cockpit_app::state::Drafts;
use cockpit_app::state::saved_drafts::{self, SavedDraft};
use cockpit_protocol::AgentId;
use serde::{Deserialize, Serialize};

use crate::server::Server;

/// A message, with what names its agent from one start of the app to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsent {
    host: String,
    port: u16,
    user: String,
    /// The agent as its server's daemon numbers it.
    agent: AgentId,
    draft: SavedDraft,
}

impl Unsent {
    fn is_of(&self, server: &Server) -> bool {
        self.host == server.host && self.port == server.port && self.user == server.user
    }
}

/// What to keep of `drafts`.
pub fn collect(drafts: &Drafts, servers: &BTreeMap<MachineId, Server>) -> Vec<Unsent> {
    let writing = drafts.quote_editor.as_ref().map(|editor| editor.agent);
    let mut agents: Vec<AgentId> = drafts.composer.keys().copied().chain(writing).collect();
    agents.sort_unstable();
    agents.dedup();
    agents
        .into_iter()
        .filter_map(|agent| {
            let server = servers.get(&MachineId::of(agent))?;
            Some(Unsent {
                host: server.host.clone(),
                port: server.port,
                user: server.user.clone(),
                agent: MachineId::daemon_agent(agent),
                draft: saved_drafts::saved(drafts, agent)?,
            })
        })
        .collect()
}

/// The drafts an app starts with. A message of a server the app no longer has is left out.
pub fn restore(kept: Vec<Unsent>, servers: &BTreeMap<MachineId, Server>) -> Drafts {
    let mut drafts = Drafts::default();
    for unsent in kept {
        let machine = servers.iter().find(|(_, server)| unsent.is_of(server));
        if let Some((machine, _)) = machine {
            let agent = machine.app_agent(unsent.agent);
            saved_drafts::restore(&mut drafts, agent, unsent.draft, CommentPlacement::Hidden);
        }
    }
    drafts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> Server {
        Server {
            name: host.to_owned(),
            host: format!("{host}.example.org"),
            port: 22,
            user: "ops".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            confirmed: None,
        }
    }

    fn servers(hosts: &[&str]) -> BTreeMap<MachineId, Server> {
        (1..)
            .map(MachineId::new)
            .zip(hosts.iter().map(|host| server(host)))
            .collect()
    }

    #[test]
    fn a_message_finds_its_agent_again_when_the_servers_moved() {
        let agent = AgentId::new(7);
        let mut drafts = Drafts::default();
        let (lark, atlas) = (MachineId::new(1), MachineId::new(2));
        drafts.draft_mut(lark.app_agent(agent)).text = "Fix the tide offset.".to_owned();
        drafts.draft_mut(atlas.app_agent(agent)).text = "Export the invoices.".to_owned();
        drafts.draft_mut(atlas.app_agent(AgentId::new(8))).text = "  ".to_owned();

        let kept = collect(&drafts, &servers(&["lark", "atlas"]));
        let back = restore(kept.clone(), &servers(&["heron", "lark"]));

        assert_eq!(kept.len(), 2, "a blank message is none");
        let texts: Vec<(AgentId, &str)> = back
            .composer
            .iter()
            .map(|(agent, draft)| (*agent, draft.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [(MachineId::new(2).app_agent(agent), "Fix the tide offset.")]
        );
    }
}
