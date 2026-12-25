//! Where a profile's agents send their requests: Anthropic's service, or another one that a
//! switch in the profile's `settings.json` chooses, as Claude Code reads the file's `env` block.
//!
//! The same switches in the daemon's own environment would send every profile's agents there, so
//! an agent's `claude` gets them only when its profile takes its credentials from the
//! environment ([`ROUTE_ENV`]).
//!
//! The daemon reads only the switches: the file's other values, credentials among them, are
//! skipped as it parses, and a custom server's address is never kept.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use cockpit_protocol::{ClaudeRoute, Profile};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::profiles::claude_env::{FromEnvironment, credentials_of};
use crate::profiles::{API_KEY_ENV, AUTH_TOKEN_ENV, OAUTH_TOKEN_ENV};

/// Claude Code's settings in a profile's folder.
const SETTINGS_FILE: &str = "settings.json";

const BEDROCK_ENV: &str = "CLAUDE_CODE_USE_BEDROCK";
const VERTEX_ENV: &str = "CLAUDE_CODE_USE_VERTEX";
const FOUNDRY_ENV: &str = "CLAUDE_CODE_USE_FOUNDRY";
const BASE_URL_ENV: &str = "ANTHROPIC_BASE_URL";

/// The switches that choose the route, by priority.
const SWITCHES: [(&str, ClaudeRoute); 4] = [
    (BEDROCK_ENV, ClaudeRoute::Bedrock),
    (VERTEX_ENV, ClaudeRoute::Vertex),
    (FOUNDRY_ENV, ClaudeRoute::Foundry),
    (BASE_URL_ENV, ClaudeRoute::CustomServer),
];

/// The variables that send Claude Code's requests elsewhere than the profile's folder login: the
/// switches, the providers' own addresses and keys. The credentials a provider takes from the
/// environment, such as `AWS_PROFILE`, stay: without a switch Claude Code ignores them, and the
/// agents' own commands may need them.
pub const ROUTE_ENV: [&str; 9] = [
    BEDROCK_ENV,
    VERTEX_ENV,
    FOUNDRY_ENV,
    BASE_URL_ENV,
    "ANTHROPIC_BEDROCK_BASE_URL",
    "ANTHROPIC_VERTEX_BASE_URL",
    "ANTHROPIC_FOUNDRY_BASE_URL",
    "AWS_BEARER_TOKEN_BEDROCK",
    "ANTHROPIC_FOUNDRY_API_KEY",
];

/// The values Claude Code reads as a switch turned on, whatever their case.
const ON_WORDS: [&str; 4] = ["1", "true", "yes", "on"];

/// The profile's route: its `settings.json`'s switches, and for a profile whose agents get the
/// variables of the daemon's environment, the daemon's own. A missing or unreadable file sets none.
/// Reads the file: it blocks.
pub(crate) fn route(profile: &Profile) -> ClaudeRoute {
    let mut on = settings_switches(&profile.folder.join(SETTINGS_FILE));
    if credentials_of(profile) == FromEnvironment::Keep {
        on.extend(environment_switches());
    }
    route_of(&on)
}

pub(super) fn settings_file(folder: &Path) -> PathBuf {
    folder.join(SETTINGS_FILE)
}

/// The variable that gives Claude Code a made-up credential, which goes before the folder's login.
/// `None` when the `settings.json` at `path` gives one of its own. Reads the file: it blocks.
///
/// Claude Code sets the file's variables over those of its environment, a blank one too, so a
/// variable that the file names blank cannot carry it.
pub(super) fn placeholder_variable(path: &Path) -> Option<&'static str> {
    let given = std::fs::read(path)
        .ok()
        .and_then(|text| serde_json::from_slice::<CredentialsGiven>(&text).ok())
        .unwrap_or_default();
    let variables = [AUTH_TOKEN_ENV, API_KEY_ENV];
    let is_given = |name: &&str| given.env.get(*name).is_some_and(|given| given.0);
    if given.api_key_helper.0 || variables.iter().any(is_given) {
        return None;
    }
    let mut carriers = variables.into_iter().chain([OAUTH_TOKEN_ENV]);
    carriers.find(|&name| !given.env.contains_key(name))
}

/// Which credentials are given. Their values are not kept.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CredentialsGiven {
    env: BTreeMap<String, IsGiven>,
    api_key_helper: IsGiven,
}

/// Whether a value is more than a blank text, which Claude Code takes as none.
#[derive(Default)]
struct IsGiven(bool);

impl<'de> Deserialize<'de> for IsGiven {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(match Value::deserialize(deserializer)? {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        }))
    }
}

