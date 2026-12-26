use std::path::Path;
use std::time::Duration;

use cockpit_protocol::{ClaudeCommandLine, HarnessVersion, Settings};
use serde::{Deserialize, Serialize};

use crate::model_server::ModelServerList;
use crate::profiles::ProfileList;
use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// `settings.json`: the settings clients share, and the daemon's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DaemonSettings {
    /// What `settings.set` replaces.
    #[serde(flatten)]
    pub(crate) shared: Settings,
    /// How long Claude's prompt cache lives after the last API request. A subscription gets one
    /// hour.
    pub(crate) prompt_cache_ttl_minutes: u32,
    /// The profiles agents run with.
    #[serde(rename = "accounts")]
    pub(crate) profiles: ProfileList,
    #[serde(skip_serializing_if = "ModelServerList::is_untouched")]
    pub(crate) model_servers: ModelServerList,
    /// How the daemon runs `claude`, as `daemon.set_claude_command` set it. Outside `shared`, so
    /// that `settings.set` from an app that predates it keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) claude_command: Option<ClaudeCommandLine>,
    /// The version of Claude Code that `claude update` last left as it was, as on a channel with
    /// nothing newer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) claude_code_kept: Option<HarnessVersion>,
}

const DEFAULT_PROMPT_CACHE_TTL_MINUTES: u32 = 60;
const SECONDS_PER_MINUTE: u64 = 60;

impl Default for DaemonSettings {
    fn default() -> Self {
        Self {
            shared: Settings::default(),
            prompt_cache_ttl_minutes: DEFAULT_PROMPT_CACHE_TTL_MINUTES,
            profiles: ProfileList::default(),
            model_servers: ModelServerList::default(),
            claude_command: None,
            claude_code_kept: None,
        }
    }
}

impl DaemonSettings {
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        atomic_file::read_json(path)
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), StoreError> {
        atomic_file::write_json(path, self)
    }

    pub(crate) fn prompt_cache_ttl(&self) -> Duration {
        Duration::from_secs(u64::from(self.prompt_cache_ttl_minutes) * SECONDS_PER_MINUTE)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::*;

    /// `settings.json` as the daemon writes it. Every value differs from its default, so a field
    /// that no longer reads back fails the test.
    const SETTINGS_JSON: &str = r#"{
  "hidden_mcp_servers": [
    "notes",
    "tracker"
  ],
  "prompt_cache_ttl_minutes": 5,
  "accounts": {
    "default_name": "Personal",
    "default_credentials": "environment",
    "default_model_server": 3,
    "default_model_server_login": "own",
    "added": [
      {
        "id": 2,
        "name": "Work",
        "folder": "/home/sam/.claude-work",
        "credentials": "sign_in",
        "harness": "claude_code",
        "model_server": 3,
        "model_server_login": "own"
      }
    ],
    "next_account": 4
  },
  "model_servers": {
    "servers": [
      {
        "id": 3,
        "settings": {
          "name": "Coder",
          "start": "coder start",
          "ready_address": "http://127.0.0.1:8080/health",
          "stop": "coder stop",
          "idle_minutes": 5
        }
      }
    ],
    "next": 4
  },
  "claude_command": "direnv exec . claude",
  "claude_code_kept": "9.9.9"
}
"#;

    /// `SETTINGS_JSON` as older daemons write it, with a `bool` for each profile's credentials.
    const BOOL_CREDENTIALS_JSON: &str = r#"{
  "hidden_mcp_servers": [
    "notes",
    "tracker"
  ],
  "prompt_cache_ttl_minutes": 5,
  "accounts": {
    "default_name": "Personal",
    "default_uses_environment_api_key": true,
    "default_model_server": 3,
    "default_model_server_login": "own",
    "added": [
      {
        "id": 2,
        "name": "Work",
        "folder": "/home/sam/.claude-work",
        "use_environment_api_key": false,
        "model_server": 3,
        "model_server_login": "own"
      }
    ],
    "next_account": 4
  },
  "model_servers": {
    "servers": [
      {
        "id": 3,
        "settings": {
          "name": "Coder",
          "start": "coder start",
          "ready_address": "http://127.0.0.1:8080/health",
          "stop": "coder stop",
          "idle_minutes": 5
        }
      }
    ],
    "next": 4
  },
  "claude_command": "direnv exec . claude",
  "claude_code_kept": "9.9.9"
}
"#;

    fn sample() -> DaemonSettings {
        DaemonSettings {
            shared: Settings {
                hidden_mcp_servers: BTreeSet::from(["notes".to_owned(), "tracker".to_owned()]),
            },
            prompt_cache_ttl_minutes: 5,
            profiles: ProfileList::sample(),
            model_servers: ModelServerList::sample(),
            claude_command: ClaudeCommandLine::parse("direnv exec . claude").unwrap(),
            claude_code_kept: Some(HarnessVersion::new("9.9.9".to_owned())),
        }
    }

    #[test]
    fn round_trips_and_defaults_missing_fields() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        std::fs::write(&path, br#"{"hidden_mcp_servers":["notes"]}"#).unwrap();

        let mut settings = DaemonSettings::load(&path).unwrap();
        assert_eq!(
            settings.shared.hidden_mcp_servers,
            BTreeSet::from(["notes".to_owned()])
        );
        assert_eq!(settings.prompt_cache_ttl(), Duration::from_secs(3600));
        assert_eq!(settings.profiles, ProfileList::default());

        settings.prompt_cache_ttl_minutes = 5;
        settings.save(&path).unwrap();
        assert_eq!(DaemonSettings::load(&path).unwrap(), settings);
    }

    /// A settings file from before profiles names the default profile "Default"; one where the
    /// user renamed it keeps that name.
    #[test]
    fn the_default_profile_is_named_default_until_the_user_renames_it() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("old.json");
        let renamed = temp.path().join("renamed.json");
        std::fs::write(&old, br#"{"hidden_mcp_servers":[]}"#).unwrap();
        std::fs::write(&renamed, br#"{"accounts":{"default_name":"Personal"}}"#).unwrap();
        let default_name = |path: &Path| {
            let settings = DaemonSettings::load(path).unwrap();
            let profiles = settings.profiles.profiles(Path::new("/home/sam/.claude"));
            profiles.first().map(|profile| profile.name.clone())
        };

        assert_eq!(default_name(&old).as_deref(), Some("Default"));
        assert_eq!(default_name(&renamed).as_deref(), Some("Personal"));
    }

    #[test]
    fn reads_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        std::fs::write(&path, SETTINGS_JSON).unwrap();

        let settings = DaemonSettings::load(&path).unwrap();

        assert_eq!(settings, sample());
    }

    #[test]
    fn reads_credentials_saved_as_a_bool() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        std::fs::write(&path, BOOL_CREDENTIALS_JSON).unwrap();

        let settings = DaemonSettings::load(&path).unwrap();

        assert_eq!(settings, sample());
    }

    #[test]
    fn reads_the_older_word_for_credentials_from_the_environment() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let older = SETTINGS_JSON.replace(
            r#""default_credentials": "environment""#,
            r#""default_credentials": "environment_api_key""#,
        );
        assert_ne!(older, SETTINGS_JSON);
        std::fs::write(&path, older).unwrap();

        let settings = DaemonSettings::load(&path).unwrap();

        assert_eq!(settings, sample());
    }

    #[test]
    fn writes_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");

        sample().save(&path).unwrap();

        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let expected: Value = serde_json::from_str(SETTINGS_JSON).unwrap();
        assert_eq!(written, expected);
    }
}
