//! The ways to reach a daemon: its Unix socket, `yetack bridge` over SSH, or an
//! in-memory stream to a daemon in this process.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::DuplexStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};

use crate::error::ConnectError;
#[cfg(feature = "russh")]
use crate::in_process_ssh::{InProcessConnection, SshTarget};

/// The `yetack` subcommand that copies bytes between its stdin and stdout and the
/// daemon's socket.
pub const BRIDGE_SUBCOMMAND: &str = "bridge";

const SSH_PROGRAM: &str = "ssh";

/// How much of ssh's stderr an error quotes.
const STDERR_TAIL_BYTES: usize = 4 * 1024;

/// How long a failed connection waits for ssh to exit and close its stderr.
const STDERR_WAIT: Duration = Duration::from_secs(2);

/// The bytes an in-memory stream holds in each direction before its writer waits.
const IN_APP_BUFFER: usize = 64 * 1024;

/// Where the daemon is. It comes from the app's config or the app's own choice, never from the
/// daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// The daemon runs on this machine.
    Local { socket: PathBuf },
    /// Runs `ssh <host> <remote_command> bridge` and speaks the protocol over its stdin and
    /// stdout. `remote_command` is the absolute path of `yetack` on the host, since a
    /// non-interactive SSH command may not have it on its `PATH`. The host's shell reads it as
    /// it is: it expands no `~` and no variable.
    Ssh {
        host: String,
        remote_command: String,
    },
    /// Speaks SSH in this process, without the `ssh` program, and runs `<remote_command> bridge`
    /// as `Ssh` does.
    #[cfg(feature = "russh")]
    InProcessSsh(SshTarget),
    /// The daemon runs in this process. Each connection is an in-memory stream that carries the
    /// same frames as a socket.
    InApp(InAppLink),
}

/// The way to a daemon in this process: each connection sends the daemon its end of a new
/// in-memory stream.
#[derive(Debug, Clone)]
pub struct InAppLink {
    streams: mpsc::UnboundedSender<DuplexStream>,
}

impl InAppLink {
    /// The link, and the receiver the daemon takes each connection's stream from.
    #[must_use]
    pub fn new() -> (Self, mpsc::UnboundedReceiver<DuplexStream>) {
        let (streams, received) = mpsc::unbounded_channel();
        (Self { streams }, received)
    }
}

/// Two links are equal when they reach the same daemon.
impl PartialEq for InAppLink {
    fn eq(&self, other: &Self) -> bool {
        self.streams.same_channel(&other.streams)
    }
}

impl Eq for InAppLink {}

/// The bridge's stdin and stdout on the host, and what keeps them open.
pub(crate) struct SshLink<R, W> {
    pub(crate) stdout: R,
    pub(crate) stdin: W,
    pub(crate) guard: SshGuard,
}

/// The ssh child process, or the SSH connection in this process. Dropping it ends either.
pub(crate) struct SshGuard {
    _owner: SshOwner,
    stderr_tail: oneshot::Receiver<String>,
}

enum SshOwner {
    Program {
        _child: Child,
    },
    #[cfg(feature = "russh")]
    InProcess {
        _connection: InProcessConnection,
    },
}

impl SshGuard {
    #[cfg(feature = "russh")]
    pub(crate) fn in_process(
        connection: InProcessConnection,
        stderr_tail: oneshot::Receiver<String>,
    ) -> Self {
        Self {
            _owner: SshOwner::InProcess {
                _connection: connection,
            },
            stderr_tail,
        }
    }

    /// The end of what ssh, or the bridge on the host, wrote to stderr, once it closed it. `None`
    /// when nothing was written or the link still runs.
    pub(crate) async fn stderr_tail(self) -> Option<String> {
        let tail = tokio::time::timeout(STDERR_WAIT, self.stderr_tail)
            .await
            .ok()?
            .ok()?;
        (!tail.is_empty()).then_some(tail)
    }
}

