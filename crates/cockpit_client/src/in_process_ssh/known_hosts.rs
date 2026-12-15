//! The file of the hosts' keys the user confirmed. The app owns it: a line is what `HostKey::line`
//! writes, `[host]:port algorithm key`, and any other line is an error.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use super::connect::InProcessSshError;
use super::host_key::{HostKey, HostName};

const TEMPORARY_SUFFIX: &str = ".tmp";

/// Held while a change reads the file and replaces it, so that none is lost to another, and two
/// keys recorded at once for a host do not both find none.
static CHANGING: Mutex<()> = Mutex::new(());

/// A key in the file, and its line from 1.
pub(super) struct Recorded {
    pub(super) line: usize,
    pub(super) host_key: HostKey,
}

/// Every key of the file. A missing file holds none.
pub(super) fn read(path: &Path) -> Result<Vec<Recorded>, InProcessSshError> {
    parse(path, &read_bytes(path)?)
}

/// The key the file holds for the host and port.
pub(super) fn find(path: &Path, name: &HostName) -> Result<Option<Recorded>, InProcessSshError> {
    let recorded = read(path)?;
    Ok(recorded
        .into_iter()
        .find(|recorded| recorded.host_key.name() == name))
}

/// What `HostKey::record` does.
pub(super) fn record(path: &Path, host_key: &HostKey) -> Result<(), InProcessSshError> {
    add(path, host_key, OtherKey::Refuse)
}

/// What `HostKey::replace` does.
pub(super) fn replace_key(path: &Path, host_key: &HostKey) -> Result<(), InProcessSshError> {
    add(path, host_key, OtherKey::Replace)
}

/// What becomes of another key the file holds for the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherKey {
    /// It stays, and the new key is refused as a change.
    Refuse,
    Replace,
}

/// Writes the key's line in place of any other line for the host. A damaged file fails it.
fn add(path: &Path, host_key: &HostKey, other: OtherKey) -> Result<(), InProcessSshError> {
    let _changing = lock(path)?;
    match host_key.check(path) {
        Err(InProcessSshError::UnknownHostKey(_)) => {}
        Err(InProcessSshError::HostKeyChanged { .. }) if other == OtherKey::Replace => {}
        known_or_failed => return known_or_failed,
    }
    let Some(line) = host_key.line() else {
        let unwritable = io::Error::new(
            io::ErrorKind::InvalidInput,
            "the host's name or key does not fit in a line of it",
        );
        return Err(failed(path, unwritable));
    };
    let mut bytes = without_host(&read_bytes(path)?, host_key.name());
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    replace(path, &bytes).map_err(|source| failed(path, source))
}

/// Removes the key recorded for the host and port, so that the next connection asks the user about
/// the one the host presents. Every other line stays as it is. Nothing happens when the file holds
/// no key for them.
///
/// It also removes a damaged line that still names the host and port. A damaged line that names
/// none keeps failing every connection with `InProcessSshError::KnownHostsLine`: only
/// `forget_all_hosts` removes it.
pub fn forget_host(known_hosts: &Path, host: &str, port: u16) -> Result<(), InProcessSshError> {
    let name = HostName::new(host.to_owned(), port);
    let _changing = lock(known_hosts)?;
    let bytes = read_bytes(known_hosts)?;
    let kept = without_host(&bytes, &name);
    if kept == bytes {
        return Ok(());
    }
    replace(known_hosts, &kept).map_err(|source| failed(known_hosts, source))
}

/// Removes every recorded key, so that each host's next connection asks the user again. It is the
/// way out of a file that `forget_host` does not repair, and it trusts no host.
pub fn forget_all_hosts(known_hosts: &Path) -> Result<(), InProcessSshError> {
    let _changing = lock(known_hosts)?;
    match std::fs::remove_file(known_hosts) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(failed(known_hosts, error)),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// The lines that do not name the host and port.
fn without_host(bytes: &[u8], name: &HostName) -> Vec<u8> {
    bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| !names(line, name))
        .flatten()
        .copied()
        .collect()
}

/// Whether a line, which may be damaged after it, starts with the host and port.
fn names(line: &[u8], name: &HostName) -> bool {
    let word = line
        .split(u8::is_ascii_whitespace)
        .next()
        .unwrap_or_default();
    std::str::from_utf8(word)
        .ok()
        .and_then(HostName::parse)
        .is_some_and(|named| named == *name)
}

/// A line that is not understood may name any host, whose changed key would then look unknown. So
/// it fails the whole file, as a second line for a host does.
fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<Recorded>, InProcessSshError> {
    let mut recorded: Vec<Recorded> = Vec::new();
    let text = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if bytes.is_empty() {
        return Ok(recorded);
    }
    for (line, bytes) in (1..).zip(text.split(|&byte| byte == b'\n')) {
        let host_key = std::str::from_utf8(bytes)
            .ok()
            .and_then(HostKey::from_line)
            .filter(|host_key| {
                let mut others = recorded.iter();
                !others.any(|other| other.host_key.name() == host_key.name())
            })
            .ok_or_else(|| InProcessSshError::KnownHostsLine {
                path: path.to_owned(),
                line,
            })?;
        recorded.push(Recorded { line, host_key });
    }
    Ok(recorded)
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, InProcessSshError> {
    match std::fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read.map_err(|source| failed(path, source)),
    }
}

