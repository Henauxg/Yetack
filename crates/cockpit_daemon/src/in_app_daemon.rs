//! The daemon inside the desktop app's process: no socket, and each client an in-memory stream.

use std::time::{Duration, Instant};

use tokio::io::DuplexStream;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::daemon::Daemon;
use crate::daemon_config::DaemonConfig;
use crate::hub::HubInput;
use crate::serve::{START_TASK, ServeError};
use crate::server;

const THREAD_NAME: &str = "yetack-daemon";

/// The daemon, run by another program on a Tokio runtime of its own.
///
/// It uses the state folder and the lock a background service uses, so the two never serve the
/// same folder at once, and each resumes the agents the other left running.
///
/// No socket listens, so no peer check applies: only the holder of the channel's sending end
/// reaches it, and an agent's command has no endpoint to connect to.
pub struct InAppDaemon {
    /// Owns every task of the daemon, the agents' processes included.
    runtime: Option<Runtime>,
    /// Holds the lock, released once the runtime is gone.
    daemon: Option<Daemon>,
}

impl InAppDaemon {
    /// Starts the daemon, which resumes the agents that were running, and serves each stream
    /// `connections` brings as one client: the protocol's hello comes first, as on the socket.
    ///
    /// Fails with `StoreError::AlreadyRunning` when another daemon serves the state folder.
    pub async fn start(
        config: DaemonConfig,
        connections: mpsc::UnboundedReceiver<DuplexStream>,
    ) -> Result<Self, ServeError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name(THREAD_NAME)
            .build()
            .map_err(ServeError::Runtime)?;
        let started = runtime.spawn(async move {
            let daemon = Daemon::prepare(config)?.start();
            tokio::spawn(accept(connections, daemon.inputs().clone()));
            Ok::<Daemon, ServeError>(daemon)
        });
        // Its drop stops the runtime without waiting, should this future be dropped or fail.
        let mut this = Self {
            runtime: Some(runtime),
            daemon: None,
        };
        let daemon = started
            .await
            .unwrap_or(Err(ServeError::TaskEnded(START_TASK)))?;
        this.daemon = Some(daemon);
        Ok(this)
    }

    /// Stops the daemon as a background service stops: the agents stay marked as running, and
    /// their processes are killed, so the next daemon resumes their cut-off turns. Waits at most
    /// `wait` for the daemon's tasks, then releases the lock.
    ///
    /// It blocks: call it from a thread outside any Tokio runtime.
    pub fn shutdown(mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        if let Some(daemon) = &self.daemon {
            daemon.stop_hub();
            if let Some(runtime) = &self.runtime {
                runtime.block_on(daemon.stop_model_servers(wait));
            }
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        self.daemon = None;
    }
}

