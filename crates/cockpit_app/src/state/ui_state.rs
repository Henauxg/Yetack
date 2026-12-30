//! What the window shows besides the daemon's data: the selected agent, open menus and dialogs.
//! Drafts are apart, in `drafts`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cockpit_protocol::{
    AgentId, AgentSummary, CommitHash, ConversationSize, DirListing, Effort, Image, ItemId,
    PermissionMode, ProfileId, SessionId, TerminalId,
};
use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr, VariantArray};

use super::app_state::{self, Loadable};
use super::blocks_view::ChatRoom;
use super::disconnect::DisconnectedNote;
use super::docks::{AgentLayout, Dock, MAIN_DOCKS, PopoutId, TabKey};
use super::find::FindFocus;
use super::folder_field::FieldOwner;
use super::machine_sources::SourceForm;
use super::mcp_auth_check::AuthChecks;
use super::mcp_reconnect::Reconnects;
use super::mcp_sign_in::SignIns;
use super::notification_levels::OverrideOffer;
use super::pages::{Page, PageKey, Pages};
use super::past_sessions::ResumeForm;
use super::projects::{ProjectKey, RuleKind};
use super::relocate::{FormId, SizeFor};
use super::reopen_files::{ClosedDock, ClosedTabs};
use super::send_later::{Pending, SendLaterForm};
use super::stop_session::StopIdleView;
use super::tasks::{TaskKey, TasksUi};
use super::terminal_menu::MenuSpot;
use super::terminals::{DockedTerminal, Screen};
use super::transcript::{KEPT_ITEMS_AWAY, KEPT_ITEMS_SCROLLED_UP};
use crate::keymap::{Chord, Command, Refusal};
use crate::machine::MachineId;
use crate::prefs::ProjectId;

/// How many error notes stay on screen; an older one goes when a new one comes.
const MAX_ERRORS: usize = 4;

/// The blocks at the top right of the chat. Each folds to one line, or becomes a badge when the
/// file view is open.
///
/// Its word names it in the preferences' order of the blocks, and its place in `VARIANTS` names
/// its card for the drag script.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(serialize_all = "snake_case")]
pub enum Block {
    Tasks,
    /// The messages the user sent, and those Claude has not read yet.
    Messages,
    Running,
    Mcp,
}

/// A menu or card that closes when another opens, or on Esc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Popover {
    Usage,
    /// The menu of an agent's speech hints, from a right-click on its message's mic.
    SpeechHints {
        agent: AgentId,
    },
    /// The machine's load, from the header's Load chip.
    Load,
    Model,
    Mode,
    Palette(PaletteOrigin),
    /// The grid of emoji that can start the selected agent's title.
    TitleEmoji,
    /// A sidebar row's menu, opened by a right-click at `x`, `y` in the window's pixels.
    RowMenu {
        agent: AgentId,
        x: i32,
        y: i32,
    },
    /// The menu of a project's header in the sidebar, at `x`, `y`: `UiState::project_menu` names
    /// the project.
    ProjectMenu {
        x: i32,
        y: i32,
    },
    /// The file view's list of its open files.
    FileList,
    /// The sidebar's choice of what its panels group, from its top bar's button.
    GroupBy,
    /// The sidebar's statuses shown and hidden, from the eye after its filter's chips.
    ShownStatuses,
    /// A row's menu in the files pane, opened by a right-click at `x`, `y` in the window's pixels.
    /// The tree holds the row.
    TreeMenu {
        agent: AgentId,
        x: i32,
        y: i32,
    },
    /// A file view tab's menu, opened by a right-click at `x`, `y` in the window's pixels, on the
    /// tab or on its row in the list of open files. The file view holds the tab.
    TabMenu {
        agent: AgentId,
        x: i32,
        y: i32,
        origin: TabMenuOrigin,
    },
    /// A terminal tab's menu, opened by a right-click at `x`, `y` in the window's pixels.
    TerminalTabMenu {
        agent: AgentId,
        terminal: TerminalId,
        x: i32,
        y: i32,
    },
    /// The selected agent's notification levels, from its header tag.
    AgentNotifications,
    /// The selected agent's schedules, from its header chip.
    AgentSchedules,
    /// The app's notification levels, from the sidebar's bell.
    AppNotifications,
    /// A terminal's right-click menu, which `UiState::terminal_menu` describes.
    TerminalMenu,
    /// The shells a new terminal of the agent can run, from the button beside the tab bar's "+",
    /// at `x`, `y` in the window's pixels: the button's left edge, and its edge on `side`.
    ShellMenu {
        agent: AgentId,
        /// The dock whose button opened it, where the terminal opens.
        dock: Dock,
        x: i32,
        y: i32,
        side: MenuSide,
    },
    /// The history of the file the agent's file view shows, at `x`, `y` in the window's pixels.
    FileHistory {
        agent: AgentId,
        x: i32,
        y: i32,
    },
    /// The menu of a subagent's row in the chat's Running block, opened by a right-click at `x`,
    /// `y` in the window's pixels. `item` is the subagent's call.
    SubagentMenu {
        agent: AgentId,
        item: ItemId,
        x: i32,
        y: i32,
    },
    /// "Send later", above the composer of `agent`. `UiState::send_later` holds its custom line.
    SendLater {
        agent: AgentId,
    },
    /// The scheduled tasks and the messages to send later, from the sidebar's head.
    Scheduled,
    /// A page tab's menu, opened by a right-click at `x`, `y` in the window's pixels.
    PageTabMenu {
        page: PageKey,
        x: i32,
        y: i32,
    },
}

/// The side of its button a menu opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuSide {
    Below,
    /// The menu's rows do not fit under the button.
    Above,
}

/// Where a tab's menu opened, which names its groups and decides what it closes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabMenuOrigin {
    /// The tabs: the menu closes to nothing, and closes the tabs on the left or the right.
    Tabs,
    /// A row of the list of open files: the menu closes back to the list, and closes the rows
    /// above or below.
    List,
}

/// How the command palette opened, which decides when it closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteOrigin {
    /// A `/` typed at the start of the composer. The palette closes when the composer's text no
    /// longer starts with `/`.
    Typed,
    /// The composer's slash button. The palette stays open until Esc, a pick, or a click
    /// elsewhere.
    Button,
}

/// A dialog over the window: a quick picker, or a question to answer at once. The pages the user
/// works in are tabs of the docks (`pages`). What its fields hold is in the drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Switcher,
    OpenFile(OpenFileView),
    /// Asks before closing an agent that works, waits for you, or holds an unsent draft.
    CloseAgent(AgentId),
    /// Asks before Esc stops an agent that works or waits for you.
    StopAgent(AgentId),
    /// Asks before a stop of the session of an agent that works or waits for you.
    StopSession(AgentId),
    /// The idle sessions to stop together, from the load card.
    StopIdle(StopIdleView),
    /// Names the machine's busy agents before its update, whose restart would end their turns.
    ConfirmUpdate(MachineId),
    /// Names a source machine's busy agents before its stop command ends them.
    ConfirmStop(MachineId),
    /// The folder a terminal of another machine starts in, from the shell menu's "Change…".
    TerminalFolder(TerminalFolderForm),
    /// Asks what "Run now" runs when the page of the saved task holds changes not saved.
    RunTaskNow(TaskKey),
}

