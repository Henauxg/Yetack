//! The connection against a real OpenSSH server: a throwaway `sshd` that runs as the current user
//! on 127.0.0.1, with its own host key and `authorized_keys` in a temporary folder. It takes the
//! key the app makes, and runs a script that ends at once in place of `yetack`.

use std::fs::{File, Permissions};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use cockpit_client::Transport;
use cockpit_client::ssh_key::HashAlg;
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::tests::{Heard, Recorder, beside, in_time};
use super::{Backoff, Command, ServerLink};
use crate::key::{FileKeyStore, KeyStore, PhoneKey};
use crate::needs_user::NeedsUser;
use crate::server::Server;

const SSHD: &str = "/usr/sbin/sshd";
const HOST: &str = "127.0.0.1";
const WAIT: Duration = Duration::from_secs(15);

const FAST: Backoff = Backoff {
    initial: Duration::from_millis(10),
    max: Duration::from_millis(25),
};

/// Long enough for `FAST` to try again several times.
const SEVERAL_RETRIES: Duration = Duration::from_millis(500);

struct Host {
    temp: TempDir,
    port: u16,
    sshd: Child,
    key: PhoneKey,
}

impl Host {
    fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        for name in ["first", "second"] {
            let status = Process::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
                .arg(temp.path().join(name))
                .status()
                .unwrap();
            assert!(status.success());
        }
        let script = temp.path().join("yetack");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();
        let key = FileKeyStore::new(temp.path()).open().unwrap();
        std::fs::write(
            temp.path().join("authorized_keys"),
            format!("{}\n", key.line()),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let sshd = spawn_sshd(temp.path(), port, "first");
        Self {
            temp,
            port,
            sshd,
            key,
        }
    }

    fn change_host_key(&mut self) {
        self.stop();
        self.sshd = spawn_sshd(self.temp.path(), self.port, "second");
    }

    fn stop(&mut self) {
        self.sshd.kill().unwrap();
        self.sshd.wait().unwrap();
    }

    fn link(&self) -> ServerLink {
        self.link_with(self.temp.path().join("known_hosts"))
    }

    fn link_with(&self, known_hosts: std::path::PathBuf) -> ServerLink {
        let user = Process::new("id").arg("-un").output().unwrap().stdout;
        let server = Server {
            name: "host".to_owned(),
            host: HOST.to_owned(),
            port: self.port,
            user: String::from_utf8(user).unwrap().trim().to_owned(),
            remote_command: self.temp.path().join("yetack").display().to_string(),
            confirmed: None,
        };
        let target = server.target(&known_hosts, self.key.client_key().clone());
        ServerLink {
            transport: Transport::InProcessSsh(target),
            known_hosts,
            backoff: FAST,
        }
    }

    /// The connections the current `sshd` took, but the one that checked it listens.
    fn connections(&self) -> usize {
        self.log().matches("Connection from").count() - 1
    }

    fn logins(&self) -> usize {
        self.log().matches("userauth-request for user").count()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.temp.path().join("sshd.log")).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
    }
}

