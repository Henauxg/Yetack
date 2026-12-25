//! The commands that start and stop a model server.
//!
//! A start command may end once its server runs, and the server may keep the command's output open
//! for good: the exit code and the ready address tell how it went, never the end of the output.

use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fmt, io};

use cockpit_protocol::{
    ClaudeCommandLine, ModelFailure, ModelServerSettings, ProcessId, ReadyAddress,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::time::{self, Instant};

use crate::machine_load;
use crate::model_server::ready_check::{self, Answer};
use crate::model_server::started::{Processes, RunningServer};
#[cfg(windows)]
use crate::process::{self, Job};
use crate::process::{one_off, program};
use crate::store::RecordedProcess;

/// How long a server has to take requests: a large model can take minutes to load.
const START_TIME: Duration = Duration::from_secs(3 * 60);
const POLL: Duration = Duration::from_millis(500);
/// How long a stop command has.
const STOP_COMMAND_TIME: Duration = Duration::from_secs(60);
/// How long the processes have to end by themselves, before they are killed.
#[cfg(unix)]
const TERM_TIME: Duration = Duration::from_secs(5);
/// How long the address may still answer once the server was stopped.
const QUIET_TIME: Duration = Duration::from_secs(10);
/// How much of the end of a command's output is kept.
const KEPT_OUTPUT_BYTES: usize = 16 * 1024;
const READ_CHUNK_BYTES: usize = 4 * 1024;
/// The last lines a failure shows.
const SHOWN_LINES: usize = 12;

/// The end of what a command writes, which tasks read for as long as anything holds its pipes.
#[derive(Default)]
struct OutputTail {
    kept: Arc<Mutex<Vec<u8>>>,
    /// Held by each task that reads.
    reading: Arc<()>,
}

/// How long the last lines of a command that ended may take to come.
const LAST_LINES_TIME: Duration = Duration::from_millis(500);

impl OutputTail {
    fn follow(&self, output: Option<impl AsyncRead + Unpin + Send + 'static>) {
        let Some(mut output) = output else {
            return;
        };
        let kept = Arc::clone(&self.kept);
        let reading = Arc::clone(&self.reading);
        tokio::spawn(async move {
            let mut chunk = vec![0; READ_CHUNK_BYTES];
            while let Ok(read) = output.read(&mut chunk).await
                && read > 0
            {
                // The output is read on whatever becomes of its end: a full pipe stops the server.
                if let Ok(mut kept) = kept.lock() {
                    kept.extend_from_slice(chunk.get(..read).unwrap_or_default());
                    let extra = kept.len().saturating_sub(KEPT_OUTPUT_BYTES);
                    kept.drain(..extra);
                }
            }
            drop(reading);
        });
    }

    /// The last lines, once every reader is done, or soon after when something holds the output
    /// open.
    async fn last_lines(&self) -> String {
        let deadline = Instant::now() + LAST_LINES_TIME;
        while Arc::strong_count(&self.reading) > 1 && Instant::now() < deadline {
            time::sleep(LAST_LINES_TIME / 25).await;
        }
        let text = match self.kept.lock() {
            Ok(kept) => one_off::quoted(&kept),
            Err(_) => return String::new(),
        };
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        let from = lines.len().saturating_sub(SHOWN_LINES);
        lines.get(from..).unwrap_or_default().join("\n")
    }
}

/// The processes of a start command that worked.
pub(crate) struct Launched {
    /// Never waited for while the server runs: on Unix, the id of its process group stays its own
    /// until then.
    child: Child,
    process: Option<RecordedProcess>,
    /// Ends the server with the daemon, whatever ends the daemon.
    #[cfg(windows)]
    job: Option<Job>,
}

impl fmt::Debug for Launched {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Launched")
            .field("process", &self.process)
            .finish_non_exhaustive()
    }
}

impl Launched {
    /// How the start command itself ended, once it did.
    #[cfg(unix)]
    fn exit(&mut self) -> io::Result<Option<ExitStatus>> {
        use std::os::unix::process::ExitStatusExt;

        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};