impl Drop for InAppDaemon {
    fn drop(&mut self) {
        // Dropping a runtime waits for its threads, which an async caller must not do.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Serves each stream as a client until the hub ends. Then it drops `connections`, so that the
/// clients learn the daemon stopped.
async fn accept(
    mut connections: mpsc::UnboundedReceiver<DuplexStream>,
    hub: mpsc::Sender<HubInput>,
) {
    loop {
        let stream = tokio::select! {
            stream = connections.recv() => stream,
            () = hub.closed() => {
                tracing::info!("the daemon's hub stopped: it takes no more clients");
                return;
            }
        };
        let Some(stream) = stream else {
            return;
        };
        let (read, write) = tokio::io::split(stream);
        tokio::spawn(server::serve_connection(read, write, hub.clone()));
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::daemon_config::ClaudeConfigSource;

    fn config(temp: &Path) -> DaemonConfig {
        DaemonConfig {
            state_dir: temp.join("state"),
            claude_program: temp.join("no-claude"),
            codex_program: temp.join("no-codex"),
            claude_config_dir: temp.join("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        }
    }

    /// What the app does on every platform, with no agent: it connects, finds the folder taken
    /// by its own daemon, stops it, and runs it again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_daemon_refuses_clients_and_frees_its_folder() {
        use cockpit_client::{ConnectError, Connection, InAppLink, Transport};
        use cockpit_protocol::Catchup;

        use crate::store::StoreError;

        let wait = Duration::from_secs(10);
        let shut_down = |daemon: InAppDaemon| {
            std::thread::spawn(move || daemon.shutdown(wait))
                .join()
                .unwrap();
        };
        let temp = tempfile::tempdir().unwrap();
        let (link, connections) = InAppLink::new();
        let daemon = InAppDaemon::start(config(temp.path()), connections)
            .await
            .unwrap();
        let transport = Transport::InApp(link);
        let (mut connection, welcome) = Connection::connect(&transport, None).await.unwrap();
        assert!(matches!(welcome.catchup, Catchup::Snapshot(_)));
        assert_eq!(welcome.daemon_version.as_str(), env!("CARGO_PKG_VERSION"));
        assert_eq!(welcome.daemon_commit, cockpit_protocol::build_commit());

        let (_other, connections) = InAppLink::new();
        let refused = InAppDaemon::start(config(temp.path()), connections)
            .await
            .err();
        assert!(
            matches!(
                refused,
                Some(ServeError::Store(StoreError::AlreadyRunning { .. }))
            ),
            "{refused:?}"
        );

        shut_down(daemon);
        tokio::time::timeout(wait, async {
            while connection.next_event().await.is_ok() {}
        })
        .await
        .expect("the connection ends");
        assert!(matches!(
            Connection::connect(&transport, None).await,
            Err(ConnectError::InAppStopped)
        ));

        let (_link, connections) = InAppLink::new();
        let again = InAppDaemon::start(config(temp.path()), connections)
            .await
            .unwrap();
        shut_down(again);
    }

    /// A client of a daemon whose hub failed learns that the daemon stopped, as after a shutdown,
    /// instead of reconnecting to a hub that never answers.
    #[tokio::test]
    async fn a_hub_that_ended_takes_no_more_clients() {
        let (streams, connections) = mpsc::unbounded_channel();
        let (hub, inputs) = mpsc::channel(1);
        drop(inputs);

        tokio::time::timeout(Duration::from_secs(2), accept(connections, hub))
            .await
            .expect("accept returns");
        assert!(streams.is_closed());
    }

    /// The app drops a start it no longer waits for, as when it closes meanwhile.
    ///
    /// `agents.json` is a FIFO the test holds open: the start's read of it cannot end before the
    /// test closes it, so the start is still running when the test drops it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_dropped_before_it_ends_releases_the_folder() {
        use std::io::Write;
        use std::task::{Context, Poll, Waker};
        use std::time::Instant;

        use rustix::fs::Mode;

        use crate::store::{AgentsFile, StateDir};

        let temp = tempfile::tempdir().unwrap();
        let agents_file = StateDir::create(&config(temp.path()).state_dir)
            .unwrap()
            .agents_file();
        rustix::fs::mkfifoat(rustix::fs::CWD, &agents_file, Mode::RUSR | Mode::WUSR).unwrap();
        // Read and write: the open does not wait for a reader, and the daemon's does not wait
        // for a writer.
        let mut fifo = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&agents_file)
            .unwrap();
        let (_streams, connections) = mpsc::unbounded_channel();
        let mut start = Box::pin(InAppDaemon::start(config(temp.path()), connections));
        let polled = start.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert!(matches!(polled, Poll::Pending));
        drop(start);
        // A start that has not opened the FIFO yet finds no file. One that has reads the file,
        // then ends once the test closes the FIFO.
        std::fs::remove_file(&agents_file).unwrap();
        fifo.write_all(&serde_json::to_vec(&AgentsFile::default()).unwrap())
            .unwrap();
        drop(fifo);

        let deadline = Instant::now() + Duration::from_secs(10);
        let daemon = loop {
            let (_streams, connections) = mpsc::unbounded_channel();
            match InAppDaemon::start(config(temp.path()), connections).await {
                Ok(daemon) => break daemon,
                Err(error) => assert!(Instant::now() < deadline, "{error:?}"),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        drop(daemon);
    }
}
