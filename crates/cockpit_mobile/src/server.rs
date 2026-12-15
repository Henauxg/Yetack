//! A server the app reaches over SSH, as the app saves it.

use std::path::Path;

use cockpit_app::daemon_label::DaemonLabel;
use cockpit_app::machine_config::MachineConfig;
use cockpit_app::state::MachineState;
use cockpit_client::{ClientKey, SshTarget};
use cockpit_protocol::Timestamp;
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 22;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// What the app calls it.
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The absolute path of `yetack` on the server.
    pub remote_command: String,
    /// The host key the user last confirmed for it, to show beside another one. The known hosts
    /// file decides what the app connects to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ConfirmedKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedKey {
    pub fingerprint: String,
    pub at: Timestamp,
}

impl Server {
    pub fn login(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    /// Whether both present the same host key.
    pub fn same_host(&self, other: &Self) -> bool {
        self.port == other.port && self.host.eq_ignore_ascii_case(&other.host)
    }

    pub fn target(&self, known_hosts: &Path, key: ClientKey) -> SshTarget {
        SshTarget {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            remote_command: self.remote_command.clone(),
            known_hosts: known_hosts.to_owned(),
            key,
        }
    }

    /// What the shared state holds of it before its first connection.
    pub fn machine(&self) -> MachineState {
        MachineState {
            server: Some(MachineConfig {
                name: self.name.clone(),
                host: self.login(),
                remote_command: self.remote_command.clone(),
                source_dir: None,
            }),
            ..MachineState::new(DaemonLabel::ssh(self.name.clone()))
        }
    }
}
