//! A host's key, and the line that records it.

use std::fmt;
use std::path::Path;

use russh::keys::ssh_key::Fingerprint;
use russh::keys::{HashAlg, PublicKey};

use super::connect::InProcessSshError;
use super::known_hosts::{self, Recorded};

/// A host and port. Host names compare without case.
#[derive(Debug, Clone)]
pub(super) struct HostName {
    host: String,
    port: u16,
}

impl HostName {
    pub(super) fn new(host: String, port: u16) -> Self {
        Self { host, port }
    }

    /// Reads what `Display` writes.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let (host, port) = text.strip_prefix('[')?.rsplit_once("]:")?;
        let breaks_the_line = |character: char| character.is_whitespace() || character.is_control();
        if host.is_empty() || host.contains(breaks_the_line) {
            return None;
        }
        Some(Self::new(host.to_owned(), port.parse().ok()?))
    }
}

impl PartialEq for HostName {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port && self.host.eq_ignore_ascii_case(&other.host)
    }
}

impl Eq for HostName {}

impl fmt::Display for HostName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}]:{}", self.host, self.port)
    }
}

/// The key a host presented, so what `record` writes is the key the user saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    name: HostName,
    key: PublicKey,
}

impl HostKey {
    pub(super) fn new(host: String, port: u16, key: PublicKey) -> Self {
        Self {
            name: HostName::new(host, port),
            key,
        }
    }

