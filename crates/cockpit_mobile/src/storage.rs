//! What the app keeps in its own folder: the servers, and the host keys the user confirmed.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::private_file;
use crate::server::Server;

const SERVERS_FILE: &str = "servers.json";
const KNOWN_HOSTS_FILE: &str = "known_hosts";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storage {
    folder: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("cannot make the app's folder {}", path.display())]
    Folder {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot read {}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot understand {}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("cannot write {}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The servers file.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    servers: Vec<Server>,
}

impl Storage {
    pub fn open(folder: PathBuf) -> Result<Self, StorageError> {
        private_file::create_folder(&folder).map_err(|source| StorageError::Folder {
            path: folder.clone(),
            source,
        })?;
        Ok(Self { folder })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file `cockpit_client` keeps the confirmed host keys in.
    pub fn known_hosts(&self) -> PathBuf {
        self.folder.join(KNOWN_HOSTS_FILE)
    }

    /// A missing file holds no server.
    pub fn servers(&self) -> Result<Vec<Server>, StorageError> {
        let path = self.servers_file();
        let bytes = match std::fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            read => read.map_err(|source| StorageError::Read {
                path: path.clone(),
                source,
            })?,
        };
        let saved: Saved = serde_json::from_slice(&bytes)
            .map_err(|source| StorageError::Parse { path, source })?;
        Ok(saved.servers)
    }

    pub fn save_servers(&self, servers: Vec<Server>) -> Result<(), StorageError> {
        let path = self.servers_file();
        let write = |path: &Path| -> io::Result<()> {
            let mut bytes = serde_json::to_vec_pretty(&Saved { servers })?;
            bytes.push(b'\n');
            private_file::replace(path, &bytes)
        };
        write(&path).map_err(|source| StorageError::Write { path, source })
    }

    fn servers_file(&self) -> PathBuf {
        self.folder.join(SERVERS_FILE)
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Timestamp;

    use super::*;
    use crate::server::ConfirmedKey;

    fn server(name: &str) -> Server {
        Server {
            name: name.to_owned(),
            host: format!("{name}.example.org"),
            port: 22,
            user: "ops".to_owned(),
            remote_command: "/opt/yetack/bin/yetack".to_owned(),
            confirmed: None,
        }
    }

    #[test]
    fn the_servers_come_back_in_their_order() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().join("app")).unwrap();
        let servers = vec![server("lark"), server("atlas")];

        assert_eq!(storage.servers().unwrap(), []);
        storage.save_servers(servers.clone()).unwrap();

        assert_eq!(storage.servers().unwrap(), servers);
    }

    #[test]
    fn the_files_names_are_pinned() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let confirmed = Server {
            confirmed: Some(ConfirmedKey {
                fingerprint: "SHA256:aTlAs".to_owned(),
                at: Timestamp::from_unix_millis(1_000),
            }),
            ..server("atlas")
        };

        storage.save_servers(vec![confirmed]).unwrap();

        let text = std::fs::read_to_string(temp.path().join("servers.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({ "servers": [{
                "name": "atlas",
                "host": "atlas.example.org",
                "port": 22,
                "user": "ops",
                "remote_command": "/opt/yetack/bin/yetack",
                "confirmed": { "fingerprint": "SHA256:aTlAs", "at": 1_000 },
            }] })
        );
        assert_eq!(storage.known_hosts(), temp.path().join("known_hosts"));
    }

    #[test]
    fn a_damaged_file_is_an_error_and_not_an_empty_list() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();

        for damaged in ["", "{", "[]", r#"{"servers":[{"name":"atlas"}]}"#] {
            std::fs::write(temp.path().join("servers.json"), damaged).unwrap();

            assert!(
                matches!(storage.servers(), Err(StorageError::Parse { .. })),
                "{damaged:?}"
            );
        }
    }
}
