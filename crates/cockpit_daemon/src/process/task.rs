//! The task that owns one `claude` child process.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::pin::Pin;
use std::process::ExitStatus;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{ProcessId, Timestamp};
use serde_json::Value;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::harness::{
    HarnessRequest, Line, Message, Outgoing, Received, RequestId, Requested, Wire,
};
#[cfg(windows)]
use crate::process::job::{self, Job};
use crate::process::line_reader::{LineReader, ReadLine};
use crate::process::process_error::ProcessError;
#[cfg(windows)]
use crate::process::program::Launch;
use crate::store::{Direction, RawLog};

/// How long Claude Code has to answer one of the daemon's control requests.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
/// The same for a program other than Claude Code that starts: a slow machine can take a minute only
/// to load a large one.
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// How long `claude` has to exit after its stdin closes, before it is killed.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Images and long tool results make long lines; a line past this is skipped.
const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
const MAX_STDERR_LINE_BYTES: usize = 64 * 1024;
/// Stderr lines waiting for the task before the stderr reader stops reading.
const STDERR_BUFFER: usize = 64;

/// What the hub asks of the process.
#[derive(Debug)]
enum ProcessCommand<T> {
    Write(Line),
    /// The answer comes back as a [`ProcessEvent::ControlAnswer`] carrying `tag`.
    Control {
        request: HarnessRequest,
        tag: T,
    },
    /// Closes stdin, and kills `claude` if it does not exit in time.
    Stop,
    /// Kills `claude` and the processes it started at once. The task reports nothing more.
    Kill,
}