/// The Settings page: its tab, and the shortcut it records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsView {
    pub tab: SettingsTab,
    /// The command whose new shortcut the dialog waits for.
    pub recording: Option<Command>,
    /// The last chord that could not run its command, and why.
    pub refused: Option<RefusedChord>,
    /// The project whose card is open in the Projects tab.
    pub project: Option<ProjectKey>,
    /// The kind of rule the open card's field adds, while the field shows.
    pub adding_rule: Option<RuleKind>,
    /// The project the tab just created, whose name field takes the focus.
    pub created: Option<ProjectId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Keyboard,
    Projects,
    Voice,
}

/// A chord a command could not take: pressed while recording, or the default a reset asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedChord {
    pub command: Command,
    pub chord: Chord,
    pub refusal: Refusal,
}

/// The image an image page shows. An image file shows in the file view instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageView {
    /// The agent whose chat it comes from, `None` for an image of an app page, such as a
    /// task's.
    pub agent: Option<AgentId>,
    pub image: Arc<Image>,
}

/// What the dialog does with the agent's conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocateAction {
    /// A new agent carries it on, under a new Claude session.
    Fork,
    /// The conversation itself goes, on the same session.
    Move,
}

/// The dialog's open dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocateMenu {
    Machine,
    Profile,
}

/// The dialog that forks or moves a conversation. Its folder field's text is the new agent
/// dialog's draft: one dialog shows at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocateForm {
    pub id: FormId,
    pub agent: AgentId,
    pub action: RelocateAction,
    /// The machine it goes to, whose folders the field lists.
    pub machine: MachineId,
    /// A profile of that machine. `None` until one that is signed in is picked.
    pub profile: Option<ProfileId>,
    pub menu: Option<RelocateMenu>,
    /// Copies the project's memory too.
    pub memory: bool,
    /// The field holds the folder the app suggested.
    pub suggested: bool,
    pub size: Loadable<ConversationSize>,
    /// The folder field's text, which the drafts hold too.
    pub folder: String,
    /// The place the size was asked for.
    pub size_for: Option<SizeFor>,
    /// The size of that place is on its way.
    pub size_asked: bool,
    /// The folders under the field, while it lists some.
    pub folders: Option<FolderList>,
    /// The request is on its way.
    pub sending: bool,
    /// Why the last try failed, shown in the dialog.
    pub error: Option<String>,
}

/// The terminal folder dialog. Its field's text is in the drafts (`FieldOwner::TerminalFolder`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFolderForm {
    /// The agent whose dock shows the terminal.
    pub agent: AgentId,
    pub dock: Dock,
    /// The machine the shell runs on, whose folders the field lists.
    pub machine: MachineId,
    /// The folders under the field, while it lists some.
    pub folders: Option<FolderList>,
    /// Why the last try failed, shown in the dialog.
    pub error: Option<String>,
}

/// A folder field: the machine whose folders it lists, and its list.
pub struct FolderField<'form> {
    pub machine: MachineId,
    pub folders: &'form mut Option<FolderList>,
}

/// The "Machines" dialog's form for a new server, and why the last one was refused.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MachinesView {
    /// The form for a new server shows, from "Add a server".
    pub adding: bool,
    pub name: String,
    pub host: String,
    pub remote_command: String,
    /// Empty for `claude` alone.
    pub claude_command: String,
    pub error: Option<String>,
    /// The server whose page shows its form, from its menu's Edit.
    pub editing: Option<MachineEdit>,
    /// The server whose ⋯ menu is open.
    pub menu: Option<MachineMenu>,
    /// The machine the dialog opened on, from the error under its line in the sidebar: its row
    /// scrolls into view.
    pub focus: Option<MachineId>,
    /// The form of a machine source, new or edited.
    pub source_form: Option<Box<SourceForm>>,
    /// The machine source whose ⋯ menu is open.
    pub source_menu: Option<SourceMenu>,
    /// The machine whose own page shows, in place of the list.
    pub opened: Option<MachineId>,
    /// The machine whose daemon's update the page shows, in place of its list.
    pub update: Option<MachineId>,
}

/// A machine source's ⋯ menu in the Machines page, at `x`, `y` in the window's pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMenu {
    pub source: String,
    pub x: i32,
    pub y: i32,
}

/// A server's ⋯ menu in the Machines page, at `x`, `y` in the window's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachineMenu {
    pub machine: MachineId,
    pub x: i32,
    pub y: i32,
}

/// A server's form in the Machines page, filled from its config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineEdit {
    pub machine: MachineId,
    pub name: String,
    pub host: String,
    pub remote_command: String,
    /// Empty for the update script's default.
    pub source_dir: String,
    /// The daemon's, empty for `claude` alone.
    pub claude_command: String,
    /// The command the form opened with: only a field that differs from it changes the daemon's.
    pub claude_command_before: Option<String>,
    pub error: Option<String>,
}

/// The "Open file" dialog's data: the folder its path field names, with what the daemon listed
/// there, and the project's files for a bare name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFileView {
    /// The agent whose folders the dialog browses.
    pub agent: AgentId,
    /// Absolute.
    pub folder: PathBuf,
    pub listing: Loadable<DirListing>,
    /// `None` for a path.
    pub search: Option<FileSearch>,
}

/// The bare name searched for in the project, with the files found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSearch {
    pub name: String,
    pub found: Loadable<Vec<PathBuf>>,
}

impl OpenFileView {
    pub fn new(agent: AgentId, folder: PathBuf) -> Self {
        Self {
            agent,
            folder,
            listing: Loadable::NotRequested,
            search: None,
        }
    }
}

impl Dialog {
    /// The agent whose leaving closes the dialog: the one it asks to close or stop, or whose dock
    /// opens the terminal.
    pub fn agent(&self) -> Option<AgentId> {
        match self {
            Self::CloseAgent(agent) | Self::StopAgent(agent) | Self::StopSession(agent) => {
                Some(*agent)
            }
            Self::TerminalFolder(form) => Some(form.agent),
            Self::Switcher
            | Self::OpenFile(_)
            | Self::ConfirmUpdate(_)
            | Self::ConfirmStop(_)
            | Self::RunTaskNow(_)
            | Self::StopIdle(_) => None,
        }
    }
}

/// Where the chat puts an entry it scrolls to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevealPlace {
    /// At the top of the view, or as high as the chat can scroll it.
    Top,
    /// In the middle of the view, or its top at the view's top when it is taller.
    Middle,
}

/// A chat entry the chat's scroll script scrolls to and highlights for a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatReveal {
    /// Tells this reveal from the last one, so that the same entry asked again scrolls again.
    pub serial: u64,
    pub agent: AgentId,
    /// A top-level item, which has an entry of its own in the chat.
    pub item: ItemId,
    pub place: RevealPlace,
}

/// A reveal of an entry held above the loaded messages, which waits for the older pages that put
/// it in its place (see `chat_reveal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingReveal {
    pub agent: AgentId,
    /// A top-level item, which has an entry of its own in the chat.
    pub item: ItemId,
    pub place: RevealPlace,
}

/// The card of an agent's branch and checkout, at `x`, `y` in the window's pixels: beside its
/// sidebar row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchCard {
    pub agent: AgentId,
    pub x: i32,
    pub y: i32,
}

