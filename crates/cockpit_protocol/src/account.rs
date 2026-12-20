//! The Claude accounts a daemon runs agents with. An account is a Claude Code config folder,
//! which holds its login, its user settings and its past sessions.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;

use crate::ids::AccountId;
use crate::stored_bool::{FromStoredBool, enum_or_stored_bool};
use crate::time::Timestamp;
use crate::usage::CostUsd;

/// The longest account name the daemon keeps: every snapshot carries the accounts.
pub const MAX_ACCOUNT_NAME_CHARS: usize = 60;
/// The name of Claude Code's own config folder, in the home folder.
pub const CLAUDE_HOME_FOLDER: &str = ".claude";
/// The flag of `claude auth login` that signs in to an Anthropic Console account.
pub const CONSOLE_LOGIN_FLAG: &str = "--console";
/// A proposed folder's name: this, then the account's name made safe.
const FOLDER_PREFIX: &str = ".claude-";
/// Takes the place of each run of characters a folder name should not hold.
pub const FOLDER_SEPARATOR: char = '-';

/// The name of the folder the daemon proposes for an account, in its home folder: `.claude-`
/// and the name in lower case, each run of characters other than ASCII letters, digits, `_` and
/// `.` replaced by `-`, without a `-` or `.` at either end ("account" when nothing is left).
/// `Client Work` gives `.claude-client-work`.
pub fn account_folder_name(name: &str) -> String {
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
        "account"
    } else {
        trimmed
    };
    format!("{FOLDER_PREFIX}{word}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    /// Claude Code's config folder, absolute, on the daemon's machine. The daemon starts the
    /// account's `claude` with `CLAUDE_CONFIG_DIR` set to it, except for the default account,
    /// whose `claude` gets the daemon's own environment.
    pub folder: PathBuf,
    /// `settings.json` and the event logs of older daemons hold `use_environment_api_key`, a
    /// `bool`, in its place.
    #[serde(
        alias = "use_environment_api_key",
        deserialize_with = "enum_or_stored_bool"
    )]
    pub credentials: CredentialSource,
}

/// What the account's agents sign in to Claude with.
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

/// Whether an account has a login, as `claude auth status` says, else as far as the daemon can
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

/// The kind of login an account signs in with, which decides how its agents pay.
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

/// Where an account's agents send their requests, as the switches of the account's
/// `settings.json` choose, and the daemon's environment for an account that takes its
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

/// What an account's agents of one daemon spent, at API prices, from each turn's cost.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AccountSpend {
    pub spent: CostUsd,
    /// When the count started: the daemon's first count, or the last `accounts.reset_spend`.
    pub since: Timestamp,
}

/// An account as `accounts.list`, `accounts.add` and `accounts.change` answer it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountState {
    pub account: Account,
    pub sign_in: SignIn,
    /// The command that signs in to the account, typed in a terminal on the daemon's machine:
    /// for a POSIX shell, or for PowerShell on Windows.
    pub sign_in_command: String,
    /// The same command for an Anthropic Console account, which bills per token like an API key.
    /// Older daemons send none.
    #[serde(default)]
    pub console_sign_in_command: Option<String>,
    /// The kind of login Claude Code found for the account. `None` without a login, when the
    /// daemon cannot tell, and from older daemons.
    #[serde(default)]
    pub login: Option<LoginKind>,
    /// What the account's agents of this daemon spent, at API prices, since the count started.
    /// Older daemons send none.
    #[serde(default)]
    pub spend: Option<AccountSpend>,
    #[serde(default)]
    pub route: ClaudeRoute,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_name_keeps_only_safe_characters() {
        assert_eq!(account_folder_name("Work"), ".claude-work");
        assert_eq!(
            account_folder_name("Équipe: R&D / 2026"),
            ".claude-quipe-r-d-2026"
        );
        assert_eq!(account_folder_name("../.."), ".claude-account");
        assert_eq!(account_folder_name("my_team.v2"), ".claude-my_team.v2");
    }
}
