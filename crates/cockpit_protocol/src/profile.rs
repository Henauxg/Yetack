//! The profiles a daemon runs agents with. A profile is the config folder of one harness, which
//! holds its login, its user settings and its past sessions.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::acp_program::AcpProgram;
use crate::harness::HarnessKind;
use crate::ids::ProfileId;
use crate::model_server::{ModelServerId, ModelServerLogin};
use crate::stored_bool::{FromStoredBool, enum_or_stored_bool};
use crate::time::Timestamp;
use crate::usage::CostUsd;

/// The longest profile name the daemon keeps: every snapshot carries the profiles.
pub const MAX_PROFILE_NAME_CHARS: usize = 60;
/// The name of Claude Code's own config folder, in the home folder.
pub const CLAUDE_HOME_FOLDER: &str = ".claude";
/// The flag of `claude auth login` that signs in to an Anthropic Console account.
pub const CONSOLE_LOGIN_FLAG: &str = "--console";
/// Takes the place of each run of characters a folder name should not hold.
pub const FOLDER_SEPARATOR: char = '-';

/// The name of the folder the daemon proposes for a profile of `harness`, in its home folder:
/// `.claude-`, `.codex-` or `.acp-`, and the name in lower case, each run of characters other than
/// ASCII letters, digits, `_` and `.` replaced by `-`, without a `-` or `.` at either end ("profile"
/// when nothing is left).
/// `Client Work` gives `.claude-client-work`.
pub fn profile_folder_name(name: &str, harness: HarnessKind) -> String {
    let mut word = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '.' {
            word.push(character.to_ascii_lowercase());
        } else if !word.ends_with(FOLDER_SEPARATOR) {
            word.push(FOLDER_SEPARATOR);
        }
    }
    let trimmed = word.trim_matches(|character| character == FOLDER_SEPARATOR || character == '.');
    let word = if trimmed.is_empty() {
        "profile"
    } else {
        trimmed
    };
    let prefix = match harness {
        HarnessKind::ClaudeCode => ".claude-",
        HarnessKind::Codex => ".codex-",
        HarnessKind::Acp => ".acp-",
    };
    format!("{prefix}{word}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    /// The harness's config folder, absolute, on the daemon's machine. The daemon starts the
    /// profile's agents with it as `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, except for the default
    /// profile, whose `claude` gets the daemon's own environment. An ACP program gets it in the
    /// variables `program` names.
    pub folder: PathBuf,
    /// `settings.json` and the event logs of older daemons hold `use_environment_api_key`, a
    /// `bool`, in its place.
    #[serde(
        alias = "use_environment_api_key",
        deserialize_with = "enum_or_stored_bool"
    )]
    pub credentials: CredentialSource,
    /// The program the profile's agents run in. Claude Code when missing, as in `settings.json`
    /// and the event logs of a daemon that predates harnesses.
    #[serde(default)]
    pub harness: HarnessKind,
    /// Set for an ACP profile alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<AcpProgram>,
    /// The model server its agents' messages wait for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_server: Option<ModelServerId>,
    /// For a Claude Code profile with a model server.
    #[serde(default, skip_serializing_if = "ModelServerLogin::is_placeholder")]
    pub model_server_login: ModelServerLogin,
}

/// What the profile's agents sign in to Claude with.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    /// The folder's login. The daemon removes `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`
    /// from the agents' environment.
    #[default]
    SignIn,
    /// The daemon's own `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, which Claude Code prefers
    /// to the folder's login. Older daemons and their files write `environment_api_key`.
    #[serde(alias = "environment_api_key")]
    Environment,
}

impl FromStoredBool for CredentialSource {
    fn from_stored_bool(uses_environment_api_key: bool) -> Self {
        if uses_environment_api_key {
            Self::Environment
        } else {
            Self::SignIn
        }
    }
}

/// Whether the daemon's environment has `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentCredentials {
    Set,
    #[default]
    Unset,
}

/// Whether a profile has a login, as `claude auth status` says, else as far as the daemon can
/// tell from the folder's credentials file without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, VariantArray)]
#[serde(rename_all = "snake_case")]
pub enum SignIn {
    /// Claude Code finds a login: a Claude subscription's or an Anthropic Console account's.
    SignedIn,
    /// Claude Code finds no login.
    NotSignedIn,
    /// The daemon cannot tell, as when `claude` did not answer and the login may be outside the
    /// folder, in the macOS Keychain, or after a turn failed on a login the daemon cannot date.
    Unknown,
}

/// The kind of login a profile signs in with, which decides how its agents pay.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum LoginKind {
    /// A Claude subscription's: Pro, Max, Team or Enterprise, with its plan's limits.
    #[default]
    Subscription,
    /// An Anthropic Console account's key, which bills per token like an API key.
    Console,
}

/// Where a profile's agents send their requests, as the switches of the profile's
/// `settings.json` choose, and the daemon's environment for a profile that takes its
/// credentials from it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeRoute {
    /// Anthropic's own service, with the folder's login or an API key. Older daemons send no
    /// route: it reads as this one.
    #[default]
    Anthropic,
    /// Amazon Bedrock (`CLAUDE_CODE_USE_BEDROCK`).
    Bedrock,
    /// Google Vertex AI (`CLAUDE_CODE_USE_VERTEX`).
    Vertex,
    /// Microsoft Foundry (`CLAUDE_CODE_USE_FOUNDRY`).
    Foundry,
    /// Another server (`ANTHROPIC_BASE_URL`), such as a company gateway. Its address stays on
    /// the daemon's machine.
    CustomServer,
}

/// What a profile's agents of one daemon spent, at API prices, from each turn's cost.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProfileSpend {
    pub spent: CostUsd,
    /// When the count started: the daemon's first count, or the last `profiles.reset_spend`.
    pub since: Timestamp,
}

/// A profile as `profiles.list`, `profiles.add` and `profiles.change` answer it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileState {
    pub profile: Profile,
    pub sign_in: SignIn,
    /// The command that signs in to the profile, typed in a terminal on the daemon's machine:
    /// for a POSIX shell, or for PowerShell on Windows.
    pub sign_in_command: String,
    /// The same command for an Anthropic Console account, which bills per token like an API key.
    /// `None` for a profile of another harness, and from older daemons.
    #[serde(default)]
    pub console_sign_in_command: Option<String>,
    /// The kind of login Claude Code found for the profile. `None` without a login, when the
    /// daemon cannot tell, and from older daemons.
    #[serde(default)]
    pub login: Option<LoginKind>,
    /// What the profile's agents of this daemon spent, at API prices, since the count started.
    /// Older daemons send none.
    #[serde(default)]
    pub spend: Option<ProfileSpend>,
    #[serde(default)]
    pub route: ClaudeRoute,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_name_keeps_only_safe_characters() {
        assert_eq!(
            profile_folder_name("Work", HarnessKind::ClaudeCode),
            ".claude-work"
        );
        assert_eq!(
            profile_folder_name("Équipe: R&D / 2026", HarnessKind::ClaudeCode),
            ".claude-quipe-r-d-2026"
        );
        assert_eq!(
            profile_folder_name("../..", HarnessKind::ClaudeCode),
            ".claude-profile"
        );
        assert_eq!(
            profile_folder_name("my_team.v2", HarnessKind::ClaudeCode),
            ".claude-my_team.v2"
        );
        assert_eq!(
            profile_folder_name("Work", HarnessKind::Codex),
            ".codex-work"
        );
    }
}