/// The agent closed last, which the undo note brings back for a few seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedAgent {
    /// The note's id. The next close has another, and its note replaces this one.
    pub serial: u32,
    pub agent: AgentId,
    pub title: String,
    /// `None` for an agent with no session of its own yet, such as a fork that has not started
    /// one, and for one whose harness keeps no past sessions: nothing can bring it back.
    pub session: Option<SessionId>,
    /// The profile whose folder holds the session.
    pub profile: ProfileId,
    /// The agent that was just below it, which it goes back above.
    pub before: Option<AgentId>,
    /// The project it was moved to by hand. The rules give back any other.
    pub project: Option<ProjectKey>,
}

/// A closed agent's session on its way back. Once it is an agent again, on the same machine and
/// with the same profile, it goes back to its place, above `before`, and to the `project` it was
/// moved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reopening {
    pub session: SessionId,
    pub machine: MachineId,
    pub profile: ProfileId,
    pub before: Option<AgentId>,
    pub project: Option<ProjectKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewAgentTab {
    #[default]
    Start,
    Resume,
}

/// A menu of the new agent page, apart from the composer's: the composer's would open behind
/// the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormMenu {
    /// The machine the agent starts on.
    Machine,
    /// The profile the agent runs with.
    Profile,
    /// The model and the effort.
    Model,
    Mode,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewAgentForm {
    pub tab: NewAgentTab,
    /// The machine the agent starts on, whose folders and sessions the dialog lists.
    pub machine: MachineId,
    /// `None` keeps Claude Code's default, as do `effort` and `mode`.
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub mode: Option<PermissionMode>,
    /// The agent selected when the dialog opened. On its machine, the dialog shows its folder and
    /// its profile until you change them, even after another agent is selected.
    pub selected: Option<AgentId>,
    /// The profile picked in the menu. `None` takes the `selected` agent's profile when it runs
    /// on `machine`, else the profile of the last agent started there, else the default one.
    pub profile: Option<ProfileId>,
    /// The project picked in the menu. `None` lets the folder's rules and repository choose.
    pub project: Option<ProjectKey>,
    pub menu: Option<FormMenu>,
    /// A start or resume request is on its way.
    pub starting: bool,
    /// Why the agent did not start, shown under the folder field.
    pub error: Option<String>,
    /// The folders under the folder field, in the recent folders' place. `None` until the field is
    /// typed in.
    pub folders: Option<FolderList>,
    /// The folder the dialog asks Claude Code's defaults for (`claude_defaults`): the field's when
    /// the dialog opened, and at the last change of machine, profile or model, pick of a folder or
    /// a project, or opening of the model menu. Typing in the field leaves it.
    pub defaults_folder: PathBuf,
    /// The "Resume a session" tab's search inside the conversations and lookup by id.
    pub resume: ResumeForm,
}

/// The folder the new agent page's folder field names, with the folders the daemon listed in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderList {
    /// Absolute.
    pub folder: PathBuf,
    pub listing: Loadable<DirListing>,
}

impl FolderList {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            listing: Loadable::NotRequested,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Diff,
    WholeFile,
    /// A markdown file rendered as the chat renders the agent's text.
    Preview,
}

/// The extensions of the files the file view renders, lowercase.
const MARKDOWN_EXTENSIONS: [&str; 2] = ["md", "markdown"];

/// Whether the file view can render `path` as markdown, from its extension.
pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            MARKDOWN_EXTENSIONS
                .iter()
                .any(|markdown| extension.eq_ignore_ascii_case(markdown))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    /// The shown file, relative to the agent's folder when the file is inside it.
    pub path: PathBuf,
    /// The line a `path:line` link marks.
    pub line: Option<u32>,
    pub mode: ViewMode,
    /// Files opened from a link or a pick, besides the changed files, in the order they opened.
    pub opened: Vec<PathBuf>,
    /// Changed files whose tab the user closed. Opening one again brings its tab back.
    pub closed: BTreeSet<PathBuf>,
    /// The tab whose menu is open.
    pub menu: Option<PathBuf>,
    /// Its find is open (Ctrl+F in the file view).
    pub find: bool,
    /// The commit whose change to a file shows, picked from its history, in place of `mode`
    /// while that file shows.
    pub commit: Option<ShownCommit>,
    /// The places shown before, the latest last, which Back goes to.
    pub back: Vec<FilePlace>,
    /// The places Back left, the latest last, which Forward goes to again.
    pub forward: Vec<FilePlace>,
    /// The mode is settled: the user chose it, the file's first read came, or Back or Forward
    /// brought it back. Until then, the first read may turn the view to the diff.
    pub mode_settled: bool,
    /// The file the agent changed that a file found in its place stands for, while that file
    /// shows: gone from its path, the agent may have moved it there.
    pub moved: Option<MovedFile>,
}

/// A window popped out of the main window: a dock of tabs from any agents. Switching agents in the
/// main window leaves it as it is. Each agent's tabs there have the agent's own file view, by
/// agent and `Dock::Window`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Popout {
    /// The agents whose tabs it holds, in the order their groups show.
    pub agents: Vec<AgentId>,
    /// The agent whose tab shows, `None` while the window holds app pages alone.
    pub shown: Option<AgentId>,
    /// The main window's dock each tab goes back to.
    pub back_to: BTreeMap<(AgentId, TabKey), Dock>,
    /// Where its window opens on the screen, as when a tab dropped outside every window made it.
    /// `None` leaves it to the system.
    pub opens_at: Option<WindowSpot>,
}

/// A point on the screen, in the system's pixels, as the windows place themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSpot {
    pub x: i32,
    pub y: i32,
}

impl Popout {
    /// The dock the agent's `tab` goes back to: the one it left, else the side dock.
    pub fn back_of(&self, agent: AgentId, tab: &TabKey) -> Dock {
        self.back_to
            .get(&(agent, tab.clone()))
            .copied()
            .unwrap_or(Dock::Side)
    }
}

/// A request to bring a pop-out window to the front. Its count makes a second request for the same
/// window a change too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRaise {
    pub window: PopoutId,
    pub serial: u32,
}

/// A place the file view showed: the file, the line a link marked, the mode once settled, and
/// the commit whose change showed in place of the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePlace {
    pub path: PathBuf,
    pub line: Option<u32>,
    /// `None` for a place left before its mode settled: the mode is picked again.
    pub mode: Option<ViewMode>,
    pub commit: Option<CommitHash>,
}

/// The most places the file view's Back goes through, the oldest dropped first.
pub const MAX_FILE_HISTORY: usize = 50;

/// A step through the file view's history. The page script names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Travel {
    Back,
    Forward,
}

/// A commit's change to one file, which the file view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownCommit {
    /// As `FileView.path` names the file.
    pub path: PathBuf,
    pub hash: CommitHash,
}

/// A file the agent changed, gone from its path, and the file of its name found in its checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedFile {
    /// As `FileView.path` names the files.
    pub from: PathBuf,
    pub to: PathBuf,
}

