//! The app's own preferences, `$XDG_STATE_HOME/yetack-desktop/prefs.json`: choices made in
//! the window that last across restarts.
//!
//! ```json
//! {
//!   "file_view": {
//!     "width_share": 0.42,
//!     "wrap": true
//!   },
//!   "sidebar": {
//!     "filter": "needs_you",
//!     "width": 300
//!   },
//!   "files_pane": {
//!     "new_agents": "closed",
//!     "agents": {
//!       "build-box": { "4": "open" }
//!     },
//!     "width": 280
//!   },
//!   "blocks": {
//!     "order": ["running", "tasks", "mcp", "messages"],
//!     "form": "badges"
//!   },
//!   "accounts": {
//!     "colors": {
//!       "build-box": { "1": "violet" }
//!     }
//!   },
//!   "notifications": {
//!     "app": "all",
//!     "agents": {
//!       "build-box": { "4": "off", "7": "needs_you" }
//!     }
//!   },
//!   "chat": {
//!     "comments": "hidden",
//!     "steer_hold": "three_seconds",
//!     "esc_stop": "at_once",
//!     "tool_calls": "full"
//!   },
//!   "updates": {
//!     "check": true,
//!     "skipped": "0.4.0",
//!     "last_check": 1794477600
//!   }
//! }
//! ```
//!
//! The daemon keeps no color for an account, so each viewer chooses them here, per daemon machine
//! and account id. Notifications are this desktop's too: per daemon machine and the daemon's
//! agent id.
//!
//! The file is on the machine the app runs on, in a folder apart from the daemon's, which holds a
//! local daemon's socket. A missing or unreadable file means the defaults, and a field the app
//! does not know is ignored.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cockpit_protocol::{
    AccountId, AgentId, AgentStatus, AgentSummary, ItemId, Mark, ReleaseVersion, Repository,
};
use dioxus::prelude::*;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::config::Environment;
use crate::connection::Cockpit;
use crate::keymap::Keymap;
use crate::state::docks::AgentLayout;
use crate::state::projects::ProjectKey;
use crate::state::{Block, ViewMode};

pub const PREFS_FOLDER: &str = "yetack-desktop";
const PREFS_FILE: &str = "prefs.json";
const TEMPORARY_SUFFIX: &str = ".tmp";

/// The same modes as the daemon's files: only their owner reads them.
#[cfg(unix)]
const FOLDER_MODE: u32 = 0o700;
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub file_view: FileViewPrefs,
    pub sidebar: SidebarPrefs,
    pub files_pane: FilesPanePrefs,
    #[serde(skip_serializing_if = "TerminalPrefs::is_default")]
    pub terminal: TerminalPrefs,
    pub blocks: BlocksPrefs,
    pub accounts: AccountPrefs,
    pub notifications: NotificationPrefs,
    pub chat: ChatPrefs,
    pub voice: VoicePrefs,
    /// The shortcuts changed in the Settings dialog.
    pub keys: Keymap,
    /// The sidebar's order when it groups by project or not at all, top first. Grouped by
    /// machine, each daemon keeps its own order instead. An agent missing from it is newer, and
    /// shows above the others.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agent_order: Vec<AgentKey>,
    #[serde(skip_serializing_if = "ProjectsPrefs::is_empty")]
    pub projects: ProjectsPrefs,
    pub updates: UpdatePrefs,
}

/// Whether the app looks for its own new releases, the release the user skipped, and when the app
/// last looked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatePrefs {
    /// Once a day, the app asks GitHub for its latest release.
    pub check: bool,
    /// The release the app no longer tells about. A newer one shows again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<ReleaseVersion>,
    /// When the last check got GitHub's answer, in Unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check: Option<u64>,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            check: true,
            skipped: None,
            last_check: None,
        }
    }
}

/// The projects the user kept, and the agents moved to a project by hand. A repository no kept
/// project claims makes a temporary project, which the app computes and never saves.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectsPrefs {
    /// In the sidebar's order.
    pub list: Vec<Project>,
    /// The id the next project takes: ids are never taken again, so a deleted project's moved
    /// agents never land in a new one.
    pub next_id: u32,
    /// By daemon machine, then by the daemon's agent id: the project an agent was moved to, or
    /// `None` for "No project". It wins over the rules.
    pub agents: BTreeMap<String, BTreeMap<AgentId, Option<ProjectId>>>,
    /// The projects whose agents the sidebar folds under their header.
    #[serde(
        skip_serializing_if = "BTreeSet::is_empty",
        deserialize_with = "known_projects"
    )]
    pub folded: BTreeSet<ProjectKey>,
}

impl ProjectsPrefs {
    fn is_empty(&self) -> bool {
        self.list.is_empty()
            && self.agents.is_empty()
            && self.next_id == 0
            && self.folded.is_empty()
    }
}

/// The projects that read, leaving out a key a later version wrote.
fn known_projects<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<ProjectKey>, D::Error> {
    let keys: Vec<String> = Vec::deserialize(deserializer)?;
    Ok(keys.iter().filter_map(|key| key.parse().ok()).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(u32);

impl ProjectId {
    pub fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub color: AccountColor,
    /// An agent belongs to the project with the most precise rule that holds its folder.
    #[serde(default, deserialize_with = "known_rules")]
    pub rules: Vec<ProjectRule>,
}

/// The rules this version knows. A rule of a kind from another version of the app is left out,
/// so that the rest of the file still reads.
fn known_rules<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ProjectRule>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Known(ProjectRule),
        Unknown(IgnoredAny),
    }
    let rules: Vec<Read> = Vec::deserialize(deserializer)?;
    Ok(rules
        .into_iter()
        .filter_map(|rule| match rule {
            Read::Known(rule) => Some(rule),
            Read::Unknown(_) => None,
        })
        .collect())
}

/// What a project holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRule {
    /// A git repository by its remote, as `Repository::from_remote` writes it: every clone and
    /// worktree of it, on every machine.
    Repository(Repository),
    /// A folder and the folders inside it, by its absolute path. A path that ends with `*` holds
    /// every folder whose path starts with the rest.
    Folder(String),
}

/// An agent as the preferences name it: its daemon machine's name and the daemon's agent id,
/// which last across the app's restarts, unlike the app's own ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentKey {
    pub machine: String,
    pub agent: AgentId,
}

/// What the sidebar's panels group: each machine's agents, or one list.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum GroupBy {
    #[default]
    Machine,
    Project,
    None,
}

impl GroupBy {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Serialize for GroupBy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know reads as `Machine`, rather than costing the whole file.
impl<'de> Deserialize<'de> for GroupBy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// Grouped by project, how a project's panel lists agents that run on several machines. A later
/// version may split further, by machine then account.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum ProjectSplit {
    /// One list, where each row names its machine.
    #[default]
    OneList,
    /// A line per machine, with that machine's agents under it.
    ByMachine,
}

impl ProjectSplit {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Serialize for ProjectSplit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// The "to handle" mark the shortcut, or the row's menu, puts on an agent without one. The next
/// press gives the other kind, and the one after clears it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum FirstMark {
    /// Stays until you clear it.
    Kept,
    /// Stays until you clear it or send the agent a message.
    #[default]
    UntilMessage,
}

impl FirstMark {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The mark it gives first, then the other one.
    pub fn order(self) -> [Mark; 2] {
        match self {
            Self::Kept => [Mark::ToHandleKept, Mark::ToHandle],
            Self::UntilMessage => [Mark::ToHandle, Mark::ToHandleKept],
        }
    }
}

impl Serialize for FirstMark {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know reads as `UntilMessage`, rather than costing the whole file.
impl<'de> Deserialize<'de> for FirstMark {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// A word this version does not know reads as `OneList`, rather than costing the whole file.
impl<'de> Deserialize<'de> for ProjectSplit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatPrefs {
    /// Where a new comment on a quote shows while it waits to be sent.
    pub comments: CommentPlacement,
    /// How long a message steered to a busy agent waits in the app, where Cancel can still stop it.
    pub steer_hold: SteerHold,
    /// What Esc does to a busy agent once nothing is left open.
    pub esc_stop: EscStop,
    /// How much of each tool call the chat shows before a click.
    pub tool_calls: ToolCallDetail,
}

/// Dictation's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePrefs {
    /// Off hides the mic button and frees the talk key.
    pub enabled: bool,
    pub after: AfterDictation,
    pub live: LiveTextRefresh,
    /// The language picks the speech model.
    pub language: DictationLanguage,
    /// The microphone, by the name the system gives it. `None` records from the system default.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_name"
    )]
    pub microphone: Option<String>,
}

