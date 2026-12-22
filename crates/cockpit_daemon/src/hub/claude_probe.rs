//! A `claude` started for one control request alone, as `claude.defaults` and
//! `profiles.refresh_usage` start one. It loads no MCP server and runs no hook, and it starts in
//! a task, as an agent's `claude` does, so the hub never waits on it. Once it answers, its stdin
//! closes, and it is killed if it does not exit.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cockpit_protocol::{ErrorBody, ErrorCode, ProfileId};
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::{self, Instant};

use crate::blocking::{self, Scope};
use crate::harness::HarnessRequest;
use crate::harness::claude::{self, ClaudeCommand, InterruptedTurn, UserSetup};
use crate::hub::state::Hub;
use crate::hub::{errors, start};
use crate::process::{ControlFailure, ProcessEvent, ProcessHandle};
use crate::profiles::ClaudeEnv;
use crate::store::{self, ResumeAs};

/// The most processes started for one question that run at once, across the daemon: these, and the
/// `codex` ones that read a profile's models or plan usage.
pub(super) const MAX_PROBES: usize = 4;
/// How long a request has to get its turn, then `claude` to start and answer. `claude` usually
/// answers in 1 to 3 seconds.
const ANSWER_TIME: Duration = Duration::from_secs(15);
/// How long `claude` has to exit once it answered and its stdin closed, before its group is
/// killed. It exits within 0.4 seconds, and a kill could cut its write of the profile's
/// `.claude.json`.
const EXIT_TIME: Duration = Duration::from_secs(2);
/// The lines `claude` may write before its answer, such as its `system/init`.
const EVENTS: usize = 16;
/// What the settings file of [`UserSetup::SettingsOnly`] holds.
const NO_HOOKS_SETTINGS: &[u8] = br#"{"disableAllHooks":true}"#;

/// A `claude` to start for one question, once one of the hub's probes is free.
pub(super) struct ClaudeProbe {
    command: ClaudeCommand,
    /// Where `claude` runs when the command's folder names none.
    home: Option<PathBuf>,
    deadline: Instant,
    probes: Arc<Semaphore>,
}

impl Hub {
    /// A `claude` of `profile` in `folder`, on `model` or the default one, with none of the
    /// choices Claude Code would otherwise default. Its time counts from now.
    pub(super) fn probe(
        &self,
        profile: ProfileId,
        folder: PathBuf,
        model: Option<String>,
    ) -> Result<ClaudeProbe, ErrorBody> {
        // A `claude` would write its own files in the folder of another harness.
        let profile = self.claude_profile(profile)?;
        let no_hooks = self.state.no_hooks_settings_file();
        write_no_hooks_settings(&no_hooks)?;
        let command = ClaudeCommand {
            launcher: self.claude_launcher(),
            folder,
            model,
            mode: None,
            effort: None,
            resume: None,
            resume_as: ResumeAs::Same,
            interrupted_turn: InterruptedTurn::Leave,
            env: ClaudeEnv::new(&profile),
            agent_tools: Vec::new(),
            setup: UserSetup::SettingsOnly { no_hooks },
        };
        Ok(ClaudeProbe {
            command,
            home: self.home.clone(),
            deadline: Instant::now() + ANSWER_TIME,
            probes: Arc::clone(&self.harness_probes),
        })
    }
}

impl ClaudeProbe {
    /// Waits for a free probe, starts `claude` in the command's folder, else in the home folder,
    /// sends it `request`, and gives `answer` what `read` makes of the answer, or an error at the
    /// deadline. Then it lets `claude` exit, and kills its group after [`EXIT_TIME`].
    pub(super) async fn ask<T, Answered>(
        self,
        request: HarnessRequest,
        read: impl FnOnce(Value) -> Result<T, ErrorBody>,
        answer: impl FnOnce(Result<T, ErrorBody>) -> Answered,
    ) where
        Answered: Future<Output = ()>,
    {
        let deadline = self.deadline;
        let seconds = deadline.saturating_duration_since(Instant::now()).as_secs();
        let asked = match time::timeout_at(deadline, self.start(request)).await {
            Ok(Ok(asked)) => asked,
            Ok(Err(error)) => return answer(Err(error)).await,
            Err(_) => {
                return answer(Err(ErrorBody::new(
                    ErrorCode::Timeout,
                    format!("claude did not answer within {seconds} seconds"),
                )))
                .await;
            }
        };
        let Asked {
            result,
            process,
            mut events,
            permit,
        } = asked;
        answer(result.map_err(failed).and_then(read)).await;
        process.0.stop();
        // `Exited` is the last event: the channel closes after it.
        let exited =
            time::timeout(EXIT_TIME, async { while events.recv().await.is_some() {} }).await;
        if exited.is_err() {
            tracing::debug!("claude did not exit after it answered: killing it");
        }
        drop(process);
        drop(permit);
    }

