//! The app's own preferences: choices made in the window that last across restarts. The desktop
//! app keeps them in `prefs.json`, beside its own (`prefs_file.rs` there).
//!
//! ```json
//! {
//!   "file_view": {
//!     "width_share": 0.42,
//!     "wrap": true
//!   },
//!   "sidebar": {
//!     "hidden": ["exited"],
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
//!   }
//! }
//! ```
//!
//! The daemon keeps no color for a profile, so each viewer chooses them here, per daemon machine
//! and profile id. Notifications are this desktop's too: per daemon machine and the daemon's
//! agent id.
//!
//! A field the app does not know is ignored.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use cockpit_protocol::{AgentId, AgentStatus, AgentSummary, ItemId, Mark, ProfileId, Repository};
use serde::de::value::StrDeserializer;
use serde::de::{IgnoredAny, IntoDeserializer};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::keymap::Keymap;
use crate::state::docks::AgentLayout;
use crate::state::projects::ProjectKey;
use crate::state::{Block, ViewMode};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub file_view: FileViewPrefs,
    pub sidebar: SidebarPrefs,
    pub files_pane: FilesPanePrefs,
    #[serde(skip_serializing_if = "TerminalPrefs::is_default")]
    pub terminal: TerminalPrefs,
    pub blocks: BlocksPrefs,
    #[serde(rename = "accounts")]
    pub profiles: ProfilePrefs,
    pub notifications: NotificationPrefs,
    pub chat: ChatPrefs,
    /// The shortcuts changed in the Settings page.
    pub keys: Keymap,
    /// The sidebar's order when it groups by project or not at all, top first. Grouped by
    /// machine, each daemon keeps its own order instead. An agent missing from it is newer, and
    /// shows above the others.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agent_order: Vec<AgentKey>,
    #[serde(skip_serializing_if = "ProjectsPrefs::is_empty")]
    pub projects: ProjectsPrefs,
    /// The machine sources whose cards the Machines page folds, by name.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub folded_sources: BTreeSet<String>,
    /// The machines the user disconnected, by name: the app does not try them.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub disconnected: BTreeSet<String>,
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
    pub color: ProfileColor,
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
/// version may split further, by machine then profile.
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

/// What an agent's badge shows on its profile's color.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, EnumString, IntoStaticStr, VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum BadgeContent {
    /// The logo of the program the agent runs in.
    #[default]
    Logo,
    /// The profile's letters.
    Letters,
    Both,
}

impl BadgeContent {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Serialize for BadgeContent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know reads as `Logo`, rather than costing the whole file.
impl<'de> Deserialize<'de> for BadgeContent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or_default())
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

/// Where a comment on a quote shows in the chat, from the Settings page.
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
    /// The agents that override the app's level, by daemon machine, then by the daemon's agent id.
    pub agents: BTreeMap<String, BTreeMap<AgentId, NotificationLevel>>,
}

impl NotificationPrefs {
    /// The agent's override, `None` when it follows the app.
    pub fn agent(&self, machine: &str, agent: AgentId) -> Option<NotificationLevel> {
        self.agents
            .get(machine)
            .and_then(|levels| levels.get(&agent))
            .copied()
    }