fn spawn_sshd(folder: &Path, port: u16, host_key: &str) -> Child {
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
         LogLevel DEBUG1\n",
        host_key = folder.join(host_key).display(),
        pid_file = folder.join("sshd.pid").display(),
        authorized_keys = folder.join("authorized_keys").display(),
    );
    std::fs::write(folder.join("sshd_config"), config).unwrap();
    let sshd = Process::new(SSHD)
        .args(["-D", "-e", "-f"])
        .arg(folder.join("sshd_config"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(folder.join("sshd.log")).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while TcpStream::connect((HOST, port)).is_err() {
        assert!(Instant::now() < deadline, "sshd did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    sshd
}

/// What the link says next, but its attempts and the ends of their connections.
async fn next_note(heard: &mut mpsc::UnboundedReceiver<Heard>) -> Heard {
    loop {
        match in_time(heard.recv()).await.expect("the link runs") {
            Heard::Connecting(_) | Heard::Disconnected => {}
            note => return note,
        }
    }
}

async fn next_stop(heard: &mut mpsc::UnboundedReceiver<Heard>) -> NeedsUser {
    match next_note(heard).await {
        Heard::Stopped(needs) => needs,
        other => panic!("expected a stop, heard {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs sshd and ssh-keygen"]
async fn a_confirmed_key_connects_and_a_changed_one_stops_for_good() {
    let mut host = Host::start();
    let (commands, received) = mpsc::unbounded_channel();
    let (recorder, mut heard) = Recorder::new();
    let link = host.link();

    beside(link, received, recorder, async {
        let NeedsUser::UnknownHostKey(key) = next_stop(&mut heard).await else {
            panic!("a first connection asks");
        };
        let shown = Process::new("ssh-keygen")
            .arg("-lf")
            .arg(host.temp.path().join("first.pub"))
            .output()
            .unwrap();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        assert!(
            String::from_utf8(shown.stdout)
                .unwrap()
                .contains(&fingerprint)
        );
        tokio::time::sleep(SEVERAL_RETRIES).await;
        assert_eq!(host.connections(), 1, "it waits for the user");
        assert_eq!(host.logins(), 0);

        // Not the key the user saw.
        let other = std::fs::read_to_string(host.temp.path().join("second.pub")).unwrap();
        let other = other.parse().unwrap();
        commands.send(Command::Confirm(other)).unwrap();
        tokio::time::sleep(SEVERAL_RETRIES).await;
        assert_eq!(host.connections(), 1);

        commands.send(Command::Confirm(key)).unwrap();
        assert_eq!(next_note(&mut heard).await, Heard::Confirmed);
        assert_eq!(next_note(&mut heard).await, Heard::Resumed);
        let deadline = Instant::now() + WAIT;
        while host.logins() < 2 {
            assert!(
                Instant::now() < deadline,
                "it logs in, and retries: {}",
                host.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        host.change_host_key();
        let NeedsUser::HostKeyChanged(changed) = next_stop(&mut heard).await else {
            panic!("another key is a change");
        };
        assert_ne!(
            changed.fingerprint(HashAlg::Sha256).to_string(),
            fingerprint
        );
        let attempts = host.connections();
        commands.send(Command::Confirm(changed.clone())).unwrap();
        tokio::time::sleep(SEVERAL_RETRIES).await;
        assert_eq!(
            host.connections(),
            attempts,
            "nothing confirms a changed key"
        );

        commands.send(Command::Retry).unwrap();
        assert_eq!(next_note(&mut heard).await, Heard::Resumed);
        assert_eq!(
            next_stop(&mut heard).await,
            NeedsUser::HostKeyChanged(changed)
        );
        assert_eq!(host.logins(), 0, "the app never logs in to a changed host");
    })
    .await;
}

#[tokio::test]
#[ignore = "needs sshd and ssh-keygen"]
async fn a_refused_key_stops_after_one_login() {
    let host = Host::start();
    std::fs::write(host.temp.path().join("authorized_keys"), "").unwrap();
    let (commands, received) = mpsc::unbounded_channel();
    let (recorder, mut heard) = Recorder::new();
    let link = host.link();

    beside(link, received, recorder, async {
        let NeedsUser::UnknownHostKey(key) = next_stop(&mut heard).await else {
            panic!("a first connection asks");
        };
        commands.send(Command::Confirm(key)).unwrap();
        assert_eq!(next_note(&mut heard).await, Heard::Confirmed);
        assert_eq!(next_note(&mut heard).await, Heard::Resumed);

        let refused = next_stop(&mut heard).await;
        assert!(
            matches!(refused, NeedsUser::KeyRefused { .. }),
            "{refused:?}"
        );
        let logins = host.logins();
        tokio::time::sleep(SEVERAL_RETRIES).await;
        assert_eq!(host.logins(), logins, "it waits for the user");

        std::fs::write(
            host.temp.path().join("authorized_keys"),
            format!("{}\n", host.key.line()),
        )
        .unwrap();
        commands.send(Command::Retry).unwrap();
        assert_eq!(next_note(&mut heard).await, Heard::Resumed);
        let deadline = Instant::now() + WAIT;
        while !host.log().contains("Accepted publickey") {
            assert!(Instant::now() < deadline, "the key logs in: {}", host.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs sshd and ssh-keygen"]
async fn a_host_that_is_away_is_tried_again() {
    let mut host = Host::start();
    host.stop();
    let (_commands, received) = mpsc::unbounded_channel();
    let (recorder, mut heard) = Recorder::new();
    let link = host.link();

    beside(link, received, recorder, async {
        for attempt in 1..=3 {
            assert_eq!(
                in_time(heard.recv()).await,
                Some(Heard::Connecting(attempt))
            );
            assert_eq!(in_time(heard.recv()).await, Some(Heard::Disconnected));
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs sshd and ssh-keygen"]
async fn a_key_that_is_not_recorded_can_be_confirmed_again() {
    let host = Host::start();
    let folder = host.temp.path().join("missing");
    let (commands, received) = mpsc::unbounded_channel();
    let (recorder, mut heard) = Recorder::new();
    let link = host.link_with(folder.join("known_hosts"));

    beside(link, received, recorder, async {
        let NeedsUser::UnknownHostKey(key) = next_stop(&mut heard).await else {
            panic!("a first connection asks");
        };
        commands.send(Command::Confirm(key.clone())).unwrap();
        assert!(matches!(
            next_note(&mut heard).await,
            Heard::NotConfirmed(_)
        ));
        tokio::time::sleep(SEVERAL_RETRIES).await;
        assert_eq!(host.connections(), 1, "it still waits");

        std::fs::create_dir(&folder).unwrap();
        commands.send(Command::Confirm(key)).unwrap();
        assert_eq!(next_note(&mut heard).await, Heard::Confirmed);
        assert_eq!(next_note(&mut heard).await, Heard::Resumed);
        assert!(folder.join("known_hosts").exists());
    })
    .await;
}
