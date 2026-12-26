//! The model servers this daemon started, or took over from one that died. The hub and the
//! daemon's own end share them, since the daemon stops them once its hub is gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cockpit_protocol::{ClaudeCommandLine, ModelFailure, ModelServer, ModelServerId};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedRwLockReadGuard, RwLock, watch};
use tokio::task::JoinSet;

use crate::machine_load;
use crate::model_server::command::{self, Launched, Output, Starting};
use crate::store::{BootId, RecordedProcess, read_json, write_json};

/// Why a server does not start once the daemon ends.
const DAEMON_ENDS: &str = "Yetack stopped";

/// `model-servers.json`: the servers that run, for the next daemon.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct RunningFile {
    servers: Vec<RecordedServer>,
}

/// A server as it was started. Its settings may have changed since.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecordedServer {
    server: ModelServer,
    /// The process of its start command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process: Option<RecordedProcess>,
    /// On Linux, the boot it ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot: Option<BootId>,
}

/// A server that the daemon stops.
#[derive(Debug)]
pub(crate) struct RunningServer {
    /// As it was started.
    pub(crate) server: ModelServer,
    pub(crate) processes: Processes,
}

/// What the start command left.
#[derive(Debug)]
pub(crate) enum Processes {
    Started(Box<Launched>),
    /// An earlier daemon started it.
    Recorded(Option<RecordedProcess>),
}

#[derive(Debug, Clone)]
pub(crate) struct StartedServers {
    servers: Arc<Mutex<Servers>>,
    /// Whether the daemon ends: no server starts any more.
    ending: Arc<watch::Sender<bool>>,
    /// Read by each task that starts or stops a server, so that the daemon's end waits for them.
    tasks: Arc<RwLock<()>>,
    file: PathBuf,
}

#[derive(Debug, Default)]
struct Servers {
    /// Those that took requests, and that no stop took.
    running: BTreeMap<ModelServerId, RunningServer>,
    /// What the file holds: each server from its start command until it ended.
    records: BTreeMap<ModelServerId, RecordedServer>,
}

impl StartedServers {
    pub(crate) fn new(file: PathBuf) -> Self {
        Self {
            servers: Arc::default(),
            ending: Arc::new(watch::Sender::new(false)),
            tasks: Arc::default(),
            file,
        }
    }

    /// For a task that starts or stops a server, which keeps it to its end. `None` once the daemon
    /// ends.
    pub(crate) async fn task(&self) -> Option<OwnedRwLockReadGuard<()>> {
        let task = Arc::clone(&self.tasks).read_owned().await;
        (!*self.ending.borrow()).then_some(task)
    }

