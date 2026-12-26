//! What the app keeps in its own folder: the servers, the host keys the user confirmed, the
//! messages not sent yet, the new agent form that holds one, the agent whose page is open, the
//! preferences, the choices for dictation, and those for the app's lock.

use std::io;
use std::path::{Path, PathBuf};

use cockpit_app::prefs::Prefs;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::app_lock::LockSettings;
use crate::dictation::DictationSettings;
use crate::private_file;
use crate::saved_agent::SavedAgent;
use crate::saved_form::SavedForm;
use crate::server::Server;
use crate::unsent::Unsent;

const SERVERS_FILE: &str = "servers.json";
const UNSENT_FILE: &str = "unsent.json";
const OPEN_PAGE_FILE: &str = "open_page.json";
const DICTATION_FILE: &str = "dictation.json";
const LOCK_FILE: &str = "lock.json";
const PREFS_FILE: &str = "prefs.json";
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

/// The file of the messages not sent yet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SavedUnsent {
    pub messages: Vec<Unsent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_agent: Option<SavedForm>,
}

/// The file of the open page.
#[derive(Default, Serialize, Deserialize)]
struct SavedPage {
    agent: Option<SavedAgent>,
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
        let saved: Saved = read(self.servers_file())?;
        Ok(saved.servers)
    }

    pub fn save_servers(&self, servers: Vec<Server>) -> Result<(), StorageError> {
        write(self.servers_file(), &Saved { servers })
    }

    /// A missing file holds no message.
    pub fn unsent(&self) -> Result<SavedUnsent, StorageError> {
        read(self.folder.join(UNSENT_FILE))
    }

    pub fn save_unsent(&self, unsent: &SavedUnsent) -> Result<(), StorageError> {
        write(self.folder.join(UNSENT_FILE), unsent)
    }

    /// The agent whose page was open last. A missing file names none.
    pub fn open_page(&self) -> Result<Option<SavedAgent>, StorageError> {
        let saved: SavedPage = read(self.folder.join(OPEN_PAGE_FILE))?;
        Ok(saved.agent)
    }

    pub fn save_open_page(&self, agent: Option<SavedAgent>) -> Result<(), StorageError> {
        write(self.folder.join(OPEN_PAGE_FILE), &SavedPage { agent })
    }

    /// The shared preferences, `None` until the app saves some.
    pub fn prefs(&self) -> Result<Option<Prefs>, StorageError> {
        let saved: Option<Prefs> = read(self.folder.join(PREFS_FILE))?;
        Ok(saved.map(Prefs::checked))
    }

    pub fn save_prefs(&self, prefs: &Prefs) -> Result<(), StorageError> {
        write(self.folder.join(PREFS_FILE), prefs)
    }

    /// A missing file holds no choice.
    pub fn dictation(&self) -> Result<DictationSettings, StorageError> {
        read(self.folder.join(DICTATION_FILE))
    }

    pub fn save_dictation(&self, settings: &DictationSettings) -> Result<(), StorageError> {
        write(self.folder.join(DICTATION_FILE), settings)
    }

    /// A missing file leaves the lock on.
    pub fn lock(&self) -> Result<LockSettings, StorageError> {
        read(self.folder.join(LOCK_FILE))
    }

    pub fn save_lock(&self, settings: LockSettings) -> Result<(), StorageError> {
        write(self.folder.join(LOCK_FILE), &settings)
    }

    fn servers_file(&self) -> PathBuf {
        self.folder.join(SERVERS_FILE)
    }
}

/// The content of the file at `path`, empty when there is none.
fn read<Content: Default + DeserializeOwned>(path: PathBuf) -> Result<Content, StorageError> {
    let bytes = match std::fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Content::default()),
        read => read.map_err(|source| StorageError::Read {
            path: path.clone(),
            source,
        })?,
    };
    serde_json::from_slice(&bytes).map_err(|source| StorageError::Parse { path, source })
}

