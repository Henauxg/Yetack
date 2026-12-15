//! The connection errors that retrying cannot fix: the user must act first.

use cockpit_app::state;
use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{HostKey, SessionError, UserStep};

/// What the user must settle before the app tries a server again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedsUser {
    /// The first connection: the user checks the fingerprint of the key the host presents.
    UnknownHostKey(PublicKey),
    /// The host presents this key, and not the confirmed one.
    HostKeyChanged(PublicKey),
    /// The known hosts file has a line the app did not write, at this line number from 1. Every
    /// server waits until the user forgets all the host keys.
    KnownHostsDamaged { line: usize },
    /// The server's `authorized_keys` does not hold the phone's key.
    KeyRefused { user: String },
    /// The phone's key did not sign in time: it waits for the user.
    SignTimeout,
    /// The phone's key failed to sign, with the reason.
    SignFailed(String),
    /// The app cannot open its own key, with the reason.
    NoKey(String),
}

/// A connection that stopped for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub needs: NeedsUser,
    /// With `NeedsUser::UnknownHostKey` or `NeedsUser::HostKeyChanged`, what records the key once
    /// the user confirms it.
    pub host_key: Option<Box<HostKey>>,
}

impl From<NeedsUser> for Stop {
    fn from(needs: NeedsUser) -> Self {
        Self {
            needs,
            host_key: None,
        }
    }
}

/// What the user must settle after `error`, by the client's rule (`ConnectError::needs_user`).
/// `None` for an error that the next attempt may not meet, such as a network that is away.
pub fn needs_user(error: &SessionError) -> Option<Stop> {
    let SessionError::Connect(error) = error else {
        return None;
    };
    let stop = match error.needs_user()? {
        UserStep::UnknownHostKey(host_key) => Stop {
            needs: NeedsUser::UnknownHostKey(host_key.key().clone()),
            host_key: Some(Box::new(host_key.clone())),
        },
        UserStep::HostKeyChanged(host_key) => Stop {
            needs: NeedsUser::HostKeyChanged(host_key.key().clone()),
            host_key: Some(Box::new(host_key.clone())),
        },
        UserStep::KnownHostsLine { line } => NeedsUser::KnownHostsDamaged { line }.into(),
        UserStep::KeyRefused { user } => NeedsUser::KeyRefused {
            user: user.to_owned(),
        }
        .into(),
        UserStep::SignTimeout => NeedsUser::SignTimeout.into(),
        UserStep::SignFailed(source) => NeedsUser::SignFailed(state::error_chain(source)).into(),
    };
    Some(stop)
}

#[cfg(test)]
mod tests {
    use std::io;

    use cockpit_client::ssh_key::HashAlg;
    use cockpit_client::{CloseError, ConnectError, InProcessSshError, SignError};

    use super::*;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID0o7o/Tsk9iPIMFMw13k/npUcF3TBbplGrfVSYSgQyW";

    fn ssh(error: InProcessSshError) -> SessionError {
        SessionError::Connect(ConnectError::InProcessSsh(error))
    }

    #[test]
    fn a_refused_key_and_a_signature_need_the_user() {
        let fingerprint = PublicKey::from_openssh(KEY)
            .unwrap()
            .fingerprint(HashAlg::Sha256);
        let refused = ssh(InProcessSshError::LoginRefused {
            user: "ops".to_owned(),
            fingerprint,
        });
        let failed = ssh(InProcessSshError::Sign(SignError::new(io::Error::other(
            "the store is locked",
        ))));

        assert_eq!(
            needs_user(&refused),
            Some(
                NeedsUser::KeyRefused {
                    user: "ops".to_owned()
                }
                .into()
            )
        );
        assert_eq!(
            needs_user(&ssh(InProcessSshError::SignTimeout)),
            Some(NeedsUser::SignTimeout.into())
        );
        assert_eq!(
            needs_user(&failed),
            Some(NeedsUser::SignFailed("the store is locked".to_owned()).into())
        );
    }

    #[test]
    fn a_damaged_list_of_host_keys_needs_the_user() {
        let damaged = ssh(InProcessSshError::KnownHostsLine {
            path: "known_hosts".into(),
            line: 3,
        });

        assert_eq!(
            needs_user(&damaged),
            Some(NeedsUser::KnownHostsDamaged { line: 3 }.into())
        );
    }

    /// The client's rule decides which connection errors need the user. Its own tests list them.
    #[test]
    fn a_closed_session_or_a_lost_network_is_retried() {
        let errors = [
            SessionError::Closed(CloseError::Closed),
            ssh(InProcessSshError::Tcp {
                host: "lark".to_owned(),
                port: 22,
                source: io::Error::other("unreachable"),
            }),
        ];

        for error in errors {
            assert_eq!(needs_user(&error), None, "{error}");
        }
    }
}
