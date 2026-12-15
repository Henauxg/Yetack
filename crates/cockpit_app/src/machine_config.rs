//! The servers an app keeps: each machine it reaches over SSH, and each command that lists more
//! machines.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A command that lists machines the app reaches over SSH, as a `[[machine_sources]]` table. The
/// app runs it every minute, and adds and removes the machines it lists.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineSourceConfig {
    /// What the Machines page calls the source, and the tag its machines carry.
    pub name: String,
    /// A shell command on this computer that prints the machines as a JSON array of objects
    /// with a `name`, and an optional `host` and `state`.
    pub list: String,
    /// The SSH host of a machine whose entry has no `host`, where `{name}` is the machine's name.
    /// Unset, the name itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// A shell command that starts a stopped machine, where `{name}` is its name, quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// A shell command that stops a running machine, where `{name}` is its name, quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// The absolute path of `yetack` on the machines. Unset, the app looks for it on each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_command: Option<String>,
    #[serde(default, skip_serializing_if = "InstallChoice::is_ask")]
    pub install: InstallChoice,
    #[serde(default, skip_serializing_if = "UpdateChoice::is_ask")]
    pub update: UpdateChoice,
    /// How the machines' daemons run `claude`, which the app sets on each when it connects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_command: Option<String>,
    /// The folder the new agent page starts on for a machine of the source that has no recent
    /// folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_folder: Option<String>,
    /// Variables added to the environment of the `ssh` the app runs for these machines, which
    /// a `ProxyCommand` of the user's SSH config inherits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ssh_environment: BTreeMap<String, String>,
}

/// What the app does on a machine of a source that has no `yetack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallChoice {
    /// The machine offers an Install button.
    #[default]
    Ask,
    /// The app installs its daemon at once, as "Add a server" does.
    Auto,
}

impl InstallChoice {
    fn is_ask(&self) -> bool {
        *self == Self::Ask
    }
}

/// What the app does on a machine of a source whose daemon is older than the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChoice {
    /// The machine's line offers Update, as a server's does.
    #[default]
    Ask,
    /// The app updates the daemon by itself, once the machine's agents are idle.
    Auto,
}

impl UpdateChoice {
    fn is_ask(&self) -> bool {
        *self == Self::Ask
    }
}

/// A machine the app reaches over SSH beside this computer's daemon, as a `[[machines]]` table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConfig {
    /// What the sidebar calls the machine.
    pub name: String,
    pub host: String,
    /// The absolute path of `yetack` on the host.
    pub remote_command: String,
    /// The git checkout the daemon's update builds from. Unset, the update script's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<String>,
}
