//! SSH spoken by this process instead of the `ssh` program, for a platform that has none, such
//! as Android. It carries the same bytes as `ssh <host> yetack bridge`.

mod connect;
mod host_key;
mod known_hosts;
mod signer;
#[cfg(test)]
mod test_host;

pub(crate) use connect::{InProcessConnection, connect};
pub use connect::{InProcessSshError, SshTarget, UserStep};
pub use host_key::HostKey;
pub use known_hosts::{forget_all_hosts, forget_host};
/// The key and signature types an `SshSigner` deals in.
pub use russh::keys::ssh_key;
pub use signer::{ClientKey, KeyFile, KeyFileError, SignError, SignFuture, SshSigner};
