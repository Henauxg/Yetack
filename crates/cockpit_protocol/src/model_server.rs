//! The model servers of a machine: programs that serve a model to the agents of the profiles that
//! pick one. The daemon starts a server for the first message, and stops it once it is unused.

use std::net::IpAddr;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::claude_command::ClaudeCommandLine;
use crate::time::Timestamp;

pub const MAX_MODEL_SERVER_NAME_CHARS: usize = 60;
/// The longest time without use a server is kept for: a week.
pub const MAX_IDLE_MINUTES: u32 = 7 * 24 * 60;
pub const DEFAULT_IDLE_MINUTES: u32 = 15;
const MAX_ADDRESS_CHARS: usize = 2048;
const SCHEME: &str = "http://";
const DEFAULT_PORT: u16 = 80;

/// A model server, numbered by the daemon at `model_servers.add`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelServerId(u32);

impl ModelServerId {
    #[must_use]
    pub fn new(raw: u32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }

    /// The id after this one, or `None` past `u32::MAX`.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServer {
    pub id: ModelServerId,
    pub settings: ModelServerSettings,
}

/// What the user sets of a model server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServerSettings {
    pub name: String,
    /// The daemon runs it with no shell, no input, and in the home folder, as its own user. It may
    /// end once the server runs, or stay with it.
    pub start: ClaudeCommandLine,
    /// It answers 200 once the server takes requests. The daemon sends it no message and no key.
    pub ready_address: ReadyAddress,
    /// Without one, the daemon ends the processes the start command left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<ClaudeCommandLine>,
    /// The minutes without use after which the daemon stops the server. `None` for never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
}

/// An `http://` address with a host, such as `http://127.0.0.1:8080/health`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ReadyAddress {
    text: String,
    /// Without the brackets of an IPv6 address.
    host: String,
    port: u16,
}

/// Why a text is no ready address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReadyAddressError {
    #[error("the ready address must start with {SCHEME}")]
    Scheme,
    #[error("the ready address names no host")]
    Host,
    #[error("the ready address has a port that is no number from 1 to 65535")]
    Port,
    #[error("the ready address holds a space or a character a web address cannot hold")]
    Character,
    #[error("the ready address is over {MAX_ADDRESS_CHARS} characters")]
    TooLong,
}

impl ReadyAddress {
    pub fn parse(text: &str) -> Result<Self, ReadyAddressError> {
        let text = text.trim();
        if text.len() > MAX_ADDRESS_CHARS {
            return Err(ReadyAddressError::TooLong);
        }
        let rest = match text.split_at_checked(SCHEME.len()) {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case(SCHEME) => rest,
            _ => return Err(ReadyAddressError::Scheme),
        };
        // It goes in the lines of a request.
        if !text.chars().all(|character| character.is_ascii_graphic()) {
            return Err(ReadyAddressError::Character);
        }
        let place = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if place.contains('@') {
            return Err(ReadyAddressError::Character);
        }
        let (host, port) = match place.strip_prefix('[') {
            Some(bracketed) => {
                let (host, after) = bracketed.split_once(']').ok_or(ReadyAddressError::Host)?;
                let port = match after.strip_prefix(':') {
                    Some(port) => Some(port),
                    None if after.is_empty() => None,
                    None => return Err(ReadyAddressError::Host),
                };
                (host, port)
            }
            None => match place.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (place, None),
            },
        };
        if host.is_empty() {
            return Err(ReadyAddressError::Host);
        }
        let port = match port {
            Some(port) => match port.parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => return Err(ReadyAddressError::Port),
            },
            None => DEFAULT_PORT,
        };
        Ok(Self {
            text: text.to_owned(),
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The path and the query, which a request names. `/` without one.
    #[must_use]
    pub fn target(&self) -> String {
        let rest = self.text.get(SCHEME.len()..).unwrap_or_default();
        let start = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let target = rest.get(start..).unwrap_or_default();
        let target = target.split('#').next().unwrap_or_default();
        if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("/{target}")
        }
    }

    /// The host and the port, as an address writes them.
    #[must_use]
    pub fn place(&self) -> String {
        let (host, port) = (&self.host, self.port);
        if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        }
    }

    /// Whether the address stays on the daemon's machine. The unspecified address leads there too.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.host == "localhost"
            || self
                .host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback() || address.is_unspecified())
    }

    /// Whether both lead to one server: the same port of the same host, or of this machine under
    /// two of its names.
    #[must_use]
    pub fn same_place(&self, other: &Self) -> bool {
        self.port == other.port
            && (self.host == other.host || (self.is_local() && other.is_local()))
    }
}