/// What the process tells the hub.
#[derive(Debug)]
pub(crate) enum ProcessEvent<T> {
    /// A line that is not an answer to the daemon's control requests.
    Message(Message),
    ControlAnswer {
        tag: T,
        result: Result<Value, ControlFailure>,
    },
    /// The last event.
    Exited { notice: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlFailure {
    /// Claude Code answered with an error.
    Refused(String),
    TimedOut,
    Exited,
}

/// The hub's side of a process task. Dropping it stops the process.
#[derive(Debug)]
pub(crate) struct ProcessHandle<T> {
    commands: mpsc::UnboundedSender<ProcessCommand<T>>,
    /// `claude`'s process, which every command the agent runs descends from.
    pid: Option<ProcessId>,
    /// Another handle to the job of the task, which holds every command the agent runs.
    #[cfg(windows)]
    job: Option<Job>,
    /// Whether `pid` is `claude` itself, or `cmd.exe` running an npm `claude.cmd`.
    #[cfg(windows)]
    launch: Launch,
}

impl<T> ProcessHandle<T> {
    pub(crate) fn pid(&self) -> Option<ProcessId> {
        self.pid
    }

    #[cfg(windows)]
    pub(crate) fn launch(&self) -> Launch {
        self.launch
    }

    #[cfg(windows)]
    pub(crate) fn job(&self) -> Option<&Job> {
        self.job.as_ref()
    }

    pub(crate) fn write(&self, line: Line) {
        // A process that ended reports it with `Exited`.
        let _ = self.commands.send(ProcessCommand::Write(line));
    }

    /// Returns the tag when the process has ended, so its caller can answer.
    pub(crate) fn control(&self, request: HarnessRequest, tag: T) -> Result<(), T> {
        match self.commands.send(ProcessCommand::Control { request, tag }) {
            Ok(()) => Ok(()),
            Err(unsent) => match unsent.0 {
                ProcessCommand::Control { tag, .. } => Err(tag),
                // The command sent is a control request, so this arm never runs.
                ProcessCommand::Write(_) | ProcessCommand::Stop | ProcessCommand::Kill => Ok(()),
            },
        }
    }

    pub(crate) fn stop(&self) {
        let _ = self.commands.send(ProcessCommand::Stop);
    }

    /// Kills `claude` and the processes it started at once, without a word to the hub.
    pub(crate) fn kill(&self) {
        let _ = self.commands.send(ProcessCommand::Kill);
    }
}

/// A `claude` that runs, and the task that owns it, which waits for [`Spawned::run`]: no event
/// reaches the hub before then. Dropping it kills `claude`.
pub(crate) struct Spawned<T> {
    handle: ProcessHandle<T>,
    task: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl<T> Spawned<T> {
    /// Runs the task, which reports `claude`'s lines and its exit from now on.
    pub(crate) fn run(self) -> ProcessHandle<T> {
        tokio::spawn(self.task);
        self.handle
    }
}

impl<T> fmt::Debug for Spawned<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Spawned")
            .field("pid", &self.handle.pid)
            .finish_non_exhaustive()
    }
}

/// Starts `command`, whose lines `wire` reads and writes, and makes the task that owns it. Each
/// event goes to `events` through `wrap`. It waits until the process runs in its folder, so a
/// folder on a stuck mount holds it.
pub(crate) fn start<T, M, W>(
    mut command: Command,
    program: &Path,
    wire: Wire,
    raw_log: Option<RawLog>,
    events: mpsc::Sender<M>,
    wrap: W,
    #[cfg(windows)] launch: Launch,
) -> Result<Spawned<T>, ProcessError>
where
    T: Send + 'static,
    M: Send + 'static,
    W: Fn(ProcessEvent<T>) -> M + Send + 'static,
{
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        // Replaces the flags `program::resolved_command` set. `contain` resumes the process.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    let mut child = command.spawn().map_err(|source| ProcessError::Spawn {
        program: program.to_owned(),
        source,
    })?;
    #[cfg(windows)]
    let job = contain(&mut child).map_err(|source| ProcessError::Spawn {
        program: program.to_owned(),
        source,
    })?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ProcessError::Pipes {
            program: program.to_owned(),
        });
    };
    let (stdin_lines, lines_to_write) = mpsc::unbounded_channel();
    tokio::spawn(write_stdin(stdin, lines_to_write));
    let (stderr_sender, stderr_lines) = mpsc::channel(STDERR_BUFFER);
    tokio::spawn(read_stderr(stderr, stderr_sender));
    let (commands_sender, commands) = mpsc::unbounded_channel();
    let pid = child.id().map(ProcessId::new);
    #[cfg(windows)]
    let handle_job = job.as_ref().and_then(|job| {
        job.try_clone()
            .inspect_err(|error| tracing::warn!(%error, "cannot open claude's job again"))
            .ok()
    });
    let task = Task {
        child,
        #[cfg(windows)]
        job,
        wire,
        stdin: Some(stdin_lines),
        raw_log,
        pending: HashMap::new(),
        stop_deadline: None,
        events,
        wrap,
    };
    // Until it is polled, the future holds the task, whose drop kills `claude`.
    let run = task.run(
        commands,
        LineReader::new(BufReader::new(stdout), MAX_LINE_BYTES),
        stderr_lines,
    );
    let handle = ProcessHandle {
        commands: commands_sender,
        pid,
        #[cfg(windows)]
        job: handle_job,
        #[cfg(windows)]
        launch,
    };
    Ok(Spawned {
        handle,
        task: Box::pin(run),
    })
}

struct PendingControl<T> {
    tag: T,
    deadline: Instant,
}

struct Task<T, M, W> {
    child: Child,
    wire: Wire,
    /// Holds `claude` and every process it started. `None` when Windows could not make one.
    #[cfg(windows)]
    job: Option<Job>,
    /// `None` once stdin is closed.
    stdin: Option<mpsc::UnboundedSender<String>>,
    raw_log: Option<RawLog>,
    pending: HashMap<RequestId, PendingControl<T>>,
    stop_deadline: Option<Instant>,
    events: mpsc::Sender<M>,
    wrap: W,
}

/// The hub is gone: nothing more to report.
struct HubGone;

impl<T, M, W> Task<T, M, W> {
    /// Kills `claude` and the processes it started.
    #[cfg(unix)]
    fn kill_tree(&mut self) {
        kill_group(&mut self.child);
    }

    /// Kills every process of the job: `claude`, its MCP servers and the commands it started,
    /// even once `claude` has ended.
    #[cfg(windows)]
    fn kill_tree(&mut self) {
        if let Some(job) = &self.job {
            match job.terminate() {
                Ok(()) => return,
                Err(error) => {
                    tracing::warn!(%error, "cannot end claude's job: killing claude alone")
                }
            }
        }
        // An error means the process is already gone, which `wait` reports.
        let _ = self.child.start_kill();
    }
}