impl Default for VoicePrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            after: AfterDictation::default(),
            live: LiveTextRefresh::default(),
            language: DictationLanguage::default(),
            microphone: None,
        }
    }
}

/// A name, or `None` for a value of another kind, from another version of the app, so that the
/// rest of the file still reads.
fn lenient_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Name(String),
        Other(IgnoredAny),
    }
    Ok(match Read::deserialize(deserializer)? {
        Read::Name(name) => Some(name),
        Read::Other(_) => None,
    })
}

/// What happens to the text once dictation stops.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum AfterDictation {
    /// It goes in the message at the cursor, and waits there to be sent.
    #[default]
    Insert,
    /// It goes at the end of the message, and the message is sent.
    InsertAndSend,
}

impl Serialize for AfterDictation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for AfterDictation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// The language the user dictates in, which picks the speech model.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum DictationLanguage {
    /// Parakeet unified EN, which knows only English and so never switches to another language.
    #[default]
    English,
    /// Parakeet Ultra, which picks the language of each segment among 25.
    Multilingual,
}

impl Serialize for DictationLanguage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for DictationLanguage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// How often the text under the user's voice comes up to date while they talk.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum LiveTextRefresh {
    /// As often as the computer allows.
    #[default]
    Auto,
    EverySecond,
    /// Only at each pause.
    Off,
}

impl Serialize for LiveTextRefresh {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for LiveTextRefresh {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// How much of a tool call the chat shows: its line alone, which a click unfolds, or its input
/// and output too.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum ToolCallDetail {
    #[default]
    OneLine,
    Full,
}

impl Serialize for ToolCallDetail {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for ToolCallDetail {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// What Esc does to the selected agent while it works or waits for you, once nothing is left open
/// for it to close.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum EscStop {
    /// A dialog asks before the agent stops.
    #[default]
    Ask,
    /// The agent stops at once.
    AtOnce,
}

impl Serialize for EscStop {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for EscStop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// How long the app holds a message steered to a busy agent before it sends it: once sent, Claude
/// Code holds it, and nothing takes it back.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum SteerHold {
    /// The message leaves at once.
    #[default]
    Off,
    ThreeSeconds,
    FiveSeconds,
    TenSeconds,
}

impl SteerHold {
    pub fn duration(self) -> Duration {
        let seconds = match self {
            Self::Off => 0,
            Self::ThreeSeconds => 3,
            Self::FiveSeconds => 5,
            Self::TenSeconds => 10,
        };
        Duration::from_secs(seconds)
    }
}

impl Serialize for SteerHold {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for SteerHold {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// Where a comment on a quote shows in the chat, from the Settings dialog.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum CommentPlacement {
    /// In a note beside its passage, while the chat has room for one.
    #[default]
    Beside,
    /// As its quote's number alone: hovering the number shows it.
    Hidden,
}

impl Serialize for CommentPlacement {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for CommentPlacement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationPrefs {
    /// The app's level. `None` until a choice in the window: the config file's
    /// `[notifications]` gives it until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<NotificationLevel>,
    /// The agents whose level is not `All`, by daemon machine, then by the daemon's agent id.
    pub agents: BTreeMap<String, BTreeMap<AgentId, NotificationLevel>>,
}

impl NotificationPrefs {
    pub fn agent(&self, machine: &str, agent: AgentId) -> NotificationLevel {
        self.agents
            .get(machine)
            .and_then(|levels| levels.get(&agent))
            .copied()
            .unwrap_or_default()
    }

    /// Sets the agent's level. `All` removes its entry, and the machine's once it is empty.
    pub fn set_agent(&mut self, machine: &str, agent: AgentId, level: NotificationLevel) {
        if level != NotificationLevel::All {
            self.agents
                .entry(machine.to_owned())
                .or_default()
                .insert(agent, level);
            return;
        }
        if let Some(levels) = self.agents.get_mut(machine) {
            levels.remove(&agent);
            if levels.is_empty() {
                self.agents.remove(machine);
            }
        }
    }
}

/// Which notifications an agent, or the whole app, raises.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum NotificationLevel {
    #[default]
    All,
    /// Only when the agent needs you, not when it finishes.
    NeedsYou,
    Off,
}

impl Serialize for NotificationLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know reads as `All`: a lost preference is better than a lost
/// file.
impl<'de> Deserialize<'de> for NotificationLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountPrefs {
    /// The colors chosen, by the daemon's machine as the app names it, then by account id.
    pub colors: BTreeMap<String, BTreeMap<AccountId, AccountColor>>,
    /// The order the Accounts dialog's drags and Alt+Up and Alt+Down set, by machine.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub order: BTreeMap<String, Vec<AccountId>>,
}

impl AccountPrefs {
    /// `accounts`, in the daemon's order, put in the order chosen on `machine`. An account the
    /// order does not name, such as a new one, comes after, in the daemon's order.
    pub fn ordered(&self, machine: &str, accounts: &[AccountId]) -> Vec<AccountId> {
        let chosen = self
            .order
            .get(machine)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut ordered: Vec<AccountId> = chosen
            .iter()
            .filter(|id| accounts.contains(id))
            .copied()
            .collect();
        let rest: Vec<AccountId> = accounts
            .iter()
            .filter(|id| !ordered.contains(id))
            .copied()
            .collect();
        ordered.extend(rest);
        ordered
    }

    pub fn set_order(&mut self, machine: &str, order: Vec<AccountId>) {
        self.order.insert(machine.to_owned(), order);
    }

    /// The account's chosen color, else the one its id gives.
    pub fn color(&self, machine: &str, account: AccountId) -> AccountColor {
        self.colors
            .get(machine)
            .and_then(|colors| colors.get(&account))
            .copied()
            .unwrap_or_else(|| AccountColor::for_id(account))
    }

    pub fn set_color(&mut self, machine: &str, account: AccountId, color: AccountColor) {
        self.colors
            .entry(machine.to_owned())
            .or_default()
            .insert(account, color);
    }
}

/// The colors an account can take: none is a status color (teal, amber, red, the greys).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum AccountColor {
    Blue,
    Violet,
    Pink,
    Sand,
    Slate,
    Green,
}

impl AccountColor {
    /// An account's color until one is chosen: the default account blue, the next violet, and
    /// so on.
    pub fn for_id(account: AccountId) -> Self {
        let count = u32::try_from(Self::VARIANTS.len()).unwrap_or(1);
        let index = usize::try_from(account.get() % count).unwrap_or(0);
        Self::VARIANTS.get(index).copied().unwrap_or(Self::Blue)
    }

    pub fn css(self) -> &'static str {
        match self {
            Self::Blue => "#6ea8fe",
            Self::Violet => "#b197fc",
            Self::Pink => "#f08cc0",
            Self::Sand => "#d4b483",
            Self::Slate => "#9fb0c8",
            Self::Green => "#8fd3a8",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Violet => "Violet",
            Self::Pink => "Pink",
            Self::Sand => "Sand",
            Self::Slate => "Slate",
            Self::Green => "Green",
        }
    }
}

impl Serialize for AccountColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as blue rather than
/// costing the whole file.
impl<'de> Deserialize<'de> for AccountColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or(Self::Blue))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    /// The agents the sidebar shows, by status. It hides rows and never changes their order.
    pub filter: StatusFilter,
    /// The sidebar's width in pixels, between `MIN_SIDEBAR_WIDTH` and `MAX_SIDEBAR_WIDTH`.
    /// `None` keeps the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    #[serde(skip_serializing_if = "GroupBy::is_default")]
    pub group_by: GroupBy,
    #[serde(skip_serializing_if = "ProjectSplit::is_default")]
    pub project_split: ProjectSplit,
    #[serde(skip_serializing_if = "FirstMark::is_default")]
    pub first_mark: FirstMark,
}