/// Writes a temporary file beside `path`, syncs it, then renames it over `path`: a reader or a
/// crash finds the old content or the new one, never a part.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::Write;

    let temporary = temporary_path(path);
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    // A folder opens as a file on Unix only.
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        use std::fs::File;

        let folder = if folder.as_os_str().is_empty() {
            Path::new(".")
        } else {
            folder
        };
        // The rename is durable once the folder is synced.
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(TEMPORARY_SUFFIX);
    path.with_file_name(name)
}

fn lock(path: &Path) -> Result<MutexGuard<'static, ()>, InProcessSshError> {
    CHANGING.lock().map_err(|_| {
        let poisoned = io::Error::other("an earlier change of it panicked");
        failed(path, poisoned)
    })
}

fn failed(path: &Path, source: io::Error) -> InProcessSshError {
    InProcessSshError::KnownHosts {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::in_process_ssh::test_host::{FIRST, P256, SECOND, host_key};

    /// A known hosts file that holds `text`, and the folder that holds it.
    fn file(text: impl AsRef<[u8]>) -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("known_hosts");
        std::fs::write(&path, text).unwrap();
        (temp, path)
    }

    fn check(path: &Path) -> Result<(), InProcessSshError> {
        host_key("build-box", 22, FIRST).check(path)
    }

    #[test]
    fn a_line_the_app_does_not_write_fails_every_connection_and_recording() {
        let good = format!("[other-box]:22 {SECOND}");
        let cases = [
            String::new(),
            "# a comment".to_owned(),
            format!("#[build-box]:22 {SECOND}"),
            format!(" [build-box]:22 {SECOND}"),
            format!("[build-box]:22  {SECOND}"),
            format!("[build-box]:22\t{SECOND}"),
            format!("[build-box]:22 {SECOND} "),
            format!("[build-box]:22 {SECOND} comment"),
            format!("[build-box]:22 {SECOND}\r"),
            format!("[build-box]:022 {SECOND}"),
            format!("[build-box]:+22 {SECOND}"),
            format!("[build-box]:65558 {SECOND}"),
            format!("[build-box]: {SECOND}"),
            format!("[]:22 {SECOND}"),
            format!("build-box {SECOND}"),
            format!("build-* {SECOND}"),
            format!("[build-box]:22,[other]:22 x{SECOND}"),
            format!("@revoked [build-box]:22 {FIRST}"),
            format!("@cert-authority [build-box]:22 {FIRST}"),
            "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= x".to_owned(),
            "[build-box]:22".to_owned(),
            "[build-box]:22 ssh-ed25519".to_owned(),
            format!(
                "[build-box]:22 {}",
                SECOND.replace("ssh-ed25519", "ssh-rsa")
            ),
            format!("[build-box]:22 {}", &SECOND[..SECOND.len() - 4]),
            format!("[BUILD-BOX]:22 {SECOND}\n[build-box]:22 {FIRST}"),
        ];

        for bad in cases {
            let line = 2 + bad.matches('\n').count();
            let (_temp, path) = file(format!("{good}\n{bad}\n[third-box]:22 {P256}\n"));
            let before = std::fs::read(&path).unwrap();

            for result in [check(&path), host_key("new-box", 22, FIRST).record(&path)] {
                match result {
                    Err(InProcessSshError::KnownHostsLine { line: named, .. }) => {
                        assert_eq!(named, line, "{bad:?}");
                    }
                    other => panic!("{bad:?}: {other:?}"),
                }
            }
            assert_eq!(std::fs::read(&path).unwrap(), before, "{bad:?}");
        }
    }

    #[test]
    fn bytes_that_are_no_text_are_a_line_not_understood() {
        let (_temp, path) = file(b"[build-box]:22 \xff\xfe\n");

        let result = check(&path);

        assert!(
            matches!(
                &result,
                Err(InProcessSshError::KnownHostsLine { line: 1, .. })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn a_line_the_app_does_not_write_is_named_in_the_message() {
        let (_temp, path) = file("build-box\n");

        let message = check(&path).unwrap_err().to_string();

        assert!(message.contains("line 1"), "{message}");
        assert!(message.contains("known_hosts"), "{message}");
    }

    #[test]
    fn an_empty_file_holds_no_key() {
        let (_temp, path) = file("");

        let result = check(&path);

        assert!(
            matches!(&result, Err(InProcessSshError::UnknownHostKey(_))),
            "{result:?}"
        );
    }

    #[test]
    fn a_forgotten_host_is_unknown_and_may_be_recorded_with_another_key() {
        let (_temp, path) = file("");
        for key in [
            host_key("build-box", 22, SECOND),
            host_key("build-box", 2222, SECOND),
            host_key("other-box", 22, P256),
        ] {
            key.record(&path).unwrap();
        }

        forget_host(&path, "Build-Box", 22).unwrap();

        assert!(matches!(
            check(&path),
            Err(InProcessSshError::UnknownHostKey(_))
        ));
        host_key("build-box", 22, FIRST).record(&path).unwrap();
        check(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            format!("[build-box]:2222 {SECOND}\n[other-box]:22 {P256}\n[build-box]:22 {FIRST}\n")
        );
    }

    #[test]
    fn forgetting_a_host_that_is_not_recorded_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("known_hosts");

        forget_host(&path, "build-box", 22).unwrap();
        forget_all_hosts(&path).unwrap();
        assert!(!path.exists());

        host_key("other-box", 22, SECOND).record(&path).unwrap();
        forget_host(&path, "build-box", 22).unwrap();
        assert!(matches!(
            check(&path),
            Err(InProcessSshError::UnknownHostKey(_))
        ));
        host_key("other-box", 22, SECOND).check(&path).unwrap();
    }

    #[test]
    fn forgetting_removes_a_damaged_line_that_names_the_host_and_no_other() {
        let other = format!("[other-box]:22 {SECOND}\n");
        for damaged in [
            "[build-box]:22",
            "[build-box]:22 ssh-ed",
            "[build-box]:22\tx\r",
        ] {
            let (_temp, path) = file(format!("{other}{damaged}\n[third-box]:22 {P256}"));

            forget_host(&path, "build-box", 22).unwrap();

            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text, format!("{other}[third-box]:22 {P256}"), "{damaged:?}");
        }
    }

    #[test]
    fn forgetting_a_host_keeps_a_line_not_understood_which_still_fails() {
        let damaged = b"\xff build-box\n".to_vec();
        let (_temp, path) =
            file([damaged.clone(), format!("[build-box]:22 {FIRST}\n").into()].concat());

        forget_host(&path, "build-box", 22).unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        assert!(matches!(
            check(&path),
            Err(InProcessSshError::KnownHostsLine { line: 1, .. })
        ));
    }

    #[test]
    fn forgetting_every_host_is_the_way_out_of_a_damaged_file() {
        let (_temp, path) = file(b"\xff\xff");

        forget_all_hosts(&path).unwrap();

        assert!(matches!(
            check(&path),
            Err(InProcessSshError::UnknownHostKey(_))
        ));
        host_key("build-box", 22, FIRST).record(&path).unwrap();
        check(&path).unwrap();
    }

    /// The old file's content stays whole under another name, so no write went into it.
    #[cfg(unix)]
    #[test]
    fn a_change_replaces_the_file_whole() {
        let (temp, path) = file("");
        host_key("build-box", 22, FIRST).record(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let old = temp.path().join("old");

        std::fs::hard_link(&path, &old).unwrap();
        host_key("other-box", 22, SECOND).record(&path).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), before);

        let before = std::fs::read(&path).unwrap();
        std::fs::remove_file(&old).unwrap();
        std::fs::hard_link(&path, &old).unwrap();
        forget_host(&path, "build-box", 22).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), before);
    }

    #[test]
    fn a_change_that_fails_leaves_the_old_file() {
        let (_temp, path) = file("");
        host_key("build-box", 22, FIRST).record(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        // A folder there lets no temporary file be written.
        std::fs::create_dir(temporary_path(&path)).unwrap();

        for result in [
            host_key("other-box", 22, SECOND).record(&path),
            forget_host(&path, "build-box", 22),
        ] {
            assert!(
                matches!(&result, Err(InProcessSshError::KnownHosts { .. })),
                "{result:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn what_an_interrupted_change_left_is_neither_read_nor_in_the_way() {
        let (temp, path) = file("");
        std::fs::write(
            temporary_path(&path),
            format!("[build-box]:22 {SECOND}\n[other"),
        )
        .unwrap();

        assert!(matches!(
            check(&path),
            Err(InProcessSshError::UnknownHostKey(_))
        ));
        host_key("build-box", 22, FIRST).record(&path).unwrap();

        check(&path).unwrap();
        let names: Vec<OsString> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from("known_hosts")]);
    }

    #[test]
    fn recording_and_forgetting_at_once_lose_no_change() {
        let (_temp, path) = file("");
        for number in 0..20 {
            host_key(&format!("old-{number}"), 22, FIRST)
                .record(&path)
                .unwrap();
        }

        std::thread::scope(|scope| {
            for number in 0..20 {
                let path = &path;
                scope.spawn(move || {
                    host_key(&format!("new-{number}"), 22, FIRST)
                        .record(path)
                        .unwrap();
                });
                scope.spawn(move || forget_host(path, &format!("old-{number}"), 22).unwrap());
            }
        });

        let mut hosts: Vec<String> = read(&path)
            .unwrap()
            .into_iter()
            .map(|recorded| recorded.host_key.host().to_owned())
            .collect();
        hosts.sort();
        let mut expected: Vec<String> = (0..20).map(|number| format!("new-{number}")).collect();
        expected.sort();
        assert_eq!(hosts, expected);
    }
}
