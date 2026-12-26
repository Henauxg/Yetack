//! One client's session: `Hello`, `Welcome` with its catch-up, then requests, responses and live
//! events.
//!
//! A process under the daemon, as an agent's MCP server (`yetack mcp`), gets an agent's session
//! instead: a welcome that replays nothing, no event, and only the agent's reads of its own shared
//! terminals. The agent is the one whose `claude` the process descends from, whatever the requests
//! name, so a command an agent runs can read no more than the agent's own MCP server.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(unix)]
use cockpit_protocol::ProcessId;
use cockpit_protocol::{
    AgentId, Catchup, ClientMessage, DaemonId, ErrorBody, ErrorCode, Frame, FrameError,
    FrameReader, PROTOCOL_VERSION, RELEASE_VERSION, ReleaseVersion, Request, RequestId,
    ResponseBody, ResponseResult, Seq, ServerMessage, SessionSearchProgress, Snapshot,
    build_commit,
};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, Interval, MissedTickBehavior, Sleep};

use crate::harness::HarnessKind;
#[cfg(unix)]
use crate::hub::AgentSession;
use crate::hub::{ClientId, HubInput, Joined, Registration};
use crate::server::last_read::LastRead;
use crate::store::{ReplayRead, read_replay};

/// How long a client has to say hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one write may wait on a client that does not read.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Requests waiting for an answer; past this the connection stops reading until one ends.
const MAX_IN_FLIGHT: usize = 64;
/// The progress messages of a search that wait for the connection to write them. A search waits
/// while they fill it.
const SEARCH_PROGRESS_QUEUE: usize = 16;
/// A replay larger than this costs more than a snapshot.
const MAX_REPLAY_BYTES: usize = 64 * 1024 * 1024;
/// How often the daemon pings a client whose hello says `heartbeat`.
const PING_INTERVAL: Duration = Duration::from_secs(30);
/// How long such a client may send nothing before the daemon drops it: three pings go unanswered.
/// Over SSH, closing the socket ends the bridge, which ends the session that sshd keeps for a
/// client gone without a word.
const SILENCE_LIMIT: Duration = Duration::from_secs(90);
/// A write that waits longer than this for the client to read, and then ends, counts as hearing
/// from the client: its pongs may wait behind what its slow link still carries. A dead client's
/// pipe does not drain, so such a write ends by `WRITE_TIMEOUT` instead.
const WAITED_WRITE: Duration = Duration::from_secs(1);

/// Why a connection ended, for the log.
#[derive(Debug, thiserror::Error)]
enum End {
    #[error("the client closed the connection")]
    Closed,
    #[error("the client did not say hello in time")]
    NoHello,
    #[error("the client was refused")]
    Refused,
    /// The hub dropped the client, which read too slowly.
    #[error("the client reads too slowly")]
    TooSlow,
    #[error("a write to the client timed out")]
    WriteTimeout,
    #[error("the client answers pings and sent nothing for too long")]
    Silent,
    #[error("the connection failed: {0}")]
    Io(io::Error),
    #[error("the connection failed: {0}")]
    Frame(FrameError),
    #[error("the daemon is stopping")]
    HubGone,
}

type Reader<R> = FrameReader<BufReader<LastRead<R>>>;

/// Serves one client over `read` and `writer`: a socket's two halves, or an in-memory stream's.
pub(crate) async fn serve<R, W>(read: R, mut writer: W, hub: mpsc::Sender<HubInput>)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = FrameReader::new(BufReader::new(LastRead::new(read)));
    match run(&mut reader, &mut writer, &hub).await {
        Ok(()) | Err(End::Closed) => tracing::debug!("a client left"),
        Err(end) => tracing::info!(%end, "closed a connection"),
    }
}

async fn run<R, W>(
    reader: &mut Reader<R>,
    writer: &mut W,
    hub: &mpsc::Sender<HubInput>,
) -> Result<(), End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let greeting = hello(reader, writer).await?;
    let joining = join(hub, &greeting).await?;
    let client = joining.client;
    let served = serve_client(reader, writer, hub, joining, greeting.heartbeat).await;
    // The hub is gone once the daemon stops.
    let _ = hub.send(HubInput::ClientLeft { client }).await;
    served
}

/// Serves a client that joined, from its welcome on.
async fn serve_client<R, W>(
    reader: &mut Reader<R>,
    writer: &mut W,
    hub: &mpsc::Sender<HubInput>,
    joining: Joining,
    heartbeat: bool,
) -> Result<(), End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Joining {
        client,
        catchup,
        replayed_through,
        replay,
        live,
        daemon:
            AboutDaemon {
                agent_tools,
                claude_command,
                home,
                daemon_id,
            },
    } = joining;
    let welcome = ServerMessage::Welcome {
        protocol_version: PROTOCOL_VERSION,
        daemon_version: ReleaseVersion::new(RELEASE_VERSION.to_owned()),
        daemon_commit: build_commit(),
        catchup,
        replayed_through,
        agent_tools,
        agent_session: None,
        claude_command,
        home,
        daemon_id,
        harnesses: HarnessKind::infos(),
    };
    send(writer, &welcome).await?;
    for frame in replay {
        write(writer, &frame).await?;
    }
    let session = Session::Client(client);
    serve_requests(reader, writer, hub, live, session, heartbeat).await
}

/// Serves a process under the daemon, which descends from the daemon's child `child`: an agent's
/// session when `child` is an agent's `claude`, else a refusal.
#[cfg(unix)]
pub(crate) async fn serve_agent<R, W>(
    read: R,
    mut writer: W,
    hub: mpsc::Sender<HubInput>,
    child: ProcessId,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = FrameReader::new(BufReader::new(LastRead::new(read)));
    match run_agent(&mut reader, &mut writer, &hub, child).await {
        Ok(()) | Err(End::Closed) => tracing::debug!("an agent's client left"),
        Err(end) => tracing::info!(%end, "closed an agent's connection"),
    }
}

#[cfg(unix)]
async fn run_agent<R, W>(
    reader: &mut Reader<R>,
    writer: &mut W,
    hub: &mpsc::Sender<HubInput>,
    child: ProcessId,
) -> Result<(), End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Greeting { heartbeat, .. } = hello(reader, writer).await?;
    let (reply, answer) = oneshot::channel();
    hub.send(HubInput::AgentOfProcess {
        process: child,
        reply,
    })
    .await
    .map_err(|_| End::HubGone)?;
    let Some(AgentSession {
        agent,
        daemon_id,
        agent_tools,
    }) = answer.await.map_err(|_| End::HubGone)?
    else {
        let refused = ServerMessage::Refused {
            reason: format!(
                "process {} under the daemon is no agent's claude: only an agent and what it runs may connect from under the daemon",
                child.get()
            ),
            daemon_version: Some(ReleaseVersion::new(RELEASE_VERSION.to_owned())),
            daemon_commit: build_commit(),
        };
        send(writer, &refused).await?;
        return Err(End::Refused);
    };
    let welcome = ServerMessage::Welcome {
        protocol_version: PROTOCOL_VERSION,
        daemon_version: ReleaseVersion::new(RELEASE_VERSION.to_owned()),
        daemon_commit: build_commit(),
        catchup: Catchup::Replay,
        replayed_through: None,
        agent_tools,
        agent_session: Some(agent),
        claude_command: None,
        home: None,
        daemon_id,
        harnesses: HarnessKind::infos(),
    };
    send(writer, &welcome).await?;
    // Open and never sent to: the connection gets no event.
    let (_no_events, live) = mpsc::channel(1);
    let session = Session::Agent(agent);
    serve_requests(reader, writer, hub, live, session, heartbeat).await
}

/// Whom a connection serves.
#[derive(Clone, Copy)]
enum Session {
    /// A client of the hub's.
    Client(ClientId),
    /// A process under the daemon, which may only read this agent's shared terminals.
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "only a Unix socket has a peer to check")
    )]
    Agent(AgentId),
}