/// The sidebar's width, in pixels, until it is moved.
pub const DEFAULT_SIDEBAR_WIDTH: u16 = 248;
/// The narrowest sidebar that still shows a row's title, time and status.
pub const MIN_SIDEBAR_WIDTH: u16 = 200;
pub const MAX_SIDEBAR_WIDTH: u16 = 480;

impl SidebarPrefs {
    /// The sidebar's width in pixels.
    pub fn width(&self) -> u16 {
        self.width.unwrap_or(DEFAULT_SIDEBAR_WIDTH)
    }
}

/// The floating blocks at the chat's top right.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BlocksPrefs {
    /// Their order, top to bottom, by their words. Empty keeps the default order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// How they show while the chat has room for them as cards.
    pub form: BlocksForm,
}

/// How the floating blocks show while the chat has room for them as cards, from their fold button.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum BlocksForm {
    #[default]
    Cards,
    /// Folded into badges on the chat's right edge.
    Badges,
}

impl Serialize for BlocksForm {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for BlocksForm {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// The blocks' order until the user moves one: the messages sent come last.
pub const DEFAULT_BLOCK_ORDER: [Block; 4] =
    [Block::Tasks, Block::Running, Block::Mcp, Block::Messages];

impl BlocksPrefs {
    /// Every block once, top to bottom. A word from another version of the app is skipped, and a
    /// block the saved order lacks takes its default place after the others.
    pub fn order(&self) -> Vec<Block> {
        let mut order: Vec<Block> = Vec::with_capacity(DEFAULT_BLOCK_ORDER.len());
        let saved = self
            .order
            .iter()
            .filter_map(|word| word.parse::<Block>().ok());
        for block in saved.chain(DEFAULT_BLOCK_ORDER) {
            if !order.contains(&block) {
                order.push(block);
            }
        }
        order
    }

    pub fn set_order(&mut self, order: &[Block]) {
        self.order = order
            .iter()
            .map(|block| <&str>::from(*block).to_owned())
            .collect();
    }
}

/// The files pane: the tree of the selected agent's folder, at the window's right edge. Each
/// agent keeps the pane open or closed; one width serves them all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesPanePrefs {
    /// The pane of an agent that has none in `agents`, from the Settings dialog.
    pub new_agents: PaneState,
    /// Each agent's pane once opened or closed, by daemon machine, then by the daemon's agent id.
    pub agents: BTreeMap<String, BTreeMap<AgentId, PaneState>>,
    /// The pane's width in pixels, between `MIN_FILES_WIDTH` and `MAX_FILES_WIDTH`. `None` keeps
    /// the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    /// The folders each agent's "Also worked in" no longer lists, by daemon machine, then by the
    /// daemon's agent id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cleared: BTreeMap<String, BTreeMap<AgentId, ClearedFolders>>,
}

/// The folders outside an agent's that the user cleared from its "Also worked in". One shows again
/// once a chat item after `after` reads or changes a file in it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClearedFolders {
    pub folders: BTreeSet<PathBuf>,
    /// The agent's last chat item when the user cleared them. `None` when it had none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<ItemId>,
}

/// The dock each agent's new terminals open in, and the bottom dock's height. Whether the
/// terminals show is not kept: they open hidden.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalPrefs {
    /// The dock of an agent that has none in `agents`: the last dock a terminal moved to, which the
    /// agents that start after it take.
    pub place: Dock,
    /// The agents' docks, by daemon machine, then by the daemon's agent id. A move keeps the
    /// dock of every agent the app lists.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, BTreeMap<AgentId, Dock>>,
    /// The bottom panel's height in pixels. `None` keeps the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
    /// The history a terminal keeps, from the Settings dialog. A terminal keeps the one it opened
    /// with.
    pub scrollback: Scrollback,
}

impl TerminalPrefs {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn agent(&self, machine: &str, agent: AgentId) -> Dock {
        self.agents
            .get(machine)
            .and_then(|places| places.get(&agent))
            .copied()
            .unwrap_or(self.place)
    }

    /// Keeps the agent's terminal where it is now, whatever place the next agents take.
    pub fn keep_place(&mut self, machine: &str, agent: AgentId) {
        let place = self.place;
        self.agents
            .entry(machine.to_owned())
            .or_default()
            .entry(agent)
            .or_insert(place);
    }

    /// Moves the agent's terminal to `place`, which the next agents take too. A pop-out window is
    /// no place to keep: its window goes when the app ends.
    pub fn set_agent(&mut self, machine: &str, agent: AgentId, place: Dock) {
        if matches!(place, Dock::Window(_)) {
            return;
        }
        self.agents
            .entry(machine.to_owned())
            .or_default()
            .insert(agent, place);
        self.place = place;
    }

    /// Keeps the places of the machine's agents that `keep` names.
    pub fn keep_agents(&mut self, machine: &str, keep: impl Fn(AgentId) -> bool) {
        if let Some(places) = self.agents.get_mut(machine) {
            places.retain(|&agent, _| keep(agent));
            if places.is_empty() {
                self.agents.remove(machine);
            }
        }
    }

    pub fn forget_agent(&mut self, machine: &str, agent: AgentId) {
        self.keep_agents(machine, |kept| kept != agent);
    }

    pub fn forget_machine(&mut self, machine: &str) {
        self.agents.remove(machine);
    }
}

/// A panel of tabs: files and terminals.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Dock {
    /// Under the chat and the composer.
    #[default]
    Bottom,
    /// At the window's right, where the file view shows. Also reads "right" and "file_view", the
    /// words of older preference files.
    #[serde(alias = "right", alias = "file_view")]
    Side,
    /// A window of its own, popped out of the main window. It is never saved: the saved layout puts
    /// its tabs back in the dock they came from.
    #[serde(skip)]
    Window(PopoutId),
}

/// The main window's docks.
pub const MAIN_DOCKS: [Dock; 2] = [Dock::Bottom, Dock::Side];

impl Dock {
    /// The main window's other dock. A pop-out window's other dock is the bottom dock.
    pub fn other(self) -> Self {
        match self {
            Self::Bottom => Self::Side,
            Self::Side | Self::Window(_) => Self::Bottom,
        }
    }
}

/// A window popped out of the main window, while the app runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PopoutId(u32);

impl PopoutId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The history each terminal keeps. Ghostty counts it in bytes, so a wider terminal keeps fewer
/// lines: each choice names about how many it keeps at 120 columns.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum Scrollback {
    /// About 3,000 lines.
    Short,
    /// About 6,000 lines.
    #[default]
    Medium,
    /// About 15,000 lines.
    Long,
    /// About 30,000 lines.
    Longest,
}

impl Scrollback {
    /// The size ghostty-web gives Ghostty as its `scrollback`, which Ghostty counts in bytes.
    pub fn bytes(self) -> u32 {
        match self {
            Self::Short => 5_000_000,
            Self::Medium => 10_000_000,
            Self::Long => 25_000_000,
            Self::Longest => 50_000_000,
        }
    }
}

impl Serialize for Scrollback {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for Scrollback {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// The bottom dock's default and allowed heights, in pixels.
pub const DEFAULT_TERMINAL_HEIGHT: u16 = 260;
pub const MIN_TERMINAL_SIZE: u16 = 120;
pub const MAX_TERMINAL_SIZE: u16 = 2000;

/// Whether an agent's files pane shows.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum PaneState {
    Open,
    #[default]
    Closed,
}

impl PaneState {
    pub fn toggled(self) -> Self {
        match self {
            Self::Open => Self::Closed,
            Self::Closed => Self::Open,
        }
    }
}

impl Serialize for PaneState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as the default.
impl<'de> Deserialize<'de> for PaneState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

/// The files pane's width, in pixels, until it is moved.
pub const DEFAULT_FILES_WIDTH: u16 = 260;
/// The narrowest pane that still shows a name beside its marks.
pub const MIN_FILES_WIDTH: u16 = 180;
pub const MAX_FILES_WIDTH: u16 = 520;

impl FilesPanePrefs {
    /// The pane's width in pixels.
    pub fn width(&self) -> u16 {
        self.width.unwrap_or(DEFAULT_FILES_WIDTH)
    }

    pub fn agent(&self, machine: &str, agent: AgentId) -> PaneState {
        self.agents
            .get(machine)
            .and_then(|panes| panes.get(&agent))
            .copied()
            .unwrap_or(self.new_agents)
    }