    /// `work`'s result, or `None` when the daemon ends first.
    pub(crate) async fn unless_ending<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut ending = self.ending.subscribe();
        tokio::select! {
            done = work => Some(done),
            _ = ending.wait_for(|&ending| ending) => None,
        }
    }

    /// Takes over the servers that an earlier daemon left on record. Whether each still answers is
    /// for the caller to check. Reads a file: it blocks.
    pub(crate) fn take_over(&self) -> Vec<ModelServer> {
        let recorded: RunningFile = read_json(&self.file).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read which model servers run");
            RunningFile::default()
        });
        let had_records = !recorded.servers.is_empty();
        let mut servers = self.lock();
        for recorded in recorded.servers {
            if !can_still_run(&recorded) {
                continue;
            }
            let id = recorded.server.id;
            let running = RunningServer {
                server: recorded.server.clone(),
                processes: Processes::Recorded(recorded.process.clone()),
            };
            servers.running.insert(id, running);
            servers.records.insert(id, recorded);
        }
        if had_records {
            self.save(&servers);
        }
        let taken = servers.running.values();
        taken.map(|running| running.server.clone()).collect()
    }

    /// Starts a server and waits until its address says that it is ready. It is on record from its
    /// start command on, since the daemon can die while the model loads.
    pub(crate) async fn start(
        &self,
        server: ModelServer,
        home: Option<&Path>,
    ) -> Result<(), ModelFailure> {
        let id = server.id;
        if *self.ending.borrow() {
            return Err(ModelFailure {
                reason: DAEMON_ENDS.to_owned(),
                output: String::new(),
            });
        }
        let mut starting = Starting::launch(&server.settings, home).await?;
        {
            let mut servers = self.lock();
            let record = RecordedServer {
                server: server.clone(),
                process: starting.process(),
                boot: machine_load::boot(),
            };
            servers.records.insert(id, record);
            self.save(&servers);
        }
        let ready = self.unless_ending(starting.ready(&server.settings)).await;
        let (reason, output) = match ready {
            Some(Ok(())) => {
                let running = RunningServer {
                    server,
                    processes: Processes::Started(Box::new(starting.launched())),
                };
                self.lock().running.insert(id, running);
                return Ok(());
            }
            Some(Err(reason)) => (reason, Output::Kept),
            None => (DAEMON_ENDS.to_owned(), Output::Dropped),
        };
        let failure = starting.fail(&server.settings, home, reason, output).await;
        let mut servers = self.lock();
        servers.records.remove(&id);
        self.save(&servers);
        Err(failure)
    }

    /// A server without processes that the daemon counts as its own.
    #[cfg(all(test, unix))]
    pub(crate) fn insert_for_tests(&self, server: ModelServer) {
        let running = RunningServer {
            server,
            processes: Processes::Recorded(None),
        };
        self.lock().running.insert(running.server.id, running);
    }

    pub(crate) fn contains(&self, id: ModelServerId) -> bool {
        self.lock().running.contains_key(&id)
    }

    /// Gives a server that runs another stop command.
    pub(crate) fn set_stop(&self, id: ModelServerId, stop: Option<&ClaudeCommandLine>) {
        let mut servers = self.lock();
        if let Some(running) = servers.running.get_mut(&id) {
            running.server.settings.stop = stop.cloned();
        }
        if let Some(record) = servers.records.get_mut(&id) {
            record.server.settings.stop = stop.cloned();
            self.save(&servers);
        }
    }

    /// Takes the server, for [`Self::stop`].
    pub(crate) fn take(&self, id: ModelServerId) -> Option<RunningServer> {
        self.lock().running.remove(&id)
    }

    /// Stops a server that was taken, which stays on record until it ended. Returns why it still
    /// runs, when it does: it is then back among the others.
    pub(crate) async fn stop(
        &self,
        server: RunningServer,
        home: Option<&Path>,
        output: Output,
    ) -> Option<String> {
        let id = server.server.id;
        let stopped = command::stop(server, home, output).await;
        let mut servers = self.lock();
        let reason = match stopped {
            Ok(()) => {
                servers.records.remove(&id);
                None
            }
            Err(still) => {
                servers.running.insert(id, *still.server);
                if let Some(record) = servers.records.get_mut(&id) {
                    record.process = None;
                }
                Some(still.reason)
            }
        };
        self.save(&servers);
        reason
    }

    /// Stops every server, for the daemon's end, those that still start included. A server whose
    /// stop takes too long for the caller stays on record for the next daemon.
    pub(crate) async fn stop_all(&self, home: Option<&Path>) {
        self.ending.send_replace(true);
        self.stop_running(home).await;
        let _none_left = self.tasks.write().await;
        // One can have become ready just before the end.
        self.stop_running(home).await;
    }

    async fn stop_running(&self, home: Option<&Path>) {
        let servers = std::mem::take(&mut self.lock().running).into_values();
        let mut stops = JoinSet::new();
        for server in servers {
            let (started, home) = (self.clone(), home.map(Path::to_path_buf));
            stops
                .spawn(async move { started.stop(server, home.as_deref(), Output::Dropped).await });
        }
        stops.join_all().await;
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the servers must still stop, or they outlive the daemon, and any `Servers` is valid after a panicking holder"
    )]
    fn lock(&self) -> MutexGuard<'_, Servers> {
        self.servers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, servers: &Servers) {
        let file = RunningFile {
            servers: servers.records.values().cloned().collect(),
        };
        if let Err(error) = write_json(&self.file, &file) {
            tracing::warn!(%error, "cannot record which model servers run");
        }
    }
}

