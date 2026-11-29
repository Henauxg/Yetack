//! `Transport::InProcessSsh` against a real OpenSSH server: a throwaway `sshd` that runs as the
//! current user on 127.0.0.1, with its own host key and `authorized_keys` in a temporary folder,
//! and `yetack serve` behind it with a shell script that echoes its stdin as `claude`.
//!
//! The tests need `/usr/sbin/sshd`, `ssh-keygen` and a built `yetack`, so they are ignored:
//!
//! ```sh
//! cargo build -p yetack
//! YETACK_BINARY=$PWD/target/debug/yetack \
//!     cargo test -p cockpit_client --features russh --test russh_sshd -- --ignored
//! ```

#![cfg(unix)]
#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test code: a failure is a failed test"
)]

use std::fs::{File, Permissions};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{
    Backoff, ClientKey, ConnectError, Connection, HostKey, InProcessSshError, KeyFile,
    KeyFileError, Session, SessionUpdate, SignFuture, SshSigner, SshTarget, Transport,
};
use cockpit_protocol::{Catchup, Event, Request, ResponseBody, StartParams};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(15);
const SSHD: &str = "/usr/sbin/sshd";
const HOST: &str = "127.0.0.1";

/// `sshd` and the daemon, each in its own process, and their files.
struct Server {
    temp: TempDir,
    port: u16,
    sshd: Child,
    daemon: Child,
}

impl Server {
    fn start() -> Self {
        let yetack = PathBuf::from(
            std::env::var_os("YETACK_BINARY").expect("YETACK_BINARY names a built yetack"),
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        std::fs::create_dir(path.join("work")).unwrap();
        keygen(&path.join("host_key"), &["-t", "ed25519"]);
        keygen(&path.join("client_ed25519"), &["-t", "ed25519"]);
        keygen(&path.join("client_p256"), &["-t", "ecdsa", "-b", "256"]);
        keygen(&path.join("stranger"), &["-t", "ed25519"]);
        let authorized = [
            std::fs::read_to_string(path.join("client_ed25519.pub")).unwrap(),
            std::fs::read_to_string(path.join("client_p256.pub")).unwrap(),
        ]
        .concat();
        std::fs::write(path.join("authorized_keys"), authorized).unwrap();

        let claude = path.join("echo-claude");
        write_script(&claude, "#!/bin/sh\nexec cat\n");
        let state = path.join("state");
        // The host's shell runs the remote command with the user's environment, so the script
        // names the test's state folder.
        write_script(
            &path.join("yetack-remote"),
            &format!(
                "#!/bin/sh\nexec '{}' --state-dir '{}' \"$@\"\n",
                yetack.display(),
                state.display()
            ),
        );
        let daemon = Command::new(&yetack)
            .args(["serve", "--state-dir"])
            .arg(&state)
            .env("YETACK_CLAUDE", &claude)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(path.join("serve.log")).unwrap())
            .spawn()
            .unwrap();

        let port = free_port();
        let sshd = spawn_sshd(path, port, "host_key", "");

        let server = Self {
            temp,
            port,
            sshd,
            daemon,
        };
        server.wait_until_it_listens();
        server
    }

    /// Replaces `sshd` by one on the same port that presents another host key.
    fn change_host_key(&mut self, host_key: &str) {
        self.restart_sshd(host_key, "");
    }

    /// Replaces `sshd` by one on the same port with more lines of config.
    fn restart_sshd(&mut self, host_key: &str, config: &str) {
        self.sshd.kill().unwrap();
        self.sshd.wait().unwrap();
        self.sshd = spawn_sshd(self.temp.path(), self.port, host_key, config);
        self.wait_until_it_listens();
    }

