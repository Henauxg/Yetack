//! An agent as the app's files name it, from one start of the app to the next.

use std::collections::BTreeMap;

use cockpit_app::machine::MachineId;
use cockpit_protocol::AgentId;
use serde::{Deserialize, Serialize};

use crate::server::Server;

/// The app numbers its servers at each start, so the server goes by its address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAgent {
    host: String,
    port: u16,
    user: String,
    /// The agent as its server's daemon numbers it.
    agent: AgentId,
}

impl SavedAgent {
    /// `None` when `agent`'s server is not among `servers`.
    pub fn of(agent: AgentId, servers: &BTreeMap<MachineId, Server>) -> Option<Self> {
        let server = servers.get(&MachineId::of(agent))?;
        Some(Self {
            host: server.host.clone(),
            port: server.port,
            user: server.user.clone(),
            agent: MachineId::daemon_agent(agent),
        })
    }

    /// The agent as the app that reaches `servers` numbers it.
    pub fn among(&self, servers: &BTreeMap<MachineId, Server>) -> Option<AgentId> {
        let (machine, _) = servers.iter().find(|(_, server)| self.is_of(server))?;
        Some(machine.app_agent(self.agent))
    }

    fn is_of(&self, server: &Server) -> bool {
        self.host == server.host && self.port == server.port && self.user == server.user
    }
}
