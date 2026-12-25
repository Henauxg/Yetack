//! A server and an agent as the app's files name them, from one start of the app to the next.

use std::collections::BTreeMap;

use cockpit_app::machine::MachineId;
use cockpit_protocol::AgentId;
use serde::{Deserialize, Serialize};

use crate::server::Server;

/// The app numbers its servers at each start, so the server goes by its address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedServer {
    host: String,
    port: u16,
    user: String,
}

impl SavedServer {
    /// `None` when `machine` is not among `servers`.
    pub fn of(machine: MachineId, servers: &BTreeMap<MachineId, Server>) -> Option<Self> {
        let server = servers.get(&machine)?;
        Some(Self {
            host: server.host.clone(),
            port: server.port,
            user: server.user.clone(),
        })
    }

    /// The server as the app that reaches `servers` numbers it.
    pub fn among(&self, servers: &BTreeMap<MachineId, Server>) -> Option<MachineId> {
        let (machine, _) = servers.iter().find(|(_, server)| self.is(server))?;
        Some(*machine)
    }

    fn is(&self, server: &Server) -> bool {
        self.host == server.host && self.port == server.port && self.user == server.user
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAgent {
    #[serde(flatten)]
    server: SavedServer,
    /// The agent as its server's daemon numbers it.
    agent: AgentId,
}

impl SavedAgent {
    /// `None` when `agent`'s server is not among `servers`.
    pub fn of(agent: AgentId, servers: &BTreeMap<MachineId, Server>) -> Option<Self> {
        Some(Self {
            server: SavedServer::of(MachineId::of(agent), servers)?,
            agent: MachineId::daemon_agent(agent),
        })
    }

    /// The agent as the app that reaches `servers` numbers it.
    pub fn among(&self, servers: &BTreeMap<MachineId, Server>) -> Option<AgentId> {
        let machine = self.server.among(servers)?;
        Some(machine.app_agent(self.agent))
    }
}
