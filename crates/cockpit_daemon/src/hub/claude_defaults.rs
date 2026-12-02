//! `claude.defaults`: the model and the effort Claude Code gives a new agent. A `claude` started
//! for that question alone answers `get_settings`, then gets its stdin closed, and is killed if it
//! does not exit. It loads no MCP server and runs no hook, and it starts in a task, as an agent's
//! `claude` does, so the hub never waits on it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use claude_protocol::{ControlRequest, SettingsAnswer};
use cockpit_protocol::{ClaudeDefaults, ClaudeDefaultsParams, ErrorBody, ErrorCode, ResponseBody};
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::{self, Instant};

use crate::accounts::ClaudeEnv;
use crate::blocking::{self, Scope};
use crate::hub::agents::{self, respond};
use crate::hub::input::Reply;
use crate::hub::state::Hub;
use crate::hub::{errors, start};
use crate::process::{
    self, ClaudeCommand, ControlFailure, InterruptedTurn, ProcessEvent, ProcessHandle, UserSetup,
};
use crate::store::{self, ResumeAs};
use crate::transcript::words;

/// The most `claude` processes of `claude.defaults` that run at once, across the daemon.
pub(super) const MAX_PROBES: usize = 4;
/// How long a request has to get its turn, then `claude` to start and answer. `claude` usually
/// answers in 1 to 3 seconds.
const ANSWER_TIME: Duration = Duration::from_secs(15);
/// How long `claude` has to exit once it answered and its stdin closed, before its group is
/// killed. It exits within 0.4 seconds, and a kill could cut its write of the account's
/// `.claude.json`.
const EXIT_TIME: Duration = Duration::from_secs(2);
/// The lines `claude` may write before its answer, such as its `system/init`.
const EVENTS: usize = 16;
/// What the settings file of [`UserSetup::SettingsOnly`] holds.
const NO_HOOKS_SETTINGS: &[u8] = br#"{"disableAllHooks":true}"#;

impl Hub {
    pub(super) fn claude_defaults(&self, params: ClaudeDefaultsParams, reply: Reply) {
        let command = match self.defaults_command(params) {
            Ok(command) => command,
            Err(error) => return respond(reply, Err(error)),
        };
        let home = self.home.clone();
        let probes = Arc::clone(&self.claude_probes);
        let deadline = Instant::now() + ANSWER_TIME;
        tokio::spawn(probe(command, home, deadline, probes, |answer| {
            respond(reply, answer);
        }));
    }

    /// The agent's command line without the choices Claude Code would otherwise default.
    fn defaults_command(&self, params: ClaudeDefaultsParams) -> Result<ClaudeCommand, ErrorBody> {
        if let Some(model) = &params.model {
            agents::check_model(model)?;
        }
        let account = self.account(params.account)?;
        let no_hooks = self.state.no_hooks_settings_file();
        write_no_hooks_settings(&no_hooks)?;
        Ok(ClaudeCommand {
            launcher: self.claude_launcher(),
            folder: params.folder,
            model: params.model,
            mode: None,
            effort: None,
            resume: None,
            resume_as: ResumeAs::Same,
            interrupted_turn: InterruptedTurn::Leave,
            env: ClaudeEnv::new(&account),
            agent_tools: Vec::new(),
            setup: UserSetup::SettingsOnly { no_hooks },
        })
    }
}

/// Writes the settings that turn every hook off at `path`, unless it already holds them. The
/// state folder is the hub's own, so the read and the write cannot wait on a stuck mount.
fn write_no_hooks_settings(path: &Path) -> Result<(), ErrorBody> {
    if std::fs::read(path).is_ok_and(|held| held == NO_HOOKS_SETTINGS) {
        return Ok(());
    }
    store::write_bytes_unsynced(path, NO_HOOKS_SETTINGS)
        .map_err(|error| errors::internal(format!("cannot write {}: {error}", path.display())))
}

/// Kills `claude`'s group when dropped: once it had time to exit, at the deadline, or as the
/// daemon stops.
struct KillOnDrop(ProcessHandle<()>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.0.kill();
    }
}

/// A `claude` that answered, and still runs.
struct Asked {
    defaults: Result<ResponseBody, ErrorBody>,
    process: KillOnDrop,
    events: mpsc::Receiver<ProcessEvent<()>>,
    /// Held until `claude` is gone.
    permit: OwnedSemaphorePermit,
}