fn write(path: PathBuf, content: &impl Serialize) -> Result<(), StorageError> {
    let replace = |path: &Path| -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(content)?;
        bytes.push(b'\n');
        private_file::replace(path, &bytes)
    };
    replace(&path).map_err(|source| StorageError::Write { path, source })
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
    fn a_kept_message_reads_back_from_its_pinned_form() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        assert_eq!(storage.unsent().unwrap(), SavedUnsent::default());
        let file = temp.path().join("unsent.json");
        std::fs::write(&file, r#"{"messages":[]}"#).unwrap();
        let without_a_form = storage.unsent().unwrap();
        assert_eq!(without_a_form, SavedUnsent::default());
        let saved = serde_json::json!({ "messages": [{
            "host": "atlas.example.org",
            "port": 22,
            "user": "ops",
            "agent": 7,
            "draft": {
                "text": "And add a test.",
                "quotes": [{
                    "passage": {
                        "anchor": { "item": 3, "start": 0, "end": 4 },
                        "raw": "tide",
                        "text": "tide",
                        "code": false,
                    },
                    "comment": "Which one?",
                }],
            },
        }], "new_agent": {
            "host": "atlas.example.org",
            "port": 22,
            "user": "ops",
            "folder": "/home/dev/tides",
            "name": "Tides",
            "message": "Fix the tides",
            "model": "opus",
            "effort": "high",
            "mode": "plan",
            "profile": 2,
            "project": "kept:3",
        } });
        std::fs::write(&file, saved.to_string()).unwrap();

        storage.save_unsent(&storage.unsent().unwrap()).unwrap();

        let text = std::fs::read_to_string(&file).unwrap();
        let again: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(again, saved);
    }

    #[test]
    fn the_open_page_reads_back_from_its_pinned_form() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        assert_eq!(storage.open_page().unwrap(), None);
        let file = temp.path().join("open_page.json");
        let saved = serde_json::json!({ "agent": {
            "host": "atlas.example.org",
            "port": 22,
            "user": "ops",
            "agent": 7,
        } });
        std::fs::write(&file, saved.to_string()).unwrap();

        let page = storage.open_page().unwrap();
        storage.save_open_page(page.clone()).unwrap();

        assert!(page.is_some());
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            saved
        );
    }

    #[test]
    fn the_choices_for_dictation_read_back_from_their_pinned_form() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let unset = storage.dictation().unwrap();
        assert_eq!((unset.language, unset.service_allowed), (None, false));
        let file = temp.path().join("dictation.json");
        let saved = serde_json::json!({ "language": "fr-FR", "service_allowed": true });
        std::fs::write(&file, saved.to_string()).unwrap();

        storage
            .save_dictation(&storage.dictation().unwrap())
            .unwrap();

        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            saved
        );
    }

    #[test]
    fn the_choices_for_the_lock_read_back_from_their_pinned_form() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        assert_eq!(storage.lock().unwrap(), LockSettings::default());
        let file = temp.path().join("lock.json");
        for after in ["leaving", "minute", "five_minutes", "quarter_hour", "hour"] {
            let saved = serde_json::json!({ "on": false, "after": after });
            std::fs::write(&file, saved.to_string()).unwrap();

            storage.save_lock(storage.lock().unwrap()).unwrap();

            let text = std::fs::read_to_string(&file).unwrap();
            let again: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(again, saved);
        }
    }

    #[test]
    fn the_preferences_read_back_from_their_file() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let unset = storage.prefs().unwrap();
        let file = temp.path().join("prefs.json");
        std::fs::write(
            &file,
            r#"{"file_view":{"wrap":true},"sidebar":{"width":1}}"#,
        )
        .unwrap();

        let read = storage.prefs().unwrap().unwrap();
        storage.save_prefs(&read).unwrap();

        assert_eq!(unset, None);
        assert!(read.file_view.wrap);
        assert_eq!(
            read.sidebar.width, None,
            "a value no window can use is dropped"
        );
        assert_eq!(storage.prefs().unwrap(), Some(read));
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