impl FileView {
    pub fn new(path: PathBuf, line: Option<u32>, mode: ViewMode) -> Self {
        Self {
            path,
            line,
            mode,
            opened: Vec::new(),
            closed: BTreeSet::new(),
            menu: None,
            find: false,
            commit: None,
            back: Vec::new(),
            forward: Vec::new(),
            mode_settled: false,
            moved: None,
        }
    }

    /// The commit whose change the shown file shows, if any. A commit of another file waits for
    /// that file.
    pub fn shown_commit(&self) -> Option<&CommitHash> {
        self.commit
            .as_ref()
            .filter(|shown| shown.path == self.path)
            .map(|shown| &shown.hash)
    }

    /// The file the agent changed that the shown file stands for, if it is one found in its place.
    pub fn moved_from(&self) -> Option<&Path> {
        self.moved
            .as_ref()
            .filter(|moved| moved.to == self.path)
            .map(|moved| moved.from.as_path())
    }

    /// The place it shows now, as the history keeps it.
    pub fn to_place(&self) -> FilePlace {
        FilePlace {
            path: self.path.clone(),
            line: self.line,
            mode: self.mode_settled.then_some(self.mode),
            commit: self.shown_commit().cloned(),
        }
    }

    /// Puts the place it shows into the history Back goes through, before it shows another, and
    /// ends the way forward.
    pub fn remember_place(&mut self) {
        self.back.push(self.to_place());
        let past = self.back.len().saturating_sub(MAX_FILE_HISTORY);
        self.back.drain(..past);
        self.forward.clear();
    }

    /// Whether the latest step of the history is the place it shows: such a step would go
    /// nowhere.
    pub fn repeats_last_step(&self) -> bool {
        let here = self.to_place();
        // A step taken before the mode settled is the same place in any mode.
        self.back.last().is_some_and(|last| {
            (&last.path, last.line, &last.commit) == (&here.path, here.line, &here.commit)
                && (last.mode.is_none() || last.mode == here.mode)
        })
    }

    /// Takes the commit of a place Back or Forward brought. A commit kept for another file
    /// stays, for when that file shows again.
    pub fn take_place_commit(&mut self, commit: Option<CommitHash>) {
        match commit {
            Some(hash) => {
                self.commit = Some(ShownCommit {
                    path: self.path.clone(),
                    hash,
                });
            }
            None => {
                self.commit.take_if(|shown| shown.path == self.path);
            }
        }
    }

    /// The tabs, each once: the changed files, then the opened files, without the closed ones.
    /// The shown file always has its tab.
    pub fn tabs(&self, changed: &[PathBuf]) -> Vec<PathBuf> {
        let mut seen: HashSet<&PathBuf> = HashSet::new();
        let open = changed.iter().chain(&self.opened).chain([&self.path]);
        open.filter(|path| **path == self.path || !self.closed.contains(*path))
            .filter(|path| seen.insert(path))
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolFilter {
    #[default]
    All,
    ReadOnly,
    Destructive,
    Used,
}

/// The tabs of an MCP server's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTab {
    #[default]
    Tools,
    Details,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpView {
    /// The server whose detail is open.
    pub detail: Option<String>,
    pub show_hidden: bool,
    pub filter: ToolFilter,
    /// The tab each agent's server page shows, when it is not the tools.
    tabs: BTreeMap<(AgentId, String), McpTab>,
}

impl McpView {
    pub fn tab(&self, agent: AgentId, server: &str) -> McpTab {
        self.tabs
            .get(&(agent, server.to_owned()))
            .copied()
            .unwrap_or_default()
    }

    pub fn set_tab(&mut self, agent: AgentId, server: String, tab: McpTab) {
        if tab == McpTab::default() {
            self.tabs.remove(&(agent, server));
        } else {
            self.tabs.insert((agent, server), tab);
        }
    }

    pub fn retain_agents(&mut self, mut keep: impl FnMut(AgentId) -> bool) {
        self.tabs.retain(|(agent, _), _| keep(*agent));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    Error,
    /// What an action did, such as a copy to the clipboard.
    Info,
}

impl NoteKind {
    /// An error stays until the user dismisses it.
    pub fn goes_by_itself(self) -> bool {
        self == Self::Info
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorNote {
    pub id: u32,
    pub text: String,
    pub kind: NoteKind,
}

/// An agent's title being edited. The field's text, which follows the keyboard, is in the drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleEdit {
    pub agent: AgentId,
    /// The title the field starts from.
    pub title: String,
    pub place: TitlePlace,
    /// The field selects its text when the edit starts. After a move to the other place it puts
    /// the caret at the end, so typing goes on after the text instead of replacing it.
    pub select_all: bool,
    /// The window lost the focus while the field had it, which keeps the edit open until the
    /// field takes the focus back. Selecting another agent meanwhile cancels the edit.
    pub kept_open: bool,
}

/// Where the title field shows: one place at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlePlace {
    Header,
    /// The agent's row in the sidebar, from F2 or a double-click on the row's title.
    Sidebar,
}

/// How the selected agent follows the agents, as the app chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionRule {
    /// An agent always shows: with none selected, the sidebar's first row, which it reads.
    #[default]
    FirstRow,
    /// Only the user selects an agent. One that goes leaves none selected.
    Explicit,
}

/// Where an app shows terminals, which says what it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalsShown {
    /// The agents' and the machines', in docks: a dock whose terminals show with none in it opens
    /// one.
    InDocks,
    /// The agents' alone, each on a screen of its own, which only the user opens.
    OnScreens,
}

/// What an app shows beside an agent's chat. The app asks the daemons only for what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub git: GitShown,
    pub terminals: TerminalsShown,
    /// The app dictates: it asks the agents for the words they use, for the speech model.
    pub dictation: bool,
    /// The programs each machine runs agents in, with their versions.
    pub harnesses: bool,
    /// The files of the main window's docks. Without them, only the files of the pop-out windows are
    /// read: an app that shows one screen at a time turns this on while a file is on it.
    pub files: bool,
    /// The side dock has a tab for each file the agent changed, opened or not.
    pub changed_tabs: bool,
    /// The agents whose MCP servers it shows: the app reconnects those that need a sign-in, before
    /// it offers one.
    pub mcp: ShownServers,
}

/// What an app shows of the agents' git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitShown {
    /// The checkouts, and the file views' own: the committed text, the blame and the history.
    Everything,
    /// The checkouts of one agent alone, selected or not: their branch and their uncommitted files.
    Checkouts(AgentId),
    None,
}

/// The agents whose MCP servers an app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownServers {
    /// Every agent's servers are a click away.
    EveryAgent,
    /// One agent's servers are on the screen.
    Agent(AgentId),
    None,
}

impl ShownServers {
    pub fn includes(self, agent: AgentId) -> bool {
        match self {
            Self::EveryAgent => true,
            Self::Agent(shown) => shown == agent,
            Self::None => false,
        }
    }
}