        let id = self.child.id().and_then(|id| i32::try_from(id).ok());
        let Some(id) = id.and_then(Pid::from_raw) else {
            return Ok(None);
        };
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        let ended = waitid(WaitId::Pid(id), options)?;
        Ok(ended.map(|status| {
            let raw = match (status.exit_status(), status.terminating_signal()) {
                (Some(code), _) => code << 8,
                (None, Some(signal)) => signal,
                (None, None) => 0,
            };
            ExitStatus::from_raw(raw)
        }))
    }

    #[cfg(windows)]
    fn exit(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Ends the start command and every process it started that did not leave its group.
    #[cfg(unix)]
    async fn end(mut self) {
        use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

        let id = self.child.id().and_then(|id| i32::try_from(id).ok());
        let Some(group) = id.and_then(Pid::from_raw) else {
            return;
        };
        // An error means that the group is gone.
        if kill_process_group(group, Signal::TERM).is_err() {
            return;
        }
        let deadline = Instant::now() + TERM_TIME;
        let _ = time::timeout_at(deadline, self.child.wait()).await;
        // The group keeps its id for as long as one of its processes is left.
        while test_kill_process_group(group).is_ok() {
            if Instant::now() >= deadline {
                let _ = kill_process_group(group, Signal::KILL);
                break;
            }
            time::sleep(POLL / 10).await;
        }
        let _ = time::timeout(POLL, self.child.wait()).await;
    }

    #[cfg(windows)]
    async fn end(mut self) {
        let ended = self.job.as_ref().is_some_and(|job| job.terminate().is_ok());
        if !ended {
            // An error means that it is gone.
            let _ = self.child.start_kill();
        }
        let _ = time::timeout(POLL, self.child.wait()).await;
    }
}

/// A server whose start command ran, until its address says that it is ready.
pub(crate) struct Starting {
    launched: Launched,
    tail: OutputTail,
}

impl Starting {
    /// Runs the start command of `settings` in `home`.
    pub(crate) async fn launch(
        settings: &ModelServerSettings,
        home: Option<&Path>,
    ) -> Result<Self, ModelFailure> {
        let tail = OutputTail::default();
        match launch(&settings.start, home, &tail).await {
            Ok(launched) => Ok(Self { launched, tail }),
            Err(error) => Err(ModelFailure {
                reason: format!("Cannot run the start command: {error}"),
                output: String::new(),
            }),
        }
    }

    pub(crate) fn process(&self) -> Option<RecordedProcess> {
        self.launched.process.clone()
    }

    /// Waits for the server. An error says why it does not come.
    pub(crate) async fn ready(&mut self, settings: &ModelServerSettings) -> Result<(), String> {
        let deadline = Instant::now() + START_TIME;
        let mut ended_well = false;
        loop {
            if !ended_well {
                match self.launched.exit() {
                    Ok(Some(status)) if status.success() => ended_well = true,
                    Ok(Some(status)) => return Err(exit_reason(status)),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "cannot tell whether a start command ended");
                    }
                }
            }
            if ready_check::check(&settings.ready_address).await == Answer::Ready {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "The server did not answer at {} within {} minutes",
                    settings.ready_address.as_str(),
                    START_TIME.as_secs() / 60
                ));
            }
            time::sleep(POLL).await;
        }
    }

    pub(crate) fn launched(self) -> Launched {
        self.launched
    }

    /// Ends what the start command left, and says how it failed.
    pub(crate) async fn fail(
        self,
        settings: &ModelServerSettings,
        home: Option<&Path>,
        reason: String,
        stop_output: Output,
    ) -> ModelFailure {
        let output = self.tail.last_lines().await;
        // What the command started may still load, here or on another machine.
        if let Some(command) = &settings.stop {
            run_stop_command(command, home, stop_output).await;
        }
        self.launched.end().await;
        ModelFailure { reason, output }
    }
}

fn exit_reason(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("The start command ended with code {code}"),
        None => "The start command was killed".to_owned(),
    }
}

/// What becomes of a stop command's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    /// For the user, when it fails.
    Kept,
    /// The daemon ends: a pipe it held would break under a command that runs on.
    Dropped,
}

/// Waits for a server that someone else started at the address, and that is not ready yet.
/// Returns `false` when it went away.
pub(crate) async fn wait_until_ready(address: &ReadyAddress) -> Result<bool, ModelFailure> {
    let deadline = Instant::now() + START_TIME;
    loop {
        match ready_check::check(address).await {
            Answer::Ready => return Ok(true),
            Answer::Nothing => return Ok(false),
            Answer::NotReady | Answer::Silent => {}
        }
        if Instant::now() >= deadline {
            return Err(ModelFailure {
                reason: format!(
                    "Something answers at {}, and never said that it is ready. Yetack did not start it",
                    address.place()
                ),
                output: String::new(),
            });
        }
        time::sleep(POLL).await;
    }
}