impl FromStr for ReadyAddress {
    type Err = ReadyAddressError;

    fn from_str(text: &str) -> Result<Self, ReadyAddressError> {
        Self::parse(text)
    }
}

impl TryFrom<String> for ReadyAddress {
    type Error = ReadyAddressError;

    fn try_from(text: String) -> Result<Self, ReadyAddressError> {
        Self::parse(&text)
    }
}

impl From<ReadyAddress> for String {
    fn from(address: ReadyAddress) -> Self {
        address.text
    }
}

/// A model server and what it does now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServerStatus {
    pub server: ModelServer,
    pub state: ModelServerState,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelServerState {
    #[default]
    Stopped,
    Starting {
        since: Timestamp,
    },
    Running {
        started_by: StartedBy,
        /// Since when no agent uses it. `None` while one does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_since: Option<Timestamp>,
        /// Why it still runs after a stop.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_failed: Option<String>,
    },
    Stopping,
    Failed(ModelFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartedBy {
    Yetack,
    /// It answered before the daemon started it: the daemon never stops it.
    User,
}

/// Why a model server did not start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFailure {
    pub reason: String,
    /// The last lines the start command wrote. Empty when it wrote none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
}

/// What an agent's messages wait for before they go to its program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelWait {
    /// The model server of its profile starts.
    Starting { since: Timestamp },
    /// It did not start. The messages stay until `model_servers.start`, or until another message.
    Failed(ModelFailure),
}

/// The model server a profile picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelServerChoice {
    None,
    Server(ModelServerId),
}

/// What Claude Code sends to its profile's model server to sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelServerLogin {
    /// A made-up token, unless the profile's own settings give one: the login of the profile's
    /// folder stays on the machine.
    #[default]
    Placeholder,
    /// The login of the profile's folder, for a server that passes the requests on to Anthropic.
    Own,
}

impl ModelServerLogin {
    #[must_use]
    pub fn is_placeholder(&self) -> bool {
        *self == Self::Placeholder
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> ReadyAddress {
        ReadyAddress::parse(text).unwrap()
    }

    #[test]
    fn an_address_gives_its_place_and_its_path() {
        let cases = [
            (
                "http://127.0.0.1:8080/health",
                "127.0.0.1:8080",
                "/health",
                true,
            ),
            (" HTTP://LocalHost ", "localhost:80", "/", true),
            ("http://[::1]:9/v1?a=b#c", "[::1]:9", "/v1?a=b", true),
            ("http://devbox:8080?ready", "devbox:8080", "/?ready", false),
        ];
        for (text, place, target, local) in cases {
            let address = address(text);
            assert_eq!(address.place(), place, "{text}");
            assert_eq!(address.target(), target, "{text}");
            assert_eq!(address.is_local(), local, "{text}");
        }
    }

    #[test]
    fn what_is_no_plain_web_address_is_refused() {
        use ReadyAddressError as Error;

        let long = format!("http://a/{}", "b".repeat(MAX_ADDRESS_CHARS));
        let cases = [
            ("https://127.0.0.1/health", Error::Scheme),
            ("127.0.0.1:8080", Error::Scheme),
            ("", Error::Scheme),
            ("http://", Error::Host),
            ("http://:80/", Error::Host),
            ("http://[::1", Error::Host),
            ("http://[::1]80", Error::Host),
            ("http://a:0/", Error::Port),
            ("http://a:70000/", Error::Port),
            ("http://a:b/", Error::Port),
            ("http://a/b c", Error::Character),
            ("http://a/\r\nHost: b", Error::Character),
            ("http://user:word@a/", Error::Character),
            (&long, Error::TooLong),
        ];
        for (text, error) in cases {
            assert_eq!(ReadyAddress::parse(text), Err(error), "{text}");
        }
    }

    #[test]
    fn two_names_of_this_machine_are_one_place() {
        let here = address("http://127.0.0.1:8080/health");

        assert!(here.same_place(&address("http://localhost:8080/")));
        // A server that listens on every address of the machine is told that way.
        assert!(here.same_place(&address("http://0.0.0.0:8080/")));
        assert!(!here.same_place(&address("http://127.0.0.1:8081/health")));
        assert!(!here.same_place(&address("http://devbox:8080/health")));
    }
}