impl Shown {
    pub const EVERYTHING: Self = Self {
        git: GitShown::Everything,
        terminals: TerminalsShown::InDocks,
        dictation: true,
        harnesses: true,
        files: true,
        changed_tabs: true,
        mcp: ShownServers::EveryAgent,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiState {
    pub selected: Option<AgentId>,
    pub selection: SelectionRule,
    pub shown: Shown,
    /// The docks whose terminals show while their agent is selected. It outlives a reconnection,
    /// which makes the agents' entries again.
    pub terminal_docks: BTreeSet<(AgentId, Dock)>,
    /// The terminal each agent's side dock shows over its files.
    pub side_terminal: BTreeMap<AgentId, TerminalId>,
    /// The terminal each pop-out window shows over its files.
    pub window_terminal: BTreeMap<PopoutId, TerminalId>,
    /// The agents whose terminals the shortcut showed before they were listed: once listed, the
    /// side dock shows one of its own over its files.
    pub side_terminal_wanted: BTreeSet<AgentId>,
    /// Where a terminal's right-click menu opened, while `Popover::TerminalMenu` shows it.
    pub terminal_menu: Option<MenuSpot>,
    /// Terminal output the daemon kept, which the page writes before what comes next.
    pub terminal_screens: Vec<Screen>,
    /// Agents whose turn ended or that finished while another one was selected, or that their row's
    /// menu marked unread (the selected one too): bold title and a white dot, until they are
    /// selected.
    pub unread: BTreeSet<AgentId>,
    /// The machines whose agents the sidebar folds under their header.
    pub folded_machines: BTreeSet<MachineId>,
    /// The project whose header menu is open, while `popover` is `ProjectMenu`.
    pub project_menu: Option<ProjectKey>,
    /// The kept project whose name the sidebar's header holds in a field.
    pub project_rename: Option<ProjectId>,
    /// The terminal whose tab holds its name in a field.
    pub terminal_rename: Option<DockedTerminal>,
    /// The project picked in the new agent page for a started agent whose summary has not
    /// arrived yet.
    pub picked_projects: BTreeMap<AgentId, ProjectKey>,
    pub window_focused: bool,
    /// How many times the window got the focus back. A notifier that sees it grow closes its
    /// notifications, even when the window lost the focus again before it heard.
    pub focus_returns: u64,
    /// The floating blocks shown unfolded.
    pub open_blocks: BTreeSet<Block>,
    /// The block shown as a popover from its badge, while the blocks show as badges.
    pub badge: Option<Block>,
    /// Whether the chat has room for the blocks as cards, as the page last measured it.
    pub chat_room: ChatRoom,
    /// The agents whose background block lists the finished tasks, not only the running ones.
    pub finished_tasks_unfolded: BTreeSet<AgentId>,
    /// Whether the load card lists the idle agents under their line.
    pub idle_agents_unfolded: bool,
    /// Whether the user folded the selected agent's line in the load card, which unfolds it
    /// otherwise.
    pub load_agent_folded: bool,
    /// The offer to put the agents that override the app's new level on it too.
    pub notification_offer: Option<OverrideOffer>,
    pub popover: Option<Popover>,
    pub dialog: Option<Dialog>,
    /// The pages open as tabs of the docks.
    pub pages: Pages,
    /// The file views: one for each agent's dock that shows files.
    pub file_views: BTreeMap<(AgentId, Dock), FileView>,
    /// The dock whose file view the file actions act on, for each agent: the one the user last
    /// pressed in.
    pub pressed_dock: BTreeMap<AgentId, Dock>,
    /// The agents whose bottom dock shows its file, which the user picked last, rather than one of
    /// its terminals.
    pub bottom_picks_file: BTreeSet<AgentId>,
    /// The changed files each agent without a file view closed, which stay closed when the view
    /// opens again.
    pub closed_files: BTreeMap<AgentId, BTreeSet<PathBuf>>,
    /// The file tabs each agent's user closed, the last close last, for the shortcut that reopens
    /// them.
    pub closed_tabs: BTreeMap<AgentId, Vec<ClosedTabs>>,
    /// Each agent's docks: where its terminals sit, and the order and the pins of the tabs.
    pub layouts: BTreeMap<AgentId, AgentLayout>,
    /// The windows popped out of the main window, each a dock of tabs from any agents.
    pub popouts: BTreeMap<PopoutId, Popout>,
    /// The last pop-out id given out.
    pub popout_serial: u32,
    /// The last request to bring a pop-out window to the front.
    pub raise: Option<WindowRaise>,
    pub mcp: McpView,
    /// The MCP reconnects running, and the outcomes their servers' pages show.
    pub mcp_reconnects: Reconnects,
    /// The MCP sign-ins running, and the outcomes their servers' pages show.
    pub mcp_sign_ins: SignIns,
    /// The reconnects tried before a sign-in is offered.
    pub mcp_auth_checks: AuthChecks,
    /// The agent title the header or a sidebar row shows as a text field.
    pub title_edit: Option<TitleEdit>,
    /// The notes at the bottom left: errors, and what an action did.
    pub errors: Vec<ErrorNote>,
    /// The id of the next note: an error, what an action did, or a close to undo.
    next_note: u32,
    /// The agents whose chat is scrolled up, each with the last entry it held when it left its
    /// bottom (`None` when it held none). The entries after it arrived since.
    pub chat_scrolled_up: BTreeMap<AgentId, Option<ItemId>>,
    /// The first entry that arrived while the agent's chat was scrolled up, once the chat went
    /// back down: the "New" divider sits above it until a message is sent or another agent opens.
    pub chat_new_from: BTreeMap<AgentId, ItemId>,
    /// The performance info's box shows (`perf.rs`).
    pub perf_info: bool,
    /// The custom line of the "Send later" menu.
    pub send_later: SendLaterForm,
    /// The requests about messages to send later or waiting messages on their way, whose buttons
    /// stay off until their answer.
    pub pending: BTreeSet<Pending>,
    /// The "Scheduled" list's question, and the runs its dialog asked for.
    pub tasks: TasksUi,
    /// Counts the sends that take the chat to its bottom: the chat's scroll script jumps at each.
    pub chat_jumps: u64,
    /// The next id of a message on its way, one count for every agent.
    pub next_sending: u64,
    pub chat_reveal: Option<ChatReveal>,
    pub waiting_reveal: Option<WaitingReveal>,
    /// The sidebar row whose branch card shows, on hover.
    pub branch_card: Option<BranchCard>,
    /// Agents the app closed and took off its list, until the daemon says they are removed:
    /// their events in between are not applied.
    pub closing: BTreeSet<AgentId>,
    /// The undo note's agent.
    pub closed: Option<ClosedAgent>,
    /// The dock whose files closed last, while a note offers them back.
    pub closed_dock: Option<ClosedDock>,
    /// The machines disconnected a moment ago, each while its note offers to undo it.
    pub disconnected: Vec<DisconnectedNote>,
    pub reopening: Option<Reopening>,
    /// The agents whose chat shows its find (Ctrl+F). Each agent keeps its own.
    pub chat_finds: BTreeSet<AgentId>,
    /// The last request for the focus in a find's field.
    pub find_focus: FindFocus,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            selected: None,
            selection: SelectionRule::default(),
            shown: Shown::EVERYTHING,
            terminal_docks: BTreeSet::new(),
            side_terminal: BTreeMap::new(),
            window_terminal: BTreeMap::new(),
            side_terminal_wanted: BTreeSet::new(),
            terminal_menu: None,
            terminal_screens: Vec::new(),
            unread: BTreeSet::new(),
            folded_machines: BTreeSet::new(),
            project_menu: None,
            project_rename: None,
            terminal_rename: None,
            picked_projects: BTreeMap::new(),
            window_focused: true,
            focus_returns: 0,
            open_blocks: BTreeSet::from([Block::Tasks, Block::Messages, Block::Running]),
            badge: None,
            chat_room: ChatRoom::ForCards,
            finished_tasks_unfolded: BTreeSet::new(),
            idle_agents_unfolded: false,
            notification_offer: None,
            load_agent_folded: false,
            popover: None,
            dialog: None,
            pages: Pages::default(),
            file_views: BTreeMap::new(),
            pressed_dock: BTreeMap::new(),
            bottom_picks_file: BTreeSet::new(),
            closed_files: BTreeMap::new(),
            closed_tabs: BTreeMap::new(),
            layouts: BTreeMap::new(),
            popouts: BTreeMap::new(),
            popout_serial: 0,
            raise: None,
            mcp: McpView::default(),
            mcp_reconnects: Reconnects::new(),
            mcp_sign_ins: SignIns::new(),
            mcp_auth_checks: AuthChecks::new(),
            title_edit: None,
            errors: Vec::new(),
            next_note: 0,
            chat_scrolled_up: BTreeMap::new(),
            chat_new_from: BTreeMap::new(),
            perf_info: false,
            send_later: SendLaterForm::default(),
            pending: BTreeSet::new(),
            tasks: TasksUi::default(),
            chat_jumps: 0,
            next_sending: 0,
            chat_reveal: None,
            waiting_reveal: None,
            branch_card: None,
            closing: BTreeSet::new(),
            closed: None,
            closed_dock: None,
            disconnected: Vec::new(),
            reopening: None,
            chat_finds: BTreeSet::new(),
            find_focus: FindFocus::default(),
        }
    }
}