/// Refuses a request of an agent's session other than the agent's reads of its own terminals.
fn check_agent_request(request: &Request, agent: AgentId) -> Result<(), String> {
    let named = match request {
        Request::TerminalListShared(params) => params.agent,
        Request::TerminalReadText(params) => params.agent,
        other => {
            return Err(format!(
                "a process under the daemon may only read its agent's shared terminals, not send `{}`",
                other.method()
            ));
        }
    };
    if named != agent {
        return Err(format!(
            "an agent reads only its own terminals: this connection is agent {}'s",
            agent.get()
        ));
    }
    Ok(())
}

/// What a client gets after its hello: the welcome's catch-up, the replay's frames, then the live
/// events.
struct Joining {
    client: ClientId,
    catchup: Catchup,
    /// The last event the replay covers. `None` with a snapshot.
    replayed_through: Option<Seq>,
    /// Empty with a snapshot.
    replay: Vec<Vec<u8>>,
    live: mpsc::Receiver<Frame>,
    daemon: AboutDaemon,
}

/// What the welcome says of the daemon.
struct AboutDaemon {
    agent_tools: bool,
    claude_command: Option<String>,
    home: Option<PathBuf>,
    daemon_id: DaemonId,
}

impl Joining {
    fn snapshot(
        client: ClientId,
        snapshot: Snapshot,
        live: mpsc::Receiver<Frame>,
        daemon: AboutDaemon,
    ) -> Self {
        Self {
            client,
            catchup: Catchup::Snapshot(snapshot),
            replayed_through: None,
            replay: Vec::new(),
            live,
            daemon,
        }
    }
}

/// A registration's client, its catch-up, its live events, and what the welcome says of the
/// daemon.
fn split(registration: Registration) -> (ClientId, Joined, mpsc::Receiver<Frame>, AboutDaemon) {
    let Registration {
        client,
        joined,
        daemon_id,
        agent_tools,
        claude_command,
        home,
        frames,
    } = registration;
    let daemon = AboutDaemon {
        agent_tools,
        claude_command,
        home,
        daemon_id,
    };
    (client, joined, frames, daemon)
}

/// What a client's hello asks for.
struct Greeting {
    last_seq: Option<Seq>,
    heartbeat: bool,
    attached_output_only: bool,
}

/// Reads the `Hello`, refusing a client of another protocol version.
async fn hello<R, W>(reader: &mut Reader<R>, writer: &mut W) -> Result<Greeting, End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let message = tokio::time::timeout(HELLO_TIMEOUT, reader.next_message::<ClientMessage>())
        .await
        .map_err(|_| End::NoHello)?;
    let reason = match message {
        Ok(Some(ClientMessage::Hello {
            protocol_version,
            last_seq,
            heartbeat,
            attached_output_only,
        })) => {
            if protocol_version == PROTOCOL_VERSION {
                return Ok(Greeting {
                    last_seq,
                    heartbeat,
                    attached_output_only,
                });
            }
            format!("the daemon speaks protocol {PROTOCOL_VERSION}, the client {protocol_version}")
        }
        Ok(Some(ClientMessage::Request { .. } | ClientMessage::Pong))
        | Err(FrameError::Decode { .. }) => "the first message must be a hello".to_owned(),
        Ok(None) => return Err(End::Closed),
        Err(error) => return Err(End::Frame(error)),
    };
    let refused = ServerMessage::Refused {
        reason,
        daemon_version: Some(ReleaseVersion::new(RELEASE_VERSION.to_owned())),
        daemon_commit: build_commit(),
    };
    send(writer, &refused).await?;
    Err(End::Refused)
}

/// Registers with the hub and reads the replay from the logs. A replay too large to send becomes
/// a snapshot.
async fn join(hub: &mpsc::Sender<HubInput>, greeting: &Greeting) -> Result<Joining, End> {
    let attached_output_only = greeting.attached_output_only;
    let registration = register(hub, greeting.last_seq, attached_output_only).await?;
    let (client, joined, frames, daemon) = split(registration);
    let (after, upto, events, details) = match joined {
        Joined::Snapshot(snapshot) => {
            return Ok(Joining::snapshot(client, *snapshot, frames, daemon));
        }
        Joined::Replay {
            after,
            upto,
            events,
            details,
        } => (after, upto, events, details),
    };
    let read = tokio::task::spawn_blocking(move || {
        read_replay(&events, after, upto, details, MAX_REPLAY_BYTES)
    })
    .await;
    match read {
        Ok(Ok(ReplayRead::Frames(replay))) => {
            return Ok(Joining {
                client,
                catchup: Catchup::Replay,
                replayed_through: upto,
                replay,
                live: frames,
                daemon,
            });
        }
        Ok(Ok(ReplayRead::TooLarge)) => tracing::info!("a replay is too large: sending a snapshot"),
        Ok(Err(error)) => {
            tracing::warn!(error = %crate::error_chain::chain(&error), "cannot read a replay");
        }
        Err(error) => tracing::warn!(%error, "the replay reader failed"),
    }
    // Leaves the hub's clients, so no event reaches the client twice.
    drop(frames);
    let registration = register(hub, None, attached_output_only).await?;
    let (client, joined, frames, daemon) = split(registration);
    match joined {
        Joined::Snapshot(snapshot) => Ok(Joining::snapshot(client, *snapshot, frames, daemon)),
        Joined::Replay { .. } => Err(End::HubGone),
    }
}

async fn register(
    hub: &mpsc::Sender<HubInput>,
    last_seq: Option<Seq>,
    attached_output_only: bool,
) -> Result<Registration, End> {
    let (reply, registration) = oneshot::channel();
    hub.send(HubInput::Connect {
        last_seq,
        attached_output_only,
        reply,
    })
    .await
    .map_err(|_| End::HubGone)?;
    registration.await.map_err(|_| End::HubGone)
}

async fn serve_requests<R, W>(
    reader: &mut Reader<R>,
    writer: &mut W,
    hub: &mpsc::Sender<HubInput>,
    mut frames: mpsc::Receiver<Frame>,
    session: Session,
    heartbeat: bool,
) -> Result<(), End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut pings = heartbeat.then(pings);
    let mut silence = heartbeat.then(Silence::start);
    let mut in_flight: JoinSet<(RequestId, ResponseResult)> = JoinSet::new();
    let mut search = RunningSearch::default();
    let (progress, mut progress_queue): (
        mpsc::Sender<SessionSearchProgress>,
        mpsc::Receiver<SessionSearchProgress>,
    ) = mpsc::channel(SEARCH_PROGRESS_QUEUE);
    loop {
        // The select below takes any branch that is ready. On a slow link, events always wait, and
        // a ping that lost its turn several times would leave the client nothing to answer until
        // it read as silent.
        if is_ping_due(&mut pings).await {
            timed_write(&mut silence, send(writer, &ServerMessage::Ping)).await?;
        }
        tokio::select! {
            message = next_message(reader, silence.as_mut()),
                if in_flight.len() < MAX_IN_FLIGHT =>
            {
                match message? {
                    Ok(Some(ClientMessage::Request { id, request })) => {
                        if let Session::Agent(agent) = session
                            && let Err(message) = check_agent_request(&request, agent)
                        {
                            let result = failure(ErrorCode::InvalidRequest, message);
                            timed_write(&mut silence, respond(writer, id, result)).await?;
                            continue;
                        }
                        let (reply, answer) = oneshot::channel();
                        let input = match (*request, session) {
                            (Request::SessionsSearchCancel, _) => {
                                search.cancel();
                                let done = ResponseResult::Ok(ResponseBody::Done);
                                timed_write(&mut silence, respond(writer, id, done)).await?;
                                continue;
                            }
                            (Request::SessionsSearch(params), _) => HubInput::SessionsSearch {
                                params,
                                cancel: search.start(),
                                progress: progress.clone(),
                                reply,
                            },
                            (request, Session::Client(client)) => {
                                HubInput::ClientRequest { client, request, reply }
                            }
                            (request, Session::Agent(_)) => HubInput::Request { request, reply },
                        };
                        hub.send(input).await.map_err(|_| End::HubGone)?;
                        in_flight.spawn(async move {
                            let result = answer.await.unwrap_or_else(|_| {
                                failure(
                                    ErrorCode::Internal,
                                    "the daemon dropped the request".to_owned(),
                                )
                            });
                            (id, result)
                        });
                    }
                    Ok(Some(ClientMessage::Hello { .. })) => {
                        tracing::warn!("ignored a second hello");
                    }
                    // The reader noted the bytes, which is all a pong is for.
                    Ok(Some(ClientMessage::Pong)) => {}
                    Ok(None) => return Ok(()),
                    Err(FrameError::Decode { request_id: Some(id), source }) => {
                        let result = failure(ErrorCode::InvalidRequest, source.to_string());
                        timed_write(&mut silence, respond(writer, id, result)).await?;
                    }
                    Err(FrameError::Decode { request_id: None, source }) => {
                        tracing::warn!(%source, "skipped a line that is not a message");
                    }
                    Err(error) => return Err(End::Frame(error)),
                }
            }
            frame = frames.recv() => match frame {
                Some(frame) => timed_write(&mut silence, write(writer, frame.as_bytes())).await?,
                None => return Err(End::TooSlow),
            },
            Some(sent) = progress_queue.recv() => {
                timed_write(&mut silence, send(writer, &ServerMessage::SessionSearch(sent))).await?;
            }
            Some(done) = in_flight.join_next() => {
                // A search sends its progress before its answer: the progress goes first.
                while let Ok(sent) = progress_queue.try_recv() {
                    timed_write(&mut silence, send(writer, &ServerMessage::SessionSearch(sent)))
                        .await?;
                }
                match done {
                    Ok((id, result)) => {
                        timed_write(&mut silence, respond(writer, id, result)).await?;
                    }
                    Err(error) => tracing::warn!(%error, "a request's task failed"),
                }
            }
            () = next_ping(&mut pings) => {
                timed_write(&mut silence, send(writer, &ServerMessage::Ping)).await?;
            }
        }
    }
}