/// Waits for one of `probes`, starts `command`'s `claude` in its folder, else in `home`, and
/// gives `answer` what it says of `get_settings`, or an error at `deadline`. Then it lets
/// `claude` exit, and kills its group after [`EXIT_TIME`].
async fn probe(
    command: ClaudeCommand,
    home: Option<PathBuf>,
    deadline: Instant,
    probes: Arc<Semaphore>,
    answer: impl FnOnce(Result<ResponseBody, ErrorBody>),
) {
    let seconds = deadline.saturating_duration_since(Instant::now()).as_secs();
    let asked = match time::timeout_at(deadline, ask(command, home, deadline, probes)).await {
        Ok(Ok(asked)) => asked,
        Ok(Err(error)) => return answer(Err(error)),
        Err(_) => {
            return answer(Err(ErrorBody::new(
                ErrorCode::Timeout,
                format!("claude did not answer within {seconds} seconds"),
            )));
        }
    };
    let Asked {
        defaults,
        process,
        mut events,
        permit,
    } = asked;
    answer(defaults);
    process.0.stop();
    // `Exited` is the last event: the channel closes after it.
    let exited = time::timeout(EXIT_TIME, async { while events.recv().await.is_some() {} }).await;
    if exited.is_err() {
        tracing::debug!("claude did not exit after it said its settings: killing it");
    }
    drop(process);
    drop(permit);
}

async fn ask(
    mut command: ClaudeCommand,
    home: Option<PathBuf>,
    deadline: Instant,
    probes: Arc<Semaphore>,
) -> Result<Asked, ErrorBody> {
    let permit = probes
        .acquire_owned()
        .await
        .map_err(|_| errors::stopping())?;
    let resolved = start::resolve(command.folder.clone()).await;
    command.folder = folder_or_home(resolved, &command.folder, home)?;
    let folder = command.folder.clone();
    let (events, mut received) = mpsc::channel(EVENTS);
    let spawned = blocking::run(deadline, Scope::Folder(&folder), move || {
        process::spawn(&command, None, events, std::convert::identity)
    })
    .await
    .map_err(|error| start::not_answered(&folder, &error))?
    .map_err(|error| ErrorBody::new(ErrorCode::ClaudeFailed, errors::chain(&error)))?;
    let process = KillOnDrop(spawned.run());
    process
        .0
        .control(ControlRequest::GetSettings, ())
        .map_err(|()| exited("claude exited"))?;
    loop {
        match received.recv().await {
            Some(ProcessEvent::ControlAnswer { result, .. }) => {
                return Ok(Asked {
                    defaults: defaults(result),
                    process,
                    events: received,
                    permit,
                });
            }
            Some(ProcessEvent::Line(_)) => {}
            Some(ProcessEvent::Exited { notice }) => return Err(exited(&notice)),
            None => return Err(exited("claude exited")),
        }
    }
}

/// The folder `resolved` names, else `home` when `asked` names no folder. A folder that did not
/// answer stays an error: the home folder's defaults may not be its own.
fn folder_or_home(
    resolved: Result<PathBuf, ErrorBody>,
    asked: &Path,
    home: Option<PathBuf>,
) -> Result<PathBuf, ErrorBody> {
    match resolved {
        Ok(folder) => Ok(folder),
        Err(error) if !matches!(error.code, ErrorCode::NotFound | ErrorCode::InvalidRequest) => {
            Err(error)
        }
        Err(_) => home.ok_or_else(|| {
            errors::invalid(format!(
                "{} names no folder, and the daemon has no home folder",
                asked.display()
            ))
        }),
    }
}

fn defaults(result: Result<Value, ControlFailure>) -> Result<ResponseBody, ErrorBody> {
    let body = result.map_err(|failure| match failure {
        ControlFailure::Refused(message) => ErrorBody::new(ErrorCode::ClaudeFailed, message),
        ControlFailure::TimedOut => ErrorBody::new(
            ErrorCode::Timeout,
            "claude did not answer in time".to_owned(),
        ),
        ControlFailure::Exited => exited("claude exited"),
    })?;
    let answer = SettingsAnswer::try_from(&body)
        .map_err(|error| ErrorBody::new(ErrorCode::ClaudeFailed, error.to_string()))?;
    let effort = answer.applied.effort.as_deref();
    Ok(ResponseBody::ClaudeDefaults(ClaudeDefaults {
        model: answer.applied.model,
        effort: effort.and_then(words::effort_from_word),
    }))
}