impl UiState {
    /// The most items the app keeps of `agent` while it is not looked at.
    pub fn kept_items_away(&self, agent: AgentId) -> usize {
        if self.chat_scrolled_up.contains_key(&agent) {
            KEPT_ITEMS_SCROLLED_UP
        } else {
            KEPT_ITEMS_AWAY
        }
    }

    /// Scrolls `agent`'s chat to the entry of the top-level `item`, puts it at `place`, and
    /// highlights it. A reveal that waits for older pages gives way.
    pub fn reveal_in_chat(&mut self, agent: AgentId, item: ItemId, place: RevealPlace) {
        self.waiting_reveal = None;
        let serial = self
            .chat_reveal
            .map_or(0, |last| last.serial.wrapping_add(1));
        self.chat_reveal = Some(ChatReveal {
            serial,
            agent,
            item,
            place,
        });
    }

    /// Takes the chat to its bottom, where it follows new entries, as after a send. A reveal that
    /// waits for older pages gives way.
    pub fn jump_chat(&mut self) {
        self.waiting_reveal = None;
        self.chat_jumps = self.chat_jumps.wrapping_add(1);
    }

    /// Shows an error note until it is dismissed or pushed out by newer ones.
    pub fn report(&mut self, text: String) {
        self.note(text, NoteKind::Error);
    }

    /// Shows what an action did, in a note like an error's.
    pub fn inform(&mut self, text: String) {
        self.note(text, NoteKind::Info);
    }

    fn note(&mut self, text: String, kind: NoteKind) {
        let id = self.take_note_id();
        self.errors.push(ErrorNote { id, text, kind });
        if self.errors.len() > MAX_ERRORS {
            // What an action did gives way before an error does.
            let oldest = self
                .errors
                .iter()
                .position(|note| note.kind == NoteKind::Info)
                .unwrap_or(0);
            self.errors.remove(oldest);
        }
    }

    pub(super) fn take_note_id(&mut self) -> u32 {
        let id = self.next_note;
        self.next_note = id.wrapping_add(1);
        id
    }

    pub fn dismiss(&mut self, id: u32) {
        self.errors.retain(|note| note.id != id);
    }

    /// Shows the undo note for an agent just closed, in place of the last one's.
    pub fn note_closed(
        &mut self,
        summary: &AgentSummary,
        before: Option<AgentId>,
        project: Option<ProjectKey>,
    ) {
        self.closed = Some(ClosedAgent {
            serial: self.take_note_id(),
            agent: summary.id,
            title: summary.title.clone(),
            // A fork that has not started its own session would come back as its original.
            session: app_state::own_session(summary).cloned(),
            profile: summary.profile,
            before,
            project,
        });
    }

    /// Hides the undo note of the close numbered `serial`, unless a later close replaced it.
    pub fn expire_closed(&mut self, serial: u32) {
        self.closed.take_if(|closed| closed.serial == serial);
    }

    /// The dock the file actions of `agent` act on: the one the user last pressed in, while it shows
    /// files, else the side dock, else the bottom dock.
    pub fn active_files_dock(&self, agent: AgentId) -> Dock {
        let has = |dock| self.file_views.contains_key(&(agent, dock));
        match self.pressed_dock.get(&agent) {
            Some(&dock) if has(dock) => dock,
            _ if !has(Dock::Side) && has(Dock::Bottom) => Dock::Bottom,
            _ => Dock::Side,
        }
    }

    /// The file view the file actions of `agent` act on.
    pub fn file_view(&self, agent: AgentId) -> Option<&FileView> {
        self.file_views.get(&(agent, self.active_files_dock(agent)))
    }

    pub fn file_view_mut(&mut self, agent: AgentId) -> Option<&mut FileView> {
        let dock = self.active_files_dock(agent);
        self.file_views.get_mut(&(agent, dock))
    }

    pub fn file_view_in(&self, agent: AgentId, dock: Dock) -> Option<&FileView> {
        self.file_views.get(&(agent, dock))
    }

    pub fn file_view_in_mut(&mut self, agent: AgentId, dock: Dock) -> Option<&mut FileView> {
        self.file_views.get_mut(&(agent, dock))
    }

    /// The files `agent`'s views show, one per dock that shows files.
    pub fn shown_files(&self, agent: AgentId) -> Vec<PathBuf> {
        self.docks_of(agent)
            .into_iter()
            .filter_map(|dock| self.file_view_in(agent, dock))
            .map(|view| view.path.clone())
            .collect()
    }

    /// The files `agent`'s pop-out windows show.
    pub fn window_files(&self, agent: AgentId) -> Vec<PathBuf> {
        self.docks_of(agent)
            .into_iter()
            .filter(|dock| matches!(dock, Dock::Window(_)))
            .filter_map(|dock| self.file_view_in(agent, dock))
            .map(|view| view.path.clone())
            .collect()
    }

    /// The agents that have tabs in a pop-out window, each once.
    pub fn popout_agents(&self) -> BTreeSet<AgentId> {
        self.popouts
            .values()
            .flat_map(|popout| popout.agents.iter().copied())
            .collect()
    }

    /// The files the agent's docks other than `dock` show.
    pub fn shown_elsewhere(&self, agent: AgentId, dock: Dock) -> Vec<PathBuf> {
        self.docks_of(agent)
            .into_iter()
            .filter(|&other| other != dock)
            .filter_map(|other| self.file_view_in(agent, other))
            .map(|view| view.path.clone())
            .collect()
    }