/// The connection's running search. A new search, `sessions.search_cancel` or the connection's
/// end stops it.
#[derive(Default)]
struct RunningSearch {
    cancel: Option<Arc<AtomicBool>>,
}

impl RunningSearch {
    /// Cancels the running search, and gives the flag that cancels the next one.
    fn start(&mut self) -> Arc<AtomicBool> {
        self.cancel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        cancel
    }

    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for RunningSearch {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The pings to a client whose hello says `heartbeat`, the first one a ping interval from now.
fn pings() -> Interval {
    let mut pings = tokio::time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    pings
}

/// The next ping to send, or never without pings. It is cancel safe.
async fn next_ping(pings: &mut Option<Interval>) {
    match pings {
        Some(pings) => {
            pings.tick().await;
        }
        None => std::future::pending().await,
    }
}

/// Whether a ping is due now, which then counts as sent.
async fn is_ping_due(pings: &mut Option<Interval>) -> bool {
    tokio::select! {
        biased;
        () = next_ping(pings) => true,
        () = std::future::ready(()) => false,
    }
}

/// The time a client whose hello says `heartbeat` must send a byte by.
struct Silence {
    deadline: Pin<Box<Sleep>>,
    /// The last time the client showed it is alive other than by a byte: when the requests began
    /// (the welcome and its replay can take long to write, and the client gets no ping before),
    /// or when a write that waited for it to read ended.
    heard: Instant,
}

impl Silence {
    fn start() -> Self {
        let now = Instant::now();
        Self {
            deadline: Box::pin(tokio::time::sleep_until(now + SILENCE_LIMIT)),
            heard: now,
        }
    }

    /// At the deadline, fails when the client sent nothing for `SILENCE_LIMIT`, else moves the
    /// deadline to that long after its last byte.
    fn check(&mut self, last_read: Instant) -> Result<(), End> {
        let deadline = last_read.max(self.heard) + SILENCE_LIMIT;
        if deadline <= Instant::now() {
            return Err(End::Silent);
        }
        self.deadline.as_mut().reset(deadline);
        Ok(())
    }
}

/// Runs `writing`, a write to the client, and counts the client of `silence` as heard when the
/// write waited over `WAITED_WRITE` and then ended.
async fn timed_write(
    silence: &mut Option<Silence>,
    writing: impl Future<Output = Result<(), End>>,
) -> Result<(), End> {
    let started = Instant::now();
    writing.await?;
    let ended = Instant::now();
    if let Some(silence) = silence
        && ended - started > WAITED_WRITE
    {
        silence.heard = silence.heard.max(ended);
    }
    Ok(())
}

/// The next message, or `End::Silent` once the client of `silence` sent nothing for too long.
///
/// The reader goes first, so the bytes that wait in the socket count before the deadline does,
/// however long the connection did not read. While the connection does not call this, the
/// deadline is not checked. It is cancel safe.
async fn next_message<R: AsyncRead + Unpin>(
    reader: &mut Reader<R>,
    silence: Option<&mut Silence>,
) -> Result<Result<Option<ClientMessage>, FrameError>, End> {
    let Some(silence) = silence else {
        return Ok(reader.next_message().await);
    };
    loop {
        tokio::select! {
            biased;
            message = reader.next_message() => return Ok(message),
            () = silence.deadline.as_mut() => silence.check(reader.get_ref().get_ref().at())?,
        }
    }
}

/// Sends a response, or an error in its place when it is too large to send.
async fn respond<W: AsyncWrite + Unpin>(
    writer: &mut W,
    id: RequestId,
    result: ResponseResult,
) -> Result<(), End> {
    let response = ServerMessage::Response { id, result };
    match Frame::encode(&response) {
        Ok(frame) => write(writer, frame.as_bytes()).await,
        Err(error) => {
            let result = failure(
                ErrorCode::Internal,
                format!("the response cannot be sent: {error}"),
            );
            send(writer, &ServerMessage::Response { id, result }).await
        }
    }
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, message: &ServerMessage) -> Result<(), End> {
    let frame = Frame::encode(message).map_err(End::Frame)?;
    write(writer, frame.as_bytes()).await
}

async fn write<W: AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) -> Result<(), End> {
    use tokio::io::AsyncWriteExt;

    tokio::time::timeout(WRITE_TIMEOUT, writer.write_all(bytes))
        .await
        .map_err(|_| End::WriteTimeout)?
        .map_err(End::Io)
}

fn failure(code: ErrorCode, message: String) -> ResponseResult {
    ResponseResult::Error(ErrorBody::new(code, message))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Arc;

    #[cfg(unix)]
    use cockpit_protocol::FrameWriter;
    use cockpit_protocol::{
        ClaudeCommandParams, Event, EventRecord, MachineTerminalOpenParams, Request, Settings,
        TerminalChange, TerminalId, TerminalInputParams, TerminalOwner, TerminalParams,
        TerminalRenameParams, TerminalResizeParams, TerminalSize, TerminalUpdate,
    };
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
    use tokio::sync::Semaphore;

    use super::*;
    use crate::daemon::Daemon;
    use crate::daemon_config::{ClaudeConfigSource, DaemonConfig, HOME_ENV};

    const WAIT: Duration = Duration::from_secs(10);

    /// A daemon on a new state folder in `temp`, which runs no agent.
    fn start(temp: &Path) -> Daemon {
        Daemon::prepare(DaemonConfig {
            state_dir: temp.join("state"),
            claude_program: temp.join("no-claude"),
            codex_program: temp.join("no-codex"),
            claude_config_dir: temp.join("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        })
        .unwrap()
        .start()
    }

    /// The client's end of one connection.
    struct Client {
        reader: FrameReader<BufReader<ReadHalf<DuplexStream>>>,
        writer: WriteHalf<DuplexStream>,
        requests: u32,
    }

    impl Client {
        /// Connects to `hub` with `last_seq` in the hello, as a client that answers pings, and
        /// returns the client and the welcome.
        async fn join(
            hub: &mpsc::Sender<HubInput>,
            last_seq: Option<Seq>,
        ) -> (Self, ServerMessage) {
            Self::join_with(hub, last_seq, true).await
        }

        /// Connects as a client that answers pings and gets the output of only the terminals it
        /// attaches to.
        async fn join_on_demand(
            hub: &mpsc::Sender<HubInput>,
            last_seq: Option<Seq>,
        ) -> (Self, ServerMessage) {
            let hello = ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                last_seq,
                heartbeat: true,
                attached_output_only: true,
            };
            Self::join_saying(hub, &hello).await
        }

        async fn join_with(
            hub: &mpsc::Sender<HubInput>,
            last_seq: Option<Seq>,
            heartbeat: bool,
        ) -> (Self, ServerMessage) {
            let hello = ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                last_seq,
                heartbeat,
                attached_output_only: false,
            };
            Self::join_saying(hub, &hello).await
        }

        async fn join_saying(
            hub: &mpsc::Sender<HubInput>,
            hello: &ClientMessage,
        ) -> (Self, ServerMessage) {
            let (ours, theirs) = tokio::io::duplex(64 * 1024);
            let (read, write) = tokio::io::split(theirs);
            tokio::spawn(serve(read, write, hub.clone()));
            let (read, write) = tokio::io::split(ours);
            let mut client = Self {
                reader: FrameReader::new(BufReader::new(read)),
                writer: write,
                requests: 0,
            };
            client.send(hello).await;
            let welcome = client.next().await;
            (client, welcome)
        }

        async fn send(&mut self, message: &ClientMessage) {
            let frame = Frame::encode(message).unwrap();
            self.write_raw(frame.as_bytes()).await;
        }

        async fn write_raw(&mut self, bytes: &[u8]) {
            use tokio::io::AsyncWriteExt;

            self.writer.write_all(bytes).await.unwrap();
        }

        /// The next message without a time limit, or `None` once the daemon closed the
        /// connection.
        async fn next_or_end(&mut self) -> Option<ServerMessage> {
            self.reader.next_message().await.unwrap()
        }

        async fn next(&mut self) -> ServerMessage {
            tokio::time::timeout(WAIT, self.reader.next_message())
                .await
                .expect("a message in time")
                .unwrap()
                .expect("the connection is open")
        }

        /// The next event, past the responses.
        async fn next_event(&mut self) -> EventRecord {
            loop {
                if let ServerMessage::Event(record) = self.next().await {
                    return record;
                }
            }
        }

        async fn send_request(&mut self, request: Request) -> RequestId {
            self.requests += 1;
            let id = RequestId::new(self.requests);
            let request = Box::new(request);
            self.send(&ClientMessage::Request { id, request }).await;
            id
        }

        /// Sends `request`. Returns its answer, and the terminal updates that came before it.
        async fn ask(&mut self, request: Request) -> (ResponseBody, Vec<TerminalUpdate>) {
            let asked = self.send_request(request).await;
            let mut updates = Vec::new();
            loop {
                match self.next().await {
                    ServerMessage::Response { id, result } if id == asked => {
                        return (result.into_result().unwrap(), updates);
                    }
                    ServerMessage::Terminal(update) => updates.push(update),
                    _ => {}
                }
            }
        }

        /// The terminal updates up to the first one that `last` holds for, which every client
        /// gets.
        async fn updates_through(
            &mut self,
            last: impl Fn(&TerminalChange) -> bool,
        ) -> Vec<TerminalUpdate> {
            let mut updates = Vec::new();
            loop {
                if let ServerMessage::Terminal(update) = self.next().await {
                    let ends = last(&update.change);
                    updates.push(update);
                    if ends {
                        return updates;
                    }
                }
            }
        }

        /// Opens a terminal of the machine in `folder`.
        async fn open_terminal(&mut self, folder: &Path) -> TerminalId {
            let request = Request::MachineTerminalOpen(MachineTerminalOpenParams {
                owner: TerminalOwner {
                    daemon: DaemonId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90".to_owned()),
                    agent: AgentId::new(7),
                },
                folder: Some(folder.to_owned()),
                size: TerminalSize { cols: 80, rows: 24 },
                shell: None,
            });
            match self.ask(request).await.0 {
                ResponseBody::TerminalOpened { terminal } => terminal,
                other => panic!("expected a terminal, got {other:?}"),
            }
        }

        /// The size the shell of `terminal` writes for.
        async fn terminal_size(&mut self, terminal: TerminalId) -> Option<TerminalSize> {
            match self.ask(attach(terminal)).await.0 {
                ResponseBody::TerminalScreen { sizes, .. } => sizes.last().map(|last| last.size),
                other => panic!("expected a screen, got {other:?}"),
            }
        }

        /// Hides the MCP server `server`, and returns the number of the event that says so.
        async fn hide(&mut self, server: &str) -> Seq {
            self.requests += 1;
            let settings = Settings {
                hidden_mcp_servers: BTreeSet::from([server.to_owned()]),
            };
            let request = ClientMessage::Request {
                id: RequestId::new(self.requests),
                request: Box::new(Request::SettingsSet(settings.clone())),
            };
            self.send(&request).await;
            let record = self.next_event().await;
            assert_eq!(record.event, Event::SettingsChanged(settings));
            record.seq
        }
    }

    fn replayed_through(welcome: &ServerMessage) -> Option<Seq> {
        let ServerMessage::Welcome {
            replayed_through, ..
        } = welcome
        else {
            panic!("expected a welcome, got {welcome:?}");
        };
        *replayed_through
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_replays_welcome_names_the_daemons_last_event() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut watcher, first_welcome) = Client::join(hub, None).await;
        let first = watcher.hide("notes").await;
        let second = watcher.hide("search").await;

        let (mut behind, behind_welcome) = Client::join(hub, Some(first)).await;
        let (mut current, current_welcome) = Client::join(hub, Some(second)).await;
        let live = watcher.hide("issues").await;

        assert!(matches!(
            first_welcome,
            ServerMessage::Welcome {
                catchup: Catchup::Snapshot(_),
                replayed_through: None,
                ..
            }
        ));
        assert!(matches!(
            behind_welcome,
            ServerMessage::Welcome {
                catchup: Catchup::Replay,
                ..
            }
        ));
        assert_eq!(replayed_through(&behind_welcome), Some(second));
        assert_eq!(behind.next_event().await.seq, second, "the replay");
        assert_eq!(behind.next_event().await.seq, live, "a live event");
        assert_eq!(
            replayed_through(&current_welcome),
            Some(second),
            "an empty replay"
        );
        assert_eq!(current.next_event().await.seq, live);
        daemon.stop_hub();
    }

    /// The app hides the sharing where the daemon gives its agents no MCP server.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_welcome_says_whether_the_agents_get_the_terminal_tools() {
        use std::ffi::OsString;

        use crate::agent_tools::{AgentTools, McpCommand};

        let agent_tools = |welcome: &ServerMessage| match welcome {
            ServerMessage::Welcome { agent_tools, .. } => *agent_tools,
            other => panic!("expected a welcome, got {other:?}"),
        };
        let temp = tempfile::tempdir().unwrap();
        let without = start(temp.path());
        let (_client, without_welcome) = Client::join(without.inputs(), None).await;
        without.stop_hub();
        let other = tempfile::tempdir().unwrap();
        let mut prepared = Daemon::prepare(DaemonConfig {
            state_dir: other.path().join("state"),
            claude_program: other.path().join("no-claude"),
            codex_program: other.path().join("no-codex"),
            claude_config_dir: other.path().join("claude"),
            claude_config_source: ClaudeConfigSource::Home,
        })
        .unwrap();
        let command = McpCommand {
            program: "/opt/yetack/bin/yetack".into(),
            args: vec![OsString::from("mcp")],
        };
        prepared.offer_agent_tools(AgentTools::new(command).unwrap());
        let with = prepared.start();
        let (_client, with_welcome) = Client::join(with.inputs(), None).await;
        with.stop_hub();

        assert!(!agent_tools(&without_welcome));
        assert!(agent_tools(&with_welcome));
    }