    pub fn set_agent(&mut self, machine: &str, agent: AgentId, pane: PaneState) {
        self.agents
            .entry(machine.to_owned())
            .or_default()
            .insert(agent, pane);
    }

    pub fn forget_agent(&mut self, machine: &str, agent: AgentId) {
        self.keep_agents(machine, |kept| kept != agent);
    }

    /// Keeps the panes and the cleared folders of the machine's agents that `keep` names.
    pub fn keep_agents(&mut self, machine: &str, keep: impl Fn(AgentId) -> bool) {
        if let Some(panes) = self.agents.get_mut(machine) {
            panes.retain(|&agent, _| keep(agent));
            if panes.is_empty() {
                self.agents.remove(machine);
            }
        }
        if let Some(cleared) = self.cleared.get_mut(machine) {
            cleared.retain(|&agent, _| keep(agent));
            if cleared.is_empty() {
                self.cleared.remove(machine);
            }
        }
    }

    pub fn forget_machine(&mut self, machine: &str) {
        self.agents.remove(machine);
        self.cleared.remove(machine);
    }

    pub fn cleared(&self, machine: &str, agent: AgentId) -> Option<&ClearedFolders> {
        self.cleared
            .get(machine)
            .and_then(|agents| agents.get(&agent))
    }

    pub fn set_cleared(&mut self, machine: &str, agent: AgentId, cleared: ClearedFolders) {
        self.cleared
            .entry(machine.to_owned())
            .or_default()
            .insert(agent, cleared);
    }
}

/// Whether `width` can size the files pane.
pub fn is_files_width(width: u16) -> bool {
    (MIN_FILES_WIDTH..=MAX_FILES_WIDTH).contains(&width)
}

/// Whether `width` can size the sidebar.
pub fn is_sidebar_width(width: u16) -> bool {
    (MIN_SIDEBAR_WIDTH..=MAX_SIDEBAR_WIDTH).contains(&width)
}

/// The sidebar's filter, in the order of its chips.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum StatusFilter {
    #[default]
    All,
    NeedsYou,
    Working,
    Idle,
    Exited,
    /// The agents marked to handle, whatever their status.
    ToHandle,
}

impl StatusFilter {
    /// The status the filter keeps, or `None` for all of them and for the marked ones.
    pub fn status(self) -> Option<AgentStatus> {
        match self {
            Self::All | Self::ToHandle => None,
            Self::NeedsYou => Some(AgentStatus::NeedsYou),
            Self::Working => Some(AgentStatus::Working),
            Self::Idle => Some(AgentStatus::Idle),
            Self::Exited => Some(AgentStatus::Exited),
        }
    }

    pub fn admits(self, summary: &AgentSummary) -> bool {
        match self {
            Self::ToHandle => summary.mark.is_to_handle(),
            _ => self.status().is_none_or(|kept| kept == summary.status),
        }
    }
}

impl Serialize for StatusFilter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as `All` rather
/// than costing the whole file.
impl<'de> Deserialize<'de> for StatusFilter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileViewPrefs {
    /// The file view's width as a share of the window's, between 0 and 1. `None` keeps the
    /// default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_share: Option<f64>,
    /// Long lines wrap instead of scrolling sideways.
    pub wrap: bool,
    /// Each agent's files, by daemon machine, then by the daemon's agent id, so that they open
    /// again after a restart.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, BTreeMap<AgentId, SavedFiles>>,
}

/// An agent's files in the file view, as the preferences keep them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedFiles {
    /// The file the view shows. `None` while the view is closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<PathBuf>,
    pub mode: ViewMode,
    /// The files opened besides the changed ones, in the order they opened.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opened: Vec<PathBuf>,
    /// The changed files whose tab the user closed.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub closed: BTreeSet<PathBuf>,
    /// Its docks: where its terminals sit, and the order and the pins of the tabs.
    #[serde(skip_serializing_if = "AgentLayout::is_empty")]
    pub layout: AgentLayout,
    /// The bottom dock's file view, while it shows files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<SavedView>,
}

/// The bottom dock's files, as the preferences keep them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedView {
    pub shown: PathBuf,
    #[serde(default)]
    pub mode: ViewMode,
    /// Its files, in the order they opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened: Vec<PathBuf>,
}

impl SavedFiles {
    /// Whether it keeps nothing, so that the preferences can drop it.
    pub fn is_empty(&self) -> bool {
        self.shown.is_none()
            && self.opened.is_empty()
            && self.closed.is_empty()
            && self.layout.is_empty()
            && self.bottom.is_none()
    }
}

/// The file view's width, as a share of the window's, until it is moved.
const DEFAULT_WIDTH_SHARE: f64 = 0.35;

impl FileViewPrefs {
    /// The file view's width as a share of the window's.
    pub fn share(&self) -> f64 {
        self.width_share.unwrap_or(DEFAULT_WIDTH_SHARE)
    }

    pub fn agent(&self, machine: &str, agent: AgentId) -> Option<&SavedFiles> {
        self.agents.get(machine)?.get(&agent)
    }

    /// Keeps `files` for the agent, or drops what it kept when `files` is empty.
    pub fn set_agent(&mut self, machine: &str, agent: AgentId, files: SavedFiles) {
        if files.is_empty() {
            self.forget_agent(machine, agent);
        } else {
            self.agents
                .entry(machine.to_owned())
                .or_default()
                .insert(agent, files);
        }
    }

    /// Keeps the files of the machine's agents that `keep` names.
    pub fn keep_agents(&mut self, machine: &str, keep: impl Fn(AgentId) -> bool) {
        if let Some(agents) = self.agents.get_mut(machine) {
            agents.retain(|&agent, _| keep(agent));
            if agents.is_empty() {
                self.agents.remove(machine);
            }
        }
    }

    pub fn forget_agent(&mut self, machine: &str, agent: AgentId) {
        self.keep_agents(machine, |kept| kept != agent);
    }

    pub fn forget_machine(&mut self, machine: &str) {
        self.agents.remove(machine);
    }
}

/// Whether `share` can size a pane: a number strictly between 0 and 1.
pub fn is_share(share: f64) -> bool {
    share > 0.0 && share < 1.0
}

/// Where the preferences live, or `None` without a home folder.
pub fn file(environment: &Environment) -> Option<PathBuf> {
    Some(
        environment
            .state_base()?
            .join(PREFS_FOLDER)
            .join(PREFS_FILE),
    )
}

impl Prefs {
    /// Moves what the preferences keep under a server's name to its new name: its account
    /// colors, its agents' notification levels, projects, files panes, cleared folders, open files,
    /// terminal places and places in the sidebar.
    /// What the new name held, left by a server removed earlier, goes.
    pub fn rename_machine(&mut self, old: &str, new: &str) {
        fn moved<V>(map: &mut BTreeMap<String, V>, old: &str, new: &str) {
            map.remove(new);
            if let Some(value) = map.remove(old) {
                map.insert(new.to_owned(), value);
            }
        }
        if old == new {
            return;
        }
        moved(&mut self.accounts.colors, old, new);
        moved(&mut self.notifications.agents, old, new);
        moved(&mut self.projects.agents, old, new);
        moved(&mut self.files_pane.agents, old, new);
        moved(&mut self.files_pane.cleared, old, new);
        moved(&mut self.file_view.agents, old, new);
        moved(&mut self.terminal.agents, old, new);
        self.agent_order.retain(|key| key.machine != new);
        for key in &mut self.agent_order {
            if key.machine == old {
                new.clone_into(&mut key.machine);
            }
        }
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
        match serde_json::from_str::<Self>(&text) {
            Ok(prefs) => prefs.checked(),
            Err(error) => {
                tracing::warn!(
                    "{} is not valid, using the defaults: {error}",
                    file.display()
                );
                Self::default()
            }
        }
    }

