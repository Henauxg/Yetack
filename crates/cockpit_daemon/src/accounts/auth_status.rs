//! `claude auth status`: whether Claude Code finds a login for an account, wherever it keeps it:
//! a subscription's in the credentials file or the macOS Keychain, an Anthropic Console account's
//! key in `.claude.json`. The daemon reads only what kind of login it is, never the login.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use cockpit_protocol::LoginKind;
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use crate::accounts::ClaudeEnv;
use crate::process::program::{self, ClaudeProgram};

const AUTH_SUBCOMMAND: &str = "auth";
const STATUS_SUBCOMMAND: &str = "status";
const JSON_FLAG: &str = "--json";
/// `claude auth status` answers in about 0.2 seconds, without the network.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The `authMethod` of a Claude subscription's login.
const SUBSCRIPTION_METHOD: &str = "claude.ai";

/// The login Claude Code finds for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthStatus {
    SignedOut,
    /// A Claude subscription's login, which Claude Code refreshes and rewrites in the credentials
    /// file, or the macOS Keychain.
    Subscription,
    /// Another login, such as an Anthropic Console account's key, which Claude Code keeps in
    /// `.claude.json` or the macOS Keychain.
    Key,
}

impl AuthStatus {
    /// The kind of login it is, `None` without one. A key bills per token, as a Console
    /// account's does.
    pub(crate) fn kind(self) -> Option<LoginKind> {
        match self {
            Self::SignedOut => None,
            Self::Subscription => Some(LoginKind::Subscription),
            Self::Key => Some(LoginKind::Console),
        }
    }
}

/// What the daemon reads of `claude auth status --json`. The answer also names the account's
/// email and organization, which the daemon leaves out.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusAnswer {
    logged_in: bool,
    #[serde(default)]
    auth_method: Option<String>,
}

/// What `claude auth status` says of the login `env` names, run in `folder`. `None` when it does
/// not run, does not answer within [`TIMEOUT`], or answers what the daemon cannot read.
pub(crate) async fn auth_status(
    program: &ClaudeProgram,
    env: &ClaudeEnv,
    folder: Option<&Path>,
) -> Option<AuthStatus> {
    auth_status_within(program, env, folder, TIMEOUT).await
}

async fn auth_status_within(
    program: &ClaudeProgram,
    env: &ClaudeEnv,
    folder: Option<&Path>,
    timeout: Duration,
) -> Option<AuthStatus> {
    let args = [AUTH_SUBCOMMAND, STATUS_SUBCOMMAND, JSON_FLAG].map(OsString::from);
    let mut command = match program::resolved_command(program, &args) {
        Ok(command) => command,
        Err(error) => {
            tracing::debug!(%error, "cannot run claude auth status");
            return None;
        }
    };
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // A Claude command such as a shell script or an npm `claude.cmd` may run `claude` as its
    // child, which a kill of the command alone would leave running.
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        // Replaces the flags `program::resolved_command` set. `contain` resumes the process.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    env.apply(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::debug!(%error, "cannot run claude auth status");
            return None;
        }
    };
    // The job ends every process of the command once it drops, on time or not.
    #[cfg(windows)]
    let _job = match crate::process::contain(&mut child) {
        Ok(job) => job,
        Err(error) => {
            tracing::debug!(%error, "cannot run claude auth status");
            return None;
        }
    };
    let mut stdout = child.stdout.take();
    let mut answer = Vec::new();
    let ran = tokio::time::timeout(timeout, async {
        if let Some(stdout) = &mut stdout {
            stdout.read_to_end(&mut answer).await?;
        }
        child.wait().await
    })
    .await;
    match ran {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            tracing::debug!(%error, "cannot run claude auth status");
            return None;
        }
        Err(_) => {
            // On Windows, the job ends the processes as it drops.
            #[cfg(unix)]
            crate::process::kill_group(&mut child);
            tracing::debug!("claude auth status did not answer in time");
            return None;
        }
    }
    // It exits with 1 when signed out, and still answers.
    status_of(&answer)
}

