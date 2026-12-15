//! An SSH connection in this process that runs `<remote_command> bridge` on the host.

use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, AuthResult, ChannelOpenHandle, Handle, Msg, Session};
use russh::keys::ssh_key::{Fingerprint, Signature};
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelReadHalf};
use tokio::io::{AsyncWrite, DuplexStream, ReadHalf};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::host_key::HostKey;
use super::signer::{ClientKey, LoginSigner, SignError, SignRequest, SshSigner};
use crate::error::ConnectError;
use crate::transport::{self, SshGuard, SshLink, StderrTail};

/// How long the TCP connection, the key exchange, the login and the channel may take together,
/// without the wait for the key's signature.
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the key may take to sign, as a key store that asks the user first does.
///
/// sshd hangs up on a client that has not logged in `LoginGraceTime` after it connected, 120
/// seconds by default. Since OpenSSH 9.8 that also adds a penalty of 10 seconds to the client's
/// address, where giving up first adds 5, and it refuses an address that reaches 15
/// (`PerSourcePenalties`). With the setup, this stays 15 seconds under the 120.
const SIGN_TIMEOUT: Duration = Duration::from_secs(75);

/// As `ServerAliveInterval=15` and `ServerAliveCountMax=4` for the `ssh` program: a dead link
/// ends after a minute of silence. russh gives up when the interval passes once more after
/// `keepalive_max` keepalives went unanswered, so 3 here is 4 there.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const KEEPALIVE_MAX: usize = 3;

/// How long the link may take none of the bytes to send. russh counts no keepalive while its write
/// waits.
const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// The encrypted bytes that wait for russh or for the link, in each direction.
const RELAY_BUFFER: usize = 64 * 1024;

/// The bytes from the host that wait for the connection to read them.
const STDOUT_BUFFER: usize = 64 * 1024;

/// The host keys this build can check, in russh's order. It has no RSA, so it does not offer it: a
/// host with only an RSA key then fails with `russh::Error::NoCommonAlgo`, which says so, rather
/// than with a signature that looks forged.
const HOST_KEY_ALGORITHMS: &[Algorithm] = &[
    Algorithm::Ed25519,
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP384,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP521,
    },
];

/// SSH's code for a channel's stderr (RFC 4254, section 5.2).
const STDERR_CODE: u32 = 1;

/// Where an SSH connection in this process goes, and how it logs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    /// A name or an address. No ssh config applies: neither an alias, nor a `ProxyJump`.
    ///
    /// The host needs an Ed25519 or ECDSA host key, as sshd makes by default. One with only an RSA
    /// host key cannot be reached: this build has no RSA, so the connection fails with
    /// `russh::Error::NoCommonAlgo`, and never gets to `InProcessSshError::UnknownHostKey`.
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The absolute path of `yetack` on the host, as for `Transport::Ssh`.
    pub remote_command: String,
    /// The file that holds the hosts' keys the user confirmed. It belongs to the app, which changes
    /// it only with `HostKey::record`, `forget_host` and `forget_all_hosts`: a connection reads it,
    /// and fails when a line is not one that `record` writes.
    pub known_hosts: PathBuf,
    pub key: ClientKey,
}