/// Whether what answers at the server's address can be what a dead daemon started, and not the
/// user's. On this computer, a restart ends a server. On Windows, its daemon's end does too, and
/// macOS does not say which boot started one.
fn can_still_run(recorded: &RecordedServer) -> bool {
    !recorded.server.settings.ready_address.is_local()
        || (cfg!(target_os = "linux") && recorded.boot == machine_load::boot())
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ModelServerSettings, ProcessId, ReadyAddress};
    use serde_json::json;

    use super::*;

    fn server(id: u32) -> ModelServer {
        ModelServer {
            id: ModelServerId::new(id),
            settings: ModelServerSettings {
                name: format!("Coder {id}"),
                start: ClaudeCommandLine::parse("coder start").unwrap().unwrap(),
                ready_address: ReadyAddress::parse("http://127.0.0.1:8080/").unwrap(),
                stop: None,
                idle_minutes: None,
            },
        }
    }

    /// What answers after a restart of the machine is the user's own.
    #[test]
    fn a_server_of_an_earlier_boot_is_not_taken_over() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("model-servers.json");
        let records = [
            json!({"server": server(1), "boot": machine_load::boot()}),
            json!({"server": server(2), "boot": "an-earlier-boot"}),
        ];
        std::fs::write(&file, json!({"servers": records}).to_string()).unwrap();

        let started = StartedServers::new(file);
        let taken = started.take_over();

        let expected: &[ModelServer] = if cfg!(target_os = "linux") {
            &[server(1)]
        } else {
            &[]
        };
        assert_eq!(taken, expected);
        assert!(!started.contains(ModelServerId::new(2)));
    }

    /// Neither the daemon's end nor a restart of this machine ends it.
    #[test]
    fn a_server_on_another_computer_is_taken_over_on_every_system() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("model-servers.json");
        let mut far = server(1);
        far.settings.ready_address = ReadyAddress::parse("http://192.0.2.7:8080/").unwrap();
        let record = json!({"server": far, "boot": "an-earlier-boot"});
        std::fs::write(&file, json!({"servers": [record]}).to_string()).unwrap();

        assert_eq!(StartedServers::new(file).take_over(), [far]);
    }

    /// A daemon killed during the stop leaves it to the next one, where a server outlives a daemon.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_server_that_stops_stays_on_record_while_another_one_ends() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("model-servers.json");
        // Nothing listens on the port.
        let quiet = |id| {
            let mut server = server(id);
            server.settings.ready_address = ReadyAddress::parse("http://127.0.0.1:1/").unwrap();
            server
        };
        let recorded = |id| json!({"server": quiet(id), "boot": machine_load::boot()});
        let records = json!({"servers": [recorded(1), recorded(2)]});
        std::fs::write(&file, records.to_string()).unwrap();
        let started = StartedServers::new(file.clone());
        started.take_over();

        let _stops = started.take(ModelServerId::new(1)).unwrap();
        let other = started.take(ModelServerId::new(2)).unwrap();
        let still = started.stop(other, None, Output::Kept).await;

        assert_eq!(still, None);
        assert_eq!(StartedServers::new(file).take_over(), [quiet(1)]);
    }

    /// A task can be about to start one as the end comes.
    #[tokio::test]
    async fn no_server_starts_once_the_daemon_ends() {
        let temp = tempfile::tempdir().unwrap();
        let started = StartedServers::new(temp.path().join("model-servers.json"));
        started.stop_all(None).await;

        let failure = started.start(server(1), None).await.unwrap_err();

        assert_eq!(failure.reason, DAEMON_ENDS);
        assert!(started.task().await.is_none());
    }

    /// The daemon of another version reads it.
    #[test]
    fn the_files_words_are_pinned() {
        let process = RecordedProcess {
            pid: ProcessId::new(4321),
            started: 987,
            boot: None,
        };
        let file = RunningFile {
            servers: vec![RecordedServer {
                server: server(1),
                process: Some(process),
                boot: serde_json::from_value(json!("this-boot")).unwrap(),
            }],
        };

        let written = serde_json::to_value(&file).unwrap();

        let settings = json!({
            "name": "Coder 1",
            "start": "coder start",
            "ready_address": "http://127.0.0.1:8080/",
        });
        let recorded = json!({
            "server": {"id": 1, "settings": settings},
            "process": {"pid": 4321, "started": 987},
            "boot": "this-boot",
        });
        assert_eq!(written, json!({"servers": [recorded]}));
    }

    #[test]
    fn a_file_that_does_not_read_holds_no_server() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("model-servers.json");
        std::fs::write(&file, "{").unwrap();

        assert!(StartedServers::new(file).take_over().is_empty());
    }
}
