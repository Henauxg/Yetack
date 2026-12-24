//! A daemon for tests: a Unix socket in a temporary folder, driven step by step by the test.

use std::path::PathBuf;
use std::time::Duration;

use cockpit_protocol::{
    BuildCommit, Catchup, ClientMessage, DaemonId, Event, EventRecord, Frame, FrameReader,
    PROTOCOL_VERSION, PlanUsage, ReleaseVersion, Request, RequestId, ResponseBody, ResponseResult,
    Seq, ServerMessage, Settings, Snapshot,
};
use tempfile::TempDir;
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::connection::EVENT_QUEUE;
use crate::transport::Transport;

pub(crate) struct TestDaemon {
    folder: TempDir,
    socket: PathBuf,
    listener: UnixListener,
}

/// The daemon's end of one connection.
pub(crate) struct Peer {
    reader: FrameReader<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

/// One event more than a connection or a session queues.
pub(crate) fn more_events_than_a_queue_holds() -> u64 {
    u64::try_from(EVENT_QUEUE).unwrap() + 1
}

/// Runs `future`, and fails the test when it takes more than 5 seconds.
pub(crate) async fn in_time<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("done within 5 seconds")
}

pub(crate) fn daemon_version() -> ReleaseVersion {
    ReleaseVersion::new("0.4.2".to_owned())
}

pub(crate) fn daemon_commit() -> BuildCommit {
    BuildCommit::new("3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e".to_owned())
}

pub(crate) fn daemon_id() -> DaemonId {
    DaemonId::new("5b1e0c9a2f7d4e3a8c6b1d0e9f2a4c7b".to_owned())
}

pub(crate) fn snapshot(last_seq: Option<u64>) -> Snapshot {
    Snapshot {
        agents: Vec::new(),
        plan_usage: PlanUsage::default(),
        settings: Settings::default(),
        last_seq: last_seq.map(Seq::new),
        profiles: Vec::new(),
        other_plan_usage: Vec::new(),
    }
}

impl TestDaemon {
    pub(crate) fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("yetack.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        Self {
            folder,
            socket,
            listener,
        }
    }

    pub(crate) fn transport(&self) -> Transport {
        Transport::Local {
            socket: self.socket.clone(),
        }
    }

    /// A socket path where nothing listens.
    pub(crate) fn missing_socket(&self) -> PathBuf {
        self.folder.path().join("missing.sock")
    }

    pub(crate) async fn accept(&self) -> Peer {
        let (stream, _) = self.listener.accept().await.unwrap();
        let (read, write) = stream.into_split();
        Peer {
            reader: FrameReader::new(BufReader::new(read)),
            writer: write,
        }
    }

    /// Accepts a connection, reads its `Hello` and welcomes it. Returns the hello's `last_seq`.
    pub(crate) async fn accept_and_welcome(&self, catchup: Catchup) -> (Peer, Option<Seq>) {
        let mut peer = self.accept().await;
        let last_seq = peer.hello().await;
        peer.send(&ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: daemon_version(),
            daemon_commit: Some(daemon_commit()),
            catchup,
            replayed_through: None,
            agent_tools: false,
            agent_session: None,
            claude_command: None,
            home: None,
            daemon_id: daemon_id(),
            harnesses: Vec::new(),
        })
        .await;
        (peer, last_seq)
    }
}

impl Peer {
    /// The next message, or `None` when the client closed the connection.
    pub(crate) async fn next(&mut self) -> Option<ClientMessage> {
        self.reader.next_message().await.unwrap()
    }

    /// Reads a `Hello`, which must offer the heartbeat, and returns its `last_seq`.
    pub(crate) async fn hello(&mut self) -> Option<Seq> {
        match self.next().await {
            Some(ClientMessage::Hello {
                protocol_version,
                last_seq,
                heartbeat,
                attached_output_only: _,
            }) => {
                assert_eq!(protocol_version, PROTOCOL_VERSION);
                assert!(heartbeat, "the client answers pings");
                last_seq
            }
            other => panic!("expected a hello, got {other:?}"),
        }
    }

    pub(crate) async fn request(&mut self) -> (RequestId, Request) {
        match self.next().await {
            Some(ClientMessage::Request { id, request }) => (id, *request),
            other => panic!("expected a request, got {other:?}"),
        }
    }

    pub(crate) async fn send(&mut self, message: &ServerMessage) {
        use tokio::io::AsyncWriteExt;

        let frame = Frame::encode(message).unwrap();
        self.writer.write_all(frame.as_bytes()).await.unwrap();
    }

    pub(crate) async fn respond(&mut self, id: RequestId, body: ResponseBody) {
        let response = ServerMessage::Response {
            id,
            result: ResponseResult::Ok(body),
        };
        self.send(&response).await;
    }

    pub(crate) async fn event(&mut self, seq: u64, event: Event) {
        let record = EventRecord {
            seq: Seq::new(seq),
            event,
        };
        self.send(&ServerMessage::Event(record)).await;
    }

    /// Writes `line` and a newline as they are, for a line the protocol types cannot produce.
    pub(crate) async fn send_line(&mut self, line: &str) {
        use tokio::io::AsyncWriteExt;

        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        self.writer.write_all(&bytes).await.unwrap();
    }
}