/// Reads Claude Code's answer in `output`: the last object that starts a line. The Claude command
/// may print its own lines around it, as a shell hook does.
fn status_of(output: &[u8]) -> Option<AuthStatus> {
    let line_starts = std::iter::once(0).chain(
        output
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .map(|(index, _)| index + 1),
    );
    let answer = line_starts
        .rev()
        .find_map(|start| answer_at(output.get(start..)?));
    let Some(answer) = answer else {
        tracing::debug!("cannot read the answer of claude auth status");
        return None;
    };
    Some(if !answer.logged_in {
        AuthStatus::SignedOut
    } else if answer.auth_method.as_deref() == Some(SUBSCRIPTION_METHOD) {
        AuthStatus::Subscription
    } else {
        AuthStatus::Key
    })
}

/// Claude Code's answer, when `from` starts with it.
fn answer_at(from: &[u8]) -> Option<StatusAnswer> {
    if from.first() != Some(&b'{') {
        return None;
    }
    serde_json::Deserializer::from_slice(from)
        .into_iter::<StatusAnswer>()
        .next()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_tells_the_kind_of_login() {
        let signed_out =
            br#"{"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"}"#;
        let subscription = br#"{"loggedIn": true, "authMethod": "claude.ai", "email": "sam@example.com", "subscriptionType": "max"}"#;
        let console = br#"{"loggedIn": true, "authMethod": "api_key", "apiKeySource": "/login managed key", "orgName": "Example"}"#;
        let unnamed = br#"{"loggedIn": true}"#;

        assert_eq!(status_of(signed_out), Some(AuthStatus::SignedOut));
        assert_eq!(status_of(subscription), Some(AuthStatus::Subscription));
        assert_eq!(status_of(console), Some(AuthStatus::Key));
        assert_eq!(status_of(unnamed), Some(AuthStatus::Key));
    }

    /// A Claude command such as `nix develop -c claude` may print its own lines, as a shell hook
    /// does, before and after Claude Code's answer, which is pretty-printed.
    #[test]
    fn the_answer_counts_among_the_lines_of_the_claude_command() {
        let answer = b"Entering the dev shell\n{\n  \"loggedIn\": true,\n  \"authMethod\": \"claude.ai\"\n}\nLeaving the dev shell\n";
        let windows = b"ready\r\n{\r\n  \"loggedIn\": false\r\n}\r\n";

        assert_eq!(status_of(answer), Some(AuthStatus::Subscription));
        assert_eq!(status_of(windows), Some(AuthStatus::SignedOut));
    }

    #[test]
    fn an_answer_the_daemon_cannot_read_tells_nothing() {
        assert_eq!(status_of(b""), None);
        assert_eq!(status_of(b"Not logged in"), None);
        assert_eq!(status_of(br#"{"authMethod": "claude.ai"}"#), None);
    }

    /// A `claude` that answers signed out exits with 1, and its answer still counts.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_signed_out_answer_counts_despite_its_exit_code() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path().join("claude");
        crate::test_script::write_script(
            &claude,
            "#!/bin/sh\n[ \"$1 $2 $3\" = 'auth status --json' ] || exit 2\necho \"{\\\"loggedIn\\\": false, \\\"configDirectory\\\": \\\"$CLAUDE_CONFIG_DIR\\\"}\"\nexit 1\n",
        );
        let program = program::resolve(&program::ClaudeLauncher::Program(claude));
        let env = ClaudeEnv {
            config_dir: Some(temp.path().join(".claude-work")),
            ..ClaudeEnv::for_tests()
        };

        let status = auth_status(&program, &env, Some(temp.path())).await;

        assert_eq!(status, Some(AuthStatus::SignedOut));
    }

    /// A Claude command that hangs, with a process it started, leaves neither behind.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_claude_that_does_not_answer_in_time_leaves_no_process() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path().join("claude");
        let started = temp.path().join("started");
        crate::test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\n[ $# -gt 0 ] || exit 0\nsleep 30 &\necho $! > '{}'\nwait\n",
                started.display()
            ),
        );
        let program = program::resolve(&program::ClaudeLauncher::Program(claude));

        let status = auth_status_within(
            &program,
            &ClaudeEnv::for_tests(),
            None,
            Duration::from_millis(500),
        )
        .await;
        let pid: u32 = std::fs::read_to_string(&started)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut ended = false;
        for _ in 0..300 {
            ended = !crate::test_script::runs(pid);
            if ended {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(status, None);
        assert!(ended, "the process claude started still runs");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_claude_that_does_not_run_tells_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let program = program::resolve(&program::ClaudeLauncher::Program(
            temp.path().join("absent"),
        ));

        let status = auth_status(&program, &ClaudeEnv::for_tests(), None).await;

        assert_eq!(status, None);
    }
}