impl<T, M, W> Drop for Task<T, M, W> {
    /// A task that ends before `claude` does, as when the daemon stops, takes the processes
    /// `claude` started along.
    fn drop(&mut self) {
        self.kill_tree();
    }
}

impl<T, M, W> Task<T, M, W>
where
    T: Send + 'static,
    M: Send + 'static,
    W: Fn(ProcessEvent<T>) -> M + Send + 'static,
{
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<ProcessCommand<T>>,
        mut stdout: LineReader<BufReader<ChildStdout>>,
        mut stderr_lines: mpsc::Receiver<String>,
    ) {
        let mut commands_open = true;
        let ended = loop {
            let deadline = self.next_deadline();
            tokio::select! {
                command = commands.recv(), if commands_open => match command {
                    Some(command) => {
                        if self.handle(command).await.is_err() {
                            break Err(HubGone);
                        }
                    }
                    // The hub dropped the handle: stop as asked.
                    None => {
                        commands_open = false;
                        self.close_stdin();
                    }
                },
                line = stdout.next() => match line {
                    Ok(Some(ReadLine::Line(line))) => {
                        if self.received(&line).await.is_err() {
                            break Err(HubGone);
                        }
                    }
                    Ok(Some(ReadLine::TooLong { start, bytes })) => {
                        tracing::warn!(bytes, "skipped a line from claude longer than the maximum");
                        if self.skipped(&start).await.is_err() {
                            break Err(HubGone);
                        }
                    }
                    Ok(None) => break Ok(()),
                    Err(error) => {
                        tracing::warn!(%error, "cannot read claude's output");
                        break Ok(());
                    }
                },
                Some(line) = stderr_lines.recv() => {
                    tracing::debug!(line, "claude stderr");
                    self.raw(Direction::Stderr, &line);
                }
                () = sleep_until(deadline) => {
                    if self.expire().await.is_err() {
                        break Err(HubGone);
                    }
                }
            }
        };
        if ended.is_err() {
            // Dropping the task kills `claude`'s group.
            return;
        }
        let status = self.wait().await;
        let notice = describe_exit(self.wire.kind().program(), status);
        let pending: Vec<PendingControl<T>> =
            self.pending.drain().map(|(_, pending)| pending).collect();
        for control in pending {
            let answer = ProcessEvent::ControlAnswer {
                tag: control.tag,
                result: Err(ControlFailure::Exited),
            };
            if self.report(answer).await.is_err() {
                return;
            }
        }
        // The hub may be gone; nothing else to do either way.
        let _ = self.report(ProcessEvent::Exited { notice }).await;
    }

    async fn handle(&mut self, command: ProcessCommand<T>) -> Result<(), HubGone> {
        match command {
            ProcessCommand::Write(line) => {
                let mut out = Vec::new();
                self.wire.write(line, &mut out);
                self.send(out);
                Ok(())
            }
            ProcessCommand::Control { request, tag } => {
                if self.stdin.is_none() {
                    let answer = ProcessEvent::ControlAnswer {
                        tag,
                        result: Err(ControlFailure::Exited),
                    };
                    return self.report(answer).await;
                }
                let limit = match request {
                    HarnessRequest::Open if !matches!(self.wire, Wire::Claude(_)) => START_TIMEOUT,
                    _ => CONTROL_TIMEOUT,
                };
                let mut out = Vec::new();
                let requested = self.wire.request(request, &mut out);
                self.send(out);
                match requested {
                    Requested::Waits(id) => {
                        let deadline = Instant::now() + limit;
                        self.pending.insert(id, PendingControl { tag, deadline });
                        Ok(())
                    }
                    Requested::Answered(result) => {
                        let result = result.map_err(ControlFailure::Refused);
                        self.report(ProcessEvent::ControlAnswer { tag, result })
                            .await
                    }
                }
            }
            ProcessCommand::Stop => {
                self.close_stdin();
                Ok(())
            }
            // Ending the task as for a hub that is gone kills `claude`'s group.
            ProcessCommand::Kill => Err(HubGone),
        }
    }

    async fn received(&mut self, line: &str) -> Result<(), HubGone> {
        self.raw(Direction::FromClaude, line);
        let mut out = Vec::new();
        let received = self.wire.receive(line, &mut out);
        self.send(out);
        self.take(received).await
    }

    /// A line too long to read, which begins with `start`.
    async fn skipped(&mut self, start: &str) -> Result<(), HubGone> {
        let mut out = Vec::new();
        let received = self.wire.skipped(start, &mut out);
        self.send(out);
        self.take(received).await
    }

    async fn take(&mut self, received: Received) -> Result<(), HubGone> {
        match received {
            Received::Answer { id, result } => self.answered(&id, result).await,
            Received::Message(message) => self.report(ProcessEvent::Message(message)).await,
            Received::Refused { what } => {
                tracing::warn!(what, "refused a request from the agent's process");
                Ok(())
            }
            Received::Unreadable { error } => {
                tracing::warn!(%error, "skipped a line from the agent's process");
                Ok(())
            }
            Received::Ignored => Ok(()),
        }
    }

    /// Routes an answer to one of the daemon's requests. An answer under an id the daemon did not
    /// pick, or whose request expired, goes nowhere.
    async fn answered(
        &mut self,
        id: &RequestId,
        result: Result<Value, String>,
    ) -> Result<(), HubGone> {
        let Some(control) = self.pending.remove(id) else {
            return Ok(());
        };
        self.report(ProcessEvent::ControlAnswer {
            tag: control.tag,
            result: result.map_err(ControlFailure::Refused),
        })
        .await
    }

    /// Fails the control requests past their deadline, has the wire go on without an answer that
    /// did not come, and kills a process past its stop deadline.
    async fn expire(&mut self) -> Result<(), HubGone> {
        let now = Instant::now();
        if self.stop_deadline.is_some_and(|deadline| deadline <= now) {
            self.stop_deadline = None;
            tracing::warn!("claude did not exit after its stdin closed: killing it");
            self.kill_tree();
        }
        if self.wire.deadline().is_some_and(|deadline| deadline <= now) {
            let mut out = Vec::new();
            let received = self.wire.expire(&mut out);
            self.send(out);
            self.take(received).await?;
        }
        let expired: Vec<RequestId> = self
            .pending
            .iter()
            .filter(|(_, control)| control.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(control) = self.pending.remove(&id) {
                let answer = ProcessEvent::ControlAnswer {
                    tag: control.tag,
                    result: Err(ControlFailure::TimedOut),
                };
                self.report(answer).await?;
            }
        }
        Ok(())
    }

    fn next_deadline(&self) -> Option<Instant> {
        let controls = self.pending.values().map(|control| control.deadline);
        controls
            .chain(self.stop_deadline)
            .chain(self.wire.deadline())
            .min()
    }

    fn close_stdin(&mut self) {
        if self.stdin.take().is_some() {
            self.stop_deadline = Some(Instant::now() + STOP_TIMEOUT);
        }
    }

    fn send(&mut self, lines: Vec<Outgoing>) {
        for Outgoing { text, redacted } in lines {
            let text = match text {
                Ok(text) => text,
                Err(error) => {
                    tracing::warn!(%error, "cannot encode a line for the agent's process");
                    continue;
                }
            };
            if self.stdin.is_none() {
                tracing::debug!("dropped a line for the agent's process: its stdin is closed");
                continue;
            }
            match redacted {
                None => self.raw(Direction::ToClaude, &text),
                Some(Ok(redacted)) => self.raw(Direction::ToClaude, &redacted),
                Some(Err(error)) => {
                    tracing::warn!(%error, "cannot encode a redacted line for the log");
                }
            }
            if let Some(stdin) = &self.stdin {
                // When the writer has stopped, the process is ending and reports it.
                let _ = stdin.send(text);
            }
        }
    }

    /// Waits for the process to exit after its stdout closed, killing it if it lingers.
    async fn wait(&mut self) -> Option<ExitStatus> {
        if let Ok(status) = tokio::time::timeout(STOP_TIMEOUT, self.child.wait()).await {
            return status.ok();
        }
        tracing::warn!("claude closed its output but did not exit: killing it");
        self.kill_tree();
        self.child.wait().await.ok()
    }

    async fn report(&mut self, event: ProcessEvent<T>) -> Result<(), HubGone> {
        self.events
            .send((self.wrap)(event))
            .await
            .map_err(|_| HubGone)
    }

    fn raw(&mut self, direction: Direction, line: &str) {
        if let Some(raw_log) = &mut self.raw_log {
            raw_log.append(now(), direction, line);
        }
    }
}