#[cfg(unix)]
pub(crate) async fn connect_socket(socket: &Path) -> Result<UnixStream, ConnectError> {
    UnixStream::connect(socket)
        .await
        .map_err(|source| ConnectError::Socket {
            path: socket.to_owned(),
            source,
        })
}

/// The tokio runtime has Unix sockets on Unix only.
#[cfg(windows)]
pub(crate) fn socket_unsupported(socket: &Path) -> ConnectError {
    ConnectError::Socket {
        path: socket.to_owned(),
        source: io::Error::new(
            io::ErrorKind::Unsupported,
            "the app reaches a daemon's socket on Unix only",
        ),
    }
}

/// Opens an in-memory stream and hands its other end to the daemon.
pub(crate) fn connect_in_app(link: &InAppLink) -> Result<DuplexStream, ConnectError> {
    let (client, daemon) = tokio::io::duplex(IN_APP_BUFFER);
    link.streams
        .send(daemon)
        .map_err(|_| ConnectError::InAppStopped)?;
    Ok(client)
}

/// The characters, beside whitespace and control characters, that a shell reads in a host. ssh
/// puts the host in a `ProxyCommand` for `%h`, which a shell runs, and a machine source's list
/// command gives hosts the user did not type. OpenSSH 9.6 refuses the same ones.
const SHELL_CHARACTERS: &str = "'`\"$\\;&<>|(){}";

/// ssh would read such a host as an option, such as `-oProxyCommand=...`, or a `ProxyCommand`'s
/// shell would run a part of it.
fn check_host(host: &str) -> Result<(), ConnectError> {
    let shell_reads = host.chars().any(|character| {
        character.is_whitespace() || character.is_control() || SHELL_CHARACTERS.contains(character)
    });
    if host.is_empty() || host.starts_with('-') || shell_reads {
        return Err(ConnectError::InvalidHost {
            host: host.to_owned(),
        });
    }
    Ok(())
}

/// Starts ssh. Its stdin and stdout carry the protocol.
pub(crate) fn spawn_ssh(
    host: &str,
    remote_command: &str,
) -> Result<SshLink<ChildStdout, ChildStdin>, ConnectError> {
    check_host(host)?;
    let mut child = ssh_command(host, remote_command)
        .spawn()
        .map_err(ConnectError::Spawn)?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ConnectError::Spawn(io::Error::other(
            "ssh started without its pipes",
        )));
    };
    let (tail_sender, stderr_tail) = oneshot::channel();
    tokio::spawn(collect_stderr(stderr, tail_sender));
    Ok(SshLink {
        stdout,
        stdin,
        guard: SshGuard {
            _owner: SshOwner::Program { _child: child },
            stderr_tail,
        },
    })
}

/// ssh to `host` running a script that is written to its stdin, as `sh -s -- <arguments>`. It
/// needs no daemon, so it reaches a server whose daemon refuses this app.
pub fn ssh_script_command(host: &str, arguments: &[&str]) -> Result<Command, ConnectError> {
    check_host(host)?;
    let mut command = ssh_to(host);
    command.args(["sh", "-s", "--"]);
    command.args(arguments.iter().map(|argument| shell_quoted(argument)));
    Ok(command)
}

/// ssh to `host` running `script` as `sh -c`, with `arguments` as its `$1` and on. Its stdin stays
/// free for data, such as a file to write on the host. The host's other users can read the script
/// and the arguments, which must hold nothing private. Windows' ssh breaks the quoting of a single
/// quote, so neither may hold one.
pub fn ssh_inline_command(
    host: &str,
    script: &str,
    arguments: &[&str],
) -> Result<Command, ConnectError> {
    check_host(host)?;
    let mut command = ssh_to(host);
    command.args(["sh", "-c", &shell_quoted(script), "sh"]);
    command.args(arguments.iter().map(|argument| shell_quoted(argument)));
    Ok(command)
}

