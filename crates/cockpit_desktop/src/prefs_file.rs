//! The preferences file, `$XDG_STATE_HOME/yetack-desktop/prefs.json`: the shared preferences and
//! the desktop's own (dictation, the release check), side by side under the names other versions
//! of the app read.
//!
//! The file is on the machine the app runs on, in a folder apart from the daemon's, which holds a
//! local daemon's socket. A missing or unreadable file means the defaults.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use cockpit_app::prefs::Prefs;
use serde::Serialize;

use crate::config::Environment;
use crate::desktop_state::DesktopPrefs;

pub const PREFS_FOLDER: &str = "yetack-desktop";
const PREFS_FILE: &str = "prefs.json";
const TEMPORARY_SUFFIX: &str = ".tmp";

/// The same modes as the daemon's files: only their owner reads them.
#[cfg(unix)]
const FOLDER_MODE: u32 = 0o700;
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

/// Where the preferences live, or `None` without a home folder.
pub fn file(environment: &Environment) -> Option<PathBuf> {
    Some(
        environment
            .state_base()?
            .join(PREFS_FOLDER)
            .join(PREFS_FILE),
    )
}

/// What `prefs.json` holds. Both parts read and write the file's top level, where other versions
/// of the app read each name.
///
/// Each part reads the whole text and skips the other's names: serde's `flatten` cannot read a
/// map keyed by numbers, such as the files kept per agent, so it writes the file only.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct PrefsFile {
    #[serde(flatten)]
    pub app: Prefs,
    #[serde(flatten)]
    pub desktop: DesktopPrefs,
}

impl PrefsFile {
    /// The preferences `text` holds.
    pub fn read(text: &str) -> serde_json::Result<Self> {
        Ok(Self {
            app: serde_json::from_str(text)?,
            desktop: serde_json::from_str(text)?,
        })
    }

