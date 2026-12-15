//! How the app names the daemon it reaches.

use crate::path_style::PathStyle;

/// The daemon a machine's connection reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonLabel {
    /// The SSH host, or what the app's sentences call its own machine.
    pub machine: String,
    pub place: DaemonPlace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonPlace {
    /// On a server, over SSH.
    Ssh,
    /// On the app's own machine, which the interface calls `name`. `how` says how the app reaches
    /// it, as the Machines page's rows say it.
    Here {
        name: &'static str,
        how: &'static str,
    },
}

impl DaemonLabel {
    pub fn ssh(host: String) -> Self {
        Self {
            machine: host,
            place: DaemonPlace::Ssh,
        }
    }

    /// The daemon on the app's own machine, which the app's sentences call `machine` and the
    /// interface `name`, reached as `how` says.
    pub fn here(machine: String, name: &'static str, how: &'static str) -> Self {
        Self {
            machine,
            place: DaemonPlace::Here { name, how },
        }
    }

    /// The path rules of the daemon's machine. SSH reaches `yetack bridge`, which only
    /// Unix builds.
    pub fn path_style(&self) -> PathStyle {
        match self.place {
            DaemonPlace::Ssh => PathStyle::Unix,
            DaemonPlace::Here { .. } => PathStyle::NATIVE,
        }
    }
}