    /// Sets the agent's override. `None` removes its entry, and the machine's once it is empty.
    pub fn set_agent(&mut self, machine: &str, agent: AgentId, level: Option<NotificationLevel>) {
        if let Some(level) = level {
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
pub struct ProfilePrefs {
    /// The colors chosen, by the daemon's machine as the app names it, then by profile id.
    pub colors: BTreeMap<String, BTreeMap<ProfileId, ProfileColor>>,
    /// The order the Profiles page's drags and Alt+Up and Alt+Down set, by machine.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub order: BTreeMap<String, Vec<ProfileId>>,
    /// The letters chosen, by machine, then by profile id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub letters: BTreeMap<String, BTreeMap<ProfileId, ProfileLetters>>,
}

/// How many characters a profile's letters can have.
pub const MAX_PROFILE_LETTERS: usize = 3;

/// The letters that stand for a profile on an agent's badge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct ProfileLetters(String);

impl ProfileLetters {
    /// The first characters of `typed`, without its spaces. Empty when nothing else is typed.
    pub fn new(typed: &str) -> Self {
        let letters = typed.chars().filter(|letter| !letter.is_whitespace());
        Self(letters.take(MAX_PROFILE_LETTERS).collect())
    }

    /// Those of a profile whose user chose none: the first letters of its first two words, else
    /// the first two of its one word. "Team API" is "TA", "Personal" is "PE".
    pub fn of_name(name: &str) -> Self {
        let mut words = name.split_whitespace();
        let first = words.next().unwrap_or_default();
        let letters: String = match words.next() {
            Some(second) => first
                .chars()
                .take(1)
                .chain(second.chars().take(1))
                .collect(),
            None => first.chars().take(2).collect(),
        };
        Self::new(&letters.to_uppercase())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for ProfileLetters {
    fn from(typed: String) -> Self {
        Self::new(&typed)
    }
}

impl From<ProfileLetters> for String {
    fn from(letters: ProfileLetters) -> Self {
        letters.0
    }
}

impl ProfilePrefs {
    /// `profiles`, in the daemon's order, put in the order chosen on `machine`. A profile the
    /// order does not name, such as a new one, comes after, in the daemon's order.
    pub fn ordered(&self, machine: &str, profiles: &[ProfileId]) -> Vec<ProfileId> {
        let chosen = self
            .order
            .get(machine)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut ordered: Vec<ProfileId> = chosen
            .iter()
            .filter(|id| profiles.contains(id))
            .copied()
            .collect();
        let rest: Vec<ProfileId> = profiles
            .iter()
            .filter(|id| !ordered.contains(id))
            .copied()
            .collect();
        ordered.extend(rest);
        ordered
    }

    pub fn set_order(&mut self, machine: &str, order: Vec<ProfileId>) {
        self.order.insert(machine.to_owned(), order);
    }

    /// The profile's chosen color, else the one its id gives.
    pub fn color(&self, machine: &str, profile: ProfileId) -> ProfileColor {
        self.colors
            .get(machine)
            .and_then(|colors| colors.get(&profile))
            .copied()
            .unwrap_or_else(|| ProfileColor::for_id(profile))
    }

    pub fn chosen_letters(&self, machine: &str, profile: ProfileId) -> Option<&ProfileLetters> {
        self.letters.get(machine)?.get(&profile)
    }

    /// The profile's chosen letters, else those its name gives.
    pub fn letters(&self, machine: &str, profile: ProfileId, name: &str) -> ProfileLetters {
        self.chosen_letters(machine, profile)
            .cloned()
            .unwrap_or_else(|| ProfileLetters::of_name(name))
    }

    /// Empty letters go back to those of the name.
    pub fn set_letters(&mut self, machine: &str, profile: ProfileId, letters: ProfileLetters) {
        let chosen = self.letters.entry(machine.to_owned()).or_default();
        if letters.is_empty() {
            chosen.remove(&profile);
        } else {
            chosen.insert(profile, letters);
        }
        self.letters.retain(|_, chosen| !chosen.is_empty());
    }

    pub fn set_color(&mut self, machine: &str, profile: ProfileId, color: ProfileColor) {
        self.colors
            .entry(machine.to_owned())
            .or_default()
            .insert(profile, color);
    }
}

/// The colors a profile can take: none is a status color (teal, amber, red, the greys).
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
pub enum ProfileColor {
    Blue,
    Violet,
    Pink,
    Sand,
    Slate,
    Green,
}

impl ProfileColor {
    /// A profile's color until one is chosen: the default profile blue, the next violet, and
    /// so on.
    pub fn for_id(profile: ProfileId) -> Self {
        let count = u32::try_from(Self::VARIANTS.len()).unwrap_or(1);
        let index = usize::try_from(profile.get() % count).unwrap_or(0);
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

impl Serialize for ProfileColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.into())
    }
}

/// A word this version does not know, from another version of the app, reads as blue rather than
/// costing the whole file.
impl<'de> Deserialize<'de> for ProfileColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let word = String::deserialize(deserializer)?;
        Ok(word.parse().unwrap_or(Self::Blue))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    /// The statuses whose agents the sidebar hides. It hides rows and never changes their order.
    #[serde(skip_serializing_if = "HiddenStatuses::is_empty")]
    pub hidden: HiddenStatuses,
    /// Only the agents marked to handle show, among those of the statuses not hidden.
    #[serde(skip_serializing_if = "is_false")]
    pub to_handle_only: bool,
    /// The one status, or the marked agents, that the sidebar of an older version showed.
    /// [`Prefs::checked`] turns it into `hidden` and `to_handle_only`.
    #[serde(rename = "filter", skip_serializing)]
    pub old_filter: Option<StatusFilter>,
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
    #[serde(skip_serializing_if = "BadgeContent::is_default")]
    pub badge: BadgeContent,
    /// The machines with something to say, above the agents, fold into one row.
    #[serde(skip_serializing_if = "is_false")]
    pub strip_folded: bool,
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

    /// Whether the sidebar shows the agent `summary` describes.
    pub fn admits(&self, summary: &AgentSummary) -> bool {
        !self.hidden.contains(summary.status)
            && (!self.to_handle_only || summary.mark.is_to_handle())
    }

    /// Whether the sidebar hides some agents, whatever their number.
    pub fn hides_any(&self) -> bool {
        !self.hidden.is_empty() || self.to_handle_only
    }

    /// The hidden statuses and the marked agents only, from the filter of an older version.
    fn take_old_filter(&mut self) {
        let Some(old) = self.old_filter.take() else {
            return;
        };
        if self.hides_any() {
            return;
        }
        match old.status() {
            Some(kept) => self.hidden = HiddenStatuses::all_but(kept),
            None => self.to_handle_only = old == StatusFilter::ToHandle,
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// The statuses whose agents the sidebar hides, written as a list of their words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HiddenStatuses {
    needs_you: bool,
    working: bool,
    idle: bool,
    exited: bool,
}

impl HiddenStatuses {
    /// Every status but `kept`.
    pub fn all_but(kept: AgentStatus) -> Self {
        let mut hidden = Self::default();
        for &status in AgentStatus::VARIANTS {
            hidden.set(status, status != kept);
        }
        hidden
    }

    pub fn contains(self, status: AgentStatus) -> bool {
        match status {
            AgentStatus::NeedsYou => self.needs_you,
            AgentStatus::Working => self.working,
            AgentStatus::Idle => self.idle,
            AgentStatus::Exited => self.exited,
        }
    }

    pub fn set(&mut self, status: AgentStatus, hidden: bool) {
        let slot = match status {
            AgentStatus::NeedsYou => &mut self.needs_you,
            AgentStatus::Working => &mut self.working,
            AgentStatus::Idle => &mut self.idle,
            AgentStatus::Exited => &mut self.exited,
        };
        *slot = hidden;
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl FromIterator<AgentStatus> for HiddenStatuses {
    fn from_iter<I: IntoIterator<Item = AgentStatus>>(statuses: I) -> Self {
        let mut hidden = Self::default();
        for status in statuses {
            hidden.set(status, true);
        }
        hidden
    }
}

impl Serialize for HiddenStatuses {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let statuses: Vec<AgentStatus> = AgentStatus::VARIANTS
            .iter()
            .copied()
            .filter(|&status| self.contains(status))
            .collect();
        statuses.serialize(serializer)
    }
}

/// A word this version does not know, from another version of the app, is left out rather than
/// costing the whole file.
impl<'de> Deserialize<'de> for HiddenStatuses {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let words = Vec::<String>::deserialize(deserializer)?;
        let statuses = words.iter().filter_map(|word| {
            let word: StrDeserializer<'_, serde::de::value::Error> =
                word.as_str().into_deserializer();
            AgentStatus::deserialize(word).ok()
        });
        Ok(statuses.collect())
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
    /// The pane of an agent that has none in `agents`, from the Settings page.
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
    /// The history a terminal keeps, from the Settings page. A terminal keeps the one it opened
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

/// The sidebar's filter in older versions, read only to turn it into hidden statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, EnumString)]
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
    /// The status the filter kept, or `None` for all of them and for the marked ones.
    fn status(self) -> Option<AgentStatus> {
        match self {
            Self::All | Self::ToHandle => None,
            Self::NeedsYou => Some(AgentStatus::NeedsYou),
            Self::Working => Some(AgentStatus::Working),
            Self::Idle => Some(AgentStatus::Idle),
            Self::Exited => Some(AgentStatus::Exited),
        }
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

impl Prefs {
    /// Moves what the preferences keep under a server's name to its new name: its profiles' colors,
    /// order and letters, its agents' notification levels, projects, files panes, cleared folders,
    /// open files, terminal places and places in the sidebar, and whether the user disconnected it.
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
        moved(&mut self.profiles.colors, old, new);
        moved(&mut self.profiles.order, old, new);
        moved(&mut self.profiles.letters, old, new);
        moved(&mut self.notifications.agents, old, new);
        moved(&mut self.projects.agents, old, new);
        moved(&mut self.files_pane.agents, old, new);
        moved(&mut self.files_pane.cleared, old, new);
        moved(&mut self.file_view.agents, old, new);
        moved(&mut self.terminal.agents, old, new);
        self.disconnected.remove(new);
        if self.disconnected.remove(old) {
            self.disconnected.insert(new.to_owned());
        }
        self.agent_order.retain(|key| key.machine != new);
        for key in &mut self.agent_order {
            if key.machine == old {
                new.clone_into(&mut key.machine);
            }
        }
    }

    /// Drops everything kept for the machine named `machine`, which is gone for good, as a
    /// source's machine its list no longer names.
    pub fn forget_machine(&mut self, machine: &str) {
        self.profiles.colors.remove(machine);
        self.profiles.order.remove(machine);
        self.profiles.letters.remove(machine);
        self.notifications.agents.remove(machine);
        self.projects.agents.remove(machine);
        self.files_pane.forget_machine(machine);
        self.file_view.forget_machine(machine);
        self.terminal.forget_machine(machine);
        self.disconnected.remove(machine);
        self.agent_order.retain(|key| key.machine != machine);
    }

    /// Drops the values the window cannot use.
    pub fn checked(mut self) -> Self {
        self.file_view.width_share = self.file_view.width_share.filter(|&share| is_share(share));
        self.sidebar.width = self.sidebar.width.filter(|&width| is_sidebar_width(width));
        self.sidebar.take_old_filter();
        self.files_pane.width = self.files_pane.width.filter(|&width| is_files_width(width));
        self
    }
}

#[cfg(test)]
mod tests {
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
    "hidden": [
      "exited"
    ],
    "to_handle_only": true,
    "width": 300,
    "group_by": "project",
    "project_split": "by_machine",
    "first_mark": "kept",
    "badge": "both",
    "strip_folded": true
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
    },
    "letters": {
      "build-box": {
        "1": "WK"
      }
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
  "folded_sources": [
    "Cloud"
  ],
  "disconnected": [
    "lab"
  ]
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
                    hidden: [AgentStatus::Exited].into_iter().collect(),
                    to_handle_only: true,
                    old_filter: None,
                    width: Some(300),
                    group_by: GroupBy::Project,
                    project_split: ProjectSplit::ByMachine,
                    first_mark: FirstMark::Kept,
                    badge: BadgeContent::Both,
                    strip_folded: true,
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
                profiles: ProfilePrefs {
                    colors: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([
                            (ProfileId::DEFAULT, ProfileColor::Sand),
                            (ProfileId::new(1), ProfileColor::Violet),
                        ]),
                    )]),
                    order: BTreeMap::from([(
                        "build-box".to_owned(),
                        vec![ProfileId::new(1), ProfileId::DEFAULT],
                    )]),
                    letters: BTreeMap::from([(
                        "build-box".to_owned(),
                        BTreeMap::from([(ProfileId::new(1), ProfileLetters::new("WK"))]),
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
                keys: switched,
                agent_order: vec![AgentKey {
                    machine: "build-box".to_owned(),
                    agent: AgentId::new(4),
                }],
                projects: ProjectsPrefs {
                    list: vec![Project {
                        id: ProjectId::new(0),
                        name: "billing".to_owned(),
                        color: ProfileColor::Violet,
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
                folded_sources: BTreeSet::from(["Cloud".to_owned()]),
                disconnected: BTreeSet::from(["lab".to_owned()]),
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
    fn a_profile_takes_its_chosen_color_else_the_one_its_id_gives() {
        let mut prefs = ProfilePrefs::default();
        prefs.set_color("build-box", ProfileId::new(1), ProfileColor::Green);
        let words: Vec<&str> = ProfileColor::VARIANTS
            .iter()
            .map(|&color| color.into())
            .collect();
        let unknown: ProfileColor = serde_json::from_str(r#""teal""#).unwrap();

        assert_eq!(
            prefs.color("build-box", ProfileId::DEFAULT),
            ProfileColor::Blue
        );
        assert_eq!(
            prefs.color("build-box", ProfileId::new(1)),
            ProfileColor::Green
        );
        assert_eq!(
            prefs.color("this machine", ProfileId::new(1)),
            ProfileColor::Violet
        );
        assert_eq!(
            prefs.color("build-box", ProfileId::new(8)),
            ProfileColor::Pink
        );
        assert_eq!(words, ["blue", "violet", "pink", "sand", "slate", "green"]);
        assert_eq!(unknown, ProfileColor::Blue);
    }

    #[test]
    fn missing_fields_take_their_default_and_unknown_ones_are_ignored() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"file_view": {"wrap": true}, "theme": "light"}"#).unwrap();

        assert_eq!(prefs.file_view.width_share, None);
        assert!(prefs.file_view.wrap);
        assert_eq!(prefs.sidebar.hidden, HiddenStatuses::default());
        assert!(!prefs.sidebar.to_handle_only);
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

    /// An older version showed one status, or the marked agents: the same agents show.
    #[test]
    fn the_filter_of_an_older_version_turns_into_hidden_statuses() {
        let read = |filter: &str| {
            let text = format!(r#"{{"sidebar": {{"filter": "{filter}"}}}}"#);
            serde_json::from_str::<Prefs>(&text)
                .unwrap()
                .checked()
                .sidebar
        };
        let idle = read("idle");
        let marked = read("to_handle");
        let unknown = read("paused");

        assert_eq!(idle.hidden, HiddenStatuses::all_but(AgentStatus::Idle));
        assert!(!idle.to_handle_only);
        assert_eq!(marked.hidden, HiddenStatuses::default());
        assert!(marked.to_handle_only);
        assert!(!unknown.hides_any());
        assert!(
            serde_json::to_string(&idle)
                .unwrap()
                .contains(r#""hidden":["working","needs_you","exited"]"#)
        );
        assert!(!serde_json::to_string(&idle).unwrap().contains("filter"));
    }

    /// The words an older version wrote, which its files still hold.
    #[test]
    fn the_old_filter_words_are_pinned() {
        let words = ["all", "needs_you", "working", "idle", "exited", "to_handle"];

        let read: Vec<StatusFilter> = words.iter().map(|word| word.parse().unwrap()).collect();

        assert_eq!(
            read,
            [
                StatusFilter::All,
                StatusFilter::NeedsYou,
                StatusFilter::Working,
                StatusFilter::Idle,
                StatusFilter::Exited,
                StatusFilter::ToHandle,
            ]
        );
    }

    /// A file a newer version wrote back keeps its hidden statuses over an old filter beside them.
    #[test]
    fn hidden_statuses_win_over_an_old_filter_beside_them() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"sidebar": {"filter": "idle", "hidden": ["exited"]}}"#)
                .unwrap();

        let sidebar = prefs.checked().sidebar;

        assert_eq!(sidebar.hidden, [AgentStatus::Exited].into_iter().collect());
        assert_eq!(sidebar.old_filter, None);
    }

    /// A word of a newer version's status is left out, and the others still read.
    #[test]
    fn an_unknown_hidden_status_is_left_out() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"sidebar": {"hidden": ["exited", "paused"]}}"#).unwrap();

        assert_eq!(
            prefs.sidebar.hidden,
            [AgentStatus::Exited].into_iter().collect()
        );
    }

    /// Fills every preference that a server's name keys, for `machine` and its agent `agent`.
    fn fill_machine(prefs: &mut Prefs, machine: &str, agent: AgentId) {
        let name = machine.to_owned();
        let profile = ProfileId::new(agent.get());
        prefs.profiles.colors.insert(
            name.clone(),
            BTreeMap::from([(profile, ProfileColor::Violet)]),
        );
        prefs
            .profiles
            .order
            .insert(name.clone(), vec![profile, ProfileId::new(agent.get() + 1)]);
        prefs
            .profiles
            .set_letters(machine, profile, ProfileLetters::new("WK"));
        prefs.notifications.agents.insert(
            name.clone(),
            BTreeMap::from([(agent, NotificationLevel::Off)]),
        );
        prefs.projects.agents.insert(
            name.clone(),
            BTreeMap::from([(agent, Some(ProjectId::new(agent.get())))]),
        );
        prefs
            .files_pane
            .agents
            .insert(name.clone(), BTreeMap::from([(agent, PaneState::Open)]));
        prefs.files_pane.cleared.insert(
            name.clone(),
            BTreeMap::from([(agent, ClearedFolders::default())]),
        );
        prefs
            .terminal
            .agents
            .insert(name.clone(), BTreeMap::from([(agent, Dock::Side)]));
        let files = SavedFiles {
            shown: Some(PathBuf::from("src/lib.rs")),
            ..SavedFiles::default()
        };
        prefs
            .file_view
            .agents
            .insert(name.clone(), BTreeMap::from([(agent, files)]));
        prefs.disconnected.insert(name.clone());
        prefs.agent_order.push(AgentKey {
            machine: name,
            agent,
        });
    }

    #[test]
    fn a_renamed_server_takes_everything_its_old_name_held_and_the_others_keep_their_own() {
        let mut renamed = Prefs::default();
        fill_machine(&mut renamed, "this", AgentId::new(7));
        fill_machine(&mut renamed, "devbox", AgentId::new(4));
        fill_machine(&mut renamed, "build", AgentId::new(8));
        let mut expected = Prefs::default();
        fill_machine(&mut expected, "this", AgentId::new(7));
        fill_machine(&mut expected, "lab", AgentId::new(4));
        fill_machine(&mut expected, "build", AgentId::new(8));

        renamed.rename_machine("devbox", "lab");

        assert_eq!(renamed, expected);
    }

    #[test]
    fn a_server_edited_under_the_same_name_keeps_its_preferences() {
        let mut renamed = Prefs::default();
        fill_machine(&mut renamed, "devbox", AgentId::new(4));
        let expected = renamed.clone();

        renamed.rename_machine("devbox", "devbox");

        assert_eq!(renamed, expected);
    }

    #[test]
    fn a_renamed_server_drops_what_a_removed_server_left_under_its_new_name() {
        let mut renamed = Prefs::default();
        fill_machine(&mut renamed, "lab", AgentId::new(9));
        fill_machine(&mut renamed, "devbox", AgentId::new(4));
        let mut expected = Prefs::default();
        fill_machine(&mut expected, "lab", AgentId::new(4));

        renamed.rename_machine("devbox", "lab");

        assert_eq!(renamed, expected);
    }

    #[test]
    fn a_forgotten_machine_loses_everything_kept_for_it_and_the_others_keep_theirs() {
        let mut forgotten = Prefs::default();
        fill_machine(&mut forgotten, "lab", AgentId::new(4));
        fill_machine(&mut forgotten, "devbox", AgentId::new(4));
        let mut expected = Prefs::default();
        fill_machine(&mut expected, "devbox", AgentId::new(4));

        forgotten.forget_machine("lab");

        assert_eq!(forgotten, expected);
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
    fn the_badge_words_are_pinned_and_an_unknown_one_reads_as_logo() {
        let words: Vec<&str> = BadgeContent::VARIANTS
            .iter()
            .map(|&content| content.into())
            .collect();
        let unknown: Prefs = serde_json::from_str(r#"{"sidebar": {"badge": "hologram"}}"#).unwrap();

        assert_eq!(words, ["logo", "letters", "both"]);
        assert_eq!(unknown.sidebar.badge, BadgeContent::Logo);
    }

    #[test]
    fn a_profiles_letters_come_from_its_name_until_some_are_chosen() {
        let names = ["Personal", "team api two", "É", "ßeta", " ", ""];
        let given = names.map(|name| ProfileLetters::of_name(name).as_str().to_owned());
        let mut prefs = ProfilePrefs::default();
        let id = ProfileId::new(1);

        assert_eq!(given, ["PE", "TA", "É", "SSE", "", ""]);
        prefs.set_letters("build-box", id, ProfileLetters::new(" w o r k "));
        assert_eq!(prefs.letters("build-box", id, "Personal").as_str(), "wor");
        assert_eq!(prefs.letters("devbox", id, "Personal").as_str(), "PE");
        prefs.set_letters("build-box", id, ProfileLetters::new("  "));
        assert_eq!(prefs, ProfilePrefs::default());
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
            Some(NotificationLevel::NeedsYou)
        );
        assert_eq!(
            prefs.notifications.agent("build-box", AgentId::new(7)),
            Some(NotificationLevel::All)
        );
    }

    #[test]
    fn an_agent_back_to_the_apps_level_leaves_no_entry_and_all_is_an_override() {
        let mut all = NotificationPrefs::default();
        all.set_agent("build-box", AgentId::new(4), Some(NotificationLevel::All));
        let mut notifications = NotificationPrefs::default();
        notifications.set_agent("build-box", AgentId::new(4), Some(NotificationLevel::Off));
        notifications.set_agent("build-box", AgentId::new(4), None);

        assert_eq!(
            all.agent("build-box", AgentId::new(4)),
            Some(NotificationLevel::All)
        );

        assert_eq!(notifications, NotificationPrefs::default());
        let text = serde_json::to_string(&notifications).unwrap();
        assert_eq!(text, r#"{"agents":{}}"#);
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
    fn the_profiles_order_puts_a_profile_it_does_not_name_last() {
        let id = ProfileId::new;
        let mut prefs = ProfilePrefs::default();
        // Profile 7 was removed since the order was saved.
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
        let text =
            r#"{"file_view": {"width_share": 1.5, "wrap": true}, "sidebar": {"width": 2000}}"#;

        let prefs = serde_json::from_str::<Prefs>(text).unwrap().checked();

        assert_eq!(prefs.file_view.width_share, None);
        assert!(prefs.file_view.wrap);
        assert_eq!(prefs.sidebar.width, None);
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