fn ssh_command(host: &str, remote_command: &str) -> Command {
    let mut command = ssh_to(host);
    command.args(bridge_words(remote_command));
    command
}

/// The command that runs the bridge on the host, as words that ssh joins with spaces for the
/// host's shell.
pub(crate) fn bridge_words(remote_command: &str) -> [String; 2] {
    [shell_quoted(remote_command), BRIDGE_SUBCOMMAND.to_owned()]
}

/// The options, which win over the user's ssh config:
///
/// - `BatchMode` makes a missing key fail at once, instead of waiting for a password the app
///   cannot show.
/// - `ForwardAgent=no` keeps the host from using this machine's keys.
/// - `-x` and `ClearAllForwardings` open no X11 or port forwarding to this machine, even when the
///   config asks for one.
/// - `ControlPath=none` keeps ssh out of connection sharing, as a client and as a master: the app
///   never joins or hosts a connection shared with the user's own sessions, so neither cuts the
///   other off. A `ProxyJump` hop runs its own ssh, which these options do not reach.
/// - `ConnectTimeout` gives each of the host's addresses 10 s to answer before ssh tries the next
///   one. Without it, a dead address, such as a broken NAT64 one, holds ssh for about two minutes
///   on Linux, past the connection's 30 s handshake limit, so the address that works is never
///   tried, and ssh never says what failed. What is left of the 10 s then bounds the wait for the
///   server's SSH banner, and through a `ProxyCommand` or `ProxyJump` all of it does.
/// - `ServerAliveInterval` and `ServerAliveCountMax` end ssh after a minute of silence, where a
///   dead link would otherwise look alive for many minutes.
/// - `--` ends the options, since ssh reads options after the host too.
fn ssh_to(host: &str) -> Command {
    let mut command = Command::new(SSH_PROGRAM);
    command
        .args([
            "-T",
            "-x",
            "-o",
            "BatchMode=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ControlPath=none",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
            "--",
        ])
        .arg(host)
        .envs(host_environment(host))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        // The desktop app has no console to share: Windows would open a window for ssh.
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The variables each `ssh` to a host gets in its environment, by host. The app sets them for a
/// machine source's hosts: a `ProxyCommand` of the user's SSH config inherits them, as
/// `CODER_SSH_DISABLE_AUTOSTART` keeps a cloud from starting a machine the app retries. Every
/// ssh the app runs to a host comes through `ssh_to`, so a host's variables reach its bridge, its
/// probe, its install and its updates alike.
static HOST_ENVIRONMENTS: Mutex<BTreeMap<String, BTreeMap<String, String>>> =
    Mutex::new(BTreeMap::new());

/// Gives every `ssh` to `host` from now on these variables. An empty map takes them away.
pub fn set_host_environment(host: &str, environment: BTreeMap<String, String>) {
    let mut environments = host_environments();
    if environment.is_empty() {
        environments.remove(host);
    } else {
        environments.insert(host.to_owned(), environment);
    }
}

fn host_environment(host: &str) -> BTreeMap<String, String> {
    host_environments().get(host).cloned().unwrap_or_default()
}

#[expect(
    clippy::disallowed_methods,
    reason = "any map is valid after a panicking holder, and an ssh without its variables may start a stopped machine"
)]
fn host_environments() -> MutexGuard<'static, BTreeMap<String, BTreeMap<String, String>>> {
    HOST_ENVIRONMENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Quotes `word` for a POSIX shell: ssh hands the remote command to the host's shell.
fn shell_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Logs what ssh writes to stderr, and sends the end of it once ssh closes it.
async fn collect_stderr(mut stderr: ChildStderr, tail_sender: oneshot::Sender<String>) {
    use tokio::io::AsyncReadExt;

    let mut tail = StderrTail::default();
    let mut chunk = [0; 1024];
    loop {
        let read = match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let Some(bytes) = chunk.get(..read) else {
            break;
        };
        tail.push(bytes);
    }
    // The connection may not wait for it.
    let _ = tail_sender.send(tail.into_text());
}