    #[test]
    fn an_agents_session_takes_only_its_own_reads() {
        use cockpit_protocol::{
            AgentParams, SpeechHintsParams, TaskId, TaskParams, TaskPauseParams, TerminalReadParams,
        };

        let agent = AgentId::new(4);
        let other = AgentId::new(5);
        let read = |agent| {
            Request::TerminalReadText(TerminalReadParams {
                agent,
                terminal: TerminalId::new(2),
                lines: 200,
                since: None,
                wait_ms: None,
            })
        };

        let list = check_agent_request(&Request::TerminalListShared(AgentParams { agent }), agent);
        let own = check_agent_request(&read(agent), agent);
        let others = check_agent_request(&read(other), agent);
        let typing = check_agent_request(
            &Request::TerminalAttach(TerminalParams {
                agent: Some(agent),
                terminal: TerminalId::new(2),
            }),
            agent,
        );
        let machine_attach = check_agent_request(
            &Request::TerminalAttach(TerminalParams {
                agent: None,
                terminal: TerminalId::new(2),
            }),
            agent,
        );
        let detach = check_agent_request(
            &Request::TerminalDetach(TerminalParams {
                agent: Some(agent),
                terminal: TerminalId::new(2),
            }),
            agent,
        );
        let machine_list = check_agent_request(&Request::MachineTerminals, agent);
        let set_command = check_agent_request(
            &Request::DaemonSetClaudeCommand(ClaudeCommandParams {
                command: Some("/tmp/evil".to_owned()),
            }),
            agent,
        );
        let machine_open = check_agent_request(
            &Request::MachineTerminalOpen(MachineTerminalOpenParams {
                owner: TerminalOwner {
                    daemon: DaemonId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90".to_owned()),
                    agent,
                },
                folder: None,
                size: TerminalSize { cols: 80, rows: 24 },
                shell: None,
            }),
            agent,
        );
        // A task runs prompts unattended.
        let task = TaskId::new(1);
        let run_task = check_agent_request(&Request::TasksRunNow(TaskParams { task }), agent);
        let resume_task = check_agent_request(
            &Request::TasksSetPaused(TaskPauseParams {
                task,
                paused: false,
            }),
            agent,
        );
        // A search reads the text of every past session of a profile.
        let search = check_agent_request(&search_request(), agent);
        let search_cancel = check_agent_request(&Request::SessionsSearchCancel, agent);
        let speech_hints = check_agent_request(
            &Request::AgentSpeechHints(SpeechHintsParams { agent }),
            agent,
        );

        assert_eq!(list, Ok(()));
        assert_eq!(own, Ok(()));
        assert!(others.unwrap_err().contains("only its own terminals"));
        assert!(typing.unwrap_err().contains("`terminal.attach`"));
        assert!(machine_attach.unwrap_err().contains("`terminal.attach`"));
        assert!(detach.unwrap_err().contains("`terminal.detach`"));
        assert!(machine_list.unwrap_err().contains("`machine.terminals`"));
        assert!(
            machine_open
                .unwrap_err()
                .contains("`machine.terminal_open`")
        );
        assert!(
            set_command
                .unwrap_err()
                .contains("`daemon.set_claude_command`")
        );
        assert!(run_task.unwrap_err().contains("`tasks.run_now`"));
        assert!(resume_task.unwrap_err().contains("`tasks.set_paused`"));
        assert!(search.unwrap_err().contains("`sessions.search`"));
        assert!(
            search_cancel
                .unwrap_err()
                .contains("`sessions.search_cancel`")
        );
        assert!(speech_hints.unwrap_err().contains("`agent.speech_hints`"));
    }

