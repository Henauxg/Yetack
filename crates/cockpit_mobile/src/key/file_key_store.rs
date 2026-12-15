//! The key of the phone-sized window: an Ed25519 key file in the app's folder.

use std::io;
use std::path::{Path, PathBuf};

use cockpit_client::ssh_key::private::{Ed25519Keypair, KeypairData};
use cockpit_client::ssh_key::{LineEnding, PrivateKey};
use cockpit_client::{KeyFile, KeyFileError, ssh_key};

use super::phone_key::{KeyPlace, KeyStore, PhoneKey};
use crate::private_file;

const KEY_FILE: &str = "id_ed25519";
const SEED_BYTES: usize = 32;

pub struct FileKeyStore {
    path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum FileKeyError {
    #[error("cannot read or write the key file {}", path.display())]
    File {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the system gave no random bytes for a key")]
    Random(#[source] getrandom::Error),
    #[error("cannot write a key as OpenSSH does")]
    Encode(#[source] ssh_key::Error),
    #[error(transparent)]
    Load(#[from] KeyFileError),
}

impl FileKeyStore {
    /// The key of the app whose folder is `folder`, which exists.
    pub fn new(folder: &Path) -> Self {
        Self {
            path: folder.join(KEY_FILE),
        }
    }

    fn make(&self) -> Result<(), FileKeyError> {
        let mut seed = [0; SEED_BYTES];
        getrandom::fill(&mut seed).map_err(FileKeyError::Random)?;
        let pair = KeypairData::from(Ed25519Keypair::from_seed(&seed));
        let key = PrivateKey::new(pair, "").map_err(FileKeyError::Encode)?;
        let text = key
            .to_openssh(LineEnding::LF)
            .map_err(FileKeyError::Encode)?;
        private_file::replace(&self.path, text.as_bytes()).map_err(|source| self.failed(source))
    }

    fn failed(&self, source: io::Error) -> FileKeyError {
        FileKeyError::File {
            path: self.path.clone(),
            source,
        }
    }
}

impl KeyStore for FileKeyStore {
    type Error = FileKeyError;

    fn open(&self) -> Result<PhoneKey, FileKeyError> {
        // A key that does not read is never replaced: the servers know it.
        let exists = self
            .path
            .try_exists()
            .map_err(|source| self.failed(source))?;
        if !exists {
            self.make()?;
        }
        Ok(PhoneKey::new(KeyFile::load(&self.path)?, KeyPlace::File))
    }
}

#[cfg(test)]
mod tests {
    use cockpit_client::ssh_key::authorized_keys::Entry;

    use super::*;

    #[test]
    fn the_key_is_made_once() {
        let temp = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(temp.path());

        let first = store.open().unwrap();
        let second = store.open().unwrap();

        assert_eq!(first.line(), second.line());
        assert_eq!(first.place(), KeyPlace::File);
        let other = tempfile::tempdir().unwrap();
        let other = FileKeyStore::new(other.path()).open().unwrap();
        assert_ne!(first.line(), other.line());
    }

    #[test]
    fn the_line_is_one_authorized_keys_takes() {
        let temp = tempfile::tempdir().unwrap();

        let line = FileKeyStore::new(temp.path()).open().unwrap().line();

        let parts: Vec<&str> = line.split(' ').collect();
        let [algorithm, key, comment] = parts.as_slice() else {
            panic!("{line}");
        };
        assert_eq!((*algorithm, *comment), ("ssh-ed25519", "yetack-phone"));
        assert!(key.starts_with("AAAAC3NzaC1lZDI1NTE5"), "{key}");
        assert!(!line.contains('\n'));
        let entry: Entry = line.parse().unwrap();
        assert!(entry.config_opts().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_key_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();

        FileKeyStore::new(temp.path()).open().unwrap();

        let metadata = std::fs::metadata(temp.path().join(KEY_FILE)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_key_that_does_not_read_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(KEY_FILE);
        std::fs::write(&path, "damaged").unwrap();

        let opened = FileKeyStore::new(temp.path()).open();

        assert!(matches!(opened, Err(FileKeyError::Load(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "damaged");
    }
}