/// Logs what ssh writes to stderr, and keeps the end of it.
#[derive(Default)]
pub(crate) struct StderrTail {
    bytes: Vec<u8>,
}

impl StderrTail {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        tracing::warn!("ssh: {}", String::from_utf8_lossy(bytes).trim_end());
        self.bytes.extend_from_slice(bytes);
        let excess = self.bytes.len().saturating_sub(STDERR_TAIL_BYTES);
        self.bytes.drain(..excess);
    }

    pub(crate) fn into_text(self) -> String {
        String::from_utf8_lossy(&self.bytes).trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_environment_reaches_each_ssh_to_it_until_it_is_taken_away() {
        let host = "environment-test-host";
        set_host_environment(
            host,
            BTreeMap::from([("CLOUD_NO_WAKE".to_owned(), "1".to_owned())]),
        );
        let set = ssh_command(host, "/opt/yetack");
        let other = ssh_command("another-host", "/opt/yetack");
        set_host_environment(host, BTreeMap::new());
        let taken = ssh_command(host, "/opt/yetack");

        let environment = |command: &Command| -> Vec<(String, String)> {
            command
                .as_std()
                .get_envs()
                .filter_map(|(name, value)| {
                    Some((name.to_str()?.to_owned(), value?.to_str()?.to_owned()))
                })
                .collect()
        };
        assert_eq!(
            environment(&set),
            [("CLOUD_NO_WAKE".to_owned(), "1".to_owned())]
        );
        assert!(environment(&other).is_empty());
        assert!(environment(&taken).is_empty());
    }

    #[test]
    fn ssh_runs_the_bridge_without_a_password_prompt_or_any_forwarding() {
        let command = ssh_command("build-box", "/opt/yetack/bin/yetack");

        let std_command = command.as_std();
        let args: Vec<&str> = std_command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert_eq!(std_command.get_program(), "ssh");
        assert_eq!(
            args,
            [
                "-T",
                "-x",
                "-o",
                "BatchMode=yes",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ControlPath=none",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=4",
                "--",
                "build-box",
                "'/opt/yetack/bin/yetack'",
                "bridge",
            ]
        );
    }

    #[test]
    fn the_bridge_and_a_script_both_give_up_on_an_address_that_does_not_answer() {
        let bridge = ssh_command("build-box", "/opt/yetack");
        let script = ssh_script_command("build-box", &["--cancel"]).unwrap();

        for command in [bridge, script] {
            let args: Vec<&str> = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            let options = args.split(|&arg| arg == "--").next().unwrap();
            assert!(
                options
                    .windows(2)
                    .any(|pair| pair == ["-o", "ConnectTimeout=10"]),
                "{args:?}"
            );
        }
    }

    #[test]
    fn the_bridge_and_a_script_both_send_keepalives_and_share_no_connection() {
        let bridge = ssh_command("build-box", "/opt/yetack");
        let script = ssh_script_command("build-box", &["--cancel"]).unwrap();

        for command in [bridge, script] {
            let args: Vec<&str> = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            let options = args.split(|&arg| arg == "--").next().unwrap();
            for option in [
                "ServerAliveInterval=15",
                "ServerAliveCountMax=4",
                "ControlPath=none",
            ] {
                assert!(
                    options.windows(2).any(|pair| pair == ["-o", option]),
                    "{option}: {args:?}"
                );
            }
        }
    }

    #[test]
    fn options_end_before_the_host() {
        // After the host, ssh reads options again: this one would run `sh` on this machine.
        let command = ssh_command("build-box", "-oProxyCommand=sh");

        let args: Vec<&str> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        let host = args.iter().position(|&arg| arg == "build-box").unwrap();
        assert_eq!(args.get(host - 1), Some(&"--"), "{args:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_host_shell_reads_the_remote_command_as_it_is() {
        for path in [
            "/opt/my tools/yetack",
            "/opt/x;printf injected",
            "/opt/it's/$HOME/yetack",
        ] {
            let command = ssh_command("build-box", path);

            // ssh joins the words after the host with spaces, and the host's shell runs that.
            let remote: Vec<&str> = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .skip_while(|&arg| arg != "build-box")
                .skip(1)
                .collect();
            let output = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("printf '%s\\n' {}", remote.join(" ")))
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("{path}\nbridge\n")
            );
        }
    }

    #[test]
    fn a_script_runs_in_the_hosts_shell_with_its_arguments_quoted() {
        let command = ssh_script_command("build-box", &["--binary", "/opt/my tools/x"]).unwrap();

        let args: Vec<&str> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        let options_end = args.iter().position(|&arg| arg == "--").unwrap();
        assert_eq!(
            args.get(options_end..).unwrap(),
            [
                "--",
                "build-box",
                "sh",
                "-s",
                "--",
                "'--binary'",
                "'/opt/my tools/x'",
            ]
        );
    }

    /// The words after the host, which ssh joins with spaces for the host's shell.
    fn remote_words(command: &Command) -> Vec<String> {
        let args: Vec<String> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_owned())
            .collect();
        let options_end = args.iter().position(|arg| arg == "--").unwrap();
        args.get(options_end + 2..).unwrap().to_vec()
    }

    #[test]
    fn an_inline_script_comes_quoted_with_its_arguments() {
        let command = ssh_inline_command("build-box", "cat >\"$1\"", &["it's here"]).unwrap();

        assert_eq!(
            remote_words(&command),
            ["sh", "-c", "'cat >\"$1\"'", "sh", r"'it'\''s here'"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_hosts_shell_gives_an_inline_script_its_arguments_as_they_were() {
        let command =
            ssh_inline_command("build-box", "printf '%s|' \"$1\" \"$2\"", &["a b", "it's"])
                .unwrap();
        let line = remote_words(&command).join(" ");

        let output = std::process::Command::new("sh")
            .args(["-c", &line])
            .output()
            .unwrap();

        assert_eq!(String::from_utf8(output.stdout).unwrap(), "a b|it's|");
    }

    #[test]
    fn a_script_refuses_a_host_that_reads_as_an_option() {
        assert!(matches!(
            ssh_script_command("-oProxyCommand=sh", &[]),
            Err(ConnectError::InvalidHost { .. })
        ));
    }

    #[tokio::test]
    async fn an_in_app_link_hands_the_daemon_its_end_of_each_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (link, mut streams) = InAppLink::new();
        let (other, _) = InAppLink::new();
        assert_eq!(link, link.clone());
        assert_ne!(link, other);

        let mut client = connect_in_app(&link).unwrap();
        let mut daemon = streams.recv().await.unwrap();
        client.write_all(b"hello\n").await.unwrap();
        let mut read = [0; 6];
        daemon.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"hello\n");

        drop(streams);
        assert!(matches!(
            connect_in_app(&link),
            Err(ConnectError::InAppStopped)
        ));
    }

    #[test]
    fn a_host_a_proxy_commands_shell_would_run_is_refused() {
        for host in ["coder.a1;touch made-up-file", "a1$(id)", "a1 b2", "a1\nb2"] {
            assert!(
                matches!(check_host(host), Err(ConnectError::InvalidHost { .. })),
                "{host}"
            );
        }
        for host in [
            "coder.a1-b2",
            "user@build-box.example.com",
            "[fe80::1%eth0]",
        ] {
            assert!(check_host(host).is_ok(), "{host}");
        }
    }

    #[test]
    fn a_host_that_reads_as_an_option_is_refused() {
        for host in ["-oProxyCommand=sh", ""] {
            let result = spawn_ssh(host, "yetack");

            assert!(
                matches!(&result, Err(ConnectError::InvalidHost { host: refused }) if refused == host),
                "{host}"
            );
        }
    }
}
