//! How the desktop reaches a daemon, and how its texts name it. The shared state knows only that
//! the daemon is here or over SSH (`ReachLabel::shared`).

use cockpit_app::daemon_label::DaemonLabel;

use crate::local::THIS_COMPUTER;

const THIS_MACHINE: &str = "this machine";

/// A daemon, as the desktop reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachLabel {
    /// The SSH host, or "this machine", as the app's sentences say it. The preferences of the
    /// machine's agents and accounts are saved under it.
    pub machine: String,
    pub place: ReachPlace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReachPlace {
    /// A daemon on this computer, at its socket.
    Socket,
    /// The background service the app starts when it does not answer.
    Service,
    Ssh,
    /// The daemon in the app's own process.
    InApp,
}

impl ReachLabel {
    pub fn socket() -> Self {
        Self::on_this_machine(ReachPlace::Socket)
    }

    pub fn service() -> Self {
        Self::on_this_machine(ReachPlace::Service)
    }

    pub fn ssh(host: String) -> Self {
        Self {
            machine: host,
            place: ReachPlace::Ssh,
        }
    }

    pub fn in_app() -> Self {
        Self::on_this_machine(ReachPlace::InApp)
    }

    fn on_this_machine(place: ReachPlace) -> Self {
        Self {
            machine: THIS_MACHINE.to_owned(),
            place,
        }
    }

    /// The daemon's name, as the app's sentences say it.
    pub fn name(&self) -> String {
        match self.place {
            ReachPlace::Socket => "the daemon on this machine".to_owned(),
            ReachPlace::Service => "the background service on this machine".to_owned(),
            ReachPlace::Ssh => format!("{}, over SSH", self.machine),
            ReachPlace::InApp => "the daemon in this app".to_owned(),
        }
    }

    /// The daemon at the start of a title, such as "build-box does not answer".
    pub fn subject(&self) -> String {
        match self.place {
            ReachPlace::Socket => "The daemon on this machine".to_owned(),
            ReachPlace::Service => "The background service".to_owned(),
            ReachPlace::Ssh => self.machine.clone(),
            ReachPlace::InApp => "The daemon in this app".to_owned(),
        }
    }

    /// The label of the shared state, which names this computer [`THIS_COMPUTER`] unless its
    /// daemon runs over SSH.
    pub fn shared(&self) -> DaemonLabel {
        let how = match self.place {
            ReachPlace::Ssh => return DaemonLabel::ssh(self.machine.clone()),
            ReachPlace::InApp => "In this app",
            ReachPlace::Service => "Background service",
            ReachPlace::Socket => "Local daemon",
        };
        DaemonLabel::here(self.machine.clone(), THIS_COMPUTER, how)
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::machines::MachineName;

    use super::*;
    use crate::local;

    /// The preferences of this computer's agents and accounts are saved under the label's
    /// machine, which an upgrade must not change.
    #[test]
    fn this_computer_keeps_its_preferences_key_and_shows_as_local() {
        for label in [
            ReachLabel::in_app(),
            ReachLabel::service(),
            ReachLabel::socket(),
        ] {
            let state = local::new_state(&label);
            let this = local::this(&state);

            assert_eq!(this.daemon.machine, "this machine", "{label:?}");
            assert_eq!(MachineName::new(this).name, THIS_COMPUTER, "{label:?}");
        }
        let over_ssh = local::new_state(&ReachLabel::ssh("build-box".to_owned()));
        let name = MachineName::new(local::this(&over_ssh));
        assert_eq!((name.name.as_str(), name.local), ("build-box", false));
    }
}
