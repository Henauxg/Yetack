//! The newest Claude Code, which the app looks for with its own release: the Machines page then
//! says which machines have an update. Anthropic publishes the version as a file of one line, which
//! `claude update` reads too.

use std::time::Duration;

use cockpit_app::state::AppState;
use cockpit_app::version_order;
use cockpit_protocol::HarnessVersion;
use tokio::task::JoinError;

use crate::desktop_state::DesktopState;
use crate::self_update;

/// The version of the channel `claude update` follows unless its settings name the stable one.
const LATEST_URL: &str = "https://downloads.claude.ai/claude-code-releases/latest";
/// The answer is a few bytes.
const MAX_ANSWER_BYTES: u64 = 64;
const ANSWER_TIME: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum VersionCheckError {
    #[error(transparent)]
    Http(#[from] ureq::Error),
    #[error("the answer is no version: {0:?}")]
    Answer(String),
    #[error("the check stopped: {0}")]
    Stopped(#[from] JoinError),
}

pub async fn latest_claude_code() -> Result<HarnessVersion, VersionCheckError> {
    tokio::task::spawn_blocking(fetch).await?
}

fn fetch() -> Result<HarnessVersion, VersionCheckError> {
    let answer = self_update::http_client(Some(ANSWER_TIME))
        .get(LATEST_URL)
        .call()?
        .into_body()
        .into_with_config()
        .limit(MAX_ANSWER_BYTES)
        .read_to_string()?;
    version_in(&answer)
}

/// The version `answer` holds, and nothing else.
fn version_in(answer: &str) -> Result<HarnessVersion, VersionCheckError> {
    let version = answer.trim();
    let plain = version
        .chars()
        .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-'));
    if plain && version_order::compare(version, version).is_some() {
        Ok(HarnessVersion::new(version.to_owned()))
    } else {
        Err(VersionCheckError::Answer(answer.to_owned()))
    }
}

/// Gives the shared state the version the last check found, which the preferences keep between
/// two checks. With the setting off, the app knows of none.
pub fn publish(desktop: &DesktopState, state: &mut AppState) {
    let updates = &desktop.prefs.updates;
    state.published.claude_code = updates.claude_code.clone().filter(|_| updates.check);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_version_reads_as_one() {
        let read = |answer: &str| version_in(answer).ok().map(|version| version.to_string());

        assert_eq!(read("2.1.354").as_deref(), Some("2.1.354"));
        assert_eq!(read("2.1.354\n").as_deref(), Some("2.1.354"));
        assert_eq!(read("2.2.0-beta.1").as_deref(), Some("2.2.0-beta.1"));
        for answer in [
            "",
            "latest",
            "2.1",
            "v2.1.354",
            "2.1.354 2.1.355",
            "2.1.354+$(id)",
            "<!doctype html>",
        ] {
            assert_eq!(read(answer), None, "{answer:?}");
        }
    }

    #[test]
    fn the_setting_turned_off_forgets_the_version() {
        let mut desktop = DesktopState::default();
        let mut state = AppState::new();
        let version = HarnessVersion::new("2.1.354".to_owned());
        desktop.prefs.updates.claude_code = Some(version.clone());

        publish(&desktop, &mut state);
        let on = state.published.claude_code.clone();
        desktop.prefs.updates.check = false;
        publish(&desktop, &mut state);

        assert_eq!(on, Some(version));
        assert_eq!(state.published.claude_code, None);
    }
}