    /// The key `host` presents on `port`, as a connection would report it.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn presented(host: &str, port: u16, key: PublicKey) -> Self {
        Self::new(host.to_owned(), port, key)
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.name.host
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.name.port
    }

    #[must_use]
    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    /// What the user compares with the server's own, as `ssh-keygen -l` prints it there.
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        self.key.fingerprint(HashAlg::Sha256)
    }

    /// Adds the key, which the user confirmed, to the known hosts file. It writes nothing when
    /// the file already holds this key, and fails with `InProcessSshError::HostKeyChanged` when
    /// it holds another one for the host and port.
    pub fn record(&self, known_hosts: &Path) -> Result<(), InProcessSshError> {
        known_hosts::record(known_hosts, self)
    }

    /// Records the key in place of the one the file holds for the host and port, once the user
    /// checked on the server that its key was replaced. Like `record`, it fails on a damaged file.
    pub fn replace(&self, known_hosts: &Path) -> Result<(), InProcessSshError> {
        known_hosts::replace_key(known_hosts, self)
    }

    /// Accepts the key when the file holds it for the host and port. Unlike OpenSSH, a key of
    /// another algorithm than the recorded one counts as a change, since the client always asks
    /// for the same algorithms.
    pub(super) fn check(&self, known_hosts: &Path) -> Result<(), InProcessSshError> {
        match known_hosts::find(known_hosts, &self.name)? {
            None => Err(InProcessSshError::UnknownHostKey(Box::new(self.clone()))),
            Some(Recorded { host_key, .. }) if host_key.key.key_data() == self.key.key_data() => {
                Ok(())
            }
            Some(Recorded { line, .. }) => Err(InProcessSshError::HostKeyChanged {
                host_key: Box::new(self.clone()),
                line,
            }),
        }
    }

    pub(super) fn name(&self) -> &HostName {
        &self.name
    }

    /// The known hosts file's line for the key, or `None` when `from_line` would not read it back.
    pub(super) fn line(&self) -> Option<String> {
        let key = PublicKey::from(self.key.key_data().clone());
        let line = format!("{} {}", self.name, key.to_openssh().ok()?);
        (Self::parse(&line)?.name == self.name).then_some(line)
    }

    /// Reads a line as `line` writes it, and nothing else.
    pub(super) fn from_line(line: &str) -> Option<Self> {
        let host_key = Self::parse(line)?;
        (host_key.line()? == line).then_some(host_key)
    }

    fn parse(line: &str) -> Option<Self> {
        let (name, key) = line.split_once(' ')?;
        Some(Self {
            name: HostName::parse(name)?,
            key: PublicKey::from_openssh(key).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::in_process_ssh::test_host::{FIRST, P256, SECOND, host_key};

    #[test]
    fn an_unknown_key_is_refused_and_not_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        let presented = host_key("build-box", 2222, FIRST);

        let result = presented.check(&file);

        assert!(
            matches!(&result, Err(InProcessSshError::UnknownHostKey(key)) if **key == presented),
            "{result:?}"
        );
        assert!(!file.exists());
    }

    #[test]
    fn a_recorded_key_is_accepted_and_recorded_once() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        let confirmed = host_key("build-box", 2222, FIRST);

        confirmed.record(&file).unwrap();
        confirmed.record(&file).unwrap();

        confirmed.check(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("[build-box]:2222 {FIRST}\n"));
    }

    #[test]
    fn another_key_for_a_known_host_is_a_change_and_is_not_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        host_key("other-box", 22, SECOND).record(&file).unwrap();
        host_key("build-box", 22, FIRST).record(&file).unwrap();

        for changed in [SECOND, P256] {
            let presented = host_key("build-box", 22, changed);

            for result in [presented.check(&file), presented.record(&file)] {
                assert!(
                    matches!(
                        &result,
                        Err(InProcessSshError::HostKeyChanged { host_key, line: 2 })
                            if **host_key == presented
                    ),
                    "{result:?}"
                );
            }
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            format!("[other-box]:22 {SECOND}\n[build-box]:22 {FIRST}\n")
        );
    }

    #[test]
    fn a_replaced_key_takes_the_place_of_the_hosts_old_one() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        host_key("build-box", 22, FIRST).record(&file).unwrap();
        host_key("other-box", 22, SECOND).record(&file).unwrap();
        let presented = host_key("Build-Box", 22, P256);

        presented.replace(&file).unwrap();
        presented.replace(&file).unwrap();

        presented.check(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            format!("[other-box]:22 {SECOND}\n[Build-Box]:22 {P256}\n")
        );
    }

    #[test]
    fn a_damaged_file_is_not_replaced_in() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        let damaged = format!("[build-box]:22 {FIRST}\n# a comment\n");
        std::fs::write(&file, &damaged).unwrap();

        let result = host_key("build-box", 22, SECOND).replace(&file);

        assert!(
            matches!(
                &result,
                Err(InProcessSshError::KnownHostsLine { line: 2, .. })
            ),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), damaged);
    }

    #[test]
    fn host_names_compare_without_case() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        host_key("Build-Box", 22, FIRST).record(&file).unwrap();

        host_key("build-BOX", 22, FIRST).check(&file).unwrap();
        let changed = host_key("build-box", 22, SECOND).record(&file);

        assert!(
            matches!(
                &changed,
                Err(InProcessSshError::HostKeyChanged { line: 1, .. })
            ),
            "{changed:?}"
        );
    }

    #[test]
    fn a_host_that_fits_in_no_line_is_not_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        host_key("other-box", 22, SECOND).record(&file).unwrap();
        let before = std::fs::read(&file).unwrap();

        for host in [
            "",
            "build box",
            "build-box\n",
            "build-box\r",
            "build\u{a0}box",
        ] {
            let result = host_key(host, 22, FIRST).record(&file);

            assert!(
                matches!(&result, Err(InProcessSshError::KnownHosts { .. })),
                "{host:?}: {result:?}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), before, "{host:?}");
        }
    }

    #[test]
    fn an_address_of_either_kind_is_recorded() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");

        for host in ["192.0.2.1", "2001:db8::1", "fe80::1%wlan0"] {
            let confirmed = host_key(host, 22, FIRST);
            confirmed.record(&file).unwrap();
            confirmed.check(&file).unwrap();
        }
    }

    #[test]
    fn keys_recorded_at_once_for_a_host_leave_one() {
        let temp = tempfile::tempdir().unwrap();
        let keys = [FIRST, SECOND, P256].map(|key| host_key("build-box", 22, key));

        // One round rarely catches the threads between the look and the writing.
        for round in 0..200 {
            let file = temp.path().join(round.to_string());
            let start = Barrier::new(keys.len());
            let recorded = std::thread::scope(|scope| {
                let threads = keys.each_ref().map(|key| {
                    scope.spawn(|| {
                        start.wait();
                        key.record(&file)
                    })
                });
                threads
                    .into_iter()
                    .map(|thread| thread.join().unwrap())
                    .filter(Result::is_ok)
                    .count()
            });

            assert_eq!(recorded, 1, "round {round}");
            let text = std::fs::read_to_string(&file).unwrap();
            assert_eq!(text.lines().count(), 1, "round {round}: {text}");
        }
    }

    #[test]
    fn each_host_and_port_has_its_own_key() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        let confirmed = [
            host_key("build-box", 22, FIRST),
            host_key("build-box", 2222, SECOND),
            host_key("other-box", 22, SECOND),
        ];

        for key in &confirmed {
            key.record(&file).unwrap();
        }

        for key in &confirmed {
            key.check(&file).unwrap();
        }
    }

    #[test]
    fn a_key_goes_on_a_line_of_its_own_after_a_file_without_a_last_newline() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("known_hosts");
        std::fs::write(&file, format!("[other-box]:22 {SECOND}")).unwrap();

        host_key("build-box", 22, FIRST).record(&file).unwrap();

        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            format!("[other-box]:22 {SECOND}\n[build-box]:22 {FIRST}\n")
        );
    }

    // Windows reports such a path as a missing file.
    #[cfg(unix)]
    #[test]
    fn a_file_that_does_not_open_is_an_error_rather_than_an_unknown_key() {
        let temp = tempfile::tempdir().unwrap();
        let not_a_folder = temp.path().join("known_hosts");
        std::fs::write(&not_a_folder, "").unwrap();

        let result = host_key("build-box", 22, FIRST).check(&not_a_folder.join("known_hosts"));

        assert!(
            matches!(&result, Err(InProcessSshError::KnownHosts { .. })),
            "{result:?}"
        );
    }
}