/// Kills `claude` and the rest of its process group: its MCP servers and the commands it started.
/// Does nothing once `claude` is reaped: its pid, which names the group, may then name another
/// process.
#[cfg(unix)]
pub(crate) fn kill_group(child: &mut Child) {
    use rustix::process::{Pid, Signal};

    let group = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    let Some(group) = group else {
        return;
    };
    if let Err(error) = rustix::process::kill_process_group(group, Signal::KILL) {
        tracing::warn!(%error, "cannot kill claude's process group: killing claude alone");
        // An error means the process is already gone, which `wait` reports.
        let _ = child.start_kill();
    }
}

/// Puts `child`, started suspended, in a job of its own, then lets it run. On an error, the
/// child is killed.
#[cfg(windows)]
pub(crate) fn contain(child: &mut Child) -> std::io::Result<Option<Job>> {
    let (Some(process), Some(pid)) = (child.raw_handle(), child.id()) else {
        return Err(std::io::Error::other("claude ended before it ran"));
    };
    job::start_in_job(process, pid).inspect_err(|_| {
        // An error means the process is already gone.
        let _ = child.start_kill();
    })
}

#[cfg(unix)]
fn describe_exit(program: &str, status: Option<ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;

    match status {
        Some(status) => match (status.code(), status.signal()) {
            (Some(0), _) => format!("{program} exited"),
            (Some(code), _) => format!("{program} exited with status {code}"),
            (None, Some(signal)) => format!("{program} was killed by signal {signal}"),
            (None, None) => format!("{program} exited"),
        },
        None => format!("{program} exited, with an unknown status"),
    }
}