    /// Asks the pop-out window `window` to come to the front, as when it shows a file opened from
    /// the main window.
    pub fn raise_window(&mut self, window: PopoutId) {
        let serial = self.raise.map_or(0, |raise| raise.serial.wrapping_add(1));
        self.raise = Some(WindowRaise { window, serial });
    }

    /// The agent's docks: the main window's two, then its pop-out windows.
    pub fn docks_of(&self, agent: AgentId) -> Vec<Dock> {
        let windows = self
            .popouts
            .iter()
            .filter(|(_, popout)| popout.agents.contains(&agent))
            .map(|(&id, _)| Dock::Window(id));
        MAIN_DOCKS.into_iter().chain(windows).collect()
    }

    /// Folds a block's card, or unfolds it.
    pub fn fold_block(&mut self, block: Block) {
        if !self.open_blocks.remove(&block) {
            self.open_blocks.insert(block);
        }
    }

    pub fn toggle_finished_tasks(&mut self, agent: AgentId) {
        if !self.finished_tasks_unfolded.remove(&agent) {
            self.finished_tasks_unfolded.insert(agent);
        }
    }

    /// Closes what belongs to the agent shown: its popovers, its badge and its MCP server detail.
    pub fn leave_agent(&mut self) {
        self.popover = None;
        self.badge = None;
        self.mcp.detail = None;
        self.mcp.filter = ToolFilter::All;
        // The server pages close: their outcomes go, the reconnects and sign-ins still running
        // stay.
        self.mcp_reconnects
            .retain(|_, reconnect| reconnect.is_busy());
        self.mcp_sign_ins.retain(|_, sign_in| sign_in.is_running());
    }

    pub fn close_dialog(&mut self) {
        self.dialog = None;
    }