fn route_of(on: &BTreeSet<&'static str>) -> ClaudeRoute {
    SWITCHES
        .iter()
        .find(|(name, _)| on.contains(name))
        .map_or(ClaudeRoute::Anthropic, |&(_, route)| route)
}

fn settings_switches(path: &Path) -> BTreeSet<&'static str> {
    let Ok(text) = std::fs::read(path) else {
        return BTreeSet::new();
    };
    serde_json::from_slice::<SettingsFile>(&text)
        .map(|file| file.env.0)
        .unwrap_or_default()
}

fn environment_switches() -> BTreeSet<&'static str> {
    SWITCHES
        .iter()
        .map(|&(name, _)| name)
        .filter(|name| std::env::var(name).is_ok_and(|value| is_on(name, &Value::String(value))))
        .collect()
}

/// Whether a switch's value turns it on: an address for `ANTHROPIC_BASE_URL`, one of
/// [`ON_WORDS`] for the others.
fn is_on(name: &str, value: &Value) -> bool {
    match value {
        Value::String(text) if name == BASE_URL_ENV => !text.trim().is_empty(),
        Value::String(text) => ON_WORDS
            .iter()
            .any(|word| text.trim().eq_ignore_ascii_case(word)),
        Value::Bool(on) => *on,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::Null | Value::Array(_) | Value::Object(_) => false,
    }
}

#[derive(Default, Deserialize)]
struct SettingsFile {
    #[serde(default)]
    env: Switches,
}

/// The switches an `env` block turns on.
#[derive(Default)]
struct Switches(BTreeSet<&'static str>);

impl<'de> Deserialize<'de> for Switches {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SwitchesVisitor)
    }
}

struct SwitchesVisitor;

impl<'de> Visitor<'de> for SwitchesVisitor {
    type Value = Switches;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object of environment variables")
    }

    /// Reads the value of a switch, and skips every other value unread.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Switches, A::Error> {
        let mut on = BTreeSet::new();
        while let Some(name) = map.next_key::<String>()? {
            match SWITCHES.iter().find(|(switch, _)| *switch == name) {
                Some(&(switch, _)) => {
                    let value: Value = map.next_value()?;
                    if is_on(switch, &value) {
                        on.insert(switch);
                    }
                }
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(Switches(on))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{CredentialSource, HarnessKind, ModelServerLogin, ProfileId};

    use super::*;

    fn profile(folder: PathBuf, credentials: CredentialSource) -> Profile {
        Profile {
            id: ProfileId::new(1),
            name: "Work".to_owned(),
            folder,
            credentials,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    fn route_with(settings: &str) -> ClaudeRoute {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(SETTINGS_FILE), settings).unwrap();
        route(&profile(temp.path().to_owned(), CredentialSource::SignIn))
    }

    #[test]
    fn a_switch_in_the_settings_chooses_the_route() {
        assert_eq!(
            route_with(r#"{"env": {"CLAUDE_CODE_USE_BEDROCK": "1", "AWS_PROFILE": "work"}}"#),
            ClaudeRoute::Bedrock
        );
        assert_eq!(
            route_with(r#"{"env": {"CLAUDE_CODE_USE_VERTEX": "TRUE"}}"#),
            ClaudeRoute::Vertex
        );
        assert_eq!(
            route_with(r#"{"env": {"ANTHROPIC_BASE_URL": "https://gateway.example"}}"#),
            ClaudeRoute::CustomServer
        );
        assert_eq!(
            route_with(r#"{"env": {"CLAUDE_CODE_USE_BEDROCK": "0"}, "model": "opus"}"#),
            ClaudeRoute::Anthropic
        );
    }

    #[test]
    fn no_file_a_broken_file_or_no_switch_is_anthropic() {
        let temp = tempfile::tempdir().unwrap();
        let without = profile(temp.path().join("missing"), CredentialSource::SignIn);

        assert_eq!(route(&without), ClaudeRoute::Anthropic);
        assert_eq!(route_with("{not json"), ClaudeRoute::Anthropic);
        assert_eq!(
            route_with(r#"{"env": {"AWS_PROFILE": "work"}}"#),
            ClaudeRoute::Anthropic
        );
    }

    #[test]
    fn the_settings_values_other_than_the_switches_are_not_kept() {
        let text = r#"{"env": {"AWS_SECRET_ACCESS_KEY": "made-up-secret", "CLAUDE_CODE_USE_FOUNDRY": "yes"}}"#;

        let file: SettingsFile = serde_json::from_str(text).unwrap();

        assert_eq!(file.env.0, BTreeSet::from([FOUNDRY_ENV]));
    }
}