    /// Reads `file`. A missing file, or one that does not read or parse, gives the defaults: a
    /// preference never stops the app.
    pub fn load(file: &Path) -> Self {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(
                    "cannot read {}, using the defaults: {error}",
                    file.display()
                );
                return Self::default();
            }
        };
        match Self::read(&text) {
            Ok(prefs) => Self {
                app: prefs.app.checked(),
                desktop: prefs.desktop,
            },
            Err(error) => {
                tracing::warn!(
                    "{} is not valid, using the defaults: {error}",
                    file.display()
                );
                Self::default()
            }
        }
    }

    /// Writes `file` so that a reader sees the old content or the new one, never a part: a
    /// temporary file beside it, synced, then renamed over it.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        use std::io::Write;

        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        if let Some(folder) = file.parent() {
            create_private_folder(folder)?;
        }
        let temporary = temporary_path(file);
        let mut out = create_private_file(&temporary)?;
        out.write_all(&bytes)?;
        out.sync_all()?;
        std::fs::rename(&temporary, file)?;
        // A folder opens as a file on Unix only.
        #[cfg(unix)]
        if let Some(folder) = file.parent() {
            // The rename is durable once the folder is synced.
            File::open(folder)?.sync_all()?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn create_private_folder(folder: &Path) -> io::Result<()> {
    use std::fs::{DirBuilder, Permissions};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    DirBuilder::new()
        .recursive(true)
        .mode(FOLDER_MODE)
        .create(folder)?;
    // An existing folder keeps its mode otherwise.
    std::fs::set_permissions(folder, Permissions::from_mode(FOLDER_MODE))
}

/// The folder takes the permissions of the one it is in: under `%LOCALAPPDATA%`, the user's own.
#[cfg(windows)]
fn create_private_folder(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<File> {
    use std::fs::Permissions;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(FILE_MODE)
        .open(path)?;
    // The mode above applies only to a file the open creates.
    file.set_permissions(Permissions::from_mode(FILE_MODE))?;
    Ok(file)
}

/// The file takes the permissions of its folder.
#[cfg(windows)]
fn create_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
}

fn temporary_path(file: &Path) -> PathBuf {
    let mut name = file.file_name().map(OsString::from).unwrap_or_default();
    name.push(TEMPORARY_SUFFIX);
    file.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    use cockpit_app::prefs::{
        BadgeContent, FileViewPrefs, FilesPanePrefs, FirstMark, GroupBy, PaneState, ProjectSplit,
        SidebarPrefs,
    };
    use cockpit_protocol::AgentStatus;

    use super::*;

    #[cfg(unix)]
    const HOME: &str = "/home/someone";
    #[cfg(windows)]
    const HOME: &str = r"C:\Users\someone";

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let broken = temp.path().join(PREFS_FILE);
        std::fs::write(&broken, "{not json").unwrap();

        assert_eq!(
            PrefsFile::load(&temp.path().join("missing.json")),
            PrefsFile::default()
        );
        assert_eq!(PrefsFile::load(&broken), PrefsFile::default());
    }

    #[cfg(unix)]
    #[test]
    fn saves_privately_and_reads_back() {
        use std::collections::BTreeSet;

        use cockpit_app::keymap::Keymap;
        use cockpit_app::prefs::{
            BlocksPrefs, ChatPrefs, NotificationPrefs, ProfilePrefs, ProjectsPrefs, SavedFiles,
            TerminalPrefs,
        };
        use cockpit_app::state::ViewMode;
        use cockpit_app::state::docks::{AgentLayout, Dock, DockTabs, TabKey};
        use cockpit_protocol::{AgentId, HarnessVersion, ReleaseVersion, TerminalId};

        use crate::app_update::UpdatePrefs;

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(PREFS_FOLDER);
        let file = folder.join(PREFS_FILE);
        let prefs = PrefsFile {
            app: Prefs {
                file_view: FileViewPrefs {
                    width_share: Some(0.3),
                    wrap: true,
                    agents: BTreeMap::from([(
                        "devbox".to_owned(),
                        BTreeMap::from([(
                            AgentId::new(4),
                            SavedFiles {
                                shown: Some(PathBuf::from("src/lib.rs")),
                                mode: ViewMode::WholeFile,
                                opened: vec![PathBuf::from("notes/plan.md")],
                                closed: BTreeSet::from([PathBuf::from("Cargo.lock")]),
                                layout: AgentLayout {
                                    side: DockTabs {
                                        order: vec![TabKey::File(PathBuf::from("notes/plan.md"))],
                                        pinned: BTreeSet::from([TabKey::Terminal(
                                            TerminalId::new(2),
                                        )]),
                                    },
                                    terminals: BTreeMap::from([(TerminalId::new(2), Dock::Side)]),
                                    ..AgentLayout::default()
                                },
                                bottom: None,
                            },
                        )]),
                    )]),
                },
                sidebar: SidebarPrefs {
                    hidden: [AgentStatus::Exited].into_iter().collect(),
                    to_handle_only: false,
                    old_filter: None,
                    width: Some(220),
                    group_by: GroupBy::None,
                    project_split: ProjectSplit::OneList,
                    first_mark: FirstMark::Kept,
                    badge: BadgeContent::Logo,
                    strip_folded: false,
                },
                terminal: TerminalPrefs::default(),
                files_pane: FilesPanePrefs {
                    new_agents: PaneState::Open,
                    agents: BTreeMap::new(),
                    width: Some(300),
                    cleared: BTreeMap::new(),
                },
                blocks: BlocksPrefs::default(),
                profiles: ProfilePrefs::default(),
                notifications: NotificationPrefs::default(),
                chat: ChatPrefs::default(),
                keys: Keymap::default(),
                agent_order: Vec::new(),
                projects: ProjectsPrefs::default(),
                folded_sources: BTreeSet::new(),
                disconnected: BTreeSet::new(),
            },
            desktop: DesktopPrefs {
                updates: UpdatePrefs {
                    check: false,
                    skipped: Some(ReleaseVersion::new("0.4.0".to_owned())),
                    last_check: Some(1_794_477_600),
                    claude_code: Some(HarnessVersion::new("2.1.354".to_owned())),
                },
                ..DesktopPrefs::default()
            },
        };

        prefs.save(&file).unwrap();
        prefs.save(&file).unwrap();

        assert_eq!(PrefsFile::load(&file), prefs);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&folder), FOLDER_MODE);
        assert_eq!(mode(&file), FILE_MODE);
        let names: Vec<OsString> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from(PREFS_FILE)]);
    }

    /// Windows renames over an existing file too.
    #[cfg(windows)]
    #[test]
    fn saves_over_the_last_save_and_reads_back() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(PREFS_FOLDER);
        let file = folder.join(PREFS_FILE);
        let prefs = PrefsFile {
            app: Prefs {
                file_view: FileViewPrefs {
                    width_share: Some(0.3),
                    wrap: true,
                    ..FileViewPrefs::default()
                },
                sidebar: SidebarPrefs {
                    hidden: [AgentStatus::Exited].into_iter().collect(),
                    to_handle_only: false,
                    old_filter: None,
                    width: Some(220),
                    group_by: GroupBy::None,
                    project_split: ProjectSplit::OneList,
                    first_mark: FirstMark::Kept,
                    badge: BadgeContent::Logo,
                    strip_folded: false,
                },
                files_pane: FilesPanePrefs {
                    new_agents: PaneState::Open,
                    agents: BTreeMap::new(),
                    width: Some(300),
                    cleared: BTreeMap::new(),
                },
                ..Prefs::default()
            },
            desktop: DesktopPrefs::default(),
        };

        PrefsFile::default().save(&file).unwrap();
        prefs.save(&file).unwrap();

        assert_eq!(PrefsFile::load(&file), prefs);
        let names: Vec<OsString> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from(PREFS_FILE)]);
    }

    /// The mode given at creation does not reach a file that already exists, such as a temporary
    /// file a crash left behind.
    #[cfg(unix)]
    #[test]
    fn a_leftover_temporary_file_does_not_widen_the_mode() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join(PREFS_FILE);
        let leftover = temporary_path(&file);
        std::fs::write(&leftover, "{").unwrap();
        std::fs::set_permissions(&leftover, Permissions::from_mode(0o644)).unwrap();

        PrefsFile::default().save(&file).unwrap();

        let mode = std::fs::metadata(&file).unwrap().mode() & 0o777;
        assert_eq!(mode, FILE_MODE);
        assert_eq!(PrefsFile::load(&file), PrefsFile::default());
    }

    #[test]
    fn the_file_is_apart_from_the_daemons_folder() {
        let environment = Environment {
            home: Some(PathBuf::from(HOME)),
            config_home: None,
            state_home: None,
        };
        #[cfg(unix)]
        let expected = "/home/someone/.local/state/yetack-desktop/prefs.json";
        #[cfg(windows)]
        let expected = r"C:\Users\someone\AppData\Local\yetack-desktop\prefs.json";

        assert_eq!(file(&environment), Some(PathBuf::from(expected)));
        assert_eq!(file(&Environment::default()), None);
    }

    /// Other programs and other versions of the app read this file: the desktop's choices sit at
    /// its top level, beside the shared ones, under the names those readers look for.
    #[test]
    fn the_desktops_choices_read_and_write_beside_the_shared_ones() {
        use cockpit_app::prefs::EscStop;
        use cockpit_protocol::{HarnessVersion, ReleaseVersion};

        use crate::app_update::UpdatePrefs;
        use crate::voice_prefs::{
            AfterDictation, DictationModel, LiveTextRefresh, SpeechProcessor, VoicePrefs,
            WhisperLanguage,
        };

        let text = r#"{
  "chat": {"esc_stop": "at_once"},
  "voice": {
    "enabled": false,
    "after": "insert_and_send",
    "live": "every_second",
    "model": "whisper_turbo",
    "whisper_language": "detect",
    "processor": "cpu",
    "keep_ready": true,
    "microphone": "Headset (USB Audio)"
  },
  "updates": {
    "check": false,
    "skipped": "0.4.0",
    "last_check": 1794477600,
    "claude_code": "2.1.354"
  }
}"#;

        let read = PrefsFile::read(text).unwrap();
        let written = serde_json::to_value(&read).unwrap();

        assert_eq!(read.app.chat.esc_stop, EscStop::AtOnce);
        assert_eq!(
            read.desktop.voice,
            VoicePrefs {
                enabled: false,
                after: AfterDictation::InsertAndSend,
                live: LiveTextRefresh::EverySecond,
                model: DictationModel::WhisperTurbo,
                whisper_language: WhisperLanguage::Detect,
                processor: SpeechProcessor::Cpu,
                keep_ready: true,
                microphone: Some("Headset (USB Audio)".to_owned()),
            }
        );
        assert_eq!(
            read.desktop.updates,
            UpdatePrefs {
                check: false,
                skipped: Some(ReleaseVersion::new("0.4.0".to_owned())),
                last_check: Some(1_794_477_600),
                claude_code: Some(HarnessVersion::new("2.1.354".to_owned())),
            }
        );
        assert_eq!(written["chat"]["esc_stop"], "at_once");
        assert_eq!(
            written["updates"],
            serde_json::json!({"check": false, "skipped": "0.4.0", "last_check": 1794477600, "claude_code": "2.1.354"})
        );
        assert_eq!(
            written["voice"],
            serde_json::json!({
                "enabled": false,
                "after": "insert_and_send",
                "live": "every_second",
                "model": "whisper_turbo",
                "whisper_language": "detect",
                "processor": "cpu",
                "keep_ready": true,
                "microphone": "Headset (USB Audio)"
            })
        );
    }
}