    /// Drops the values the window cannot use.
    fn checked(mut self) -> Self {
        self.file_view.width_share = self.file_view.width_share.filter(|&share| is_share(share));
        self.sidebar.width = self.sidebar.width.filter(|&width| is_sidebar_width(width));
        self.files_pane.width = self.files_pane.width.filter(|&width| is_files_width(width));
        self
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

/// Writes the state's preferences to `file` each time they change, one write at a time, off the
/// window's thread.
pub fn use_prefs_saver(cockpit: Cockpit, file: Option<PathBuf>) {
    let prefs = use_memo(move || cockpit.state.read().prefs.clone());
    let saver = use_coroutine(move |mut changes: UnboundedReceiver<Prefs>| {
        let file = file.clone();
        async move {
            use futures_util::StreamExt;

            let Some(file) = file else {
                return;
            };
            let mut saved = prefs.peek().clone();
            while let Some(changed) = changes.next().await {
                if changed == saved {
                    continue;
                }
                let target = file.clone();
                let writing = changed.clone();
                match tokio::task::spawn_blocking(move || writing.save(&target)).await {
                    Ok(Ok(())) => saved = changed,
                    Ok(Err(error)) => {
                        tracing::warn!("cannot save {}: {error}", file.display());
                    }
                    Err(error) => tracing::warn!("the preferences were not saved: {error}"),
                }
            }
        }
    });
    use_effect(move || saver.send(prefs()));
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    use super::*;
    use crate::keymap::Command;
    use crate::state::docks::{DockTabs, TabKey};
    use cockpit_protocol::TerminalId;

    /// Other programs and other versions of the app read this file: its field names are pinned.
    #[test]
    fn reads_a_hand_written_file() {
        let text = r#"{
  "file_view": {
    "width_share": 0.42,
    "wrap": true,
    "agents": {
      "build-box": {
        "4": {
          "shown": "src/lib.rs",
          "mode": "whole_file",
          "opened": [
            "notes/plan.md"
          ],
          "closed": [
            "Cargo.lock"
          ],
          "layout": {
            "side": {
              "order": [
                {
                  "file": "notes/plan.md"
                },
                {
                  "terminal": 2
                }
              ],
              "pinned": [
                {
                  "terminal": 2
                }
              ]
            },
            "terminals": {
              "2": "side"
            }
          },
          "bottom": {
            "shown": "tests/lexer.rs",
            "mode": "whole_file",
            "opened": [
              "tests/lexer.rs"
            ]
          }
        }
      }
    }
  },
  "sidebar": {
    "filter": "needs_you",
    "width": 300,
    "group_by": "project",
    "project_split": "by_machine",
    "first_mark": "kept"
  },
  "files_pane": {
    "new_agents": "open",
    "agents": {
      "build-box": {
        "4": "closed"
      }
    },
    "width": 280,
    "cleared": {
      "build-box": {
        "4": {
          "folders": [
            "/srv/billing-old"
          ],
          "after": 17
        }
      }
    }
  },
  "blocks": {
    "order": [
      "running",
      "tasks",
      "mcp",
      "messages"
    ],
    "form": "badges"
  },
  "accounts": {
    "colors": {
      "build-box": {
        "0": "sand",
        "1": "violet"
      }
    },
    "order": {
      "build-box": [
        1,
        0
      ]
    }
  },
  "notifications": {
    "app": "needs_you",
    "agents": {
      "build-box": {
        "4": "off"
      }
    }
  },
  "chat": {
    "comments": "hidden",
    "steer_hold": "three_seconds",
    "esc_stop": "at_once",
    "tool_calls": "full"
  },
  "voice": {
    "enabled": false,
    "after": "insert_and_send",
    "live": "every_second",
    "language": "multilingual",
    "microphone": "Headset (USB Audio)"
  },
  "keys": {
    "switcher": "Ctrl+j"
  },
  "agent_order": [
    {
      "machine": "build-box",
      "agent": 4
    }
  ],
  "projects": {
    "list": [
      {
        "id": 0,
        "name": "billing",
        "color": "violet",
        "rules": [
          {
            "repository": "github.com/acme/billing"
          },
          {
            "folder": "/srv/billing-*"
          }
        ]
      }
    ],
    "next_id": 1,
    "agents": {
      "build-box": {
        "4": 0,
        "5": null
      }
    },
    "folded": [
      "kept:0",
      "none"
    ]
  },
  "updates": {
    "check": false,
    "skipped": "0.4.0",
    "last_check": 1794477600
  }
}
"#;

        let prefs: Prefs = serde_json::from_str(text).unwrap();
        let mut switched = Keymap::default();
        switched
            .set(Command::Switcher, "Ctrl+j".parse().unwrap())
            .unwrap();

        assert_eq!(
            prefs,
            Prefs {
                file_view: FileViewPrefs {
                    width_share: Some(0.42),
                    wrap: true,
                    agents: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([(
                            AgentId::new(4),
                            SavedFiles {
                                shown: Some(PathBuf::from("src/lib.rs")),
                                mode: ViewMode::WholeFile,
                                opened: vec![PathBuf::from("notes/plan.md")],
                                closed: BTreeSet::from([PathBuf::from("Cargo.lock")]),
                                layout: AgentLayout {
                                    side: DockTabs {
                                        order: vec![
                                            TabKey::File(PathBuf::from("notes/plan.md")),
                                            TabKey::Terminal(TerminalId::new(2)),
                                        ],
                                        pinned: BTreeSet::from([TabKey::Terminal(
                                            TerminalId::new(2),
                                        )]),
                                    },
                                    terminals: BTreeMap::from([(TerminalId::new(2), Dock::Side)]),
                                    ..AgentLayout::default()
                                },
                                bottom: Some(SavedView {
                                    shown: PathBuf::from("tests/lexer.rs"),
                                    mode: ViewMode::WholeFile,
                                    opened: vec![PathBuf::from("tests/lexer.rs")],
                                }),
                            },
                        )]),
                    )]),
                },
                sidebar: SidebarPrefs {
                    filter: StatusFilter::NeedsYou,
                    width: Some(300),
                    group_by: GroupBy::Project,
                    project_split: ProjectSplit::ByMachine,
                    first_mark: FirstMark::Kept,
                },
                terminal: TerminalPrefs::default(),
                files_pane: FilesPanePrefs {
                    new_agents: PaneState::Open,
                    agents: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([(AgentId::new(4), PaneState::Closed)]),
                    )]),
                    width: Some(280),
                    cleared: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([(
                            AgentId::new(4),
                            ClearedFolders {
                                folders: BTreeSet::from([PathBuf::from("/srv/billing-old")]),
                                after: Some(ItemId::new(17)),
                            },
                        )]),
                    )]),
                },
                blocks: BlocksPrefs {
                    order: ["running", "tasks", "mcp", "messages"]
                        .map(str::to_owned)
                        .to_vec(),
                    form: BlocksForm::Badges,
                },
                accounts: AccountPrefs {
                    colors: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([
                            (AccountId::DEFAULT, AccountColor::Sand),
                            (AccountId::new(1), AccountColor::Violet),
                        ]),
                    )]),
                    order: BTreeMap::from([(
                        "build-box".to_owned(),
                        vec![AccountId::new(1), AccountId::DEFAULT],
                    )]),
                },
                notifications: NotificationPrefs {
                    app: Some(NotificationLevel::NeedsYou),
                    agents: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([(AgentId::new(4), NotificationLevel::Off)]),
                    )]),
                },
                chat: ChatPrefs {
                    comments: CommentPlacement::Hidden,
                    steer_hold: SteerHold::ThreeSeconds,
                    esc_stop: EscStop::AtOnce,
                    tool_calls: ToolCallDetail::Full,
                },
                voice: VoicePrefs {
                    enabled: false,
                    after: AfterDictation::InsertAndSend,
                    live: LiveTextRefresh::EverySecond,
                    language: DictationLanguage::Multilingual,
                    microphone: Some("Headset (USB Audio)".to_owned()),
                },
                keys: switched,
                updates: UpdatePrefs {
                    check: false,
                    skipped: Some(ReleaseVersion::new("0.4.0".to_owned())),
                    last_check: Some(1_794_477_600),
                },
                agent_order: vec![AgentKey {
                    machine: "build-box".to_owned(),
                    agent: AgentId::new(4),
                }],
                projects: ProjectsPrefs {
                    list: vec![Project {
                        id: ProjectId::new(0),
                        name: "billing".to_owned(),
                        color: AccountColor::Violet,
                        rules: vec![
                            ProjectRule::Repository(Repository::from_remote(
                                "github.com/acme/billing"
                            )),
                            ProjectRule::Folder("/srv/billing-*".to_owned()),
                        ],
                    }],
                    next_id: 1,
                    agents: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([
                            (AgentId::new(4), Some(ProjectId::new(0))),
                            (AgentId::new(5), None),
                        ]),
                    )]),
                    folded: BTreeSet::from(
                        [ProjectKey::Kept(ProjectId::new(0)), ProjectKey::None,]
                    ),
                },
            }
        );
        assert_eq!(serde_json::to_string_pretty(&prefs).unwrap() + "\n", text);
    }

    #[test]
    fn an_agent_keeps_its_pane_and_the_others_take_the_new_agents_one() {
        let mut prefs = FilesPanePrefs::default();
        prefs.set_agent("build-box", AgentId::new(4), PaneState::Open);
        let set = prefs.agent("build-box", AgentId::new(4));
        let other = prefs.agent("build-box", AgentId::new(5));
        prefs.forget_agent("build-box", AgentId::new(4));
        let old_switch: FilesPanePrefs =
            serde_json::from_str(r#"{"open": true, "width": 300}"#).unwrap();

        assert_eq!((set, other), (PaneState::Open, PaneState::Closed));
        assert!(prefs.agents.is_empty());
        assert_eq!(old_switch.new_agents, PaneState::Closed);
        assert_eq!(old_switch.width, Some(300));
    }

    #[test]
    fn an_account_takes_its_chosen_color_else_the_one_its_id_gives() {
        let mut prefs = AccountPrefs::default();
        prefs.set_color("build-box", AccountId::new(1), AccountColor::Green);
        let words: Vec<&str> = AccountColor::VARIANTS
            .iter()
            .map(|&color| color.into())
            .collect();
        let unknown: AccountColor = serde_json::from_str(r#""teal""#).unwrap();

        assert_eq!(
            prefs.color("build-box", AccountId::DEFAULT),
            AccountColor::Blue
        );
        assert_eq!(
            prefs.color("build-box", AccountId::new(1)),
            AccountColor::Green
        );
        assert_eq!(
            prefs.color("this machine", AccountId::new(1)),
            AccountColor::Violet
        );
        assert_eq!(
            prefs.color("build-box", AccountId::new(8)),
            AccountColor::Pink
        );
        assert_eq!(words, ["blue", "violet", "pink", "sand", "slate", "green"]);
        assert_eq!(unknown, AccountColor::Blue);
    }

    #[test]
    fn missing_fields_take_their_default_and_unknown_ones_are_ignored() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"file_view": {"wrap": true}, "theme": "light"}"#).unwrap();

        assert_eq!(prefs.file_view.width_share, None);
        assert!(prefs.file_view.wrap);
        assert_eq!(prefs.sidebar.filter, StatusFilter::All);
    }

    #[test]
    fn a_rule_of_an_unknown_kind_is_left_out_and_the_file_still_reads() {
        let prefs: Prefs = serde_json::from_str(
            r#"{
                "chat": {"comments": "hidden"},
                "projects": {"list": [{
                    "id": 0,
                    "name": "billing",
                    "color": "violet",
                    "rules": [{"branch": "main"}, {"folder": "/work/billing"}]
                }]}
            }"#,
        )
        .unwrap();

        assert_eq!(prefs.chat.comments, CommentPlacement::Hidden);
        assert_eq!(
            prefs.projects.list[0].rules,
            [ProjectRule::Folder("/work/billing".to_owned())]
        );
    }

    #[test]
    fn the_filter_words_are_pinned_and_an_unknown_one_reads_as_all() {
        let words: Vec<String> = StatusFilter::VARIANTS
            .iter()
            .map(|filter| {
                serde_json::to_value(filter)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let unknown: Prefs = serde_json::from_str(
            r#"{"file_view": {"width_share": 0.3}, "sidebar": {"filter": "paused"}}"#,
        )
        .unwrap();

        assert_eq!(
            words,
            ["all", "needs_you", "working", "idle", "exited", "to_handle"]
        );
        assert_eq!(unknown.sidebar.filter, StatusFilter::All);
        assert_eq!(unknown.file_view.width_share, Some(0.3));
    }

    #[test]
    fn a_renamed_server_keeps_its_colors_notifications_projects_and_panes() {
        let mut prefs = Prefs::default();
        let agents = |level| BTreeMap::from([(AgentId::new(4), level)]);
        prefs.accounts.colors.insert(
            "devbox".to_owned(),
            BTreeMap::from([(AccountId::new(1), AccountColor::Pink)]),
        );
        prefs
            .notifications
            .agents
            .insert("devbox".to_owned(), agents(NotificationLevel::Off));
        prefs.projects.agents.insert(
            "devbox".to_owned(),
            BTreeMap::from([(AgentId::new(4), None)]),
        );
        prefs.files_pane.agents.insert(
            "devbox".to_owned(),
            BTreeMap::from([(AgentId::new(4), PaneState::Open)]),
        );
        let cleared = ClearedFolders {
            folders: BTreeSet::from([PathBuf::from("/work/old_worktree")]),
            after: Some(ItemId::new(9)),
        };
        prefs
            .files_pane
            .set_cleared("devbox", AgentId::new(4), cleared.clone());

        prefs.rename_machine("devbox", "lab");

        assert_eq!(
            prefs.accounts.color("lab", AccountId::new(1)),
            AccountColor::Pink
        );
        assert_eq!(
            prefs.notifications.agent("lab", AgentId::new(4)),
            NotificationLevel::Off
        );
        assert!(prefs.projects.agents.contains_key("lab"));
        assert!(prefs.files_pane.agents.contains_key("lab"));
        assert_eq!(
            prefs.files_pane.cleared("lab", AgentId::new(4)),
            Some(&cleared)
        );
        assert!(!prefs.files_pane.cleared.contains_key("devbox"));
        assert!(!prefs.accounts.colors.contains_key("devbox"));
        assert!(!prefs.notifications.agents.contains_key("devbox"));
    }

    #[test]
    fn a_renamed_server_keeps_its_agents_terminal_places() {
        let mut prefs = Prefs::default();
        prefs
            .terminal
            .set_agent("devbox", AgentId::new(4), Dock::Side);
        prefs.terminal.place = Dock::Bottom;

        prefs.rename_machine("devbox", "lab");

        assert_eq!(prefs.terminal.agent("lab", AgentId::new(4)), Dock::Side);
        assert!(!prefs.terminal.agents.contains_key("devbox"));
    }

    #[test]
    fn a_renamed_server_keeps_its_agents_place_in_the_sidebar() {
        let key = |machine: &str, agent| AgentKey {
            machine: machine.to_owned(),
            agent: AgentId::new(agent),
        };
        let mut prefs = Prefs {
            agent_order: vec![key("this", 1), key("devbox", 4), key("this", 2)],
            ..Prefs::default()
        };

        prefs.rename_machine("devbox", "lab");

        assert_eq!(
            prefs.agent_order,
            vec![key("this", 1), key("lab", 4), key("this", 2)]
        );
    }

    #[test]
    fn a_renamed_server_drops_what_a_removed_server_left_under_its_new_name() {
        let mut prefs = Prefs {
            agent_order: vec![AgentKey {
                machine: "lab".to_owned(),
                agent: AgentId::new(4),
            }],
            ..Prefs::default()
        };
        prefs.notifications.agents.insert(
            "lab".to_owned(),
            BTreeMap::from([(AgentId::new(4), NotificationLevel::Off)]),
        );
        prefs.accounts.colors.insert(
            "lab".to_owned(),
            BTreeMap::from([(AccountId::new(1), AccountColor::Pink)]),
        );

        prefs.rename_machine("devbox", "lab");

        assert_eq!(
            prefs.notifications.agent("lab", AgentId::new(4)),
            NotificationLevel::All
        );
        assert!(!prefs.accounts.colors.contains_key("lab"));
        assert!(prefs.agent_order.is_empty());
    }

    #[test]
    fn the_comment_placements_are_pinned_and_an_unknown_one_reads_as_beside() {
        let words: Vec<&str> = CommentPlacement::VARIANTS
            .iter()
            .map(|&placement| placement.into())
            .collect();
        let hidden: Prefs = serde_json::from_str(r#"{"chat": {"comments": "hidden"}}"#).unwrap();
        let unknown: Prefs =
            serde_json::from_str(r#"{"chat": {"comments": "folded"}, "sidebar": {"width": 300}}"#)
                .unwrap();

        assert_eq!(words, ["beside", "hidden"]);
        assert_eq!(hidden.chat.comments, CommentPlacement::Hidden);
        assert_eq!(unknown.chat.comments, CommentPlacement::Beside);
        assert_eq!(unknown.sidebar.width, Some(300));
    }

    #[test]
    fn the_tool_call_words_are_pinned_and_one_line_is_the_default() {
        let words: Vec<&str> = ToolCallDetail::VARIANTS
            .iter()
            .map(|&detail| detail.into())
            .collect();
        let full: Prefs = serde_json::from_str(r#"{"chat": {"tool_calls": "full"}}"#).unwrap();
        let unknown: Prefs = serde_json::from_str(r#"{"chat": {"tool_calls": "folded"}}"#).unwrap();

        assert_eq!(words, ["one_line", "full"]);
        assert_eq!(full.chat.tool_calls, ToolCallDetail::Full);
        assert_eq!(unknown.chat.tool_calls, ToolCallDetail::OneLine);
        assert_eq!(Prefs::default().chat.tool_calls, ToolCallDetail::OneLine);
    }

    #[test]
    fn an_unknown_chat_choice_leaves_the_others_as_saved() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"chat": {"comments": "hidden", "last_message": "hidden", "esc_stop": "at_once"}}"#,
        )
        .unwrap();

        assert_eq!(prefs.chat.comments, CommentPlacement::Hidden);
        assert_eq!(prefs.chat.esc_stop, EscStop::AtOnce);
    }

    #[test]
    fn the_esc_stop_words_are_pinned_and_esc_asks_by_default() {
        let words: Vec<&str> = EscStop::VARIANTS
            .iter()
            .map(|&choice| choice.into())
            .collect();
        let at_once: Prefs = serde_json::from_str(r#"{"chat": {"esc_stop": "at_once"}}"#).unwrap();
        let older: Prefs = serde_json::from_str(r#"{"chat": {"comments": "hidden"}}"#).unwrap();
        let unknown: Prefs = serde_json::from_str(r#"{"chat": {"esc_stop": "never"}}"#).unwrap();

        assert_eq!(words, ["ask", "at_once"]);
        assert_eq!(at_once.chat.esc_stop, EscStop::AtOnce);
        assert_eq!(older.chat.esc_stop, EscStop::Ask);
        assert_eq!(unknown.chat.esc_stop, EscStop::Ask);
    }

    #[test]
    fn the_dictation_words_are_pinned_and_an_unknown_one_reads_as_the_default() {
        let afters: Vec<&str> = AfterDictation::VARIANTS
            .iter()
            .map(|&after| after.into())
            .collect();
        let lives: Vec<&str> = LiveTextRefresh::VARIANTS
            .iter()
            .map(|&live| live.into())
            .collect();
        let languages: Vec<&str> = DictationLanguage::VARIANTS
            .iter()
            .map(|&language| language.into())
            .collect();
        let unknown: Prefs = serde_json::from_str(
            r#"{"voice": {"after": "copy", "live": "always", "language": "klingon"}}"#,
        )
        .unwrap();

        assert_eq!(afters, ["insert", "insert_and_send"]);
        assert_eq!(lives, ["auto", "every_second", "off"]);
        assert_eq!(languages, ["english", "multilingual"]);
        assert_eq!(unknown.voice.after, AfterDictation::Insert);
        assert_eq!(unknown.voice.live, LiveTextRefresh::Auto);
        assert_eq!(unknown.voice.language, DictationLanguage::English);
    }

    #[test]
    fn a_microphone_of_another_kind_reads_as_the_system_default() {
        let odd: Prefs = serde_json::from_str(
            r#"{"voice": {"microphone": {"id": 3}, "after": "insert_and_send"}}"#,
        )
        .unwrap();
        let none: Prefs = serde_json::from_str(r#"{"voice": {"microphone": null}}"#).unwrap();
        let unset = serde_json::to_value(VoicePrefs::default()).unwrap();

        assert_eq!(odd.voice.microphone, None);
        assert_eq!(odd.voice.after, AfterDictation::InsertAndSend);
        assert_eq!(none.voice.microphone, None);
        assert_eq!(unset.get("microphone"), None);
    }

    #[test]
    fn the_group_by_words_are_pinned_and_an_unknown_one_reads_as_machine() {
        let words: Vec<&str> = GroupBy::VARIANTS
            .iter()
            .map(|&group_by| group_by.into())
            .collect();
        let unknown: Prefs =
            serde_json::from_str(r#"{"sidebar": {"group_by": "folder"}}"#).unwrap();

        assert_eq!(words, ["machine", "project", "none"]);
        assert_eq!(unknown.sidebar.group_by, GroupBy::Machine);
    }

    #[test]
    fn the_project_split_words_are_pinned_and_an_unknown_one_reads_as_one_list() {
        let words: Vec<&str> = ProjectSplit::VARIANTS
            .iter()
            .map(|&split| split.into())
            .collect();
        let unknown: Prefs =
            serde_json::from_str(r#"{"sidebar": {"project_split": "by_account"}}"#).unwrap();

        assert_eq!(words, ["one_list", "by_machine"]);
        assert_eq!(unknown.sidebar.project_split, ProjectSplit::OneList);
    }

    #[test]
    fn the_first_mark_words_are_pinned_and_an_unknown_one_reads_as_until_message() {
        let words: Vec<&str> = FirstMark::VARIANTS
            .iter()
            .map(|&first| first.into())
            .collect();
        let unknown: Prefs =
            serde_json::from_str(r#"{"sidebar": {"first_mark": "forever"}}"#).unwrap();

        assert_eq!(words, ["kept", "until_message"]);
        assert_eq!(unknown.sidebar.first_mark, FirstMark::UntilMessage);
    }

    #[test]
    fn the_notification_words_are_pinned_and_an_unknown_one_reads_as_all() {
        let words: Vec<&str> = NotificationLevel::VARIANTS
            .iter()
            .map(|&level| level.into())
            .collect();
        let prefs: Prefs = serde_json::from_str(
            r#"{"notifications": {"app": "off", "agents": {"build-box": {"4": "needs_you", "7": "muted"}}}}"#,
        )
        .unwrap();

        assert_eq!(words, ["all", "needs_you", "off"]);
        assert_eq!(prefs.notifications.app, Some(NotificationLevel::Off));
        assert_eq!(
            prefs.notifications.agent("build-box", AgentId::new(4)),
            NotificationLevel::NeedsYou
        );
        assert_eq!(
            prefs.notifications.agent("build-box", AgentId::new(7)),
            NotificationLevel::All
        );
    }

    #[test]
    fn an_agent_back_to_all_leaves_no_entry() {
        let mut notifications = NotificationPrefs::default();
        notifications.set_agent("build-box", AgentId::new(4), NotificationLevel::Off);
        notifications.set_agent("build-box", AgentId::new(4), NotificationLevel::All);

        assert_eq!(notifications, NotificationPrefs::default());
        let text = serde_json::to_string(&notifications).unwrap();
        assert_eq!(text, r#"{"agents":{}}"#);
    }

    #[test]
    fn the_release_check_is_on_unless_turned_off() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();

        assert!(prefs.updates.check);
        assert_eq!(prefs.updates.skipped, None);
        let text = serde_json::to_string(&UpdatePrefs::default()).unwrap();
        assert_eq!(text, r#"{"check":true}"#);
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let broken = temp.path().join(PREFS_FILE);
        std::fs::write(&broken, "{not json").unwrap();

        assert_eq!(
            Prefs::load(&temp.path().join("missing.json")),
            Prefs::default()
        );
        assert_eq!(Prefs::load(&broken), Prefs::default());
    }

    #[test]
    fn the_blocks_form_words_are_pinned_and_an_unknown_one_reads_as_cards() {
        let words: Vec<&str> = BlocksForm::VARIANTS
            .iter()
            .map(|&form| form.into())
            .collect();
        let unknown: Prefs = serde_json::from_str(r#"{"blocks": {"form": "drawer"}}"#).unwrap();

        assert_eq!(words, ["cards", "badges"]);
        assert_eq!(unknown.blocks.form, BlocksForm::Cards);
    }

    #[test]
    fn the_accounts_order_puts_an_account_it_does_not_name_last() {
        let id = AccountId::new;
        let mut prefs = AccountPrefs::default();
        // Account 7 was removed since the order was saved.
        prefs.set_order("build-box", vec![id(2), id(7), id(0)]);
        let daemon = [id(0), id(1), id(2), id(3)];

        assert_eq!(
            prefs.ordered("build-box", &daemon),
            [id(2), id(0), id(1), id(3)]
        );
        assert_eq!(prefs.ordered("laptop", &daemon), daemon);
    }

    #[test]
    fn each_agent_keeps_its_terminals_dock_and_new_agents_take_the_last_one() {
        let mut prefs = TerminalPrefs::default();
        prefs.set_agent("build-box", AgentId::new(4), Dock::Side);
        prefs.set_agent("laptop", AgentId::new(2), Dock::Bottom);

        let saved = serde_json::to_value(&prefs).unwrap();
        let read: TerminalPrefs = serde_json::from_value(saved.clone()).unwrap();
        let older: TerminalPrefs = serde_json::from_str(
            r#"{"place": "right", "agents": {"build-box": {"4": "file_view", "5": "bottom"}}}"#,
        )
        .unwrap();
        prefs.forget_agent("build-box", AgentId::new(4));

        assert_eq!(
            saved,
            serde_json::json!({
                "place": "bottom",
                "agents": {"build-box": {"4": "side"}, "laptop": {"2": "bottom"}},
                "scrollback": "medium",
            })
        );
        assert_eq!(read.agent("build-box", AgentId::new(4)), Dock::Side);
        assert_eq!(read.agent("build-box", AgentId::new(6)), Dock::Bottom);
        assert_eq!(older.agent("build-box", AgentId::new(4)), Dock::Side);
        assert_eq!(older.agent("build-box", AgentId::new(5)), Dock::Bottom);
        assert_eq!(older.agent("build-box", AgentId::new(6)), Dock::Side);
        assert_eq!(prefs.agent("build-box", AgentId::new(4)), Dock::Bottom);
        assert!(!prefs.agents.contains_key("build-box"));
    }

    #[test]
    fn the_scrollback_words_and_sizes_are_pinned_and_an_unknown_word_reads_as_the_default() {
        let words: Vec<&str> = Scrollback::VARIANTS
            .iter()
            .map(|&scrollback| scrollback.into())
            .collect();
        let bytes: Vec<u32> = Scrollback::VARIANTS
            .iter()
            .map(|scrollback| scrollback.bytes())
            .collect();
        let chosen: Prefs =
            serde_json::from_str(r#"{"terminal": {"scrollback": "longest"}}"#).unwrap();
        let unknown: Prefs =
            serde_json::from_str(r#"{"terminal": {"scrollback": "endless"}}"#).unwrap();
        let older: Prefs = serde_json::from_str(r#"{"terminal": {"place": "right"}}"#).unwrap();

        assert_eq!(words, ["short", "medium", "long", "longest"]);
        assert_eq!(bytes, [5_000_000, 10_000_000, 25_000_000, 50_000_000]);
        assert_eq!(chosen.terminal.scrollback, Scrollback::Longest);
        assert_eq!(unknown.terminal.scrollback, Scrollback::Medium);
        assert_eq!(older.terminal.scrollback, Scrollback::Medium);
        assert!(
            !serde_json::to_value(Prefs::default())
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("terminal")
        );
    }

    #[test]
    fn a_saved_block_order_skips_unknown_words_and_ends_with_the_missing_blocks() {
        let blocks = BlocksPrefs {
            order: ["mcp", "timeline", "mcp", "messages"]
                .map(str::to_owned)
                .to_vec(),
            form: BlocksForm::Cards,
        };

        assert_eq!(
            blocks.order(),
            [Block::Mcp, Block::Messages, Block::Tasks, Block::Running]
        );
    }

    #[test]
    fn a_width_out_of_range_is_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join(PREFS_FILE);
        std::fs::write(
            &file,
            r#"{"file_view": {"width_share": 1.5, "wrap": true}, "sidebar": {"width": 2000}}"#,
        )
        .unwrap();

        let prefs = Prefs::load(&file);

        assert_eq!(prefs.file_view.width_share, None);
        assert!(prefs.file_view.wrap);
        assert_eq!(prefs.sidebar.width, None);
    }

    #[cfg(unix)]
    #[test]
    fn saves_privately_and_reads_back() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(PREFS_FOLDER);
        let file = folder.join(PREFS_FILE);
        let prefs = Prefs {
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
                                    pinned: BTreeSet::from([TabKey::Terminal(TerminalId::new(2))]),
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
                filter: StatusFilter::Exited,
                width: Some(220),
                group_by: GroupBy::None,
                project_split: ProjectSplit::OneList,
                first_mark: FirstMark::Kept,
            },
            terminal: TerminalPrefs::default(),
            files_pane: FilesPanePrefs {
                new_agents: PaneState::Open,
                agents: BTreeMap::new(),
                width: Some(300),
                cleared: BTreeMap::new(),
            },
            blocks: BlocksPrefs::default(),
            accounts: AccountPrefs::default(),
            notifications: NotificationPrefs::default(),
            chat: ChatPrefs::default(),
            voice: VoicePrefs::default(),
            keys: Keymap::default(),
            agent_order: Vec::new(),
            projects: ProjectsPrefs::default(),
            updates: UpdatePrefs {
                check: false,
                skipped: Some(ReleaseVersion::new("0.4.0".to_owned())),
                last_check: Some(1_794_477_600),
            },
        };

        prefs.save(&file).unwrap();
        prefs.save(&file).unwrap();

        assert_eq!(Prefs::load(&file), prefs);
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
        let prefs = Prefs {
            file_view: FileViewPrefs {
                width_share: Some(0.3),
                wrap: true,
                ..FileViewPrefs::default()
            },
            sidebar: SidebarPrefs {
                filter: StatusFilter::Exited,
                width: Some(220),
                group_by: GroupBy::None,
                project_split: ProjectSplit::OneList,
                first_mark: FirstMark::Kept,
            },
            files_pane: FilesPanePrefs {
                new_agents: PaneState::Open,
                agents: BTreeMap::new(),
                width: Some(300),
                cleared: BTreeMap::new(),
            },
            ..Prefs::default()
        };

        Prefs::default().save(&file).unwrap();
        prefs.save(&file).unwrap();

        assert_eq!(Prefs::load(&file), prefs);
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

        Prefs::default().save(&file).unwrap();

        let mode = std::fs::metadata(&file).unwrap().mode() & 0o777;
        assert_eq!(mode, FILE_MODE);
        assert_eq!(Prefs::load(&file), Prefs::default());
    }

    #[test]
    fn the_file_is_apart_from_the_daemons_folder() {
        let environment = Environment {
            home: Some(PathBuf::from(crate::config::tests::HOME)),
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

    #[test]
    fn a_folded_project_key_a_later_version_wrote_is_left_out() {
        let text = r#"{"projects": {"folded": ["kept:3", "planet:mars", "none"]}}"#;

        let prefs: Prefs = serde_json::from_str(text).unwrap();

        assert_eq!(
            prefs.projects.folded,
            BTreeSet::from([ProjectKey::Kept(ProjectId::new(3)), ProjectKey::None])
        );
    }

    #[test]
    fn the_cleared_folders_are_kept_and_go_with_their_agent() {
        let mut panes = FilesPanePrefs::default();
        let agent = AgentId::new(3);
        let cleared = ClearedFolders {
            folders: BTreeSet::from([PathBuf::from("/work/old_worktree")]),
            after: Some(ItemId::new(9)),
        };
        panes.set_cleared("devbox", agent, cleared.clone());

        let saved = serde_json::to_string(&panes).unwrap();
        let read: FilesPanePrefs = serde_json::from_str(&saved).unwrap();
        let older: FilesPanePrefs = serde_json::from_str("{}").unwrap();
        panes.keep_agents("devbox", |kept| kept != agent);

        assert_eq!(read.cleared("devbox", agent), Some(&cleared));
        assert!(older.cleared.is_empty(), "a file from before reads");
        assert!(panes.cleared.is_empty(), "a removed agent's go");
    }
}