/// Why an SSH connection in this process failed before the daemon answered, or a host's key was not
/// recorded.
#[derive(Debug, thiserror::Error)]
pub enum InProcessSshError {
    #[error("cannot connect to {host} port {port}")]
    Tcp {
        host: String,
        port: u16,
        #[source]
        source: io::Error,
    },
    /// The known hosts file holds no key for the host. The connection stopped before the login.
    /// Once the user confirms the fingerprint, `HostKey::record` lets the next connection through.
    #[error("the key of {} port {} is not confirmed: {}", .0.host(), .0.port(), .0.fingerprint())]
    UnknownHostKey(Box<HostKey>),
    /// The host may be an impostor, or its key was replaced. The connection stopped before the
    /// login, so the impostor saw no signature. When the user knows that the key was replaced,
    /// `forget_host` makes the next connection ask about the new one.
    #[error("the key of {} port {} is not the one line {line} of the known hosts file holds: {}", host_key.host(), host_key.port(), host_key.fingerprint())]
    HostKeyChanged { host_key: Box<HostKey>, line: usize },
    #[error("the server offered a host certificate, which this client does not check")]
    HostCertificate,
    #[error("cannot read or write the known hosts file {}", path.display())]
    KnownHosts {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The line may have held any host's key, so no host is trusted or recorded. `forget_host`
    /// removes the line when it still names the host, and `forget_all_hosts` removes any.
    #[error("line {line} of the known hosts file {} is not one the app wrote, or repeats a host", path.display())]
    KnownHostsLine { path: PathBuf, line: usize },
    /// The server's `authorized_keys` for `user` does not hold the key.
    #[error("the server refused the key {fingerprint} for the user {user}")]
    LoginRefused {
        user: String,
        fingerprint: Fingerprint,
    },
    #[error("the key did not sign the login")]
    Sign(#[source] SignError),
    #[error("the key did not sign the login within {} seconds", SIGN_TIMEOUT.as_secs())]
    SignTimeout,
    #[error("the SSH connection failed")]
    Protocol(#[from] russh::Error),
}

/// What the user must do before a connection can succeed. Trying again without it meets the same
/// error. A failed login costs more: sshd counts each one against the address and then refuses it
/// for a while (`PerSourcePenalties`). A key that asks the user asks again.
#[derive(Debug, Clone, Copy)]
pub enum UserStep<'error> {
    /// The first connection: the user checks the fingerprint of the key the host presents, and
    /// `HostKey::record` lets the next connection through.
    UnknownHostKey(&'error HostKey),
    /// The host presents this key, and not the confirmed one. `HostKey::replace` records it in
    /// place of the confirmed one, once the user checked it on the server.
    HostKeyChanged(&'error HostKey),
    /// A line of the known hosts file is not one the app wrote, and no host is trusted until
    /// `forget_all_hosts` empties the file.
    KnownHostsLine { line: usize },
    /// The server's `authorized_keys` for `user` does not hold the key.
    KeyRefused { user: &'error str },
    /// The key did not sign in time: it waits for the user.
    SignTimeout,
    /// The key failed to sign.
    SignFailed(&'error SignError),
}

impl InProcessSshError {
    /// The step the user must take before another attempt can succeed, or `None` for an error
    /// that the next attempt may not meet, such as a network that is away.
    #[must_use]
    pub fn needs_user(&self) -> Option<UserStep<'_>> {
        match self {
            Self::UnknownHostKey(host_key) => Some(UserStep::UnknownHostKey(host_key)),
            Self::HostKeyChanged { host_key, .. } => Some(UserStep::HostKeyChanged(host_key)),
            Self::KnownHostsLine { line, .. } => Some(UserStep::KnownHostsLine { line: *line }),
            Self::LoginRefused { user, .. } => Some(UserStep::KeyRefused { user }),
            Self::SignTimeout => Some(UserStep::SignTimeout),
            Self::Sign(source) => Some(UserStep::SignFailed(source)),
            Self::Tcp { .. }
            | Self::HostCertificate
            | Self::KnownHosts { .. }
            | Self::Protocol(_) => None,
        }
    }
}

/// russh's login reports with it that the connection closed.
impl From<russh::SendError> for InProcessSshError {
    fn from(_: russh::SendError) -> Self {
        Self::Protocol(russh::Error::SendError)
    }
}

/// The SSH connection behind a link. Dropping it closes the connection.
pub(crate) struct InProcessConnection {
    _handle: Handle<HostKeyCheck>,
    /// The relay to the link, and the pump of the bridge's output.
    _tasks: JoinSet<()>,
}

/// Connects, logs in and runs the bridge.
pub(crate) async fn connect(
    target: &SshTarget,
) -> Result<SshLink<DuplexStream, Box<dyn AsyncWrite + Unpin + Send>>, ConnectError> {
    // Dropping the relay is what closes the connection: russh's own task outlives a setup that is
    // given up, and waits for as long as a write, a key exchange or a signature does.
    let mut tasks = JoinSet::new();
    let (handle, channel) = set_up(target, &mut tasks).await?;
    let (read, write) = channel.split();
    let (stdout, pump_end) = tokio::io::duplex(STDOUT_BUFFER);
    let (tail_sender, stderr_tail) = oneshot::channel();
    tasks.spawn(pump(read, pump_end, tail_sender));
    let guard = SshGuard::in_process(
        InProcessConnection {
            _handle: handle,
            _tasks: tasks,
        },
        stderr_tail,
    );
    Ok(SshLink {
        stdout,
        stdin: Box::new(write.make_writer()),
        guard,
    })
}

/// Opens the bridge within `SETUP_TIMEOUT`, which does not run while the key signs.
async fn set_up(
    target: &SshTarget,
    tasks: &mut JoinSet<()>,
) -> Result<(Handle<HostKeyCheck>, Channel<Msg>), ConnectError> {
    let (login_signer, mut sign_requests) = LoginSigner::new();
    let (link_open, mut link_closed) = oneshot::channel();
    let mut opening = pin!(open_bridge(target, login_signer, link_open, tasks));
    let mut setup = pin!(tokio::time::sleep(SETUP_TIMEOUT));
    loop {
        tokio::select! {
            opened = &mut opening => return Ok(opened?),
            Some(request) = sign_requests.recv() => {
                let started = Instant::now();
                let signature = sign(target.key.signer(), &request, &mut link_closed).await?;
                let deadline = setup.deadline() + started.elapsed();
                setup.as_mut().reset(deadline);
                request.answer(signature);
            }
            () = &mut setup => return Err(ConnectError::Timeout),
        }
    }
}

/// Waits for the key to sign, as long as the link is open.
async fn sign(
    signer: &dyn SshSigner,
    request: &SignRequest,
    link_closed: &mut oneshot::Receiver<Infallible>,
) -> Result<Signature, InProcessSshError> {
    let signing = tokio::time::timeout(SIGN_TIMEOUT, signer.sign(request.data()));
    tokio::select! {
        signed = signing => signed
            .map_err(|_elapsed| InProcessSshError::SignTimeout)?
            .map_err(InProcessSshError::Sign),
        _ = link_closed => Err(InProcessSshError::Protocol(russh::Error::Disconnect)),
    }
}

/// `link_open` is dropped when the link closes.
async fn open_bridge(
    target: &SshTarget,
    login_signer: LoginSigner,
    link_open: oneshot::Sender<Infallible>,
    tasks: &mut JoinSet<()>,
) -> Result<(Handle<HostKeyCheck>, Channel<Msg>), InProcessSshError> {
    let tcp_error = |source| InProcessSshError::Tcp {
        host: target.host.clone(),
        port: target.port,
        source,
    };
    let tcp = TcpStream::connect((target.host.as_str(), target.port))
        .await
        .map_err(tcp_error)?;
    // The protocol's messages are small, and Nagle's algorithm would hold each one back.
    tcp.set_nodelay(true).map_err(tcp_error)?;
    let (near, far) = tokio::io::duplex(RELAY_BUFFER);
    tasks.spawn(async move {
        let _link_open = link_open;
        relay(tcp, far).await;
    });
    let config = client::Config {
        keepalive_interval: Some(KEEPALIVE_INTERVAL),
        keepalive_max: KEEPALIVE_MAX,
        preferred: russh::Preferred {
            key: HOST_KEY_ALGORITHMS.into(),
            ..russh::Preferred::DEFAULT
        },
        ..client::Config::default()
    };
    let check = HostKeyCheck {
        host: target.host.clone(),
        port: target.port,
        known_hosts: target.known_hosts.clone(),
    };
    let mut handle = client::connect_stream(Arc::new(config), near, check).await?;
    log_in(&mut handle, target, login_signer).await?;
    let channel = handle.channel_open_session().await?;
    // As ssh joins the words of a command.
    let command = transport::bridge_words(&target.remote_command).join(" ");
    channel.exec(true, command).await?;
    Ok((handle, channel))
}

async fn log_in(
    handle: &mut Handle<HostKeyCheck>,
    target: &SshTarget,
    mut login_signer: LoginSigner,
) -> Result<(), InProcessSshError> {
    let public_key = target.key.signer().public_key();
    let outcome = handle
        .authenticate_publickey_with(
            target.user.as_str(),
            public_key.clone(),
            None,
            &mut login_signer,
        )
        .await?;
    match outcome {
        AuthResult::Success => Ok(()),
        // russh reports a connection that closed as a refusal that offers no other method.
        AuthResult::Failure {
            remaining_methods, ..
        } if remaining_methods.is_empty() && handle.is_closed() => {
            Err(InProcessSshError::Protocol(russh::Error::Disconnect))
        }
        AuthResult::Failure { .. } => Err(InProcessSshError::LoginRefused {
            user: target.user.clone(),
            fingerprint: public_key.fingerprint(HashAlg::Sha256),
        }),
    }
}

/// Copies the encrypted bytes between the link and russh, until either ends or the link stalls.
async fn relay(tcp: TcpStream, russh: DuplexStream) {
    let (mut tcp_read, tcp_write) = tcp.into_split();
    let (russh_read, mut russh_write) = tokio::io::split(russh);
    let end = tokio::select! {
        received = tokio::io::copy(&mut tcp_read, &mut russh_write) => received.map(drop),
        sent = send(russh_read, tcp_write) => sent,
    };
    if let Err(error) = end {
        tracing::warn!("ssh: the link failed: {error}");
    }
}

/// Copies what russh writes to the link, and fails once the link takes nothing for
/// `WRITE_STALL_TIMEOUT`.
async fn send(mut russh: ReadHalf<DuplexStream>, mut tcp: OwnedWriteHalf) -> io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut chunk = vec![0; RELAY_BUFFER];
    loop {
        let read = russh.read(&mut chunk).await?;
        let mut unsent = chunk.get(..read).unwrap_or_default();
        if unsent.is_empty() {
            return Ok(());
        }
        while !unsent.is_empty() {
            let written = tokio::time::timeout(WRITE_STALL_TIMEOUT, tcp.write(unsent)).await??;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            unsent = unsent.get(written..).unwrap_or_default();
        }
    }
}

/// Copies the bridge's stdout to the connection, and keeps the end of its stderr. The bridge's end
/// of file ends the connection's stdout.
async fn pump(
    mut read: ChannelReadHalf,
    mut stdout: DuplexStream,
    tail_sender: oneshot::Sender<String>,
) {
    use tokio::io::AsyncWriteExt;

    let mut stderr = StderrTail::default();
    while let Some(message) = read.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if stdout.write_all(&data).await.is_err() {
                    break;
                }
            }
            ChannelMsg::ExtendedData { data, ext } if ext == STDERR_CODE => stderr.push(&data),
            ChannelMsg::Failure => {
                stderr.push(b"the server refused to run the bridge");
                break;
            }
            ChannelMsg::Eof => {
                if stdout.shutdown().await.is_err() {
                    break;
                }
            }
            ChannelMsg::ExitStatus { exit_status } => {
                tracing::debug!(exit_status, "the bridge exited");
            }
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    // The connection may not wait for it.
    let _ = tail_sender.send(stderr.into_text());
}

/// Checks the host's key against the known hosts file, and refuses every channel the server
/// opens: no agent, X11 or port forwarding reaches this machine.
pub(crate) struct HostKeyCheck {
    host: String,
    port: u16,
    known_hosts: PathBuf,
}

impl client::Handler for HostKeyCheck {
    type Error = InProcessSshError;

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                HostKey::new(self.host.clone(), self.port, key.clone()).check(&self.known_hosts)?;
                Ok(true)
            }
            PublicKeyOrCertificate::Certificate(_) => Err(InProcessSshError::HostCertificate),
        }
    }