/// Stops the server: by its stop command, then by ending what its start command left. Then checks
/// that its address went quiet. An error says why it still answers: the server left the processes
/// of its start command, or its stop command failed.
pub(crate) async fn stop(
    running: RunningServer,
    home: Option<&Path>,
    output: Output,
) -> Result<(), StillAnswers> {
    let RunningServer { server, processes } = running;
    let settings = &server.settings;
    let said = match &settings.stop {
        Some(command) => run_stop_command(command, home, output).await,
        None => None,
    };
    match processes {
        Processes::Started(launched) => launched.end().await,
        Processes::Recorded(Some(process)) => {
            let stopping =
                tokio::task::spawn_blocking(move || machine_load::stop_leftovers(&[process]));
            if let Err(error) = stopping.await {
                tracing::warn!(%error, "cannot stop the processes of a model server");
            }
        }
        Processes::Recorded(None) => {}
    }
    let deadline = Instant::now() + QUIET_TIME;
    while ready_check::check(&settings.ready_address).await != Answer::Nothing {
        if Instant::now() >= deadline {
            let place = settings.ready_address.place();
            let reason = match (&settings.stop, said) {
                (None, _) => {
                    format!("It still answers at {place}. Add a stop command that ends it.")
                }
                (Some(_), Some(said)) => {
                    format!("It still answers at {place}. Its stop command failed: {said}")
                }
                (Some(_), None) => {
                    format!("It still answers at {place}, after its stop command.")
                }
            };
            let server = RunningServer {
                server,
                processes: Processes::Recorded(None),
            };
            return Err(StillAnswers {
                server: Box::new(server),
                reason,
            });
        }
        time::sleep(POLL).await;
    }
    Ok(())
}

/// A server that runs on after its stop.
#[derive(Debug)]
pub(crate) struct StillAnswers {
    pub(crate) server: Box<RunningServer>,
    pub(crate) reason: String,
}

/// Runs a stop command. Returns why it failed, `None` when it did not.
///
/// It runs on when nothing waits for it any more, as when the daemon ends meanwhile.
async fn run_stop_command(
    command: &ClaudeCommandLine,
    home: Option<&Path>,
    output: Output,
) -> Option<String> {
    let tail = OutputTail::default();
    let mut child = match prepare(command, home).await.and_then(|mut command| {
        #[cfg(unix)]
        command.process_group(0);
        if output == Output::Dropped {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        command.spawn()
    }) {
        Ok(child) => child,
        Err(error) => return Some(format!("cannot run it: {error}")),
    };
    tail.follow(child.stdout.take());
    tail.follow(child.stderr.take());
    match time::timeout(STOP_COMMAND_TIME, child.wait()).await {
        Ok(Ok(status)) if status.success() => None,
        Ok(Ok(status)) => {
            let code = status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| format!("code {code}"));
            let output = tail.last_lines().await;
            Some(format!("it ended with {code}. {output}").trim().to_owned())
        }
        Ok(Err(error)) => Some(error.to_string()),
        Err(_) => {
            // An error means that it is gone.
            let _ = child.start_kill();
            let seconds = STOP_COMMAND_TIME.as_secs();
            Some(format!("it did not end within {seconds} seconds"))
        }
    }
}

/// The command as the daemon runs it: with no shell and no input, so that a question it asks
/// fails at once.
async fn prepare(command: &ClaudeCommandLine, home: Option<&Path>) -> io::Result<Command> {
    let command = command.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        program::resolved_command(&program::resolve_named(&command), &[])
    });
    let mut command = resolved.await.map_err(io::Error::other)??;
    if let Some(home) = home {
        command.current_dir(home);
    }
    command
        .env_remove(program::NESTED_SESSION_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

async fn launch(
    command: &ClaudeCommandLine,
    home: Option<&Path>,
    tail: &OutputTail,
) -> io::Result<Launched> {
    let mut command = prepare(command, home).await?;
    // A group or a job of its own: the server outlives the agent it was started for.
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        // Replaces the flags `program::resolved_command` set. `contain` resumes the process.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let job = process::contain(&mut child)?;
    tail.follow(child.stdout.take());
    tail.follow(child.stderr.take());
    let process = child
        .id()
        .map(ProcessId::new)
        .and_then(machine_load::record_process);
    Ok(Launched {
        child,
        process,
        #[cfg(windows)]
        job,
    })
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_last_lines_wait_for_a_reader_that_is_behind() {
        let (mut command, output) = tokio::io::duplex(64);
        let tail = OutputTail::default();
        tail.follow(Some(output));

        let (lines, ()) = tokio::join!(tail.last_lines(), async move {
            time::sleep(LAST_LINES_TIME / 10).await;
            command.write_all(b"not enough memory\n").await.unwrap();
        });

        assert_eq!(lines, "not enough memory");
    }

    #[tokio::test(start_paused = true)]
    async fn output_that_stays_open_does_not_hold_the_last_lines() {
        let (mut command, output) = tokio::io::duplex(64);
        let tail = OutputTail::default();
        tail.follow(Some(output));
        command.write_all(b"loading\n").await.unwrap();

        let lines = time::timeout(LAST_LINES_TIME * 10, tail.last_lines()).await;

        assert_eq!(lines.unwrap(), "loading");
    }
}
