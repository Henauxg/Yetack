//! The Claude Code on the machine: the version `claude --version` gives, and `claude update`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use cockpit_protocol::HarnessVersion;

use crate::process::one_off::{self, OneOff, OneOffError};
use crate::process::program::{self, ClaudeLauncher};
use crate::profiles::ClaudeEnv;

const VERSION_FLAG: &str = "--version";
const UPDATE_SUBCOMMAND: &str = "update";
/// What `claude --version` writes after the version: "2.1.319 (Claude Code)".
const PRODUCT_NAME: &str = "(Claude Code)";
/// `claude --version` answers in well under a second, or in a few on a cold disk.
const VERSION_TIME: Duration = Duration::from_secs(20);
/// `claude update` downloads some 100 MB.
const UPDATE_TIME: Duration = Duration::from_secs(15 * 60);

/// How the daemon runs `claude` for a command of its own: as an agent's, in the home folder.
#[derive(Debug, Clone)]
pub(crate) struct Installed {
    pub(crate) launcher: ClaudeLauncher,
    pub(crate) env: ClaudeEnv,
    pub(crate) home: Option<PathBuf>,
}

impl Installed {
    /// The version the program has, or why it gives none.
    pub(crate) async fn version(&self) -> Result<HarnessVersion, String> {
        let ran = self
            .run(VERSION_FLAG, VERSION_TIME)
            .await
            .map_err(|error| format!("claude {VERSION_FLAG} failed: {error}"))?;
        version_in(&ran.stdout)
            .ok_or_else(|| format!("claude {VERSION_FLAG} gives no version: {}", ran.said()))
    }

    /// Runs `claude update`, and returns what it wrote, or why it failed.
    pub(crate) async fn update(&self) -> Result<String, String> {
        self.update_within(UPDATE_TIME).await
    }

    async fn update_within(&self, limit: Duration) -> Result<String, String> {
        let ran = self.run(UPDATE_SUBCOMMAND, limit).await;
        match ran {
            Ok(ran) if ran.success => Ok(ran.said()),
            Ok(ran) => Err(format!("claude {UPDATE_SUBCOMMAND} failed: {}", ran.said())),
            Err(error) => Err(format!("claude {UPDATE_SUBCOMMAND} failed: {error}")),
        }
    }

    async fn run(&self, argument: &str, limit: Duration) -> Result<OneOff, OneOffError> {
        let launcher = self.launcher.clone();
        let program = tokio::task::spawn_blocking(move || program::resolve(&launcher))
            .await
            .map_err(std::io::Error::other)?;
        let args = [OsString::from(argument)];
        one_off::run(&program, &self.env, self.home.as_deref(), &args, limit).await
    }
}

/// The version of the last line that reads "2.1.319 (Claude Code)": the Claude command may print
/// its own lines around it, as a shell hook does.
fn version_in(output: &[u8]) -> Option<HarnessVersion> {
    let text = String::from_utf8_lossy(output);
    text.lines().rev().find_map(|line| {
        let version = line.trim().strip_suffix(PRODUCT_NAME)?.trim_end();
        let is_version = version.starts_with(|first: char| first.is_ascii_digit())
            && version
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-' | '+'));
        is_version.then(|| HarnessVersion::new(version.to_owned()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_counts_among_the_lines_of_the_claude_command() {
        let version = |output: &str| version_in(output.as_bytes()).map(|found| found.to_string());

        assert_eq!(version("9.9.9 (Claude Code)\r\n").as_deref(), Some("9.9.9"));
        assert_eq!(
            version("direnv: loading 1.2.3\n9.10.0-beta.1 (Claude Code)\nbye\n").as_deref(),
            Some("9.10.0-beta.1")
        );
        assert_eq!(version("9.9.9"), None);
        assert_eq!(version("not a version (Claude Code)"), None);
        assert_eq!(version("(Claude Code)"), None);
    }

    #[cfg(unix)]
    fn installed(folder: &std::path::Path, script: &str) -> Installed {
        let claude = folder.join("claude");
        crate::test_script::write_script(
            &claude,
            &format!("#!/bin/sh\n[ $# -gt 0 ] || exit 0\n{script}\n"),
        );
        Installed {
            launcher: ClaudeLauncher::Program(claude),
            env: ClaudeEnv::for_tests(),
            home: Some(folder.to_owned()),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_version_and_the_update_run_with_their_argument_alone() {
        let temp = tempfile::tempdir().unwrap();
        let claude = installed(
            temp.path(),
            "[ $# -eq 1 ] || exit 2\ncase $1 in\n--version) echo '9.9.9 (Claude Code)' ;;\nupdate) echo 'Claude Code is up to date (9.9.9)' ;;\nesac",
        );

        assert_eq!(
            claude.version().await,
            Ok(HarnessVersion::new("9.9.9".to_owned()))
        );
        assert_eq!(
            claude.update().await.as_deref(),
            Ok("Claude Code is up to date (9.9.9)")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failure_quotes_what_claude_said() {
        let temp = tempfile::tempdir().unwrap();
        let claude = installed(temp.path(), "echo 'no network' >&2\nexit 1");

        assert_eq!(
            claude.update().await.unwrap_err(),
            "claude update failed: no network"
        );
        assert_eq!(
            claude.version().await.unwrap_err(),
            "claude --version gives no version: no network"
        );
    }

    #[tokio::test]
    async fn a_missing_program_says_so() {
        let temp = tempfile::tempdir().unwrap();
        let claude = Installed {
            launcher: ClaudeLauncher::Program(temp.path().join("absent")),
            env: ClaudeEnv::for_tests(),
            home: None,
        };

        let error = claude.version().await.unwrap_err();

        assert!(
            error.starts_with("claude --version failed: cannot run it: "),
            "{error}"
        );
    }

    /// An update that hangs, with a process it started, leaves neither behind.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_update_past_its_limit_leaves_no_process() {
        let temp = tempfile::tempdir().unwrap();
        let claude = installed(temp.path(), "sleep 60 &\necho $! > child.pid\nwait");

        let failed = claude.update_within(Duration::from_secs(1)).await;

        let pid: u32 = std::fs::read_to_string(temp.path().join("child.pid"))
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
        assert_eq!(
            failed.unwrap_err(),
            "claude update failed: it did not end within 1 seconds"
        );
        assert!(ended, "the process the update started still runs");
    }
}
