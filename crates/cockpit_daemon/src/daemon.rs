//! What `serve` and the daemon in the app share: the state folder's lock, the state read back,
//! and the hub's task. The socket, the signals and the logging belong to `serve` and its binary.

#[cfg(unix)]
use std::path::PathBuf;

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time;

use crate::agent_tools::AgentTools;
use crate::daemon_config::DaemonConfig;
use crate::hub::{Hub, HubInput, Restored};
use crate::model_server::StartedServers;
use crate::serve::ServeError;
use crate::store::{RecordedProcess, ServeLock, StateDir};
use crate::{hub, machine_load};

/// Inputs waiting for the hub. A full queue makes the process and connection tasks wait.
const HUB_INPUTS: usize = 1024;

/// A daemon that holds its state folder's lock and has read its state back, before its hub
/// starts any agent.
pub(crate) struct PreparedDaemon {
    state: StateDir,
    lock: ServeLock,
    config: DaemonConfig,
    restored: Restored,
    agent_tools: Option<AgentTools>,
}

/// A running daemon. Its agents' processes run on the Tokio runtime it started on, and end with
/// that runtime's tasks.
pub(crate) struct Daemon {
    hub: JoinHandle<()>,
    model_servers: StartedServers,
    inputs: mpsc::Sender<HubInput>,
    _lock: ServeLock,
}

impl Daemon {
    /// Takes the lock first, so a second daemon fails with `StoreError::AlreadyRunning` without
    /// touching the first one's files. Reads files: it blocks.
    pub(crate) fn prepare(config: DaemonConfig) -> Result<PreparedDaemon, ServeError> {
        let state = StateDir::create(&config.state_dir)?;
        let lock = state.lock()?;
        let mut restored = hub::restore(&state, &config.claude_config_dir)?;
        stop_leftovers(&mut restored);
        Ok(PreparedDaemon {
            state,
            lock,
            config,
            restored,
            agent_tools: None,
        })
    }

    pub(crate) fn inputs(&self) -> &mpsc::Sender<HubInput> {
        &self.inputs
    }

    /// Completes when the hub's task ends, which happens only when it fails.
    #[cfg(unix)]
    pub(crate) async fn hub_ended(&mut self) {
        // Either way the hub is gone.
        let _ = (&mut self.hub).await;
    }

    /// Stops the hub. The agents stay marked as running, so the next daemon resumes them.
    pub(crate) fn stop_hub(&self) {
        self.hub.abort();
    }

    /// Stops the model servers the daemon started, for at most `limit`, once its hub stopped. A
    /// stop command that takes longer runs on, and the server stays on record for the next daemon.
    pub(crate) async fn stop_model_servers(&self, limit: Duration) {
        let home = hub::home_folder();
        let stops = self.model_servers.stop_all(home.as_deref());
        if time::timeout(limit, stops).await.is_err() {
            tracing::warn!("the model servers did not stop in time");
        }
    }
}

/// Stops the `claude` processes a daemon that died left running, before any agent resumes its
/// session, and forgets them.
fn stop_leftovers(restored: &mut Restored) {
    let recorded: Vec<RecordedProcess> = restored
        .agents
        .iter_mut()
        .filter_map(|agent| agent.record.process.take())
        .collect();
    machine_load::stop_leftovers(&recorded);
}

impl PreparedDaemon {
    #[cfg(unix)]
    pub(crate) fn socket(&self) -> PathBuf {
        self.state.socket()
    }

    /// Gives each agent's `claude` the daemon's MCP server, which reaches the daemon through its
    /// socket.
    #[cfg(unix)]
    pub(crate) fn offer_agent_tools(&mut self, tools: AgentTools) {
        self.agent_tools = Some(tools);
    }

    /// Starts the hub, which resumes the agents that were running. Spawns on the current Tokio
    /// runtime.
    pub(crate) fn start(self) -> Daemon {
        let Self {
            state,
            lock,
            config,
            restored,
            agent_tools,
        } = self;
        let (inputs, received) = mpsc::channel(HUB_INPUTS);
        let model_servers = StartedServers::new(state.model_servers_file());
        let hub = Hub::new(
            state,
            config,
            agent_tools,
            restored,
            model_servers.clone(),
            inputs.clone(),
        );
        Daemon {
            model_servers,
            hub: tokio::spawn(hub.run(received)),
            inputs,
            _lock: lock,
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};

    use cockpit_protocol::{AgentId, HarnessKind, Mark, Position, ProcessId, ProfileId, Timestamp};
    use rustix::process::Signal;

    use super::*;
    use crate::daemon_config::ClaudeConfigSource;
    use crate::store::{AgentRecord, AgentsFile, ResumeAs};

    /// The daemon died while an agent's `claude` ran: the next daemon stops that `claude` before
    /// it resumes the agent's session.
    #[test]
    fn a_restarted_daemon_stops_the_claude_its_predecessor_left() {
        let temp = tempfile::tempdir().unwrap();
        let config = DaemonConfig {
            state_dir: temp.path().join("state"),
            claude_program: temp.path().join("no-claude"),
            codex_program: temp.path().join("no-codex"),
            claude_config_dir: temp.path().join("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        };
        let mut leftover = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let process = machine_load::record_process(ProcessId::new(leftover.id()));
        assert!(process.is_some());
        let state = StateDir::create(&config.state_dir).unwrap();
        AgentsFile {
            next_agent: AgentId::new(2),
            replay_floor: None,
            agents: vec![AgentRecord {
                id: AgentId::new(1),
                title: "Build".to_owned(),
                folder: temp.path().to_owned(),
                session: None,
                model: None,
                effort: None,
                mode: None,
                running: true,
                started_at: Timestamp::from_unix_millis(0),
                past: None,
                position: Position::default(),
                process,
                profile: ProfileId::DEFAULT,
                harness: HarnessKind::ClaudeCode,
                mark: Mark::Unmarked,
                resume_as: ResumeAs::Same,
                task: None,
                named: false,
                taken_up: None,
                options: Vec::new(),
                subagent_calls: Vec::new(),
            }],
        }
        .save(&state.agents_file())
        .unwrap();

        let prepared = Daemon::prepare(config).unwrap();

        let status = leftover.wait().unwrap();
        assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
        let record = &prepared.restored.agents.first().unwrap().record;
        assert_eq!(record.process, None);
        assert!(record.running, "the agent still resumes");
    }
}