    /// The folder field of `owner`: the machine whose folders it lists, and its list.
    pub fn folder_field(&mut self, owner: FieldOwner) -> Option<FolderField<'_>> {
        let field = |machine, folders| FolderField { machine, folders };
        match owner {
            FieldOwner::NewAgent => self
                .pages
                .new_agent_mut()
                .map(|form| field(form.machine, &mut form.folders)),
            FieldOwner::Task(tab) => self
                .pages
                .task_mut(tab)
                .map(|form| field(form.machine, &mut form.folders)),
            FieldOwner::Relocate(agent) => self
                .pages
                .relocate_mut(agent)
                .map(|form| field(form.machine, &mut form.folders)),
            FieldOwner::TerminalFolder => match &mut self.dialog {
                Some(Dialog::TerminalFolder(form)) => Some(field(form.machine, &mut form.folders)),
                _ => None,
            },
        }
    }

    /// Every open folder field, with its owner.
    pub fn folder_fields(&mut self) -> Vec<(FieldOwner, FolderField<'_>)> {
        let mut fields = Vec::new();
        for open in self.pages.iter_mut() {
            let (owner, machine, folders) = match &mut open.page {
                Page::NewAgent(form) => (FieldOwner::NewAgent, form.machine, &mut form.folders),
                Page::Task(form) => (
                    FieldOwner::Task(form.tab()),
                    form.machine,
                    &mut form.folders,
                ),
                Page::Relocate(form) => (
                    FieldOwner::Relocate(form.agent),
                    form.machine,
                    &mut form.folders,
                ),
                _ => continue,
            };
            fields.push((owner, FolderField { machine, folders }));
        }
        if let Some(Dialog::TerminalFolder(form)) = &mut self.dialog {
            fields.push((
                FieldOwner::TerminalFolder,
                FolderField {
                    machine: form.machine,
                    folders: &mut form.folders,
                },
            ));
        }
        fields
    }

    /// Esc in a page closes what is open in it, and never the page: a dropdown or a menu, the new
    /// agent's, a task's or the move page's folder list, the Projects tab's rule field, a server's
    /// form or the form for a new one, or the update screens. Returns whether something was open.
    pub fn close_page_step(&mut self, key: PageKey) -> bool {
        match self.pages.get_mut(&key) {
            Some(Page::NewAgent(form)) => {
                form.menu.take().is_some()
                    || (form.tab == NewAgentTab::Start && form.folders.take().is_some())
            }
            Some(Page::Task(form)) => form.menu.take().is_some() || form.folders.take().is_some(),
            Some(Page::Settings(view)) => view.adding_rule.take().is_some(),
            Some(Page::AgentMap(view)) => view.menu.take().is_some(),
            Some(Page::Machines(view)) => {
                view.menu.take().is_some()
                    || view.source_menu.take().is_some()
                    || view.editing.take().is_some()
                    || std::mem::take(&mut view.adding)
                    || view.update.take().is_some()
            }
            Some(Page::Profiles(page)) => page.close_menu(),
            Some(Page::Relocate(form)) => {
                form.menu.take().is_some() || form.folders.take().is_some()
            }
            Some(Page::Image(_)) | None => false,
        }
    }

    /// Closes the overlay that closes alone when one is open ([`Self::close_one_step`]), else
    /// everything ([`Self::close_all`]). Returns whether anything was open.
    pub fn close_overlays(&mut self) -> bool {
        self.close_one_step() || self.close_all()
    }

    /// Closes the overlay that closes alone, when one is open: a tab menu opened from the list of
    /// open files. Returns whether one was open.
    pub fn close_one_step(&mut self) -> bool {
        if matches!(
            self.popover,
            Some(Popover::TabMenu {
                origin: TabMenuOrigin::List,
                ..
            })
        ) {
            self.close_popover();
            return true;
        }
        false
    }

    /// Closes every popover and the dialog, and cancels a title edit. Returns whether anything
    /// was open.
    pub fn close_all(&mut self) -> bool {
        let open = self.popover.is_some()
            || self.dialog.is_some()
            || self.badge.is_some()
            || self.title_edit.is_some()
            || self.project_rename.is_some()
            || self.terminal_rename.is_some();
        self.popover = None;
        self.close_dialog();
        self.badge = None;
        self.title_edit = None;
        self.project_rename = None;
        self.terminal_rename = None;
        open
    }

    /// Whether a click outside the open popover closes it. The palette opened by typing `/` stays
    /// open while you type in the composer.
    pub fn popover_closes_on_click(&self) -> bool {
        self.popover
            .is_some_and(|popover| popover != Popover::Palette(PaletteOrigin::Typed))
    }

    /// The pop-out window that draws the open popover, or `None` for the main window: a tab menu,
    /// a page tab's menu and a file's history draw in the window of the dock they act on.
    pub fn popover_window(&self) -> Option<PopoutId> {
        let agent = match self.popover? {
            Popover::TabMenu { agent, .. } | Popover::FileHistory { agent, .. } => agent,
            Popover::PageTabMenu { page, .. } => {
                return match self.pages.dock_of(&page)? {
                    Dock::Window(id) => Some(id),
                    Dock::Side | Dock::Bottom => None,
                };
            }
            _ => return None,
        };
        match self.active_files_dock(agent) {
            Dock::Window(id) => Some(id),
            Dock::Side | Dock::Bottom => None,
        }
    }

    /// Closes the open popover. A tab menu opened from the list of open files goes back to the
    /// list.
    pub fn close_popover(&mut self) {
        self.popover = match self.popover {
            Some(Popover::TabMenu {
                origin: TabMenuOrigin::List,
                ..
            }) => Some(Popover::FileList),
            _ => None,
        };
    }

    pub fn toggle_popover(&mut self, popover: Popover) {
        self.popover = if self.popover == Some(popover) {
            None
        } else {
            Some(popover)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::profile_copy::CopyProfilesForm;
    use crate::state::profiles::{ProfilesPage, ProfilesView};

    #[test]
    fn markdown_files_are_known_by_their_extension() {
        assert!(is_markdown(Path::new("docs/plan.md")));
        assert!(is_markdown(Path::new("NOTES.MD")));
        assert!(is_markdown(Path::new("guide.markdown")));
        assert!(!is_markdown(Path::new("src/md.rs")));
        assert!(!is_markdown(Path::new("md")));
        assert!(!is_markdown(Path::new("archive.md.gz")));
    }

    #[test]
    fn error_notes_keep_the_newest_and_can_be_dismissed() {
        let mut ui = UiState::default();
        for index in 0..6 {
            ui.report(format!("error {index}"));
        }

        let texts: Vec<&str> = ui.errors.iter().map(|note| note.text.as_str()).collect();
        assert_eq!(texts, ["error 2", "error 3", "error 4", "error 5"]);

        ui.dismiss(ui.errors[3].id);
        ui.inform("Copied".to_owned());
        ui.report("error 6".to_owned());
        let texts: Vec<&str> = ui.errors.iter().map(|note| note.text.as_str()).collect();
        assert_eq!(texts, ["error 2", "error 3", "error 4", "error 6"]);

        let first = ui.errors.first().map(|note| note.id).unwrap();
        ui.dismiss(first);
        assert_eq!(ui.errors.len(), 3);
    }

    /// A UI with `page` open, and the page's key.
    fn escape_in(page: Page) -> (UiState, PageKey) {
        let mut ui = UiState::default();
        let key = ui.pages.open(page);
        (ui, key)
    }

    #[test]
    fn escape_closes_the_new_agent_menu_and_leaves_the_page() {
        let (mut ui, key) = escape_in(Page::NewAgent(NewAgentForm {
            menu: Some(FormMenu::Mode),
            ..NewAgentForm::default()
        }));

        assert!(ui.close_page_step(key));
        assert!(ui.pages.new_agent().is_some_and(|form| form.menu.is_none()));

        assert!(!ui.close_page_step(key));
        assert!(!ui.close_overlays());
        assert!(ui.pages.new_agent().is_some(), "Esc never closes a page");
    }

    #[test]
    fn escape_closes_a_servers_form_and_leaves_the_machines_page() {
        let (mut ui, key) = escape_in(Page::Machines(MachinesView {
            editing: Some(MachineEdit {
                machine: MachineId::new(1),
                name: "devbox".to_owned(),
                host: "dev@devbox".to_owned(),
                remote_command: "/opt/yetack".to_owned(),
                source_dir: String::new(),
                claude_command: String::new(),
                claude_command_before: None,
                error: None,
            }),
            update: Some(MachineId::new(1)),
            ..MachinesView::default()
        }));

        assert!(ui.close_page_step(key));
        assert!(
            ui.pages
                .machines()
                .is_some_and(|view| view.editing.is_none())
        );
        assert!(ui.close_page_step(key), "then the update screens");
        assert!(
            ui.pages
                .machines()
                .is_some_and(|view| view.update.is_none())
        );

        assert!(!ui.close_page_step(key));
        assert!(ui.pages.machines().is_some());
    }

    #[test]
    fn escape_on_the_resume_tab_leaves_the_page_open() {
        let (mut ui, key) = escape_in(Page::NewAgent(NewAgentForm {
            tab: NewAgentTab::Resume,
            folders: Some(FolderList::new(PathBuf::from("/home/dev"))),
            ..NewAgentForm::default()
        }));

        assert!(!ui.close_page_step(key));
        assert!(ui.pages.new_agent().is_some());
    }

    #[test]
    fn escape_closes_a_machine_dropdown_and_leaves_its_page() {
        let dropdowns = [
            Page::NewAgent(NewAgentForm {
                tab: NewAgentTab::Resume,
                menu: Some(FormMenu::Machine),
                ..NewAgentForm::default()
            }),
            Page::Profiles(ProfilesPage::List(ProfilesView {
                machine_menu: true,
                ..ProfilesView::default()
            })),
            Page::Profiles(ProfilesPage::Copy(CopyProfilesForm {
                back: ProfilesView::default(),
                to: None,
                ticked: std::collections::BTreeSet::new(),
                menu: true,
            })),
        ];
        let open = |page: Option<&Page>| match page {
            Some(Page::NewAgent(form)) => form.menu.is_some(),
            Some(Page::Profiles(ProfilesPage::List(view))) => view.machine_menu,
            Some(Page::Profiles(ProfilesPage::Copy(form))) => form.menu,
            _ => false,
        };

        for page in dropdowns {
            let (mut ui, key) = escape_in(page);

            assert!(ui.close_page_step(key));
            let left = ui.pages.get(&key);
            assert!(left.is_some() && !open(left), "{left:?}");
        }
    }

    #[test]
    fn a_server_page_keeps_its_tab_per_agent_and_server() {
        let mut ui = UiState::default();
        let (first, second) = (AgentId::new(1), AgentId::new(2));
        ui.selected = Some(first);
        assert_eq!(ui.mcp.tab(first, "search"), McpTab::Tools);

        ui.mcp.set_tab(first, "search".to_owned(), McpTab::Details);
        ui.leave_agent();

        assert_eq!(ui.mcp.tab(first, "search"), McpTab::Details);
        assert_eq!(ui.mcp.tab(first, "tickets"), McpTab::Tools);
        assert_eq!(ui.mcp.tab(second, "search"), McpTab::Tools);

        ui.mcp.set_tab(first, "search".to_owned(), McpTab::Tools);
        assert_eq!(ui.mcp.tab(first, "search"), McpTab::Tools);
    }

    #[test]
    fn the_finished_tasks_fold_per_agent() {
        let mut ui = UiState::default();
        let (first, second) = (AgentId::new(1), AgentId::new(2));

        ui.toggle_finished_tasks(first);
        assert!(ui.finished_tasks_unfolded.contains(&first));
        assert!(!ui.finished_tasks_unfolded.contains(&second));

        ui.toggle_finished_tasks(first);
        assert!(ui.finished_tasks_unfolded.is_empty());
    }

    #[test]
    fn a_popover_toggles_and_replaces_another() {
        let mut ui = UiState::default();

        ui.toggle_popover(Popover::Usage);
        ui.toggle_popover(Popover::Load);
        assert_eq!(ui.popover, Some(Popover::Load));

        ui.toggle_popover(Popover::Load);
        assert_eq!(ui.popover, None);
    }

    #[test]
    fn a_click_elsewhere_closes_the_palette_only_when_the_button_opened_it() {
        let closes = |popover| {
            let ui = UiState {
                popover,
                ..UiState::default()
            };
            ui.popover_closes_on_click()
        };

        assert!(closes(Some(Popover::Palette(PaletteOrigin::Button))));
        assert!(closes(Some(Popover::Model)));
        assert!(!closes(Some(Popover::Palette(PaletteOrigin::Typed))));
        assert!(!closes(None));
    }
}
