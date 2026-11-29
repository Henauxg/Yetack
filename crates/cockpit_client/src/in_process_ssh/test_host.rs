//! An SSH server for tests: a russh server on 127.0.0.1 that takes the client's key and starts
//! nothing for its command.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, RunningSession, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, server};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::connect::SshTarget;
use super::host_key::HostKey;
use super::signer::{ClientKey, KeyFile};

// Throwaway public keys, made for these tests and then deleted with their private halves.
pub(super) const FIRST: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDVw80+6Ido9Y4YQeP+IsF6adzYPdQ2yBwZzd+0bxNkV";
pub(super) const SECOND: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGPEiFujbCSH9OeTqT9BtgTYGjB74H8SsDbcYqbf34pf";
pub(super) const P256: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBHd4RxwxaHP2vFwSiijFJpT05TohBLjxnESdK4Ezxhowq9bwwwLRP8M54R0KTVgelKXljRwEp/evBcDrDYzRFIw=";

const HOST: &str = "127.0.0.1";
const USER: &str = "somebody";

/// More than a TCP connection on this machine holds without its reader.
const WINDOW: u32 = 64 * 1024 * 1024;

pub(super) struct TestHost {
    folder: TempDir,
    listener: TcpListener,
}

/// A login at the host, over a link the test can freeze.
pub(super) struct TestLogin {
    pub(super) session: RunningSession<HostHandler>,
    freeze: oneshot::Sender<()>,
    relay: JoinHandle<TcpStream>,
}

/// How the host answers a key that signed its login.
#[derive(Clone, Copy)]
pub(super) enum Login {
    Accept,
    Refuse,
    /// Closes the connection.
    HangUp,
}

pub(super) struct HostHandler {
    login: Login,
}

/// Runs `future`, and fails the test when it takes more than 5 seconds.
pub(super) async fn in_time<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("done within 5 seconds")
}

pub(super) fn host_key(host: &str, port: u16, key: &str) -> HostKey {
    HostKey::new(host.to_owned(), port, PublicKey::from_openssh(key).unwrap())
}

fn host_private_key() -> PrivateKey {
    Ed25519Keypair::from_seed(&[1; 32]).into()
}

impl TestHost {
    /// A host whose key the known hosts file of `target` holds.
    pub(super) async fn new() -> Self {
        let host = Self {
            folder: tempfile::tempdir().unwrap(),
            listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap(),
        };
        HostKey::new(
            HOST.to_owned(),
            host.port(),
            host_private_key().public_key().clone(),
        )
        .record(&host.known_hosts())
        .unwrap();
        host
    }

    pub(super) fn target(&self) -> SshTarget {
        SshTarget {
            host: HOST.to_owned(),
            port: self.port(),
            user: USER.to_owned(),
            remote_command: "/opt/yetack".to_owned(),
            known_hosts: self.known_hosts(),
            key: ClientKey::new(self.client_key()),
        }
    }

    pub(super) async fn accept(&self) -> TcpStream {
        self.listener.accept().await.unwrap().0
    }

    /// Accepts a connection and speaks SSH on it, up to the answer to its login.
    pub(super) async fn serve(&self, login: Login) -> TestLogin {
        let mut tcp = self.accept().await;
        let (mut near, far) = tokio::io::duplex(64 * 1024);
        let (freeze, frozen) = oneshot::channel();
        let relay = tokio::spawn(async move {
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut tcp, &mut near) => {}
                _ = frozen => {}
            }
            tcp
        });
        let config = server::Config {
            keys: vec![host_private_key()],
            window_size: WINDOW,
            ..server::Config::default()
        };
        let session = server::run_stream(Arc::new(config), far, HostHandler { login })
            .await
            .unwrap();
        TestLogin {
            session,
            freeze,
            relay,
        }
    }

    fn port(&self) -> u16 {
        self.listener.local_addr().unwrap().port()
    }

    fn known_hosts(&self) -> PathBuf {
        self.folder.path().join("known_hosts")
    }

    pub(super) fn client_key(&self) -> KeyFile {
        let path = self.folder.path().join("client_key");
        let key: PrivateKey = Ed25519Keypair::from_seed(&[2; 32]).into();
        std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap()).unwrap();
        KeyFile::load(&path).unwrap()
    }
}

impl TestLogin {
    /// Stops reading from the client and writing to it, as a dead link does. The TCP connection
    /// stays open until the returned stream is dropped.
    pub(super) async fn freeze(self) -> TcpStream {
        self.freeze.send(()).unwrap();
        self.relay.await.unwrap()
    }
}

impl server::Handler for HostHandler {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        match self.login {
            Login::Accept => Ok(Auth::Accept),
            Login::Refuse => Ok(Auth::reject()),
            Login::HangUp => Err(russh::Error::Disconnect),
        }
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }
}