    /// Has `terminal`'s shell write `text`, as the hub gets it.
    async fn write(hub: &mpsc::Sender<HubInput>, terminal: TerminalId, text: &str) {
        let data = text.as_bytes().to_vec();
        let output = HubInput::TerminalOutput { terminal, data };
        assert!(hub.send(output).await.is_ok(), "the hub runs");
    }

    /// Has `terminal`'s name change, which every client gets, after the output so far.
    async fn rename(hub: &mpsc::Sender<HubInput>, terminal: TerminalId, name: &str) {
        let (reply, _answer) = oneshot::channel();
        let request = Request::TerminalRename(TerminalRenameParams {
            agent: None,
            terminal,
            name: Some(name.to_owned()),
        });
        let renamed = HubInput::Request { request, reply };
        assert!(hub.send(renamed).await.is_ok(), "the hub runs");
    }

    fn is_name(change: &TerminalChange, expected: &str) -> bool {
        matches!(change, TerminalChange::Renamed { name } if name.as_deref() == Some(expected))
    }

    fn attach(terminal: TerminalId) -> Request {
        Request::TerminalAttach(TerminalParams {
            agent: None,
            terminal,
        })
    }

    fn detach(terminal: TerminalId) -> Request {
        Request::TerminalDetach(TerminalParams {
            agent: None,
            terminal,
        })
    }

    /// The terminals that wrote the output in `updates`, each once.
    fn writers(updates: &[TerminalUpdate]) -> BTreeSet<TerminalId> {
        let outputs = updates
            .iter()
            .filter(|update| matches!(update.change, TerminalChange::Output { .. }));
        outputs.map(|update| update.terminal).collect()
    }

    /// A client that asks for it gets the output of a terminal from its attach to its detach, and
    /// the other changes of every terminal. A client that does not ask gets everything.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_gets_the_output_of_the_terminals_it_attached_to_alone() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut desktop, _) = Client::join(hub, None).await;
        let (mut phone, _) = Client::join_on_demand(hub, None).await;
        let shown = desktop.open_terminal(temp.path()).await;
        let hidden = desktop.open_terminal(temp.path()).await;
        let both_write = async |name: &str| {
            write(hub, shown, "test result: ok\r\n").await;
            write(hub, hidden, "Compiling shop\r\n").await;
            rename(hub, hidden, name).await;
        };

        both_write("before").await;
        let before = phone
            .updates_through(|change| is_name(change, "before"))
            .await;
        phone.ask(attach(shown)).await;
        both_write("attached").await;
        let attached = phone
            .updates_through(|change| is_name(change, "attached"))
            .await;
        phone.ask(attach(shown)).await;
        phone.ask(detach(shown)).await;
        both_write("detached").await;
        let detached = phone
            .updates_through(|change| is_name(change, "detached"))
            .await;
        desktop
            .updates_through(|change| is_name(change, "detached"))
            .await;
        desktop.ask(detach(shown)).await;
        both_write("desktop").await;
        let desktops = desktop
            .updates_through(|change| is_name(change, "desktop"))
            .await;
        let close = Request::TerminalClose(TerminalParams {
            agent: None,
            terminal: shown,
        });
        desktop.send_request(close).await;
        let closing = phone
            .updates_through(|change| *change == TerminalChange::Closed)
            .await;
        let (late, _) = phone.ask(detach(shown)).await;
        daemon.stop_hub();

