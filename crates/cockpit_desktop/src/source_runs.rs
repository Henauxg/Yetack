//! Runs the commands of the machine sources on this computer: each source's list command every
//! minute and when asked, and a machine's start and stop commands. See
//! `cockpit_app::state::machine_sources` for what the app does with a list.

use std::process::Stdio;
use std::time::{Duration, Instant};

use cockpit_app::machine_config::MachineSourceConfig;
use cockpit_app::state::AppState;
use cockpit_app::state::machine_sources::{
    self, FailReason, ListFailure, ListedMachine, SourceState,
};
use dioxus::prelude::*;
use tokio::io::AsyncRead;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

/// How often a source's list command runs.
pub const LIST_EVERY: Duration = Duration::from_secs(60);
/// The least time between two runs of a list command that a refresh asked for: a machine whose
/// session tries again every few seconds asks each time.
const LIST_GAP: Duration = Duration::from_secs(10);
/// How long a list command may run before the app stops it.
const COMMAND_LIMIT: Duration = Duration::from_secs(30);
/// A start or stop command waits for the cloud to boot or stop the machine, which takes longer.
const POWER_LIMIT: Duration = Duration::from_secs(300);
/// How much of a command's output, and of its error output, the app keeps.
const OUTPUT_LIMIT: usize = 1024 * 1024;
/// How the messages name a source's start command.
const START_COMMAND: &str = "start command";
/// How the messages name a source's stop command.
const STOP_COMMAND: &str = "stop command";

/// What a source's runner hands the router: the machines of a list that worked, and the config
/// that listed them, so that the router drops a list from before an edit of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub config: MachineSourceConfig,
    pub machines: Vec<ListedMachine>,
}