/// A Windows process always ends with a code: a killed one ends with the code its killer chose.
#[cfg(windows)]
fn describe_exit(program: &str, status: Option<ExitStatus>) -> String {
    match status.map(|status| status.code()) {
        Some(Some(0) | None) => format!("{program} exited"),
        Some(Some(code)) => format!("{program} exited with status {code}"),
        None => format!("{program} exited, with an unknown status"),
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn write_stdin(mut stdin: ChildStdin, mut lines: mpsc::UnboundedReceiver<String>) {
    use tokio::io::AsyncWriteExt;

    while let Some(line) = lines.recv().await {
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
    // Dropping stdin closes it: `claude` exits after its last turn.
}

async fn read_stderr(stderr: ChildStderr, lines: mpsc::Sender<String>) {
    let mut reader = LineReader::new(BufReader::new(stderr), MAX_STDERR_LINE_BYTES);
    while let Ok(Some(line)) = reader.next().await {
        let text = match line {
            ReadLine::Line(text) => text,
            ReadLine::TooLong { bytes, .. } => format!("[a stderr line of {bytes} bytes]"),
        };
        if lines.send(text).await.is_err() {
            return;
        }
    }
}

fn now() -> Timestamp {
    Timestamp::from_system_time(SystemTime::now()).unwrap_or(Timestamp::from_unix_millis(0))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;

    use claude_protocol::OutputLine;

    use super::*;

    #[test]
    fn exits_are_described() {
        assert_eq!(
            describe_exit("claude", Some(ExitStatus::from_raw(0))),
            "claude exited"
        );
        assert_eq!(
            describe_exit("claude", Some(ExitStatus::from_raw(1 << 8))),
            "claude exited with status 1"
        );
        assert_eq!(
            describe_exit("claude", Some(ExitStatus::from_raw(9))),
            "claude was killed by signal 9"
        );
    }

    async fn next<T>(events: &mut mpsc::Receiver<ProcessEvent<T>>) -> ProcessEvent<T> {
        tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 seconds")
            .expect("the task runs")
    }

    /// A `claude` that is a shell script.
    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    #[tokio::test]
    async fn routes_answers_refuses_what_it_cannot_handle_and_reports_the_exit() {
        // The script answers the daemon's control request, then sends an unknown request, a
        // malformed one, an echoed answer and an init line. It exits with status 3 once it read
        // a refusal for each request, and with 4 otherwise.
        let script = r#"
            read -r first
            echo '{"type":"control_response","response":{"subtype":"success","request_id":"cockpit-1","response":{"commands":[]}}}'
            echo '{"type":"control_request","request_id":"hook-1","request":{"subtype":"hook_callback"}}'
            echo '{"type":"control_request","request_id":"bad-1","request":{"subtype":"can_use_tool"}}'
            echo '{"type":"control_response","response":{"subtype":"success","request_id":"perm-9","response":{}}}'
            echo '{"type":"system","subtype":"init","session_id":"s-1"}'
            read -r refusal_1
            read -r refusal_2
            case "$refusal_1$refusal_2" in
                *'"request_id":"hook-1"'*'"request_id":"bad-1"'*) exit 3 ;;
            esac
            exit 4
        "#;
        let (events_sender, mut events) = mpsc::channel(16);
        let handle: ProcessHandle<u8> = start(
            shell(script),
            Path::new("sh"),
            Wire::Claude(Default::default()),
            None,
            events_sender,
            |event| event,
        )
        .unwrap()
        .run();

        handle.control(HarnessRequest::Open, 7).unwrap();

        let ProcessEvent::ControlAnswer { tag, result } = next(&mut events).await else {
            panic!("expected the answer first");
        };
        assert_eq!(tag, 7);
        assert_eq!(result.unwrap()["commands"], serde_json::json!([]));
        let ProcessEvent::Message(Message::Claude(line)) = next(&mut events).await else {
            panic!("expected a line: the task handles the lines before it");
        };
        let OutputLine::System(_) = *line else {
            panic!("expected the init line: the task handles the lines before it");
        };
        let ProcessEvent::Exited { notice } = next(&mut events).await else {
            panic!("expected the exit");
        };
        assert_eq!(notice, "claude exited with status 3");
        assert_eq!(handle.control(HarnessRequest::Interrupt, 8), Err(8));
    }

    #[tokio::test]
    async fn a_request_left_unanswered_fails_when_the_process_exits() {
        let (events_sender, mut events) = mpsc::channel(16);
        let handle: ProcessHandle<u8> = start(
            shell("read -r line"),
            Path::new("sh"),
            Wire::Claude(Default::default()),
            None,
            events_sender,
            |event| event,
        )
        .unwrap()
        .run();

        handle.control(HarnessRequest::McpStatus, 1).unwrap();

        let ProcessEvent::ControlAnswer { tag, result } = next(&mut events).await else {
            panic!("expected the failed answer");
        };
        assert_eq!((tag, result), (1, Err(ControlFailure::Exited)));
        assert!(matches!(
            next(&mut events).await,
            ProcessEvent::Exited { .. }
        ));
    }

    #[tokio::test]
    async fn stop_closes_stdin() {
        let (events_sender, mut events) = mpsc::channel(16);
        let handle: ProcessHandle<u8> = start(
            shell("while read -r line; do :; done; exit 0"),
            Path::new("sh"),
            Wire::Claude(Default::default()),
            None,
            events_sender,
            |event| event,
        )
        .unwrap()
        .run();

        handle.stop();

        let ProcessEvent::Exited { notice } = next(&mut events).await else {
            panic!("expected the exit");
        };
        assert_eq!(notice, "claude exited");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn kill_ends_a_process_that_ignores_stdin_and_reports_nothing() {
        let (events_sender, mut events) = mpsc::channel(16);
        let handle: ProcessHandle<u8> = start(
            shell("exec sleep 600"),
            Path::new("sh"),
            Wire::Claude(Default::default()),
            None,
            events_sender,
            |event| event,
        )
        .unwrap()
        .run();
        let pid = handle.pid().unwrap().get();

        handle.kill();
        let last = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the task ends within 10 seconds");
        let mut ended = false;
        // Well under the 10 seconds a closed stdin gets before a kill.
        for _ in 0..300 {
            ended = !crate::test_script::runs(pid);
            if ended {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert!(last.is_none(), "no event after a kill");
        assert!(ended, "the process was killed");
    }
}