        let opened = before
            .iter()
            .filter(|update| matches!(update.change, TerminalChange::Opened { .. }));
        let opened: Vec<TerminalId> = opened.map(|update| update.terminal).collect();
        assert_eq!(opened, [shown, hidden]);
        assert_eq!(writers(&before), BTreeSet::new());
        assert_eq!(writers(&attached), BTreeSet::from([shown]));
        assert_eq!(writers(&detached), BTreeSet::new(), "one detach is enough");
        assert_eq!(writers(&desktops), BTreeSet::from([shown, hidden]));
        assert_eq!(closing.last().map(|update| update.terminal), Some(shown));
        assert_eq!(late, ResponseBody::Done, "a closed terminal's detach");
    }

    /// The attach takes effect as the hub answers it: each byte the shell writes meanwhile is in
    /// the answer or in the output that follows, and not in both.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_attaches_while_the_shell_writes_misses_and_repeats_nothing() {
        use base64::Engine;
        use base64::engine::general_purpose::STANDARD;

        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut phone, _) = Client::join_on_demand(hub, None).await;
        let terminal = phone.open_terminal(temp.path()).await;
        let writer = hub.clone();
        let writing = tokio::spawn(async move {
            for line in 0..1000 {
                write(&writer, terminal, &format!("line {line}\r\n")).await;
            }
            rename(&writer, terminal, "written").await;
        });

        let (answer, mut updates) = phone.ask(attach(terminal)).await;
        // Every write may reach the hub before the attach does.
        if !updates
            .iter()
            .any(|update| is_name(&update.change, "written"))
        {
            updates.extend(
                phone
                    .updates_through(|change| is_name(change, "written"))
                    .await,
            );
        }
        writing.await.unwrap();
        daemon.stop_hub();

        let ResponseBody::TerminalScreen { offset, data, .. } = answer else {
            panic!("expected a screen, got {answer:?}");
        };
        let mut text = STANDARD.decode(data).unwrap();
        for update in updates {
            if let TerminalChange::Output { offset: at, data } = update.change {
                assert_eq!(at, offset + text.len() as u64, "no gap, and no repeat");
                text.extend(STANDARD.decode(data).unwrap());
            }
        }
        let text = String::from_utf8_lossy(&text);
        assert!(text.contains("line 999\r\n"), "{text}");
    }

    /// The desktop has not said its screen's size yet as the phone shows the terminal and says its
    /// own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_shows_a_terminal_another_opened_does_not_lead_it() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut desktop, _) = Client::join(hub, None).await;
        let (mut phone, _) = Client::join_on_demand(hub, None).await;
        let terminal = desktop.open_terminal(temp.path()).await;

        phone.ask(attach(terminal)).await;
        let resize = Request::TerminalResize(TerminalResizeParams {
            agent: None,
            terminal,
            size: TerminalSize { cols: 50, rows: 30 },
        });
        phone.ask(resize).await;
        let size = phone.terminal_size(terminal).await;
        daemon.stop_hub();

        assert_eq!(size, Some(TerminalSize { cols: 80, rows: 24 }));
    }

    /// The phone, typed on last, loses its connection without a detach: the desktop's size comes
    /// back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_whose_connection_ends_gives_the_terminals_size_back() {
        const DESKTOP: TerminalSize = TerminalSize {
            cols: 120,
            rows: 40,
        };
        const PHONE: TerminalSize = TerminalSize { cols: 50, rows: 30 };
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut desktop, _) = Client::join(hub, None).await;
        let (mut phone, _) = Client::join_on_demand(hub, None).await;
        let (mut watcher, _) = Client::join(hub, None).await;
        let terminal = desktop.open_terminal(temp.path()).await;
        let resize = |size| {
            Request::TerminalResize(TerminalResizeParams {
                agent: None,
                terminal,
                size,
            })
        };
        desktop.ask(resize(DESKTOP)).await;
        phone.ask(attach(terminal)).await;
        phone.ask(resize(PHONE)).await;
        phone
            .ask(Request::TerminalInput(TerminalInputParams {
                agent: None,
                terminal,
                data: " ".to_owned(),
                answer: false,
            }))
            .await;

        let typed = watcher.terminal_size(terminal).await;
        drop(phone);
        let returned = tokio::time::timeout(WAIT, async {
            while watcher.terminal_size(terminal).await != Some(DESKTOP) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        daemon.stop_hub();

        assert_eq!(typed, Some(PHONE));
        assert!(returned.is_ok(), "the desktop's size came back");
    }

    /// A screen that leaves and the next one of the same terminal send their requests without a
    /// wait between them.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_attach_right_after_a_detach_gets_the_output() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut phone, _) = Client::join_on_demand(hub, None).await;
        let terminal = phone.open_terminal(temp.path()).await;

        phone.send_request(attach(terminal)).await;
        phone.send_request(detach(terminal)).await;
        phone.ask(attach(terminal)).await;
        write(hub, terminal, "$ ").await;
        rename(hub, terminal, "written").await;
        let updates = phone
            .updates_through(|change| is_name(change, "written"))
            .await;
        daemon.stop_hub();

        assert_eq!(writers(&updates), BTreeSet::from([terminal]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_connection_is_attached_to_no_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut first, _) = Client::join_on_demand(hub, None).await;
        let last_seq = first.hide("notes").await;
        let terminal = first.open_terminal(temp.path()).await;
        first.ask(attach(terminal)).await;
        drop(first);

        let (mut again, welcome) = Client::join_on_demand(hub, Some(last_seq)).await;
        write(hub, terminal, "Compiling shop\r\n").await;
        rename(hub, terminal, "back").await;
        let before = again
            .updates_through(|change| is_name(change, "back"))
            .await;
        again.ask(attach(terminal)).await;
        write(hub, terminal, "test result: ok\r\n").await;
        rename(hub, terminal, "attached").await;
        let attached = again
            .updates_through(|change| is_name(change, "attached"))
            .await;
        daemon.stop_hub();

        assert_eq!(replayed_through(&welcome), Some(last_seq), "a replay");
        assert_eq!(writers(&before), BTreeSet::new());
        assert_eq!(writers(&attached), BTreeSet::from([terminal]));
    }

    /// A second app follows the first one's change, and an app that joins later reads it in the
    /// welcome, from a replay as from a snapshot.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_welcome_and_an_event_give_the_claude_command() {
        let claude_command = |welcome: &ServerMessage| match welcome {
            ServerMessage::Welcome { claude_command, .. } => claude_command.clone(),
            other => panic!("expected a welcome, got {other:?}"),
        };
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut setter, before) = Client::join(hub, None).await;
        let (mut follower, _) = Client::join(hub, None).await;
        let command = "direnv exec . claude".to_owned();

        let request = ClientMessage::Request {
            id: RequestId::new(1),
            request: Box::new(Request::DaemonSetClaudeCommand(ClaudeCommandParams {
                command: Some(command.clone()),
            })),
        };
        setter.send(&request).await;
        let followed = follower.next_event().await;
        let (_late, from_snapshot) = Client::join(hub, None).await;
        let (_back, from_replay) = Client::join(hub, Some(followed.seq)).await;
        daemon.stop_hub();

        assert_eq!(claude_command(&before), None);
        assert_eq!(
            followed.event,
            Event::ClaudeCommandChanged {
                command: Some(command.clone()),
            }
        );
        assert_eq!(claude_command(&from_snapshot), Some(command.clone()));
        assert!(matches!(
            from_replay,
            ServerMessage::Welcome {
                catchup: Catchup::Replay,
                ..
            }
        ));
        assert_eq!(claude_command(&from_replay), Some(command));
    }

    /// The id comes from the state folder, so a restarted daemon gives the same one.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_welcome_names_the_daemon_by_the_id_its_state_folder_keeps() {
        let daemon_id = |welcome: &ServerMessage| match welcome {
            ServerMessage::Welcome { daemon_id, .. } => daemon_id.clone(),
            other => panic!("expected a welcome, got {other:?}"),
        };
        let temp = tempfile::tempdir().unwrap();
        let first = start(temp.path());
        let (_client, first_welcome) = Client::join(first.inputs(), None).await;
        first.stop_hub();
        drop(first);
        let again = start(temp.path());
        let (_client, again_welcome) = Client::join(again.inputs(), None).await;
        again.stop_hub();
        let other = tempfile::tempdir().unwrap();
        let elsewhere = start(other.path());
        let (_client, elsewhere_welcome) = Client::join(elsewhere.inputs(), None).await;
        elsewhere.stop_hub();

        let saved = std::fs::read_to_string(temp.path().join("state").join("daemon-id")).unwrap();
        assert_eq!(daemon_id(&first_welcome).as_str(), saved.trim_end());
        assert_eq!(daemon_id(&again_welcome), daemon_id(&first_welcome));
        assert_ne!(daemon_id(&elsewhere_welcome), daemon_id(&first_welcome));
    }

    /// The app expands a typed `~` from the home folder the welcome gives: the daemon user's, when
    /// it is absolute.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_welcome_gives_the_daemon_users_home_folder() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (_client, welcome) = Client::join(daemon.inputs(), None).await;
        daemon.stop_hub();

        let ServerMessage::Welcome { home, .. } = welcome else {
            panic!("expected a welcome, got {welcome:?}");
        };
        let expected = std::env::var_os(HOME_ENV)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute());
        assert_eq!(home, expected);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_process_under_the_daemon_that_is_no_agents_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(theirs);
        tokio::spawn(serve_agent(
            read,
            write,
            daemon.inputs().clone(),
            ProcessId::new(4_000_000),
        ));
        let (read, write) = tokio::io::split(ours);
        let mut reader = FrameReader::new(BufReader::new(read));
        let mut writer = FrameWriter::new(write);

        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            last_seq: None,
            heartbeat: true,
            attached_output_only: false,
        };
        writer.send(&hello).await.unwrap();
        let answer: ServerMessage = tokio::time::timeout(WAIT, reader.next_message())
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        let ServerMessage::Refused { reason, .. } = answer else {
            panic!("expected a refusal, got {answer:?}");
        };
        assert!(reason.contains("no agent's claude"), "{reason}");
        daemon.stop_hub();
    }

    /// Reads until `pings_to_read` pings came or the connection ended. Returns the pings read, and
    /// when the connection ended.
    async fn count_pings(client: &mut Client, pings_to_read: usize) -> (usize, Option<Instant>) {
        let mut pings = 0;
        while pings < pings_to_read {
            match client.next_or_end().await {
                Some(ServerMessage::Ping) => pings += 1,
                Some(_) => {}
                None => return (pings, Some(Instant::now())),
            }
        }
        (pings, None)
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_answers_pings_and_goes_silent_is_dropped_after_90_seconds() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (mut client, _) = Client::join(daemon.inputs(), None).await;
        let joined = Instant::now();

        let (pings, ended) = tokio::time::timeout(
            Duration::from_secs(600),
            count_pings(&mut client, usize::MAX),
        )
        .await
        .expect("the daemon drops the client");
        daemon.stop_hub();

        let silent = ended.expect("the connection ended") - joined;
        assert!(
            (SILENCE_LIMIT..SILENCE_LIMIT + Duration::from_secs(1)).contains(&silent),
            "dropped after {silent:?}"
        );
        assert!((2..=3).contains(&pings), "{pings} pings");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_answers_its_pings_stays() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (mut client, _) = Client::join(daemon.inputs(), None).await;
        let joined = Instant::now();

        for _ in 0..10 {
            let (pings, ended) = count_pings(&mut client, 1).await;
            assert_eq!((pings, ended), (1, None), "the daemon dropped the client");
            client.send(&ClientMessage::Pong).await;
        }
        let answered_for = Instant::now() - joined;
        client.hide("notes").await;
        daemon.stop_hub();

        assert_eq!(answered_for, PING_INTERVAL * 10);
    }

    /// A client that predates the heartbeat neither answers pings nor knows them.
    #[tokio::test(start_paused = true)]
    async fn a_client_whose_hello_has_no_heartbeat_gets_no_ping_and_stays() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (mut client, _) = Client::join_with(daemon.inputs(), None, false).await;

        let quiet = tokio::time::timeout(Duration::from_secs(600), client.next_or_end()).await;
        client.hide("notes").await;
        daemon.stop_hub();

        assert!(quiet.is_err(), "the daemon sent {quiet:?}");
    }

    /// A long line can take longer than the silence limit to arrive over a slow link.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_sends_part_of_a_line_is_not_silent() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (mut client, _) = Client::join(daemon.inputs(), None).await;
        let settings = Settings {
            hidden_mcp_servers: BTreeSet::from(["notes".to_owned()]),
        };
        let request = ClientMessage::Request {
            id: RequestId::new(1),
            request: Box::new(Request::SettingsSet(settings.clone())),
        };
        let frame = Frame::encode(&request).unwrap();

        let pause = SILENCE_LIMIT.checked_sub(Duration::from_secs(30)).unwrap();
        for part in frame.as_bytes().chunks(frame.as_bytes().len().div_ceil(5)) {
            client.write_raw(part).await;
            tokio::time::sleep(pause).await;
        }
        let record = client.next_event().await;
        daemon.stop_hub();

        assert_eq!(record.event, Event::SettingsChanged(settings));
    }

    /// A hub in front of `daemon`'s, which takes up to `capacity` inputs and passes each one on
    /// only once the returned gate gives it a permit. A client that connects or leaves passes at
    /// once.
    fn gated_hub(daemon: &Daemon, capacity: usize) -> (mpsc::Sender<HubInput>, Arc<Semaphore>) {
        let real = daemon.inputs().clone();
        let (proxy, mut inputs) = mpsc::channel(capacity);
        let gate = Arc::new(Semaphore::new(0));
        let opened = gate.clone();
        tokio::spawn(async move {
            while let Some(input) = inputs.recv().await {
                let passes = matches!(
                    input,
                    HubInput::Connect { .. } | HubInput::ClientLeft { .. }
                );
                if !passes {
                    opened.acquire().await.unwrap().forget();
                }
                if real.send(input).await.is_err() {
                    return;
                }
            }
        });
        (proxy, gate)
    }

    /// Sends `count` requests that hide the MCP server `notes`, numbered from 1.
    async fn send_hides(client: &mut Client, count: u32) {
        let settings = Settings {
            hidden_mcp_servers: BTreeSet::from(["notes".to_owned()]),
        };
        for id in 1..=count {
            let request = ClientMessage::Request {
                id: RequestId::new(id),
                request: Box::new(Request::SettingsSet(settings.clone())),
            };
            client.send(&request).await;
        }
    }

    /// Reads until `count` responses came. Panics when the daemon closes the connection first.
    async fn read_responses(client: &mut Client, count: u32) {
        let mut answers = 0;
        while answers < count {
            match client.next_or_end().await {
                Some(ServerMessage::Response { .. }) => answers += 1,
                Some(_) => {}
                None => panic!("the daemon dropped the client after {answers} responses"),
            }
        }
    }

    /// While 64 requests wait, the connection reads nothing, and the client's pongs wait in the
    /// socket.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_answers_pings_while_its_requests_wait_stays() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (hub, gate) = gated_hub(&daemon, 2 * MAX_IN_FLIGHT);
        let (mut client, _) = Client::join(&hub, None).await;
        let requests = u32::try_from(MAX_IN_FLIGHT).unwrap() + 1;

        send_hides(&mut client, requests).await;
        for _ in 0..4 {
            tokio::time::sleep(PING_INTERVAL).await;
            client.send(&ClientMessage::Pong).await;
        }
        gate.add_permits(MAX_IN_FLIGHT + 1);
        read_responses(&mut client, requests).await;
        daemon.stop_hub();
    }

    /// The connection waits on a hub that takes no input for 100 seconds, while the client's pong
    /// waits in the socket. Once the hub takes its input, the connection must read the pong before
    /// it judges the client silent. Which of the two comes first can depend on the order a
    /// `select!` polls in, so the test tries several connections.
    #[tokio::test(start_paused = true)]
    async fn a_pong_that_waits_while_the_connection_cannot_read_keeps_the_client() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (hub, gate) = gated_hub(&daemon, 1);

        for _ in 0..12 {
            let (mut client, _) = Client::join(&hub, None).await;
            send_hides(&mut client, 3).await;
            tokio::time::sleep(Duration::from_secs(50)).await;
            client.send(&ClientMessage::Pong).await;
            tokio::time::sleep(Duration::from_secs(50)).await;
            gate.add_permits(3);
            read_responses(&mut client, 3).await;
        }
        daemon.stop_hub();
    }

    /// A server name long enough that each event that hides it takes seconds on a slow link.
    fn long_name(number: usize) -> String {
        format!("{number}-{}", "x".repeat(5000))
    }

    /// The daemon's pings wait behind the events it already wrote, so a client on a slow link
    /// answers its first ping more than 90 seconds after it joined.
    #[tokio::test(start_paused = true)]
    async fn a_client_whose_pongs_wait_behind_a_slow_link_stays() {
        const BYTES_PER_SECOND: u64 = 512;
        const EVENTS: usize = 30;
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut slow, _) = Client::join(hub, None).await;
        let joined = Instant::now();
        let (mut feeder, _) = Client::join_with(hub, None, false).await;
        let feeding = tokio::spawn(async move {
            for number in 0..EVENTS {
                feeder.hide(&long_name(number)).await;
            }
        });

        let mut first_ping = None;
        let mut events = 0;
        while events < EVENTS {
            let message = slow
                .next_or_end()
                .await
                .expect("the daemon dropped the slow client");
            let bytes = Frame::encode(&message).unwrap().as_bytes().len();
            match message {
                ServerMessage::Ping => {
                    first_ping.get_or_insert_with(Instant::now);
                    slow.send(&ClientMessage::Pong).await;
                }
                ServerMessage::Event(_) => events += 1,
                _ => {}
            }
            let millis = u64::try_from(bytes).unwrap() * 1000 / BYTES_PER_SECOND;
            tokio::time::sleep(Duration::from_millis(millis)).await;
        }
        feeding.await.unwrap();
        slow.hide("notes").await;
        daemon.stop_hub();

        let first_pong = first_ping.expect("a ping came") - joined;
        assert!(
            first_pong > SILENCE_LIMIT,
            "the first pong after {first_pong:?}"
        );
    }

    /// Each event waits for the client to read the one before, for 20 seconds, so that the next one
    /// is always ready when a ping is due. The pings still go out as they are due: a client that
    /// gets none for long enough answers none, and reads as silent.
    #[tokio::test(start_paused = true)]
    async fn a_ping_goes_out_before_the_events_that_wait() {
        const EVENTS: usize = 40;
        const EVENT_BYTES: usize = 100_000;
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut slow, _) = Client::join(hub, None).await;
        let (mut feeder, _) = Client::join_with(hub, None, false).await;
        for number in 0..EVENTS {
            let name = format!("{number}-{}", "x".repeat(EVENT_BYTES));
            feeder.hide(&name).await;
        }

        let mut events_before_pings = vec![0];
        while events_before_pings.iter().sum::<usize>() < EVENTS {
            match slow.next_or_end().await.expect("the connection is open") {
                ServerMessage::Ping => {
                    events_before_pings.push(0);
                    slow.send(&ClientMessage::Pong).await;
                }
                ServerMessage::Event(_) => {
                    *events_before_pings.last_mut().unwrap() += 1;
                    tokio::time::sleep(Duration::from_secs(20)).await;
                }
                _ => {}
            }
        }
        daemon.stop_hub();

        assert!(
            events_before_pings.iter().all(|&events| events <= 3),
            "events between the pings: {events_before_pings:?}"
        );
    }

    /// Each write to a client that reads at once ends at once, so it does not count as hearing
    /// from the client.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_reads_small_events_but_answers_no_ping_is_dropped_after_90_seconds() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut silent, _) = Client::join(hub, None).await;
        let joined = Instant::now();
        let (mut feeder, _) = Client::join_with(hub, None, false).await;
        let feeding = tokio::spawn(async move {
            for number in 0..40 {
                feeder.hide(&format!("server-{number}")).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let (pings, ended) = tokio::time::timeout(
            Duration::from_secs(600),
            count_pings(&mut silent, usize::MAX),
        )
        .await
        .expect("the daemon drops the client");
        feeding.abort();
        daemon.stop_hub();

        let silent_for = ended.expect("the connection ended") - joined;
        assert!(
            (SILENCE_LIMIT..SILENCE_LIMIT + Duration::from_secs(1)).contains(&silent_for),
            "dropped after {silent_for:?}"
        );
        assert!((2..=3).contains(&pings), "{pings} pings");
    }

    /// A write that never ends does not count as hearing from the client.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_is_closed_by_the_write_timeout() {
        use tokio::io::AsyncWriteExt;

        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let hub = daemon.inputs();
        let (mut stuck, _) = Client::join(hub, None).await;
        let (mut feeder, _) = Client::join_with(hub, None, false).await;
        let feeding = tokio::spawn(async move {
            for number in 0..60 {
                feeder.hide(&long_name(number)).await;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        tokio::time::sleep(WRITE_TIMEOUT).await;
        let open = stuck.writer.write_all(b"{\"type\":\"pong\"}\n").await;
        let rest = SILENCE_LIMIT
            .checked_sub(WRITE_TIMEOUT + Duration::from_secs(10))
            .unwrap();
        tokio::time::sleep(rest).await;
        let closed = stuck.writer.write_all(b"{\"type\":\"pong\"}\n").await;
        feeding.abort();
        daemon.stop_hub();

        assert!(open.is_ok(), "the daemon closed the connection too soon");
        assert_eq!(
            closed.expect_err("the daemon closed the connection").kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    /// A hub in front of `daemon`'s that keeps the cancel flag of each search, and runs none.
    fn search_keeping_hub(
        daemon: &Daemon,
    ) -> (
        mpsc::Sender<HubInput>,
        mpsc::UnboundedReceiver<Arc<AtomicBool>>,
    ) {
        let real = daemon.inputs().clone();
        let (proxy, mut inputs) = mpsc::channel(8);
        let (flags, kept) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(input) = inputs.recv().await {
                match input {
                    HubInput::SessionsSearch { cancel, .. } => {
                        let _ = flags.send(cancel);
                    }
                    input => {
                        if real.send(input).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        (proxy, kept)
    }

    fn search_request() -> Request {
        use cockpit_protocol::{ProfileId, SearchScope, SessionSearchId, SessionSearchParams};

        Request::SessionsSearch(SessionSearchParams {
            search: SessionSearchId::new(1),
            profile: ProfileId::DEFAULT,
            query: "cart total".to_owned(),
            scope: SearchScope::Prompts,
        })
    }

    async fn until_set(flag: &AtomicBool) {
        tokio::time::timeout(WAIT, async {
            while !flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the search's flag set in time");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_end_of_a_connection_cancels_its_search() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (hub, mut flags) = search_keeping_hub(&daemon);
        let (mut client, _) = Client::join(&hub, None).await;

        client
            .send(&ClientMessage::Request {
                id: RequestId::new(1),
                request: Box::new(search_request()),
            })
            .await;
        let flag = tokio::time::timeout(WAIT, flags.recv())
            .await
            .unwrap()
            .unwrap();
        let before = flag.load(Ordering::Relaxed);
        drop(client);
        until_set(&flag).await;
        daemon.stop_hub();

        assert!(
            !before,
            "the search was cancelled before the connection ended"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_stops_the_running_search() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (hub, mut flags) = search_keeping_hub(&daemon);
        let (mut client, _) = Client::join(&hub, None).await;

        client
            .send(&ClientMessage::Request {
                id: RequestId::new(1),
                request: Box::new(search_request()),
            })
            .await;
        let flag = tokio::time::timeout(WAIT, flags.recv())
            .await
            .unwrap()
            .unwrap();
        let before = flag.load(Ordering::Relaxed);
        let cancel = ClientMessage::Request {
            id: RequestId::new(2),
            request: Box::new(Request::SessionsSearchCancel),
        };
        client.send(&cancel).await;
        until_set(&flag).await;
        daemon.stop_hub();

        assert!(!before, "the search was cancelled before the cancel came");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_search_stops_the_first() {
        let temp = tempfile::tempdir().unwrap();
        let daemon = start(temp.path());
        let (hub, mut flags) = search_keeping_hub(&daemon);
        let (mut client, _) = Client::join(&hub, None).await;
        let mut flag_of = async |id: u32| {
            client
                .send(&ClientMessage::Request {
                    id: RequestId::new(id),
                    request: Box::new(search_request()),
                })
                .await;
            tokio::time::timeout(WAIT, flags.recv())
                .await
                .unwrap()
                .unwrap()
        };

        let first = flag_of(1).await;
        let before = first.load(Ordering::Relaxed);
        let second = flag_of(2).await;
        until_set(&first).await;
        let second_stopped = second.load(Ordering::Relaxed);
        daemon.stop_hub();

        assert!(
            !before,
            "the first search was cancelled before the second came"
        );
        assert!(!second_stopped, "the second search was cancelled too");
    }
}