    async fn start(self, request: HarnessRequest) -> Result<Asked, ErrorBody> {
        let Self {
            mut command,
            home,
            deadline,
            probes,
        } = self;
        let permit = probes
            .acquire_owned()
            .await
            .map_err(|_| errors::stopping())?;
        let resolved = start::resolve(command.folder.clone()).await;
        command.folder = folder_or_home(resolved, &command.folder, home)?;
        let folder = command.folder.clone();
        let (events, mut received) = mpsc::channel(EVENTS);
        let spawned = blocking::run(deadline, Scope::Folder(&folder), move || {
            claude::spawn(&command, None, events, std::convert::identity)
        })
        .await
        .map_err(|error| start::not_answered(&folder, &error))?
        .map_err(|error| ErrorBody::new(ErrorCode::HarnessFailed, errors::chain(&error)))?;
        let process = KillOnDrop(spawned.run());
        process
            .0
            .control(request, ())
            .map_err(|()| exited("claude exited"))?;
        loop {
            match received.recv().await {
                Some(ProcessEvent::ControlAnswer { result, .. }) => {
                    return Ok(Asked {
                        result,
                        process,
                        events: received,
                        permit,
                    });
                }
                Some(ProcessEvent::Message(_)) => {}
                Some(ProcessEvent::Exited { notice }) => return Err(exited(&notice)),
                None => return Err(exited("claude exited")),
            }
        }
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
    result: Result<Value, ControlFailure>,
    process: KillOnDrop,
    events: mpsc::Receiver<ProcessEvent<()>>,
    /// Held until `claude` is gone.
    permit: OwnedSemaphorePermit,
}

/// The folder `resolved` names, else `home` when `asked` names no folder. A folder that did not
/// answer stays an error: the home folder's answer may not be its own.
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

fn failed(failure: ControlFailure) -> ErrorBody {
    match failure {
        ControlFailure::Refused(message) => ErrorBody::new(ErrorCode::HarnessFailed, message),
        ControlFailure::TimedOut => ErrorBody::new(
            ErrorCode::Timeout,
            "claude did not answer in time".to_owned(),
        ),
        ControlFailure::Exited => exited("claude exited"),
    }
}

fn exited(notice: &str) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::HarnessFailed,
        format!("{notice} before it answered"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::process::program::ClaudeLauncher;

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
        assert_eq!(
            failed(ControlFailure::Refused("unknown request".to_owned())),
            ErrorBody::new(ErrorCode::HarnessFailed, "unknown request".to_owned())
        );
        assert_eq!(failed(ControlFailure::TimedOut).code, ErrorCode::Timeout);
    }

    /// The answer of the `claude` that [`claude_script`] writes.
    #[cfg(target_os = "linux")]
    const SCRIPT_ANSWER: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"cockpit-1","response":{"answer":"yes"}}}"#;

    /// A probe of a `claude` in `folder` that writes its pid to `claude.pid`, runs `answer`, then
    /// `after`, with `time` to answer.
    #[cfg(target_os = "linux")]
    fn claude_script(folder: &Path, answer: &str, after: &str, time: Duration) -> ClaudeProbe {
        let claude = folder.join("claude");
        // `write_script` runs it once without arguments.
        crate::test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\n[ $# -gt 0 ] || exit 0\necho $$ > claude.pid\n{answer}\n{after}\n"
            ),
        );
        let command = ClaudeCommand {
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
        };
        ClaudeProbe {
            command,
            home: None,
            deadline: Instant::now() + time,
            probes: Arc::new(Semaphore::new(MAX_PROBES)),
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

    /// Asks the probe, and gives what the answer read as, the `answer` field of its body.
    #[cfg(target_os = "linux")]
    async fn ask(probe: ClaudeProbe) -> Result<String, ErrorBody> {
        let (sender, answered) = tokio::sync::oneshot::channel();
        probe
            .ask(
                HarnessRequest::AppliedSettings,
                |body| Ok(body["answer"].as_str().unwrap_or_default().to_owned()),
                |answer| async move {
                    let _ = sender.send(answer);
                },
            )
            .await;
        answered.await.unwrap()
    }

    /// A `claude` that never answers, in a folder that does not exist: it runs in the home folder,
    /// and is killed at the deadline.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_claude_that_does_not_answer_is_killed_at_the_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut probe = claude_script(
            temp.path(),
            "",
            "exec sleep 600",
            Duration::from_millis(500),
        );
        probe.command.folder = temp.path().join("gone");
        probe.home = Some(home.clone());

        let answer = ask(probe).await;
        let pid = written_pid(&home.join("claude.pid")).expect("claude ran in the home folder");

        assert_eq!(answer.unwrap_err().code, ErrorCode::Timeout);
        assert!(ends(pid).await, "the silent claude was killed");
    }

    /// The answer goes out at once. `claude` then has its stdin closed, and exits on its own.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_answered_claude_exits_on_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let after = "while read line; do :; done\necho clean > ended";
        let probe = claude_script(temp.path(), &answers(), after, Duration::from_secs(10));

        let answer = ask(probe).await;

        assert_eq!(answer, Ok("yes".to_owned()));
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
        let probe = claude_script(
            temp.path(),
            &answers(),
            "exec sleep 600",
            Duration::from_secs(10),
        );
        let (sender, answered) = tokio::sync::oneshot::channel();

        let probing =
            tokio::spawn(
                probe.ask(HarnessRequest::AppliedSettings, Ok, |answer| async move {
                    let _ = sender.send(answer);
                }),
            );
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
        let probe = claude_script(
            temp.path(),
            &answers(),
            "exit 0",
            Duration::from_millis(500),
        );
        let mut running = Vec::new();
        for _ in 0..MAX_PROBES {
            running.push(Arc::clone(&probe.probes).acquire_owned().await.unwrap());
        }

        let answer = ask(probe).await;

        assert_eq!(answer.unwrap_err().code, ErrorCode::Timeout);
        assert!(
            !temp.path().join("claude.pid").exists(),
            "no claude started beyond the most"
        );
    }
}
