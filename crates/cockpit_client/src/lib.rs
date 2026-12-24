//! A connection to a Yetack daemon, over its local socket, an SSH bridge, or an
//! in-memory stream to a daemon in the same process. With the `russh` feature, the SSH bridge
//! can also run over an SSH client in this process, without the `ssh` program.
//!
//! [`Session`] is what an app keeps: it reconnects after a drop and reports every change of
//! connection. [`Connection`] is one connection, for a command that runs once.

mod connection;
mod error;
#[cfg(feature = "russh")]
mod in_process_ssh;
mod lossy_channel;
mod requester;
mod session;
#[cfg(test)]
#[cfg(unix)]
mod test_daemon;
mod transport;

pub use connection::{Connection, LiveOutput, Welcome};
pub use error::{CloseError, ConnectError, RequestError};
#[cfg(feature = "russh")]
pub use in_process_ssh::{
    ClientKey, HostKey, InProcessSshError, KeyFile, KeyFileError, SignError, SignFuture, SshSigner,
    SshTarget, UserStep, forget_all_hosts, forget_host, ssh_key,
};
pub use requester::Requester;
pub use session::{Backoff, Session, SessionError, SessionUpdate};
pub use transport::{
    BRIDGE_SUBCOMMAND, InAppLink, Transport, set_host_environment, ssh_inline_command,
    ssh_script_command,
};
