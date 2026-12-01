//! The connection errors that retrying cannot fix: the user must act first.

use cockpit_app::state;
use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{ConnectError, HostKey, InProcessSshError, SessionError};

/// What the user must settle before the app tries a server again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedsUser {
    /// The first connection: the user checks the fingerprint of the key the host presents.
    UnknownHostKey(PublicKey),
    /// The host presents this key, and not the confirmed one.
    HostKeyChanged(PublicKey),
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
    /// With `NeedsUser::UnknownHostKey`, what records the key once the user confirms it.
    pub unknown_key: Option<Box<HostKey>>,
}

impl From<NeedsUser> for Stop {
    fn from(needs: NeedsUser) -> Self {
        Self {
            needs,
            unknown_key: None,
        }
    }
}

/// What the user must settle after `error`. `None` for an error that the next attempt may not
/// meet, such as a network that is away.
///
/// The host key's questions would come back on every attempt. A refused key or a signature costs
/// more: sshd counts each failed login against the phone's address and then refuses it for a
/// while (`PerSourcePenalties`), and a key that asks the user would ask again.
pub fn needs_user(error: &SessionError) -> Option<Stop> {
    let SessionError::Connect(ConnectError::InProcessSsh(error)) = error else {
        return None;
    };
    match error {
        InProcessSshError::UnknownHostKey(host_key) => Some(Stop {
            needs: NeedsUser::UnknownHostKey(host_key.key().clone()),
            unknown_key: Some(host_key.clone()),
        }),
        InProcessSshError::HostKeyChanged { host_key, .. } => {
            Some(NeedsUser::HostKeyChanged(host_key.key().clone()).into())
        }
        InProcessSshError::LoginRefused { user, .. } => {
            Some(NeedsUser::KeyRefused { user: user.clone() }.into())
        }
        InProcessSshError::SignTimeout => Some(NeedsUser::SignTimeout.into()),
        InProcessSshError::Sign(source) => {
            Some(NeedsUser::SignFailed(state::error_chain(source)).into())
        }
        InProcessSshError::Tcp { .. }
        | InProcessSshError::HostCertificate
        | InProcessSshError::KnownHosts { .. }
        | InProcessSshError::KnownHostsLine { .. }
        | InProcessSshError::Protocol(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use cockpit_client::ssh_key::HashAlg;
    use cockpit_client::{CloseError, SignError};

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
    fn an_error_the_next_attempt_may_not_meet_is_retried() {
        let path = PathBuf::from("/app/known_hosts");
        let errors = [
            SessionError::Closed(CloseError::Closed),
            SessionError::Connect(ConnectError::Timeout),
            SessionError::Connect(ConnectError::VersionMismatch { daemon: 1 }),
            SessionError::Connect(ConnectError::Ssh {
                stderr: "yetack: not found".to_owned(),
            }),
            ssh(InProcessSshError::Tcp {
                host: "lark".to_owned(),
                port: 22,
                source: io::Error::other("unreachable"),
            }),
            ssh(InProcessSshError::HostCertificate),
            ssh(InProcessSshError::KnownHosts {
                path: path.clone(),
                source: io::Error::other("unreadable"),
            }),
            ssh(InProcessSshError::KnownHostsLine { path, line: 2 }),
        ];

        for error in errors {
            assert_eq!(needs_user(&error), None, "{error}");
        }
    }
}