/// What a shell command printed, and how it ended.
struct Ran {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs `command` in this computer's shell, with no stdin, for at most `limit`. Past the limit,
/// the command ends with the processes it started, on Unix: a list command that hangs on a dead
/// network would otherwise leave one more of them every minute. Each output keeps its first
/// `OUTPUT_LIMIT` bytes, and the rest is read and dropped, so the command never waits on a full
/// pipe.
async fn run_shell(command: &str, limit: Duration) -> Result<Ran, FailReason> {
    let mut shell = shell(command);
    shell
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    shell.process_group(0);
    let mut child = shell
        .spawn()
        .map_err(|error| FailReason::NotStarted(error.to_string()))?;
    let group = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let ran = async {
        let (stdout, stderr) = tokio::join!(read_kept(stdout), read_kept(stderr));
        let status = child.wait().await;
        (status, stdout, stderr)
    };
    let Ok((status, stdout, stderr)) = tokio::time::timeout(limit, ran).await else {
        kill_group(group);
        return Err(FailReason::TimedOut);
    };
    let status = status.map_err(|error| FailReason::NotStarted(error.to_string()))?;
    Ok(Ran {
        status: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Reads `output` to its end, and keeps its first `OUTPUT_LIMIT` bytes.
async fn read_kept(output: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    use tokio::io::AsyncReadExt;

    let Some(mut output) = output else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        match output.read(&mut chunk).await {
            Ok(0) | Err(_) => return kept,
            Ok(read) => {
                let room = OUTPUT_LIMIT.saturating_sub(kept.len());
                kept.extend_from_slice(chunk.get(..read.min(room)).unwrap_or_default());
            }
        }
    }
}

/// Ends the command's process group: `sh` and what it started.
#[cfg(unix)]
fn kill_group(group: Option<u32>) {
    use rustix::process::{Pid, Signal};

    let group = group
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    if let Some(group) = group {
        // An error means the group is already gone.
        let _ = rustix::process::kill_process_group(group, Signal::KILL);
    }
}

/// On Windows, `kill_on_drop` ends `cmd` alone.
#[cfg(windows)]
fn kill_group(_group: Option<u32>) {}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.args(["-c", command]);
    shell
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    // A GUI program's child would open a console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut shell = Command::new("cmd");
    shell.arg("/C").raw_arg(command);
    shell.creation_flags(CREATE_NO_WINDOW);
    shell
}

/// Runs a source's list command once: the machines it lists, or why it gave none.
pub async fn list(config: &MachineSourceConfig) -> Result<Vec<ListedMachine>, ListFailure> {
    let failure = |reason, output: &str| ListFailure {
        at: Instant::now(),
        reason,
        output: machine_sources::output_tail(output),
    };
    let ran = run_shell(&config.list, COMMAND_LIMIT)
        .await
        .map_err(|reason| failure(reason, ""))?;
    let shown = if ran.stderr.trim().is_empty() {
        &ran.stdout
    } else {
        &ran.stderr
    };
    if ran.status != Some(0) {
        return Err(failure(FailReason::Exited(ran.status), shown));
    }
    machine_sources::parse_list(&ran.stdout)
        .map_err(|error| failure(FailReason::NotAList(error), shown))
}

/// Runs `config`'s list command now, then every `LIST_EVERY` or when `refresh` asks, and hands
/// each list that worked to `listed`. It ends when either channel closes. An edit of the source
/// starts another runner: this one then writes nothing more into the source's state.
pub async fn follow_source(
    mut state: Signal<AppState>,
    config: MachineSourceConfig,
    mut refresh: mpsc::UnboundedReceiver<()>,
    listed: mpsc::UnboundedSender<Listed>,
) {
    loop {
        set_listing(&mut state, &config, true);
        let result = list(&config).await;
        let ran = Instant::now();
        {
            let mut state = state.write();
            if let Some(source) = source_mut(&mut state, &config) {
                source.listing = false;
                match &result {
                    Ok(_) => {
                        source.listed_at = Some(Instant::now());
                        source.failure = None;
                    }
                    Err(failure) => source.failure = Some(failure.clone()),
                }
            }
        }
        if let Ok(machines) = result {
            let list = Listed {
                config: config.clone(),
                machines,
            };
            if listed.send(list).is_err() {
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(LIST_EVERY) => {}
            asked = refresh.recv() => {
                if asked.is_none() {
                    return;
                }
                // The card shows the run from the click on, through the gap.
                set_listing(&mut state, &config, true);
                tokio::time::sleep_until((ran + LIST_GAP).into()).await;
                // Several asks meanwhile make one run, and an edit or a removal meanwhile none.
                loop {
                    match refresh.try_recv() {
                        Ok(()) => {}
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
            }
        }
    }
}

fn set_listing(state: &mut Signal<AppState>, config: &MachineSourceConfig, listing: bool) {
    if let Some(found) = source_mut(&mut state.write(), config) {
        found.listing = listing;
    }
}

/// The source, while it still has `config`.
fn source_mut<'state>(
    state: &'state mut AppState,
    config: &MachineSourceConfig,
) -> Option<&'state mut SourceState> {
    state
        .machines
        .sources
        .iter_mut()
        .find(|source| source.config == *config)
}

/// Runs `command`, a source's start command for one machine. Returns the error to show, with the
/// command's output, when it fails.
pub async fn start(command: &str) -> Result<(), String> {
    run_on_machine(command, START_COMMAND).await
}

/// Runs `command`, a source's stop command for one machine, as [`start`] runs a start command.
pub async fn stop(command: &str) -> Result<(), String> {
    run_on_machine(command, STOP_COMMAND).await
}

/// Runs a start or stop command, which `what` names in the error.
async fn run_on_machine(command: &str, what: &str) -> Result<(), String> {
    match run_shell(command, POWER_LIMIT).await {
        Ok(ran) if ran.status == Some(0) => Ok(()),
        Ok(ran) => {
            let shown = if ran.stderr.trim().is_empty() {
                ran.stdout
            } else {
                ran.stderr
            };
            Err(format!(
                "{}\n{}",
                FailReason::Exited(ran.status).sentence(what),
                machine_sources::output_tail(&shown)
            ))
        }
        Err(reason) => Err(reason.sentence(what)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::BTreeMap;

    use cockpit_app::machine_config::{InstallChoice, UpdateChoice};

    use super::*;

    fn source(list: &str) -> MachineSourceConfig {
        MachineSourceConfig {
            name: "Lab".to_owned(),
            list: list.to_owned(),
            host: None,
            start: None,
            stop: None,
            remote_command: None,
            install: InstallChoice::Ask,
            update: UpdateChoice::Ask,
            claude_command: None,
            default_folder: None,
            ssh_environment: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn a_command_past_its_limit_ends_with_the_processes_it_started() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("pid");
        let command = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());

        let ran = run_shell(&command, Duration::from_millis(500)).await;
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        let mut alive = true;
        for _ in 0..50 {
            alive = rustix::process::test_kill_process(pid).is_ok();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert!(matches!(ran, Err(FailReason::TimedOut)));
        assert!(!alive, "the background sleep outlived its command");
    }

    #[tokio::test]
    async fn a_command_keeps_the_start_of_a_long_output_and_ends() {
        let ran = run_shell("yes | head -c 3000000", COMMAND_LIMIT)
            .await
            .unwrap();

        assert_eq!(ran.status, Some(0));
        assert_eq!(ran.stdout.len(), OUTPUT_LIMIT);
    }

    #[tokio::test]
    async fn a_list_reads_the_commands_output_and_a_failure_keeps_its_error_output() {
        let listed = list(&source(r#"printf '[{"name": "a1"}]'"#)).await.unwrap();
        let failed = list(&source("echo 'not logged in' >&2; exit 3"))
            .await
            .unwrap_err();
        let not_json = list(&source("echo hello")).await.unwrap_err();

        assert_eq!(listed.len(), 1);
        assert_eq!(failed.reason, FailReason::Exited(Some(3)));
        assert_eq!(failed.output, "not logged in");
        assert!(matches!(not_json.reason, FailReason::NotAList(_)));
        assert_eq!(not_json.output, "hello");
    }

    #[tokio::test]
    async fn a_failed_stop_command_says_so_with_its_output() {
        let stopped = stop("true").await;
        let failed = stop("echo 'not logged in' >&2; exit 1").await;

        assert_eq!(stopped, Ok(()));
        assert_eq!(
            failed,
            Err("The stop command failed with exit code 1.\nnot logged in".to_owned())
        );
    }
}