    fn wait_until_it_listens(&self) {
        let socket = self.path("state").join("yetack.sock");
        let deadline = Instant::now() + WAIT;
        // The daemon first: sshd penalizes an address that connects repeatedly without a login.
        while UnixStream::connect(&socket).is_err()
            || TcpStream::connect((HOST, self.port)).is_err()
        {
            assert!(
                Instant::now() < deadline,
                "sshd or the daemon did not start: {}",
                self.logs()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes the host's key to the known hosts file, as a user who confirmed it earlier.
    fn know_host_key(&self) {
        let key = std::fs::read_to_string(self.path("host_key.pub")).unwrap();
        let line = format!("[{HOST}]:{} {}\n", self.port, key.trim_end());
        std::fs::write(self.path("known_hosts"), line).unwrap();
    }

    /// Whether a client asked the current `sshd` to log in.
    fn saw_a_login(&self) -> bool {
        let log = std::fs::read_to_string(self.path("sshd.log")).unwrap();
        log.contains("userauth-request for user")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn target(&self, key: &str) -> SshTarget {
        SshTarget {
            host: HOST.to_owned(),
            port: self.port,
            user: current_user(),
            remote_command: self.path("yetack-remote").display().to_string(),
            known_hosts: self.path("known_hosts"),
            key: ClientKey::new(KeyFile::load(&self.path(key)).unwrap()),
        }
    }

    fn transport(&self, key: &str) -> Transport {
        Transport::InProcessSsh(self.target(key))
    }

    /// Kills every `yetack bridge` that serves this test's daemon, as a dropped link would end
    /// them.
    fn kill_bridges(&self) -> usize {
        let state = self.path("state").display().to_string();
        let mut killed = 0;
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let Ok(command_line) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let words: Vec<&[u8]> = command_line.split(|&byte| byte == 0).collect();
            let is_bridge =
                words.contains(&state.as_bytes()) && words.contains(&b"bridge".as_slice());
            if is_bridge {
                let pid = entry.file_name().to_string_lossy().into_owned();
                let status = Command::new("kill").args(["-KILL", &pid]).status().unwrap();
                killed += usize::from(status.success());
            }
        }
        killed
    }

    fn logs(&self) -> String {
        let read = |name| std::fs::read_to_string(self.path(name)).unwrap_or_default();
        format!("sshd:\n{}\nserve:\n{}", read("sshd.log"), read("serve.log"))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        for child in [&mut self.sshd, &mut self.daemon] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Writes a key pair without a passphrase: the private key at `path`, the public one beside it.
fn keygen(path: &Path, kind: &[&str]) {
    let status = Command::new("ssh-keygen")
        .args(["-q", "-N", "", "-C", ""])
        .args(kind)
        .arg("-f")
        .arg(path)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "ssh-keygen {kind:?}");
}

/// An `sshd` on `HOST` and `port` that takes only the keys of `authorized_keys`, forwards nothing,
/// and logs each login request. `config` holds more lines of its config.
fn spawn_sshd(folder: &Path, port: u16, host_key: &str, config: &str) -> Child {
    let config = format!(
        "ListenAddress {HOST}\n\
         Port {port}\n\
         HostKey {host_key}\n\
         PidFile {pid_file}\n\
         AuthorizedKeysFile {authorized_keys}\n\
         StrictModes no\n\
         UsePAM no\n\
         PasswordAuthentication no\n\
         KbdInteractiveAuthentication no\n\
         PubkeyAuthentication yes\n\
         AllowAgentForwarding no\n\
         AllowTcpForwarding no\n\
         X11Forwarding no\n\
         LogLevel DEBUG1\n\
         {config}",
        host_key = folder.join(host_key).display(),
        pid_file = folder.join("sshd.pid").display(),
        authorized_keys = folder.join("authorized_keys").display(),
    );
    std::fs::write(folder.join("sshd_config"), config).unwrap();
    Command::new(SSHD)
        .args(["-D", "-e", "-f"])
        .arg(folder.join("sshd_config"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(folder.join("sshd.log")).unwrap())
        .spawn()
        .unwrap_or_else(|error| panic!("{SSHD}, OpenSSH's server, does not start: {error}"))
}

fn write_script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

/// The processes under `pid`: OpenSSH's session process, its child that speaks to the network,
/// and the bridge.
fn descendants(pid: u32) -> Vec<String> {
    let mut parents = vec![pid.to_string()];
    let mut found = Vec::new();
    while let Some(parent) = parents.pop() {
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            // The fields after the command's closing parenthesis: state, then the parent's pid.
            let Some((_, fields)) = stat.rsplit_once(')') else {
                continue;
            };
            if fields.split_whitespace().nth(1) == Some(parent.as_str()) {
                let child = entry.file_name().to_string_lossy().into_owned();
                parents.push(child.clone());
                found.push(child);
            }
        }
    }
    found
}

fn signal(pids: &[String], signal: &str) {
    let status = Command::new("kill")
        .arg(signal)
        .args(pids)
        .status()
        .unwrap();
    assert!(status.success(), "kill {signal}");
}

fn current_user() -> String {
    let output = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn start_params(folder: PathBuf, title: &str) -> Request {
    Request::AgentStart(StartParams {
        folder,
        title: Some(title.to_owned()),
        model: None,
        effort: None,
        mode: None,
        prompt: None,
        account: Default::default(),
    })
}

/// The key a first connection to the server asks the user about.
async fn unknown_host_key(transport: &Transport) -> HostKey {
    match Connection::connect(transport, None).await {
        Err(ConnectError::InProcessSsh(InProcessSshError::UnknownHostKey(host_key))) => *host_key,
        other => panic!("not an unknown host key: {:?}", other.err()),
    }
}

/// What a user reads on the server: `256 SHA256:... no comment (ED25519)`.
fn ssh_keygen_fingerprint(public_key: &Path) -> String {
    let output = Command::new("ssh-keygen")
        .arg("-lf")
        .arg(public_key)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.split(' ').nth(1).unwrap().to_owned()
}

async fn next_update(session: &mut Session) -> SessionUpdate {
    tokio::time::timeout(WAIT, session.next_update())
        .await
        .expect("an update in time")
        .expect("the session runs")
}

async fn wait_connected(session: &mut Session) -> Catchup {
    loop {
        match next_update(session).await {
            SessionUpdate::Connected(welcome) => return welcome.catchup,
            SessionUpdate::Disconnected { error, .. } => eprintln!("disconnected: {error}"),
            _ => {}
        }
    }
}

async fn wait_agent_added(session: &mut Session, title: &str) {
    loop {
        if let SessionUpdate::Event(record) = next_update(session).await
            && let Event::AgentAdded(agent) = record.event
            && agent.title == title
        {
            return;
        }
    }
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn the_bridge_welcomes_reports_events_and_comes_back_after_a_drop() {
    let server = Server::start();
    server.know_host_key();

    let (connection, welcome) = Connection::connect(&server.transport("client_ed25519"), None)
        .await
        .unwrap_or_else(|error| panic!("{error:?}\n{}", server.logs()));
    let Catchup::Snapshot(snapshot) = welcome.catchup else {
        panic!("a first connection gets a snapshot");
    };
    assert!(snapshot.agents.is_empty());
    drop(connection);

    let mut session = Session::start(server.transport("client_ed25519"), Backoff::default());
    assert!(matches!(
        wait_connected(&mut session).await,
        Catchup::Snapshot(_)
    ));
    let started = session
        .request(start_params(server.path("work"), "before the drop"))
        .await
        .unwrap();
    assert!(matches!(started, ResponseBody::AgentStarted { .. }));
    wait_agent_added(&mut session, "before the drop").await;

    assert_eq!(server.kill_bridges(), 1);
    let catchup = wait_connected(&mut session).await;
    assert!(
        matches!(catchup, Catchup::Replay),
        "the session sent its last seq"
    );
    session
        .request(start_params(server.path("work"), "after the drop"))
        .await
        .unwrap();
    wait_agent_added(&mut session, "after the drop").await;

    let (_, welcome) = Connection::connect(&server.transport("client_ed25519"), None)
        .await
        .unwrap();
    let Catchup::Snapshot(snapshot) = welcome.catchup else {
        panic!("a connection without a last seq gets a snapshot");
    };
    let mut titles: Vec<String> = snapshot
        .agents
        .into_iter()
        .map(|agent| agent.title)
        .collect();
    titles.sort();
    assert_eq!(titles, ["after the drop", "before the drop"]);
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn an_ecdsa_p256_key_logs_in_through_the_signer() {
    let server = Server::start();
    server.know_host_key();

    let result = Connection::connect(&server.transport("client_p256"), None).await;

    assert!(result.is_ok(), "{:?}\n{}", result.err(), server.logs());
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_key_the_server_does_not_know_fails_the_login() {
    let server = Server::start();
    server.know_host_key();

    let result = Connection::connect(&server.transport("stranger"), None).await;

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
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn an_unknown_host_key_stops_before_the_login_until_it_is_recorded() {
    let server = Server::start();
    let transport = server.transport("client_ed25519");

    let host_key = unknown_host_key(&transport).await;

    assert_eq!((host_key.host(), host_key.port()), (HOST, server.port));
    assert_eq!(
        host_key.fingerprint().to_string(),
        ssh_keygen_fingerprint(&server.path("host_key.pub"))
    );
    assert!(!server.path("known_hosts").exists());
    assert!(!server.saw_a_login(), "{}", server.logs());

    host_key.record(&server.path("known_hosts")).unwrap();
    let result = Connection::connect(&transport, None).await;

    assert!(result.is_ok(), "{:?}\n{}", result.err(), server.logs());
    assert!(server.saw_a_login(), "{}", server.logs());
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_key_that_changes_after_the_confirmation_stops_before_the_login() {
    let mut server = Server::start();
    let transport = server.transport("client_ed25519");
    let host_key = unknown_host_key(&transport).await;
    host_key.record(&server.path("known_hosts")).unwrap();
    server.change_host_key("stranger");

    let result = Connection::connect(&transport, None).await;

    assert!(
        matches!(
            &result,
            Err(ConnectError::InProcessSsh(
                InProcessSshError::HostKeyChanged { line: 1, .. }
            ))
        ),
        "{:?}",
        result.err()
    );
    assert!(!server.saw_a_login(), "{}", server.logs());
}

/// A user who knows that the server was installed again.
#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_forgotten_host_asks_about_its_new_key() {
    let mut server = Server::start();
    let transport = server.transport("client_ed25519");
    let known_hosts = server.path("known_hosts");
    let old = unknown_host_key(&transport).await;
    old.record(&known_hosts).unwrap();
    server.change_host_key("stranger");

    cockpit_client::forget_host(&known_hosts, HOST, server.port).unwrap();
    let new = unknown_host_key(&transport).await;

    assert!(!server.saw_a_login(), "{}", server.logs());
    assert_eq!(
        new.fingerprint().to_string(),
        ssh_keygen_fingerprint(&server.path("stranger.pub"))
    );
    new.record(&known_hosts).unwrap();
    let result = Connection::connect(&transport, None).await;
    assert!(result.is_ok(), "{:?}\n{}", result.err(), server.logs());
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_known_hosts_line_not_understood_stops_before_the_login() {
    let server = Server::start();
    server.know_host_key();
    let known_hosts = server.path("known_hosts");
    let mut text = std::fs::read_to_string(&known_hosts).unwrap();
    text.push_str("other-box ssh-ed25519\n");
    std::fs::write(&known_hosts, text).unwrap();

    let result = Connection::connect(&server.transport("client_ed25519"), None).await;

    assert!(
        matches!(
            &result,
            Err(ConnectError::InProcessSsh(
                InProcessSshError::KnownHostsLine { line: 2, .. }
            ))
        ),
        "{:?}",
        result.err()
    );
    assert!(!server.saw_a_login(), "{}", server.logs());
}

/// What `SshTarget::host` says: this build offers no RSA host key.
#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_server_with_only_an_rsa_host_key_cannot_be_reached() {
    let mut server = Server::start();
    keygen(&server.path("host_rsa"), &["-t", "rsa", "-b", "3072"]);
    server.change_host_key("host_rsa");

    let result = Connection::connect(&server.transport("client_ed25519"), None).await;

    assert!(
        matches!(
            &result,
            Err(ConnectError::InProcessSsh(InProcessSshError::Protocol(
                russh::Error::NoCommonAlgo { .. }
            )))
        ),
        "{:?}",
        result.err()
    );
    assert!(!server.saw_a_login(), "{}", server.logs());

    // Beside another host key, the RSA key is not asked for.
    let other = format!("HostKey {}\n", server.path("host_key").display());
    server.restart_sshd("host_rsa", &other);
    let host_key = unknown_host_key(&server.transport("client_ed25519")).await;
    assert_eq!(
        host_key.fingerprint().to_string(),
        ssh_keygen_fingerprint(&server.path("host_key.pub"))
    );
}

/// A key that signs after `delay`, as one that asks the user.
struct SlowKey {
    key: KeyFile,
    delay: Duration,
}

impl SshSigner for SlowKey {
    fn public_key(&self) -> &PublicKey {
        self.key.public_key()
    }

    fn sign<'a>(&'a self, data: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            self.key.sign(data).await
        })
    }
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_signature_counts_against_the_servers_login_grace() {
    let mut server = Server::start();
    server.know_host_key();
    server.restart_sshd("host_key", "LoginGraceTime 5\n");
    let slow = |delay| {
        let mut target = server.target("client_ed25519");
        target.key = ClientKey::new(SlowKey {
            key: KeyFile::load(&server.path("client_ed25519")).unwrap(),
            delay,
        });
        Transport::InProcessSsh(target)
    };

    let in_time = Connection::connect(&slow(Duration::from_secs(2)), None).await;
    let started = Instant::now();
    let late = Connection::connect(&slow(Duration::from_secs(60)), None).await;

    assert!(in_time.is_ok(), "{:?}\n{}", in_time.err(), server.logs());
    // The server hangs up, and the wait for the key ends with it.
    assert!(
        matches!(
            &late,
            Err(ConnectError::InProcessSsh(InProcessSshError::Protocol(_)))
        ),
        "{:?}",
        late.err()
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY"]
async fn a_missing_remote_command_fails_with_the_hosts_stderr() {
    let server = Server::start();
    server.know_host_key();
    let mut target = server.target("client_ed25519");
    target.remote_command = "/nonexistent/yetack".to_owned();

    let result = Connection::connect(&Transport::InProcessSsh(target), None).await;

    assert!(
        matches!(&result, Err(ConnectError::Ssh { stderr }) if stderr.contains("/nonexistent/yetack")),
        "{:?}",
        result.err()
    );
}

#[test]
#[ignore = "needs ssh-keygen"]
fn a_key_file_of_another_kind_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("p384");
    keygen(&path, &["-t", "ecdsa", "-b", "384"]);

    let result = KeyFile::load(&path);

    assert!(
        matches!(&result, Err(KeyFileError::Unsupported { .. })),
        "{:?}",
        result.err()
    );
}

/// About a minute: the keepalives give up after four unanswered ones, 15 seconds apart.
#[tokio::test]
#[ignore = "needs sshd, ssh-keygen and YETACK_BINARY, and takes a minute"]
async fn a_silent_server_ends_the_connection_after_a_minute() {
    let server = Server::start();
    server.know_host_key();
    let (mut connection, _) = Connection::connect(&server.transport("client_ed25519"), None)
        .await
        .unwrap();
    // The kernel still acknowledges the TCP segments, but no SSH message comes back.
    let session = descendants(server.sshd.id());
    assert!(!session.is_empty());
    signal(&session, "-STOP");

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(120), connection.next_event()).await;

    signal(&session, "-CONT");
    assert!(result.expect("the connection ended in time").is_err());
    let waited = started.elapsed();
    assert!(
        waited > Duration::from_secs(45) && waited < Duration::from_secs(90),
        "{waited:?}"
    );
}