fn exited(notice: &str) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::ClaudeFailed,
        format!("{notice} before it said its settings"),
    )
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Effort;

    use super::*;
    #[cfg(target_os = "linux")]
    use crate::process::program::ClaudeLauncher;

    #[test]
    fn the_answer_gives_the_model_and_the_level_it_knows() {
        let answer = |effort: &str| {
            let body = serde_json::json!({
                "effective": {},
                "applied": {"model": "claude-opus-5-5", "effort": effort},
            });
            defaults(Ok(body)).unwrap()
        };

        assert_eq!(
            answer("high"),
            ResponseBody::ClaudeDefaults(ClaudeDefaults {
                model: Some("claude-opus-5-5".to_owned()),
                effort: Some(Effort::High),
            })
        );
        assert_eq!(
            answer("ultra"),
            ResponseBody::ClaudeDefaults(ClaudeDefaults {
                model: Some("claude-opus-5-5".to_owned()),
                effort: None,
            })
        );
    }

    #[test]
    fn the_settings_without_hooks_are_written_when_missing_or_different() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("no-hooks-settings.json");

        write_no_hooks_settings(&path).unwrap();
        let written = std::fs::read(&path).unwrap();
        std::fs::write(&path, "{}").unwrap();
        write_no_hooks_settings(&path).unwrap();
        let rewritten = std::fs::read(&path).unwrap();

        assert_eq!(written, br#"{"disableAllHooks":true}"#);
        assert_eq!(rewritten, written);
    }

    #[test]
    fn only_a_path_that_names_no_folder_falls_back_to_home() {
        let asked = Path::new("/srv/projects/shop");
        let home = || Some(PathBuf::from("/home/someone"));
        let failed = |code| Err(ErrorBody::new(code, "failed".to_owned()));

        let missing = folder_or_home(failed(ErrorCode::NotFound), asked, home());
        let not_a_folder = folder_or_home(failed(ErrorCode::InvalidRequest), asked, home());
        let stuck = folder_or_home(failed(ErrorCode::Timeout), asked, home());
        let homeless = folder_or_home(failed(ErrorCode::NotFound), asked, None);

        assert_eq!(missing, Ok(PathBuf::from("/home/someone")));
        assert_eq!(not_a_folder, Ok(PathBuf::from("/home/someone")));
        assert_eq!(stuck.unwrap_err().code, ErrorCode::Timeout);
        assert_eq!(homeless.unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn a_refused_request_is_claudes_failure() {
        let refused = defaults(Err(ControlFailure::Refused("no settings".to_owned())));

        assert_eq!(
            refused,
            Err(ErrorBody::new(
                ErrorCode::ClaudeFailed,
                "no settings".to_owned()
            ))
        );
    }

    /// The answer of the `claude` that [`claude_script`] writes.
    #[cfg(target_os = "linux")]
    const SCRIPT_ANSWER: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"cockpit-1","response":{"effective":{},"applied":{"model":"claude-opus-5-5","effort":"high"}}}}"#;

    /// A `claude` in `folder` that writes its pid to `claude.pid`, runs `answer`, then `after`.
    #[cfg(target_os = "linux")]
    fn claude_script(folder: &Path, answer: &str, after: &str) -> ClaudeCommand {
        let claude = folder.join("claude");
        // `write_script` runs it once without arguments.
        crate::test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\n[ $# -gt 0 ] || exit 0\necho $$ > claude.pid\n{answer}\n{after}\n"
            ),
        );
        ClaudeCommand {
            launcher: ClaudeLauncher::Program(claude),
            folder: folder.to_owned(),
            model: None,
            mode: None,
            effort: None,
            resume: None,
            resume_as: ResumeAs::Same,
            interrupted_turn: InterruptedTurn::Leave,
            env: ClaudeEnv::for_tests(),
            agent_tools: Vec::new(),
            setup: UserSetup::SettingsOnly {
                no_hooks: folder.join("no-hooks.json"),
            },
        }
    }

    /// Reads the request, then answers it.
    #[cfg(target_os = "linux")]
    fn answers() -> String {
        format!("read request\necho '{SCRIPT_ANSWER}'")
    }

    #[cfg(target_os = "linux")]
    fn written_pid(file: &Path) -> Option<u32> {
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    }

    /// Whether `pid` ends within 3 seconds, well under the 10 seconds a closed stdin gives
    /// `claude` before a kill.
    #[cfg(target_os = "linux")]
    async fn ends(pid: u32) -> bool {
        for _ in 0..300 {
            if !crate::test_script::runs(pid) {
                return true;
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[cfg(target_os = "linux")]
    fn probes() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(MAX_PROBES))
    }

    /// A `claude` that never answers, in a folder that does not exist: it runs in the home folder,
    /// and is killed at the deadline.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_claude_that_does_not_answer_is_killed_at_the_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let command = ClaudeCommand {
            folder: temp.path().join("gone"),
            ..claude_script(temp.path(), "", "exec sleep 600")
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        let (sender, answered) = tokio::sync::oneshot::channel();

        probe(command, Some(home.clone()), deadline, probes(), |answer| {
            let _ = sender.send(answer);
        })
        .await;
        let pid = written_pid(&home.join("claude.pid")).expect("claude ran in the home folder");

        assert_eq!(
            answered.await.unwrap().unwrap_err().code,
            ErrorCode::Timeout
        );
        assert!(ends(pid).await, "the silent claude was killed");
    }

    /// The answer goes out at once. `claude` then has its stdin closed, and exits on its own.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_answered_claude_exits_on_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let after = "while read line; do :; done\necho clean > ended";
        let command = claude_script(temp.path(), &answers(), after);
        let deadline = Instant::now() + Duration::from_secs(10);
        let (sender, answered) = tokio::sync::oneshot::channel();

        probe(command, None, deadline, probes(), |answer| {
            let _ = sender.send(answer);
        })
        .await;

        assert_eq!(
            answered.await.unwrap(),
            Ok(ResponseBody::ClaudeDefaults(ClaudeDefaults {
                model: Some("claude-opus-5-5".to_owned()),
                effort: Some(Effort::High),
            }))
        );
        assert!(
            temp.path().join("ended").exists(),
            "claude was not killed before it ended"
        );
    }

    /// A `claude` that stays once its stdin closed is killed after [`EXIT_TIME`], and its answer
    /// does not wait for that.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_answered_claude_that_stays_is_killed() {
        let temp = tempfile::tempdir().unwrap();
        let command = claude_script(temp.path(), &answers(), "exec sleep 600");
        let deadline = Instant::now() + Duration::from_secs(10);
        let (sender, answered) = tokio::sync::oneshot::channel();

        let probing = tokio::spawn(probe(command, None, deadline, probes(), |answer| {
            let _ = sender.send(answer);
        }));
        let answer = time::timeout(EXIT_TIME / 2, answered).await;
        let pid = written_pid(&temp.path().join("claude.pid")).expect("claude ran");
        let running_after_the_answer = crate::test_script::runs(pid);
        probing.await.unwrap();

        assert!(answer.is_ok(), "the answer went out before the kill");
        assert!(running_after_the_answer, "claude had time to exit");
        assert!(ends(pid).await, "the staying claude was killed");
    }

    /// While [`MAX_PROBES`] run, another request waits, and gives up at its deadline without
    /// starting `claude`.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_request_waits_while_the_most_probes_run() {
        let temp = tempfile::tempdir().unwrap();
        let command = claude_script(temp.path(), &answers(), "exit 0");
        let probes = probes();
        let mut running = Vec::new();
        for _ in 0..MAX_PROBES {
            running.push(Arc::clone(&probes).acquire_owned().await.unwrap());
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        let (sender, answered) = tokio::sync::oneshot::channel();

        probe(command, None, deadline, probes, |answer| {
            let _ = sender.send(answer);
        })
        .await;

        assert_eq!(
            answered.await.unwrap().unwrap_err().code,
            ErrorCode::Timeout
        );
        assert!(
            !temp.path().join("claude.pid").exists(),
            "no claude started beyond the most"
        );
    }
}