    // Dropping `reply` refuses the channel.
    async fn server_channel_open_agent_forward(
        &mut self,
        _channel: Channel<Msg>,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        _channel: Channel<Msg>,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use russh::keys::PublicKey;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;

    use super::*;
    use crate::in_process_ssh::signer::{KeyFile, SignFuture};
    use crate::in_process_ssh::test_host::{self, Login, TestHost, TestLogin};

    type Link = SshLink<DuplexStream, Box<dyn AsyncWrite + Unpin + Send>>;

    /// Reads until the client's end of the connection closes.
    async fn closed(mut tcp: TcpStream) {
        let mut chunk = vec![0; 64 * 1024];
        // A reset closes it too.
        while tcp.read(&mut chunk).await.is_ok_and(|read| read > 0) {}
    }

    async fn connected(host: &TestHost) -> (Link, TestLogin) {
        let target = host.target();
        let (link, login) =
            test_host::in_time(async { tokio::join!(connect(&target), host.serve(Login::Accept)) })
                .await;
        (link.unwrap(), login)
    }

    /// The client's end of a connection to a host that answers the login with `login`.
    async fn logged_in(
        host: &TestHost,
        login: Login,
        target: SshTarget,
    ) -> Result<Link, ConnectError> {
        let (link, _login) =
            test_host::in_time(async { tokio::join!(connect(&target), host.serve(login)) }).await;
        link
    }

    /// A key whose store does not sign.
    struct LockedKey(PublicKey);

    impl SshSigner for LockedKey {
        fn public_key(&self) -> &PublicKey {
            &self.0
        }

        fn sign<'a>(&'a self, _data: &'a [u8]) -> SignFuture<'a> {
            let locked = io::Error::other("the key store is locked");
            Box::pin(async move { Err(SignError::new(locked)) })
        }
    }

    #[tokio::test]
    async fn giving_up_during_the_key_exchange_closes_the_connection() {
        let host = TestHost::new().await;
        let target = host.target();
        let silent = test_host::in_time(async {
            tokio::select! {
                _ = connect(&target) => panic!("the key exchange cannot end"),
                tcp = async {
                    let mut tcp = host.accept().await;
                    tcp.write_all(b"SSH-2.0-silent\r\n").await.unwrap();
                    // The client's version, then its key exchange.
                    let mut received = Vec::new();
                    while received.len() < 512 {
                        tcp.read_buf(&mut received).await.unwrap();
                    }
                    tcp
                } => tcp,
            }
        })
        .await;

        test_host::in_time(closed(silent)).await;
    }

    #[tokio::test]
    async fn a_host_that_says_nothing_times_out() {
        let host = TestHost::new().await;

        tokio::time::pause();
        let started = Instant::now();
        let result = connect(&host.target()).await;

        assert!(
            matches!(&result, Err(ConnectError::Timeout)),
            "{:?}",
            result.err()
        );
        assert!(started.elapsed() >= SETUP_TIMEOUT);
    }

    #[tokio::test]
    async fn dropping_the_guard_closes_the_connection() {
        let host = TestHost::new().await;
        let (link, login) = connected(&host).await;

        drop(link.guard);

        let SshLink { stdout, stdin, .. } = link;
        test_host::in_time(login.session).await.ok();
        drop((stdout, stdin));
    }

    #[tokio::test]
    async fn a_dead_link_ends_in_about_a_minute_while_a_write_waits() {
        let host = TestHost::new().await;
        let (mut link, login) = connected(&host).await;
        let _tcp = login.freeze().await;
        let write = tokio::spawn(async move {
            let _ = link.stdin.write_all(&vec![0; 32 * 1024 * 1024]).await;
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!write.is_finished(), "the write waits for the link");

        tokio::time::pause();
        let started = Instant::now();
        let mut stdout = Vec::new();
        let end = tokio::time::timeout(
            Duration::from_secs(600),
            link.stdout.read_to_end(&mut stdout),
        )
        .await;

        assert!(end.is_ok(), "the connection ended");
        let waited = started.elapsed();
        assert!(
            waited > Duration::from_secs(30) && waited < Duration::from_secs(90),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn a_dead_link_ends_in_about_a_minute() {
        let host = TestHost::new().await;
        let (mut link, login) = connected(&host).await;
        let _tcp = login.freeze().await;

        tokio::time::pause();
        let started = Instant::now();
        let mut stdout = Vec::new();
        let end = tokio::time::timeout(
            Duration::from_secs(600),
            link.stdout.read_to_end(&mut stdout),
        )
        .await;

        assert!(end.is_ok(), "the connection ended");
        let waited = started.elapsed();
        assert!(
            waited > Duration::from_secs(45) && waited < Duration::from_secs(90),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn a_connection_that_closes_during_the_login_is_no_refusal() {
        let host = TestHost::new().await;

        let result = logged_in(&host, Login::HangUp, host.target()).await;

        assert!(
            matches!(
                &result,
                Err(ConnectError::InProcessSsh(InProcessSshError::Protocol(_)))
            ),
            "{:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn a_refused_key_is_a_refusal() {
        let host = TestHost::new().await;

        let result = logged_in(&host, Login::Refuse, host.target()).await;

        assert!(
            matches!(
                &result,
                Err(ConnectError::InProcessSsh(
                    InProcessSshError::LoginRefused { .. }
                ))
            ),
            "{:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn a_key_that_does_not_sign_says_why() {
        let host = TestHost::new().await;
        let mut target = host.target();
        target.key = ClientKey::new(LockedKey(target.key.signer().public_key().clone()));

        let result = logged_in(&host, Login::Accept, target).await;

        match result {
            Err(ConnectError::InProcessSsh(InProcessSshError::Sign(error))) => {
                assert_eq!(error.to_string(), "the key store is locked");
            }
            other => panic!("the key signed: {:?}", other.err()),
        }
    }

    /// A key that signs after `delay`, as one that asks the user, or never. The clock skips the
    /// wait, and runs on its own again after it: a paused clock would also skip the network.
    struct SlowKey {
        key: KeyFile,
        delay: Option<Duration>,
        asked: Arc<Notify>,
    }

    impl SshSigner for SlowKey {
        fn public_key(&self) -> &PublicKey {
            self.key.public_key()
        }

        fn sign<'a>(&'a self, data: &'a [u8]) -> SignFuture<'a> {
            Box::pin(async move {
                self.asked.notify_one();
                let Some(delay) = self.delay else {
                    return std::future::pending().await;
                };
                tokio::time::pause();
                tokio::time::sleep(delay).await;
                tokio::time::resume();
                self.key.sign(data).await
            })
        }
    }

    /// A target whose key signs after `delay`, or never, and what tells that the key was asked.
    fn slow_target(host: &TestHost, delay: Option<Duration>) -> (SshTarget, Arc<Notify>) {
        let asked = Arc::new(Notify::new());
        let mut target = host.target();
        target.key = ClientKey::new(SlowKey {
            key: host.client_key(),
            delay,
            asked: asked.clone(),
        });
        (target, asked)
    }

    #[tokio::test]
    async fn a_signature_may_take_longer_than_the_setup() {
        let host = TestHost::new().await;
        let delay = SIGN_TIMEOUT - Duration::from_secs(1);
        let (target, _asked) = slow_target(&host, Some(delay));

        let started = Instant::now();
        let (link, _login) = tokio::join!(connect(&target), host.serve(Login::Accept));

        assert!(link.is_ok(), "{:?}", link.err());
        assert!(started.elapsed() >= delay);
    }

    #[tokio::test]
    async fn a_signature_that_never_comes_ends_at_its_own_limit() {
        let host = TestHost::new().await;
        let (target, asked) = slow_target(&host, None);

        let started = Instant::now();
        let (link, login) = tokio::join!(connect(&target), async {
            let login = host.serve(Login::Accept).await;
            asked.notified().await;
            tokio::time::pause();
            login
        });

        assert!(
            matches!(
                &link,
                Err(ConnectError::InProcessSsh(InProcessSshError::SignTimeout))
            ),
            "{:?}",
            link.err()
        );
        let waited = started.elapsed();
        assert!(
            waited >= SIGN_TIMEOUT && waited < SIGN_TIMEOUT + SETUP_TIMEOUT,
            "{waited:?}"
        );
        tokio::time::resume();
        test_host::in_time(login.session).await.ok();
    }

    /// sshd's `LoginGraceTime`, which runs from the connection on.
    #[test]
    fn the_setup_and_the_signature_end_before_the_servers_login_grace() {
        const LOGIN_GRACE: Duration = Duration::from_secs(120);

        assert!(SETUP_TIMEOUT + SIGN_TIMEOUT + Duration::from_secs(15) <= LOGIN_GRACE);
    }

    #[tokio::test]
    async fn the_setup_keeps_its_limit_around_the_signature() {
        let host = TestHost::new().await;
        let delay = Duration::from_secs(40);
        let (target, asked) = slow_target(&host, Some(delay));

        let started = Instant::now();
        let (link, _tcp) = tokio::join!(connect(&target), async {
            let login = host.serve(Login::Accept).await;
            asked.notified().await;
            // The host never sees the signature.
            let tcp = login.freeze().await;
            tokio::time::sleep(delay + Duration::from_secs(1)).await;
            tokio::time::pause();
            tcp
        });

        assert!(
            matches!(&link, Err(ConnectError::Timeout)),
            "{:?}",
            link.err()
        );
        let waited = started.elapsed();
        let limit = SETUP_TIMEOUT + delay;
        assert!(
            waited > limit - Duration::from_secs(5) && waited < limit + Duration::from_secs(5),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn giving_up_while_the_key_signs_closes_the_connection() {
        let host = TestHost::new().await;
        let (target, asked) = slow_target(&host, None);

        let login = test_host::in_time(async {
            tokio::select! {
                _ = connect(&target) => panic!("the key never signs"),
                login = async {
                    let login = host.serve(Login::Accept).await;
                    asked.notified().await;
                    login
                } => login,
            }
        })
        .await;

        test_host::in_time(login.session).await.ok();
    }

    #[tokio::test]
    async fn a_server_that_hangs_up_while_the_key_signs_ends_the_wait() {
        let host = TestHost::new().await;
        let (target, asked) = slow_target(&host, None);

        let (link, ()) = test_host::in_time(async {
            tokio::join!(connect(&target), async {
                let login = host.serve(Login::Accept).await;
                asked.notified().await;
                drop(login.freeze().await);
            })
        })
        .await;

        assert!(
            matches!(
                &link,
                Err(ConnectError::InProcessSsh(InProcessSshError::Protocol(
                    russh::Error::Disconnect
                )))
            ),
            "{:?}",
            link.err()
        );
    }

    #[tokio::test]
    async fn every_channel_the_server_opens_is_refused() {
        let host = TestHost::new().await;
        let (_link, login) = connected(&host).await;
        let server = login.session.handle();

        let opened = test_host::in_time(async {
            [
                ("agent", server.channel_open_agent().await),
                ("x11", server.channel_open_x11("127.0.0.1", 6000).await),
                ("session", server.channel_open_session().await),
                (
                    "forwarded port",
                    server
                        .channel_open_forwarded_tcpip("127.0.0.1", 80, "127.0.0.1", 81)
                        .await,
                ),
                (
                    "forwarded socket",
                    server
                        .channel_open_forwarded_streamlocal("/tmp/socket")
                        .await,
                ),
                (
                    "direct port",
                    server
                        .channel_open_direct_tcpip("127.0.0.1", 80, "127.0.0.1", 81)
                        .await,
                ),
                (
                    "direct socket",
                    server.channel_open_direct_streamlocal("/tmp/socket").await,
                ),
            ]
        })
        .await;

        for (kind, result) in opened {
            assert!(
                matches!(&result, Err(russh::Error::ChannelOpenFailure(_))),
                "{kind}: {:?}",
                result.err()
            );
        }
    }

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID0o7o/Tsk9iPIMFMw13k/npUcF3TBbplGrfVSYSgQyW";

    fn host_key() -> Box<HostKey> {
        let key = PublicKey::from_openssh(KEY).unwrap();
        Box::new(HostKey::new("lark".to_owned(), 22, key))
    }

    #[test]
    fn a_host_key_a_refused_key_or_a_signature_needs_the_user() {
        let unknown = InProcessSshError::UnknownHostKey(host_key());
        let changed = InProcessSshError::HostKeyChanged {
            host_key: host_key(),
            line: 3,
        };
        let refused = InProcessSshError::LoginRefused {
            user: "ops".to_owned(),
            fingerprint: host_key().key().fingerprint(HashAlg::Sha256),
        };
        let failed =
            InProcessSshError::Sign(SignError::new(io::Error::other("the store is locked")));

        assert!(matches!(
            unknown.needs_user(),
            Some(UserStep::UnknownHostKey(key)) if *key == *host_key()
        ));
        assert!(matches!(
            changed.needs_user(),
            Some(UserStep::HostKeyChanged(key)) if *key == *host_key()
        ));
        assert!(matches!(
            refused.needs_user(),
            Some(UserStep::KeyRefused { user: "ops" })
        ));
        assert!(matches!(
            InProcessSshError::SignTimeout.needs_user(),
            Some(UserStep::SignTimeout)
        ));
        assert!(matches!(
            failed.needs_user(),
            Some(UserStep::SignFailed(error)) if error.to_string() == "the store is locked"
        ));
        assert!(
            ConnectError::from(InProcessSshError::SignTimeout)
                .needs_user()
                .is_some(),
            "the connection's error says it too"
        );
    }

    #[test]
    fn a_line_the_app_did_not_write_needs_the_user() {
        let damaged = InProcessSshError::KnownHostsLine {
            path: PathBuf::from("/app/known_hosts"),
            line: 2,
        };

        assert!(matches!(
            damaged.needs_user(),
            Some(UserStep::KnownHostsLine { line: 2 })
        ));
    }

    #[test]
    fn an_error_the_next_attempt_may_not_meet_needs_no_user() {
        let path = PathBuf::from("/app/known_hosts");
        let errors = [
            ConnectError::Timeout,
            ConnectError::VersionMismatch { daemon: 1 },
            ConnectError::Ssh {
                stderr: "yetack: not found".to_owned(),
            },
            ConnectError::from(InProcessSshError::Tcp {
                host: "lark".to_owned(),
                port: 22,
                source: io::Error::other("unreachable"),
            }),
            ConnectError::from(InProcessSshError::HostCertificate),
            ConnectError::from(InProcessSshError::KnownHosts {
                path,
                source: io::Error::other("unreadable"),
            }),
        ];

        for error in errors {
            assert!(error.needs_user().is_none(), "{error}");
        }
    }
}
