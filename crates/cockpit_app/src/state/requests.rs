//! The requests the app sends, and how each answer updates the state.

use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentDetails, AgentId, AgentParams, Answer, ErrorCode, FileEdit, FileNow, FindFilesParams,
    FoldersListParams, HistoryParams, IgnoredSearch, ItemId, ListDirParams, LocateFilesParams,
    MAX_LOCATED_FILES, Method, PathOrigin, PendingId, Position, ProfileId, PromptId,
    ReadFileParams, Request, ResponseBody, ScheduledPromptId, Seq, SessionId, SessionSearchId,
    TerminalId, Timestamp,
};

use super::app_state::{
    self, AgentEntry, AppState, FileRead, FoundAmong, IgnoredSearchRun, Loadable, MachineState,
    NotFound, Reread, SentAnswer,
};
use super::chat_images::ImageKey;
use super::claude_defaults::{AskId, DefaultsKey};
use super::code_sign_in::SignInCode;
use super::drafts::{Draft, Drafts};
use super::file_tree::{Gone, TreeFilter};
use super::git::GitPurpose;
use super::mcp_sign_in::CallbackAnswer;
use super::page_copy::CopyId;
use super::pages::{self, PageKey};
use super::projects::{self, ProjectKey};
use super::reload::{self, Reload};
use super::relocate::{self, FormId, SizeFor};
use super::resume::{self, FolderState, Refusal};
use super::sending::{self, SendingId};
use super::transcript::HistoryState;
use super::transfer::RunId;
use super::ui_state::{
    Dialog, GitShown, OpenFileView, RelocateAction, SelectionRule, TerminalsShown,
};
use super::{
    actions, chat_images, chat_reveal, claude_command, claude_defaults, code_sign_in,
    details_updates, file_edits, file_tree, git, harnesses, machine_terminals, mcp_auth_check,
    mcp_reconnect, mcp_sign_in, model_menu, model_servers, page_copy, past_sessions, profile_copy,
    profile_usage, profiles, saved_files, send_later, speech_hints, tasks, terminals, transfer,
};
use crate::machine::MachineId;
use crate::path_style;
use crate::prefs::{ClearedFolders, ProfileColor, ProfileLetters};

/// The most transcript items one history request asks for.
pub const HISTORY_PAGE: u16 = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct Outgoing {
    pub request: Request,
    pub purpose: Purpose,
    /// The machine a request about no agent and no terminal goes to. One about an agent goes to its
    /// agent's, and one about a terminal of no agent to its terminal's.
    pub to: MachineId,
}

/// What to do with the answer.
///
/// A `details_seq` is the agent's when the request left. The answer goes into the details only
/// when it has not moved since (`details_updates::unchanged_since`).
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    /// Answered by `Done`: only a failure shows.
    Action,
    /// A key typed in a terminal, its new size, or the end of its screen. Its answer does not touch
    /// the state, since each write renders the window again. A failure, as on an ended shell, is
    /// only logged.
    TerminalKeys,
    /// `agent.answer` for a card, which a failure lets answer again.
    Answer {
        agent: AgentId,
        pending: PendingId,
    },
    History {
        agent: AgentId,
        older: bool,
    },
    Details {
        agent: AgentId,
    },
    ContextUsage {
        agent: AgentId,
        details_seq: Option<Seq>,
    },
    McpStatus {
        agent: AgentId,
        details_seq: Option<Seq>,
    },
    /// `agent.mcp_reconnect` from a server's page, which shows how it goes.
    McpReconnect {
        agent: AgentId,
        server: String,
    },
    /// The servers' status once Claude Code tried to reconnect `server`.
    McpReconnected {
        agent: AgentId,
        server: String,
        details_seq: Option<Seq>,
    },
    /// `agent.mcp_reconnect` the app sends on its own for a `needs-auth` server, before it offers
    /// a sign-in.
    McpAuthCheck {
        agent: AgentId,
        server: String,
    },
    /// The servers' status once Claude Code tried the reconnect of `McpAuthCheck`.
    McpAuthChecked {
        agent: AgentId,
        server: String,
        details_seq: Option<Seq>,
    },
    /// `agent.mcp_sign_in` from a server's page, which shows how it goes.
    McpSignIn {
        agent: AgentId,
        server: String,
    },
    /// `agent.mcp_sign_in_callback`, with the browser's address for `server`.
    McpSignInCallback {
        agent: AgentId,
        server: String,
    },
    /// The servers' status while the app waits for `server` to connect after its sign-in.
    McpSignInStatus {
        agent: AgentId,
        server: String,
        details_seq: Option<Seq>,
    },
    Commands {
        agent: AgentId,
    },
    /// `agent.reload_skills` or `agent.reload_plugins`: a note says what the reload found.
    Reload {
        reload: Reload,
    },
    Terminals {
        agent: AgentId,
    },
    TerminalOpened {
        agent: AgentId,
    },
    /// `machine.terminal_open`, for `agent`'s docks. `folder` is the one the request named.
    MachineTerminalOpened {
        agent: AgentId,
        folder: Option<PathBuf>,
    },
    MachineTerminals,
    /// `terminal.close` on a terminal whose agent closed: another window may have closed it
    /// already, so a failure is only logged.
    LeftoverClose,
    TerminalScreen {
        agent: AgentId,
        terminal: TerminalId,
    },
    /// `search` is the search of the files git ignores that the user asked for, and `None` for
    /// the lookup the view runs itself.
    ReadFile {
        agent: AgentId,
        path: PathBuf,
        search: Option<IgnoredSearchRun>,
    },
    Git(GitPurpose),
    /// An image a message shows.
    ChatImage {
        agent: AgentId,
        key: ImageKey,
    },
    /// A file a server's page names, for its copy on this computer.
    PageCopy {
        copy: CopyId,
        path: String,
    },
    Sessions,
    /// `sessions.search`: its answer ends the search it names, if it is still the machine's.
    SessionSearch {
        search: SessionSearchId,
    },
    /// `sessions.search_cancel`: only a log tells its failure, since the search's own answer
    /// ends it anyway.
    SessionSearchCancel,
    /// `sessions.lookup` for the id the "Resume a session" tab's field holds.
    SessionLookup {
        session: SessionId,
    },
    /// `sessions.older`: the next sessions of a profile.
    OlderSessions(past_sessions::OlderPage),
    /// A folder for the "Open file" dialog.
    ListDir {
        agent: AgentId,
        folder: PathBuf,
    },
    /// `agent.speech_hints`, for dictation.
    SpeechHints {
        agent: AgentId,
    },
    /// The project's files for the "Open file" dialog's bare name.
    FindFiles {
        agent: AgentId,
        name: String,
    },
    /// A folder of the files pane's tree.
    TreeListing {
        agent: AgentId,
        folder: PathBuf,
    },
    /// Where the files the agent changed are now, for the files pane's "Changed".
    LocateFiles {
        agent: AgentId,
        paths: Vec<PathBuf>,
    },
    /// The project's files for the files pane's search.
    TreeSearch {
        agent: AgentId,
        name: String,
    },
    /// The folders under the new agent page's folder field.
    Folders {
        folder: PathBuf,
    },
    /// What Claude Code gives a new agent, for the new agent page.
    ClaudeDefaults {
        key: DefaultsKey,
        ask: AskId,
    },
    /// The models of a profile whose program lists them.
    Models {
        profile: ProfileId,
        ask: model_menu::AskId,
    },
    /// `profiles.sign_in`, whose answer holds the code to type.
    CodeSignIn {
        profile: ProfileId,
        ask: code_sign_in::AskId,
    },
    /// `agent.start` or `sessions.resume`: the new agent opens, in the project picked for it.
    Start {
        project: Option<ProjectKey>,
    },
    /// `sessions.resume` from the new agent page, as `Start`. When the exited agent that holds
    /// the session cannot resume because its folder is gone, that agent opens, and its bar offers
    /// to move it.
    ResumeSession {
        project: Option<ProjectKey>,
        session: SessionId,
        profile: ProfileId,
    },
    /// `agent.fork` or `agent.change_folder` from the page `form`.
    Relocate {
        form: FormId,
        action: RelocateAction,
    },
    /// `agent.conversation` for the page `form`.
    ConversationSize {
        form: FormId,
        place: SizeFor,
    },
    /// A step of a conversation's way to another machine.
    Transfer {
        run: RunId,
    },
    /// `agent.resume` from the exited agent's bar, for the agent in `folder`: a refusal shows in
    /// the bar.
    Resume {
        agent: AgentId,
        folder: PathBuf,
    },
    /// The draft comes back to the composer when the prompt fails.
    Prompt {
        agent: AgentId,
        draft: Draft,
        /// The message shown on its way, which a refusal takes away.
        sending: SendingId,
    },
    /// `agent.move`, whose positions the sidebar already shows. They go back when the move
    /// fails, unless an event changed them meanwhile.
    Move {
        shifts: Vec<Shift>,
    },
    /// `agent.close`, whose agent the app already took off. It comes back when the close fails,
    /// unless the daemon has no such agent.
    Close {
        entry: Box<AgentEntry>,
    },
    /// `sessions.resume` from the undo note: the agent opens, then goes back to its place.
    Reopen,
    /// `profiles.list`: whether each profile is signed in.
    Profiles,
    /// `profiles.add` from the "Add a profile" page, with the color and the letters picked there.
    ProfileAdded {
        color: ProfileColor,
        letters: ProfileLetters,
    },
    /// `profiles.change`: a rename or the environment choice.
    ProfileChanged,
    /// `profiles.change` that picks a model server for `profile`, or none. `pick` is its number.
    ModelServerPicked {
        profile: ProfileId,
        pick: u32,
    },
    /// `model_servers.list`.
    ModelServers,
    /// `model_servers.add`, from the "Add a model server" page.
    ModelServerAdded,
    ModelServerChanged,
    /// `agent.cancel_queued` of a message to edit: `draft` holds it, for the composer.
    TakeBack {
        agent: AgentId,
        prompt: PromptId,
        draft: Draft,
    },
    /// `profiles.refresh_usage` of `profile`: its answer ends the refresh, or says why it failed.
    UsageRefresh {
        profile: ProfileId,
    },
    /// `profiles.add` or `profiles.change` from the "Copy profiles" page: the profile `name`
    /// of the machine `from`, with its color there and the letters chosen for it, if any.
    ProfileCopied {
        from: MachineId,
        name: String,
        color: ProfileColor,
        letters: ProfileLetters,
    },
    /// `daemon.set_claude_command` from the Machines page. A request that did not reach the
    /// daemon goes again at its next connection.
    ClaudeCommand {
        command: Option<String>,
        /// `MachineState::claude_command_change` when the app sent it.
        change: u32,
    },
    /// The sign-in card's "Send the message again", which it offers again when the prompt fails.
    SendAgain {
        agent: AgentId,
        turn_end: ItemId,
    },
    /// `agent.schedule_prompt` from the "Send later" menu: the draft comes back to the composer
    /// when it fails.
    Schedule {
        agent: AgentId,
        draft: Draft,
    },
    /// `agent.cancel_scheduled` of a message to edit: it comes back to the composer.
    EditScheduled {
        agent: AgentId,
        prompt: ScheduledPromptId,
    },
    /// `tasks.list`.
    Tasks,
    /// `machine.harnesses`.
    Harnesses,
    /// `machine.update_harness`: only a failure shows, since a message tells how the update goes.
    HarnessUpdate,
    /// `agent.restart` from the machine's page.
    Restart {
        agent: AgentId,
    },
    /// `tasks.save` from the task page, which closes once the daemon kept the task.
    TaskSaved {
        then: tasks::AfterSave,
        tab: tasks::TaskTab,
    },
    /// Run now, Pause, Resume or Delete in the "Scheduled" list: its buttons take clicks again
    /// once it answers, and only a failure shows.
    TaskAction {
        task: tasks::TaskKey,
    },
    /// `tasks.images` for the task the page opened.
    TaskImages {
        task: tasks::TaskKey,
    },
    /// Another request about a message to send later, or a waiting message: its button takes
    /// clicks again once it answers, and only a failure shows.
    Pending {
        pending: send_later::Pending,
    },
}

/// An agent's position before and after a move the daemon has not answered yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shift {
    pub agent: AgentId,
    pub from: Position,
    pub to: Position,
}

impl Outgoing {
    /// A request about `agent` whose answer only shows when it fails. It goes to the agent's
    /// machine.
    pub fn action(agent: AgentId, request: Request) -> Self {
        Self {
            request,
            purpose: Purpose::Action,
            to: MachineId::of(agent),
        }
    }

    /// The machine the request goes to: its agent's, else its terminal's, else `to`.
    pub fn machine(&mut self) -> MachineId {
        if let Some(agent) = self.request.agent_mut() {
            return MachineId::of(*agent);
        }
        let to = self.to;
        self.request
            .terminal_mut()
            .map_or(to, |terminal| MachineId::of_terminal(*terminal))
    }
}

/// What follows a change of the state: the open files go into the preferences, and the requests
/// the change returns join the ones the open views now need. An answer already on its way drops.
pub fn follow_up(state: &mut AppState, mut requests: Vec<Outgoing>) -> Vec<Outgoing> {
    saved_files::save(state);
    requests.extend(needed_requests(state));
    keep_first_answers(state, &mut requests);
    requests
}

/// Drops an answer to a card whose answer is on its way, as a second Enter before the daemon's
/// update sends, and marks the others as sent.
pub fn keep_first_answers(state: &mut AppState, requests: &mut Vec<Outgoing>) {
    requests.retain(|outgoing| {
        let Purpose::Answer { agent, pending } = &outgoing.purpose else {
            return true;
        };
        let Some(entry) = state.agents.get_mut(agent) else {
            return true;
        };
        let Entry::Vacant(unsent) = entry.answers_sent.entry(pending.clone()) else {
            return false;
        };
        let declines = matches!(
            &outgoing.request,
            Request::AgentAnswer(params) if params.answer == Answer::Decline
        );
        unsent.insert(if declines {
            SentAnswer::Decline
        } else {
            SentAnswer::Answer
        });
        entry.answers_refused.remove(pending);
        true
    });
}

/// The requests the open views need and that are not on their way yet: the selected agent's
/// history, details and open file, the files the pop-out windows show, and the past sessions and
/// the folder field's list while the new agent page is open.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    requests.extend(mcp_reconnect::status_requests(state));
    requests.extend(mcp_auth_check::needed_requests(state));
    requests.extend(transfer::needed_requests(state));
    requests.extend(relocate::size_requests(state));
    requests.extend(terminals::needed_requests(state));
    if state.ui.shown.terminals == TerminalsShown::InDocks {
        requests.extend(machine_terminals::needed_requests(state));
    }
    requests.extend(claude_command::needed_requests(state));
    requests.extend(claude_defaults::needed_requests(state));
    requests.extend(model_menu::needed_requests(state));
    requests.extend(tasks::needed_requests(state));
    requests.extend(model_servers::needed_requests(state));
    requests.extend(harnesses::needed_requests(state));
    requests.extend(past_sessions::needed_requests(state));
    if let Some(reopening) = &state.ui.reopening {
        let back = state
            .agents
            .values()
            .find(|entry| {
                MachineId::of(entry.id()) == reopening.machine
                    && entry.summary.profile == reopening.profile
                    && app_state::own_session(&entry.summary) == Some(&reopening.session)
            })
            .map(AgentEntry::id);
        if let Some(agent) = back {
            let before = reopening.before;
            let project = reopening.project.clone();
            state.ui.reopening = None;
            if let Some(project) = project {
                projects::move_agent(state, agent, &project);
            }
            requests.extend(actions::move_agent(state, agent, before));
        }
    }
    let answering: Vec<MachineId> = state
        .machines
        .all()
        .filter(|(_, known)| known.is_connected())
        .map(|(machine, _)| machine)
        .collect();
    for machine in answering {
        requests.extend(profiles::list_request(state, machine));
    }
    let form_machine = state.ui.pages.new_agent().map(|form| form.machine);
    if let Some(machine) = form_machine
        && let Some(known) = state.machines.get_mut(machine)
        && known.is_connected()
        && known.sessions == Loadable::NotRequested
    {
        known.sessions = Loadable::Loading;
        requests.push(Outgoing {
            request: Request::SessionsList,
            purpose: Purpose::Sessions,
            to: machine,
        });
    }
    let connected = |state: &AppState, machine| {
        state
            .machines
            .get(machine)
            .is_some_and(MachineState::is_connected)
    };
    let answering: Vec<MachineId> = state
        .machines
        .all()
        .map(|(machine, _)| machine)
        .filter(|&machine| connected(state, machine))
        .collect();
    for (_, field) in state.ui.folder_fields() {
        if answering.contains(&field.machine)
            && let Some(list) = field.folders
            && list.listing == Loadable::NotRequested
        {
            list.listing = Loadable::Loading;
            let folder = list.folder.clone();
            requests.push(Outgoing {
                request: Request::FoldersList(FoldersListParams {
                    path: folder.clone(),
                }),
                purpose: Purpose::Folders { folder },
                to: field.machine,
            });
        }
    }
    let open_file_agent = match &state.ui.dialog {
        Some(Dialog::OpenFile(view)) => Some(view.agent),
        _ => None,
    };
    if open_file_agent.is_some_and(|agent| state.reaches_agent(agent))
        && let Some(Dialog::OpenFile(view)) = &mut state.ui.dialog
    {
        open_file_requests(view, &mut requests);
    }
    requests.extend(chat_reveal::requests(state));
    match state.ui.shown.git {
        GitShown::Everything => requests.extend(git::card_requests(state)),
        GitShown::Checkouts(agent) if state.reaches_agent(agent) => {
            requests.extend(git::status_request(state, agent));
        }
        GitShown::Checkouts(_) | GitShown::None => {}
    }
    // A pop-out window shows its agent's file whatever agent the main window shows.
    let windowed = state.ui.popout_agents();
    for agent in windowed {
        if state.ui.selected != Some(agent) && state.reaches_agent(agent) {
            requests.extend(window_requests(state, agent));
        }
    }
    requests.extend(speech_hints::needed_requests(state));
    let Some(agent) = state
        .ui
        .selected
        .filter(|agent| state.reaches_agent(*agent))
    else {
        return requests;
    };
    let files_pane_open = file_tree::pane_open(state, agent);
    let cleared = file_tree::cleared(state, agent).cloned();
    let open_files = if state.ui.shown.files {
        state.ui.shown_files(agent)
    } else {
        state.ui.window_files(agent)
    };
    let Some(entry) = state.agents.get_mut(&agent) else {
        return requests;
    };
    if entry.transcript.history() == &HistoryState::NotLoaded {
        entry.transcript.set_history(HistoryState::Loading);
        requests.push(history_request(agent, None));
    }
    details_request(entry, agent, &mut requests);
    read_requests(entry, agent, open_files, &mut requests);
    if files_pane_open {
        tree_requests(entry, agent, cleared.as_ref(), &mut requests);
        locate_request(entry, agent, &mut requests);
    }
    chat_images::requests(entry, agent, &mut requests);
    if state.ui.shown.git == GitShown::Everything {
        requests.extend(git::requests(state, agent));
    }
    requests
}

/// The requests the pop-out windows of `agent`, which the main window does not show, need: its
/// details, the files the windows show, the images of their previews, and their git.
fn window_requests(state: &mut AppState, agent: AgentId) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    let shown = state.ui.window_files(agent);
    let Some(entry) = state.agents.get_mut(&agent) else {
        return requests;
    };
    details_request(entry, agent, &mut requests);
    read_requests(entry, agent, shown, &mut requests);
    chat_images::requests(entry, agent, &mut requests);
    requests.extend(git::requests(state, agent));
    requests
}

/// The agent's details, when not asked for yet.
fn details_request(entry: &mut AgentEntry, agent: AgentId, requests: &mut Vec<Outgoing>) {
    if entry.details == Loadable::NotRequested {
        entry.details = Loadable::Loading;
        requests.push(Outgoing {
            request: Request::AgentDetails(AgentParams { agent }),
            purpose: Purpose::Details { agent },
            to: MachineId::of(agent),
        });
    }
}

/// The texts of `shown`, when not asked for yet or when a read again is due.
fn read_requests(
    entry: &mut AgentEntry,
    agent: AgentId,
    shown: Vec<PathBuf>,
    requests: &mut Vec<Outgoing>,
) {
    for path in shown {
        // The path of a file the agent changed names that file: when it is gone, the daemon
        // looks only where the agent may have moved it, not for every file of its name.
        let origin = if entry.has_changed(&path) {
            PathOrigin::Changed
        } else {
            PathOrigin::Text
        };
        let text = entry.files.entry(path.clone()).or_default();
        let freshness = entry.file_freshness.entry(path.clone()).or_default();
        // A read sent before the details came looked the path up by name. When it found no file
        // there, its answer lists files that are not the one the agent changed: ask again.
        let by_name = matches!(
            text,
            Loadable::Loaded(
                FileRead::Choices(_)
                    | FileRead::IgnoredChoices { .. }
                    | FileRead::Missing(_)
                    | FileRead::NotFound(_)
            )
        );
        if origin == PathOrigin::Changed && freshness.origin == PathOrigin::Text && by_name {
            *text = Loadable::NotRequested;
        }
        let first = *text == Loadable::NotRequested;
        // A read again keeps the text on screen until the new one arrives.
        let again = matches!(text, Loadable::Loaded(_)) && freshness.reread == Reread::Wanted;
        if first {
            *text = Loadable::Loading;
        }
        if again {
            freshness.reread = Reread::Reading { again: false };
        }
        if first || again {
            freshness.origin = origin;
            requests.push(Outgoing {
                request: Request::AgentReadFile(ReadFileParams {
                    agent,
                    path: path.clone(),
                    ignored: IgnoredSearch::Quick,
                    origin,
                }),
                purpose: Purpose::ReadFile {
                    agent,
                    path,
                    search: None,
                },
                to: MachineId::of(agent),
            });
        }
    }
}

/// The files pane's listings and search, when not asked for yet or when a listing is stale. The
/// folders of "Also worked in" are also listed while closed, to tell whether they still exist
/// (`file_tree::roots_to_check`).
fn tree_requests(
    entry: &mut AgentEntry,
    agent: AgentId,
    cleared: Option<&ClearedFolders>,
    requests: &mut Vec<Outgoing>,
) {
    let footprint = file_tree::footprint(entry, cleared);
    let folder = &entry.summary.folder;
    let mut folders: Vec<(PathBuf, bool)> =
        file_tree::shown_folders(&entry.tree, folder, &footprint)
            .into_iter()
            .map(|shown| (shown, false))
            .collect();
    for root in file_tree::roots_to_check(&entry.tree, folder, &footprint) {
        match folders.iter_mut().find(|(shown, _)| *shown == root) {
            Some((_, check)) => *check = true,
            None => folders.push((root, true)),
        }
    }
    for (folder, check) in folders {
        let listing = entry.tree.listings.entry(folder.clone()).or_default();
        let first = listing.entries == Loadable::NotRequested;
        if listing.reading || !(first || listing.stale || check) {
            continue;
        }
        listing.stale = false;
        listing.reading = true;
        if first {
            listing.entries = Loadable::Loading;
        }
        requests.push(Outgoing {
            request: Request::AgentListDir(ListDirParams {
                agent,
                path: folder.clone(),
            }),
            purpose: Purpose::TreeListing { agent, folder },
            to: MachineId::of(agent),
        });
    }
    if let Some(search) = &mut entry.tree.search
        && search.found == Loadable::NotRequested
    {
        search.found = Loadable::Loading;
        let name = search.name.clone();
        requests.push(Outgoing {
            request: Request::AgentFindFiles(FindFilesParams {
                agent,
                name: name.clone(),
            }),
            purpose: Purpose::TreeSearch { agent, name },
            to: MachineId::of(agent),
        });
    }
}

/// Where the files the agent changed are now, while "Changed" shows: when they differ from those
/// asked last, or a step or a refresh may have moved them. An older daemon is not asked again.
fn locate_request(entry: &mut AgentEntry, agent: AgentId, requests: &mut Vec<Outgoing>) {
    if entry.tree.filter != TreeFilter::Changed || entry.tree.search.is_some() {
        return;
    }
    let paths: Vec<PathBuf> = entry
        .details
        .loaded()
        .into_iter()
        .flat_map(|details| details.changed_files.iter())
        .map(|file| file.path.clone())
        .take(MAX_LOCATED_FILES)
        .collect();
    let locations = &mut entry.tree.locations;
    if locations.unsupported || locations.reading || paths.is_empty() {
        return;
    }
    if paths == locations.asked && !locations.stale {
        return;
    }
    locations.asked.clone_from(&paths);
    locations.stale = false;
    locations.reading = true;
    requests.push(Outgoing {
        request: Request::AgentLocateFiles(LocateFilesParams {
            agent,
            paths: paths.clone(),
        }),
        purpose: Purpose::LocateFiles { agent, paths },
        to: MachineId::of(agent),
    });
}

/// The "Open file" dialog's folder and search, when not asked for yet.
fn open_file_requests(view: &mut OpenFileView, requests: &mut Vec<Outgoing>) {
    let agent = view.agent;
    if view.listing == Loadable::NotRequested {
        view.listing = Loadable::Loading;
        let folder = view.folder.clone();
        requests.push(Outgoing {
            request: Request::AgentListDir(ListDirParams {
                agent,
                path: folder.clone(),
            }),
            purpose: Purpose::ListDir { agent, folder },
            to: MachineId::of(agent),
        });
    }
    if let Some(search) = &mut view.search
        && search.found == Loadable::NotRequested
    {
        search.found = Loadable::Loading;
        let name = search.name.clone();
        requests.push(Outgoing {
            request: Request::AgentFindFiles(FindFilesParams {
                agent,
                name: name.clone(),
            }),
            purpose: Purpose::FindFiles { agent, name },
            to: MachineId::of(agent),
        });
    }
}

/// The page of items before `before`, or the latest page.
pub fn history_request(agent: AgentId, before: Option<ItemId>) -> Outgoing {
    Outgoing {
        request: Request::AgentHistory(HistoryParams {
            agent,
            before,
            limit: HISTORY_PAGE,
        }),
        purpose: Purpose::History {
            agent,
            older: before.is_some(),
        },
        to: MachineId::of(agent),
    }
}

pub fn apply_response(
    state: &mut AppState,
    drafts: &mut Drafts,
    method: Method,
    purpose: Purpose,
    result: Result<ResponseBody, RequestError>,
    machine: MachineId,
) {
    // The machine was removed while the request was on its way.
    if state.machines.get(machine).is_none() {
        return;
    }
    let result = match result {
        Ok(body) => Ok(body),
        Err(error) => Err(Failure::from_request(&error, method)),
    };
    match purpose {
        Purpose::TerminalKeys => {}
        Purpose::LeftoverClose => {
            if let Err(failure) = result {
                tracing::debug!(
                    "closing a terminal whose agent closed failed: {}",
                    failure.message
                );
            }
        }
        Purpose::Action => {
            if let Err(failure) = result {
                state
                    .ui
                    .report(format!("{method} failed: {}", failure.message));
            }
        }
        Purpose::Resume { agent, folder } => match result {
            Ok(_) => {}
            // It says nothing about the agent: the bar offers Resume again.
            Err(failure) if failure.transient => {
                resume::not_sent(state, agent);
                state
                    .ui
                    .report(format!("{method} failed: {}", failure.message));
            }
            Err(failure) => {
                let folder_state = if failure.not_found {
                    FolderState::Gone
                } else {
                    FolderState::Unknown
                };
                let refusal = Refusal {
                    reason: failure.message,
                    folder_state,
                };
                resume::refused(state, agent, folder, refusal);
            }
        },
        Purpose::Answer { agent, pending } => {
            if let Err(failure) = result {
                if let Some(entry) = state.agents.get_mut(&agent) {
                    entry.answers_sent.remove(&pending);
                    if failure.refused && entry.transcript.waiting_question(&pending).is_some() {
                        entry.answers_refused.insert(pending, failure.message);
                        return;
                    }
                }
                state
                    .ui
                    .report(format!("{method} failed: {}", failure.message));
            }
        }
        Purpose::History { agent, older } => {
            let Some(entry) = state.agents.get_mut(&agent) else {
                return;
            };
            match result {
                Ok(ResponseBody::History(page)) => entry.transcript.merge_page(page),
                other => {
                    let failure = Failure::from_result(other);
                    let history = match (older, failure.transient) {
                        (true, _) => HistoryState::OlderFailed(failure.message),
                        (false, true) => HistoryState::NotLoaded,
                        (false, false) => HistoryState::Failed(failure.message),
                    };
                    entry.transcript.set_history(history);
                }
            }
        }
        Purpose::Details { agent } => {
            let Some(entry) = state.agents.get_mut(&agent) else {
                return;
            };
            match result {
                Ok(ResponseBody::Details { details, last_seq }) => {
                    details_updates::answered(entry, *details, last_seq);
                }
                other => {
                    details_updates::failed(entry, Failure::from_result(other).into_loadable());
                    sending::details_loaded(entry);
                }
            }
            sending::waiting_changed(entry);
        }
        Purpose::ContextUsage { agent, details_seq } => {
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.context_loading = false;
            }
            match result {
                Ok(ResponseBody::ContextUsage(context)) => {
                    if let Some(details) = details_unchanged_since(state, agent, details_seq) {
                        details.context = Some(context);
                    }
                }
                other => report(state, method, other),
            }
        }
        Purpose::McpStatus { agent, details_seq } => match result {
            Ok(ResponseBody::McpServers { servers }) => {
                if let Some(details) = details_unchanged_since(state, agent, details_seq) {
                    details.mcp_servers = servers;
                }
            }
            other => report(state, method, other),
        },
        Purpose::McpReconnect { agent, server } => {
            let refusal = result.err().map(|failure| failure.message);
            mcp_reconnect::answered(state, agent, &server, refusal);
        }
        Purpose::McpReconnected {
            agent,
            server,
            details_seq,
        } => match result {
            Ok(ResponseBody::McpServers { servers }) => {
                mcp_reconnect::checked(state, agent, &server, Ok(&servers), Instant::now());
                if let Some(details) = details_unchanged_since(state, agent, details_seq) {
                    details.mcp_servers = servers;
                }
            }
            Ok(_) => {
                let unexpected = format!("{method} gave an unexpected answer.");
                mcp_reconnect::checked(state, agent, &server, Err(unexpected), Instant::now());
            }
            Err(failure) => {
                mcp_reconnect::checked(state, agent, &server, Err(failure.message), Instant::now());
            }
        },
        Purpose::McpAuthCheck { agent, server } => match result {
            Err(failure) if failure.transient => {
                mcp_auth_check::interrupted(state, agent, &server);
            }
            Ok(_) | Err(_) => mcp_auth_check::answered(state, agent, &server),
        },
        Purpose::McpAuthChecked {
            agent,
            server,
            details_seq,
        } => match result {
            Err(failure) if failure.transient => {
                mcp_auth_check::interrupted(state, agent, &server);
            }
            result => {
                mcp_auth_check::checked(state, agent, &server);
                if let Ok(ResponseBody::McpServers { servers }) = result
                    && let Some(details) = details_unchanged_since(state, agent, details_seq)
                {
                    details.mcp_servers = servers;
                }
            }
        },
        Purpose::McpSignIn { agent, server } => {
            let answer = match result {
                Ok(ResponseBody::McpSignIn(sign_in)) => Ok(sign_in),
                Ok(_) => Err(format!("{method} gave an unexpected answer.")),
                Err(failure) if failure.unknown_method => Err(
                    "This machine's daemon is older than the app: update it to sign in from here."
                        .to_owned(),
                ),
                Err(failure) => Err(failure.message),
            };
            mcp_sign_in::started(state, agent, &server, answer, Instant::now());
        }
        Purpose::McpSignInCallback { agent, server } => {
            let answer = match result {
                Ok(_) => CallbackAnswer::Taken,
                Err(failure) if failure.transient && failure.unanswered => {
                    CallbackAnswer::Unanswered
                }
                Err(failure) if failure.transient => CallbackAnswer::NotSent,
                Err(failure) => CallbackAnswer::Refused(failure.message),
            };
            mcp_sign_in::callback_answered(state, agent, &server, answer, Instant::now());
        }
        Purpose::McpSignInStatus {
            agent,
            server,
            details_seq,
        } => match result {
            Ok(ResponseBody::McpServers { servers }) => {
                mcp_sign_in::polled(state, agent, &server, Ok(&servers), Instant::now());
                if let Some(details) = details_unchanged_since(state, agent, details_seq) {
                    details.mcp_servers = servers;
                }
            }
            Ok(_) => {
                let unexpected = format!("{method} gave an unexpected answer.");
                mcp_sign_in::polled(state, agent, &server, Err(unexpected), Instant::now());
            }
            Err(failure) => {
                mcp_sign_in::polled(state, agent, &server, Err(failure.message), Instant::now());
            }
        },
        Purpose::Terminals { agent } => match result {
            Ok(ResponseBody::Terminals {
                terminals: listed,
                shells,
            }) => {
                terminals::listed(state, agent, Some(listed), shells);
            }
            Err(failure) if failure.transient => terminals::listing_lost(state, agent),
            other => {
                terminals::listed(state, agent, None, Vec::new());
                report(state, method, other);
            }
        },
        Purpose::MachineTerminalOpened { agent, folder } => match result {
            Ok(ResponseBody::TerminalOpened { terminal }) => {
                machine_terminals::opened(state, agent, folder, Some(terminal));
            }
            other => {
                machine_terminals::opened(state, agent, folder, None);
                report(state, method, other);
            }
        },
        Purpose::MachineTerminals => match result {
            Ok(ResponseBody::MachineTerminals {
                terminals: listed,
                shells,
                home,
            }) => machine_terminals::listed(state, machine, listed, shells, home),
            Err(failure) if failure.transient => machine_terminals::listing_lost(state, machine),
            other => {
                machine_terminals::listing_failed(state, machine);
                report(state, method, other);
            }
        },
        Purpose::TerminalOpened { agent } => match result {
            Ok(ResponseBody::TerminalOpened { terminal }) => {
                terminals::opened(state, agent, Some(terminal));
            }
            other => {
                terminals::opened(state, agent, None);
                report(state, method, other);
            }
        },
        Purpose::TerminalScreen { agent, terminal } => match result {
            Ok(ResponseBody::TerminalScreen {
                offset,
                data,
                sizes,
                tells_sizes,
            }) => terminals::screen(
                state,
                terminals::Screen {
                    agent,
                    terminal,
                    offset,
                    data,
                    sizes,
                    tells_sizes,
                    fresh: false,
                },
            ),
            other => report(state, method, other),
        },
        Purpose::Commands { agent } => {
            if let Some(entry) = state.agents.get_mut(&agent) {
                entry.commands_requested = false;
            }
            match result {
                Ok(ResponseBody::Commands { commands }) => {
                    actions::commands_arrived(state, drafts, agent, commands);
                }
                other => report(state, method, other),
            }
        }
        Purpose::Reload { reload } => {
            let answer = result.as_ref().map_err(|failure| failure.message.as_str());
            reload::answered(state, reload, answer);
        }
        Purpose::ChatImage { agent, key } => {
            let answer = match result {
                Ok(ResponseBody::Image { image, .. }) => Ok(image),
                Ok(ResponseBody::File { .. } | ResponseBody::Pdf { .. }) => {
                    Err("This file is not an image.".to_owned())
                }
                Ok(ResponseBody::FileMatches { .. } | ResponseBody::IgnoredFileMatches { .. }) => {
                    Err("Several files have this name: give its full path.".to_owned())
                }
                Ok(ResponseBody::FileNotFound { .. }) => Err("No file has this name.".to_owned()),
                Ok(_) => Err(format!("{method} gave an unexpected answer.")),
                Err(failure) => Err(failure.message),
            };
            chat_images::answered(state, agent, &key, answer);
        }
        Purpose::PageCopy { copy, path } => {
            page_copy::answered(state, copy, &path, result.ok());
        }
        Purpose::ReadFile {
            agent,
            path,
            search,
        } => {
            // A search the user stopped, or that the view no longer waits for, is not shown.
            if let Some(run) = search
                && !actions::waits_for_search(state, agent, &path, run)
            {
                return;
            }
            let now = Timestamp::from_system_time(SystemTime::now());
            let read = match result {
                Ok(ResponseBody::File {
                    path: found,
                    text,
                    edits,
                    ignored,
                }) => {
                    let found = found.unwrap_or_else(|| path.clone());
                    // A daemon that predates the edits leaves the ones of the loaded messages.
                    let edits = edits.unwrap_or_else(|| loaded_edits(state, agent, &found));
                    let read = FileRead::Text { text, edits };
                    let among = FoundAmong::of(ignored);
                    actions::show_read_file(state, agent, &path, &found, read, now, among);
                    return;
                }
                Ok(ResponseBody::Image {
                    path: found,
                    image,
                    ignored,
                }) => {
                    let read = FileRead::Image(image);
                    let among = FoundAmong::of(ignored);
                    actions::show_read_file(state, agent, &path, &found, read, now, among);
                    return;
                }
                Ok(ResponseBody::Pdf {
                    path: found,
                    data,
                    ignored,
                }) => match data.decode() {
                    Ok(bytes) => {
                        let read = FileRead::Pdf(bytes.into());
                        let among = FoundAmong::of(ignored);
                        actions::show_read_file(state, agent, &path, &found, read, now, among);
                        return;
                    }
                    Err(_) => Loadable::Failed(format!("{method} sent a PDF that is not base64")),
                },
                Ok(ResponseBody::FileMatches { matches }) => {
                    Loadable::Loaded(FileRead::Choices(matches))
                }
                Ok(ResponseBody::IgnoredFileMatches { matches, cut_short }) => {
                    Loadable::Loaded(FileRead::IgnoredChoices { matches, cut_short })
                }
                Ok(ResponseBody::FileNotFound { ignored }) => {
                    if search.is_some() && actions::looks_again(state, agent, &path) {
                        Loadable::NotRequested
                    } else {
                        Loadable::Loaded(FileRead::NotFound(NotFound::new(ignored)))
                    }
                }
                Err(failure) if failure.not_found => {
                    Loadable::Loaded(FileRead::Missing(failure.message))
                }
                other => {
                    let failure = Failure::from_result(other);
                    if search.is_some() {
                        actions::search_failed(state, agent, &path, &failure.message);
                        return;
                    }
                    if reread_failed(state, agent, &path, &failure) {
                        return;
                    }
                    failure.into_loadable()
                }
            };
            // A file the view no longer shows is not kept.
            let Some(entry) = state.agents.get_mut(&agent) else {
                return;
            };
            if let Some(held) = entry.files.get_mut(&path) {
                *held = read;
                entry.file_freshness.entry(path).or_default().reread = Reread::Idle;
            }
        }
        Purpose::Profiles => match result {
            Err(failure) if failure.transient => {
                if let Some(known) = state.machines.get_mut(machine) {
                    known.sign_ins.checking = false;
                }
            }
            other => profiles::listed(state, machine, other.map_err(|failure| failure.message)),
        },
        Purpose::ProfileAdded { color, letters } => {
            profiles::added(
                state,
                machine,
                color,
                &letters,
                result.map_err(|failure| failure.message),
            );
        }
        Purpose::ProfileChanged => {
            profiles::changed(state, machine, result.map_err(|failure| failure.message));
        }
        Purpose::ModelServerPicked { profile, pick } => {
            let result = result.map_err(|failure| failure.message);
            model_servers::pick_answered(state, machine, profile, pick, result);
        }
        Purpose::UsageRefresh { profile } => {
            let outcome = match result {
                Ok(_) => Ok(()),
                Err(failure) if failure.unknown_method => {
                    Err("the daemon needs an update to refresh a plan".to_owned())
                }
                Err(failure) => Err(failure.message),
            };
            profile_usage::refreshed(state, machine, profile, outcome);
        }
        Purpose::ProfileCopied {
            from,
            name,
            color,
            letters,
        } => {
            let result = result.map_err(|failure| failure.message);
            profile_copy::copied(state, machine, from, &name, color, &letters, result);
        }
        Purpose::ClaudeCommand { command, change } => {
            let answer = match result {
                Ok(_) => claude_command::Answer::Done,
                Err(failure) if failure.unknown_method => claude_command::Answer::OlderDaemon,
                Err(failure) if failure.transient => claude_command::Answer::Lost,
                Err(failure) => claude_command::Answer::Refused(failure.message),
            };
            claude_command::answered(state, machine, command, change, answer);
        }
        Purpose::SendAgain { agent, turn_end } => {
            if let Err(failure) = result {
                profiles::send_again_failed(state, agent, turn_end, &failure.message);
            }
        }
        Purpose::Schedule { agent, draft } => {
            send_later::answered(state, send_later::Pending::Schedule(agent));
            if let Err(failure) = result {
                sending::restore_draft(drafts, agent, draft);
                let message = send_later_failure(&failure, "The message was not scheduled");
                state.ui.report(message);
            }
        }
        Purpose::EditScheduled { agent, prompt } => {
            send_later::answered(state, send_later::Pending::Scheduled { agent, prompt });
            match result {
                Ok(ResponseBody::CancelledPrompt { prompt }) => {
                    send_later::edited(drafts, agent, prompt)
                }
                Ok(other) => report(state, method, Ok(other)),
                Err(failure) => {
                    let message = send_later_failure(&failure, "The message did not come back");
                    state.ui.report(message);
                }
            }
        }
        Purpose::Pending { pending } => {
            send_later::answered(state, pending);
            if let Err(failure) = result {
                let what = format!("{method} failed");
                let message = match pending {
                    send_later::Pending::Queued { .. } | send_later::Pending::Task(_) => {
                        format!("{what}: {}", failure.message)
                    }
                    send_later::Pending::Schedule(_) | send_later::Pending::Scheduled { .. } => {
                        send_later_failure(&failure, &what)
                    }
                };
                state.ui.report(message);
            }
        }
        Purpose::Tasks => {
            let answer = match result {
                Ok(ResponseBody::Tasks { tasks: listed }) => tasks::ListAnswer::Tasks(listed),
                Err(failure) if failure.unknown_method => tasks::ListAnswer::OlderDaemon,
                Err(failure) if failure.transient => tasks::ListAnswer::Lost,
                other => tasks::ListAnswer::Failed(Failure::from_result(other).message),
            };
            tasks::listed(state, machine, answer);
        }
        Purpose::ModelServers => {
            let answer = match result {
                Ok(ResponseBody::ModelServers { servers }) => {
                    model_servers::ListAnswer::Servers(servers)
                }
                Err(failure) if failure.unknown_method => model_servers::ListAnswer::OlderDaemon,
                Err(failure) if failure.transient => model_servers::ListAnswer::Lost,
                other => model_servers::ListAnswer::Failed(Failure::from_result(other).message),
            };
            model_servers::listed(state, machine, answer);
        }
        Purpose::ModelServerAdded => {
            let result = result.map_err(|failure| failure.message);
            model_servers::added(state, machine, result);
        }
        Purpose::ModelServerChanged => {
            let result = result.map_err(|failure| failure.message);
            model_servers::change_answered(state, machine, result);
        }
        Purpose::TakeBack {
            agent,
            prompt,
            draft,
        } => {
            send_later::answered(state, send_later::Pending::Queued { agent, prompt });
            let answer = match result {
                Ok(_) => model_servers::TakeBackAnswer::Cancelled,
                Err(failure) if failure.unanswered => model_servers::TakeBackAnswer::Unknown,
                Err(failure) => model_servers::TakeBackAnswer::Refused(failure.message),
            };
            model_servers::taken_back(state, drafts, agent, draft, answer);
        }
        Purpose::Harnesses => {
            let answer = match result {
                Ok(ResponseBody::Harnesses { harnesses }) => {
                    harnesses::ListAnswer::Listed(harnesses)
                }
                Err(failure) if failure.unknown_method => harnesses::ListAnswer::OlderDaemon,
                Err(failure) if failure.transient => harnesses::ListAnswer::Lost,
                other => harnesses::ListAnswer::Failed(Failure::from_result(other).message),
            };
            harnesses::listed(state, machine, answer);
        }
        Purpose::HarnessUpdate => {
            if let Err(failure) = result {
                let reason = (!failure.transient).then_some(failure.message);
                harnesses::update_refused(state, machine, reason);
            }
        }
        Purpose::Restart { agent } => {
            // The daemon goes on with a restart whose answer the connection lost, and an agent
            // closed meanwhile needs none.
            let refusal = result
                .err()
                .filter(|failure| !failure.transient && !failure.not_found)
                .map(|failure| failure.message);
            harnesses::restarted(state, machine, agent, refusal);
        }
        Purpose::TaskSaved { then, tab } => {
            let answer = match result {
                Ok(ResponseBody::Task(task)) => tasks::SaveAnswer::Saved(task.id),
                Err(failure) if failure.unknown_method => tasks::SaveAnswer::OlderDaemon,
                other => tasks::SaveAnswer::Refused(Failure::from_result(other).message),
            };
            tasks::saved(state, machine, tab, then, answer);
        }
        Purpose::TaskImages { task } => {
            let answer = match result {
                Ok(ResponseBody::TaskImages { images }) => tasks::ImagesAnswer::Images(images),
                Err(failure) if failure.transient => tasks::ImagesAnswer::Lost,
                other => tasks::ImagesAnswer::Failed(Failure::from_result(other).message),
            };
            tasks::images_answered(state, drafts, task, answer);
        }
        Purpose::TaskAction { task } => {
            let failure = result
                .err()
                .map(|failure| format!("{method} failed: {}", failure.message));
            tasks::action_answered(state, task, failure);
        }
        Purpose::ClaudeDefaults { key, ask } => {
            let answer = match result {
                Ok(ResponseBody::ClaudeDefaults(defaults)) => {
                    claude_defaults::Answer::Known(defaults)
                }
                Err(failure) if failure.transient => claude_defaults::Answer::Lost,
                other => claude_defaults::Answer::Failed(Failure::from_result(other).message),
            };
            claude_defaults::answered(state, machine, key, ask, answer);
        }
        Purpose::CodeSignIn { profile, ask } => {
            let answer = match result {
                Ok(ResponseBody::CodeSignIn { url, code }) => Ok(SignInCode { url, code }),
                other => Err(Failure::from_result(other).message),
            };
            code_sign_in::answered(state, machine, profile, ask, answer);
        }
        Purpose::Models { profile, ask } => {
            let answer = match result {
                Ok(ResponseBody::Models(models)) => model_menu::Answer::Known(models),
                Err(failure) if failure.transient => model_menu::Answer::Lost,
                other => model_menu::Answer::Failed(Failure::from_result(other).message),
            };
            model_menu::answered(state, machine, profile, ask, answer);
        }
        Purpose::Sessions => {
            if let Some(known) = state.machines.get_mut(machine) {
                known.sessions = match result {
                    Ok(ResponseBody::Sessions { sessions, totals }) => {
                        past_sessions::listed(known, totals);
                        Loadable::Loaded(sessions)
                    }
                    other => Failure::from_result(other).into_loadable(),
                };
            }
        }
        Purpose::SessionSearch { search } => {
            let answer = match result {
                Ok(ResponseBody::SessionSearchEnded(end)) => {
                    past_sessions::SearchAnswer::Ended(end)
                }
                Err(failure) if failure.unknown_method => past_sessions::SearchAnswer::OlderDaemon,
                Err(failure) if failure.transient => past_sessions::SearchAnswer::Lost,
                other => past_sessions::SearchAnswer::Failed(Failure::from_result(other).message),
            };
            past_sessions::search_answered(state, machine, search, answer);
        }
        Purpose::SessionSearchCancel => {
            if let Err(failure) = result {
                tracing::debug!(
                    "cancelling a search of the sessions failed: {}",
                    failure.message
                );
            }
        }
        Purpose::SessionLookup { session } => {
            let answer = match result {
                Ok(ResponseBody::Sessions { sessions, .. }) => {
                    past_sessions::LookupAnswer::Found(sessions)
                }
                Err(failure) if failure.unknown_method => past_sessions::LookupAnswer::OlderDaemon,
                Err(failure) if failure.transient => past_sessions::LookupAnswer::Lost,
                other => past_sessions::LookupAnswer::Failed(Failure::from_result(other).message),
            };
            past_sessions::lookup_answered(state, machine, &session, answer);
        }
        Purpose::OlderSessions(page) => {
            let answer = match result {
                Err(failure) if failure.unknown_method => past_sessions::OlderAnswer::OlderDaemon,
                _ if !past_sessions::page_follows(state, machine, &page) => {
                    past_sessions::OlderAnswer::Lost
                }
                Ok(ResponseBody::Sessions { sessions, totals }) => {
                    past_sessions::OlderAnswer::Sessions { sessions, totals }
                }
                Err(failure) if failure.transient => past_sessions::OlderAnswer::Lost,
                other => past_sessions::OlderAnswer::Failed(Failure::from_result(other).message),
            };
            past_sessions::older_answered(state, machine, page.profile, answer);
        }
        Purpose::SpeechHints { agent } => {
            let answer = match result {
                Ok(ResponseBody::SpeechHints { file, folder }) => {
                    speech_hints::Answer::Found { file, folder }
                }
                Err(failure) if failure.unknown_method => speech_hints::Answer::OlderDaemon,
                Err(failure) if failure.transient => speech_hints::Answer::Lost,
                other => speech_hints::Answer::Failed(Failure::from_result(other).message),
            };
            speech_hints::answered(state, agent, answer);
        }
        // An answer for a folder or a name the dialog no longer shows is dropped.
        Purpose::ListDir { agent, folder } => {
            if let Some(Dialog::OpenFile(view)) = &mut state.ui.dialog
                && view.agent == agent
                && view.folder == folder
            {
                view.listing = match result {
                    Ok(ResponseBody::Directory(listing)) => Loadable::Loaded(listing),
                    other => Failure::from_result(other).into_loadable(),
                };
            }
        }
        // A listing replaces the old one, which showed meanwhile. A failure keeps the old one.
        Purpose::TreeListing { agent, folder } => {
            if let Some(entry) = state.agents.get_mut(&agent)
                && let Some(listing) = entry.tree.listings.get_mut(&folder)
            {
                listing.reading = false;
                match result {
                    Ok(ResponseBody::Directory(found)) => {
                        listing.entries = Loadable::Loaded(found);
                        listing.gone = None;
                    }
                    other => {
                        let failure = Failure::from_result(other);
                        // A lost connection says nothing of the folder.
                        if failure.not_found {
                            let after = entry.transcript.last_id();
                            listing.gone = Some(Gone { after });
                        } else if !failure.transient {
                            listing.gone = None;
                        }
                        if !matches!(listing.entries, Loadable::Loaded(_)) {
                            listing.entries = failure.into_loadable();
                        }
                    }
                }
            }
        }
        Purpose::Git(purpose) => {
            git::arrived(state, purpose, result.map_err(|failure| failure.message));
        }
        Purpose::TreeSearch { agent, name } => {
            if let Some(entry) = state.agents.get_mut(&agent)
                && let Some(search) = &mut entry.tree.search
                && search.name == name
            {
                search.found = match result {
                    Ok(ResponseBody::FileMatches { matches }) => Loadable::Loaded(matches),
                    other => Failure::from_result(other).into_loadable(),
                };
            }
        }
        // A failure keeps what the daemon said before. A lost connection asks again.
        Purpose::LocateFiles { agent, paths } => {
            if let Some(entry) = state.agents.get_mut(&agent) {
                let locations = &mut entry.tree.locations;
                locations.reading = false;
                match result {
                    Ok(ResponseBody::FileLocations { locations: found }) => {
                        if locations.asked == paths {
                            locations.moved_or_gone = found
                                .into_iter()
                                .filter(|found| found.now != FileNow::Here)
                                .map(|found| (found.path, found.now))
                                .collect();
                        }
                    }
                    other => {
                        let failure = Failure::from_result(other);
                        if failure.unknown_method {
                            locations.unsupported = true;
                        } else if failure.transient {
                            locations.stale = true;
                        }
                    }
                }
            }
        }
        Purpose::FindFiles { agent, name } => {
            if let Some(Dialog::OpenFile(view)) = &mut state.ui.dialog
                && view.agent == agent
                && let Some(search) = &mut view.search
                && search.name == name
            {
                search.found = match result {
                    Ok(ResponseBody::FileMatches { matches }) => Loadable::Loaded(matches),
                    other => Failure::from_result(other).into_loadable(),
                };
            }
        }
        Purpose::Folders { folder } => {
            if let Err(failure) = &result
                && failure.unknown_method
            {
                if let Some(known) = state.machines.get_mut(machine) {
                    known.folders_unknown = true;
                }
                for (_, field) in state.ui.folder_fields() {
                    if field.machine == machine {
                        *field.folders = None;
                    }
                }
                return;
            }
            let listing = match result {
                Ok(ResponseBody::Directory(listing)) => Loadable::Loaded(listing),
                other => Failure::from_result(other).into_loadable(),
            };
            for (_, field) in state.ui.folder_fields() {
                if field.machine == machine
                    && let Some(list) = field.folders
                    && list.folder == folder
                {
                    list.listing = listing.clone();
                }
            }
        }
        Purpose::Relocate { form, action } => {
            relocate::answered(
                state,
                form,
                action,
                result.map_err(|failure| transfer::Failed {
                    message: failure.message,
                    unanswered: failure.unanswered,
                }),
            );
        }
        Purpose::ConversationSize { form, place } => {
            relocate::size_arrived(state, form, &place, result.map_err(Failure::into_loadable));
        }
        Purpose::Transfer { run } => {
            transfer::answered(
                state,
                drafts,
                run,
                result.map_err(|failure| transfer::Failed {
                    message: failure.message,
                    unanswered: failure.unanswered,
                }),
            );
        }
        Purpose::Start { project } => started(state, method, project, result),
        Purpose::ResumeSession {
            project,
            session,
            profile,
        } => {
            let opened = match &result {
                Err(failure) if failure.not_found => {
                    resume::session_refused(state, machine, &session, profile, &failure.message)
                }
                _ => false,
            };
            if !opened {
                started(state, method, project, result);
            }
        }
        Purpose::Prompt {
            agent,
            draft,
            sending: sent,
        } => {
            if let Err(failure) = result {
                if let Some(entry) = state.agents.get_mut(&agent) {
                    sending::failed(entry, sent);
                }
                // A held message took seconds to leave: the composer may hold new text by now.
                sending::restore_draft(drafts, agent, draft);
                state
                    .ui
                    .report(format!("The message was not sent: {}", failure.message));
            }
        }
        Purpose::Move { shifts } => {
            if let Err(failure) = result {
                for shift in shifts {
                    let entry = state
                        .agents
                        .get_mut(&shift.agent)
                        .filter(|entry| entry.summary.position == shift.to);
                    if let Some(entry) = entry {
                        entry.summary.position = shift.from;
                    }
                }
                state
                    .ui
                    .report(format!("The agent was not moved: {}", failure.message));
            }
        }
        // On success the agent stays among the closing ones until its `AgentRemoved`, so that an
        // event sent before the close does not bring it back.
        Purpose::Close { entry } => {
            if let Err(failure) = result {
                let agent = entry.id();
                state.ui.closing.remove(&agent);
                state.ui.closed.take_if(|closed| closed.agent == agent);
                if !failure.not_found {
                    let mut entry = *entry;
                    // The app dropped the agent's details events while it was closing.
                    details_updates::forget(&mut entry);
                    state.agents.entry(agent).or_insert(entry);
                    // The close dropped what the window held of the agent: its files open again.
                    saved_files::restore(state, agent);
                    state
                        .ui
                        .report(format!("The agent was not closed: {}", failure.message));
                }
            }
        }
        Purpose::Reopen => match result {
            // Where only the user selects an agent, another one may be open by now.
            Ok(ResponseBody::AgentStarted { agent }) => {
                if state.ui.selection == SelectionRule::FirstRow {
                    actions::select_agent(state, agent);
                }
            }
            other => {
                state.ui.reopening = None;
                let failure = Failure::from_result(other);
                state
                    .ui
                    .report(format!("The agent did not come back: {}", failure.message));
            }
        },
    }
}

fn details_unchanged_since(
    state: &mut AppState,
    agent: AgentId,
    asked: Option<Seq>,
) -> Option<&mut AgentDetails> {
    details_updates::unchanged_since(state.agents.get_mut(&agent)?, asked)
}

/// The edits of the file at `path` in `agent`'s loaded messages.
fn loaded_edits(state: &AppState, agent: AgentId, path: &Path) -> Vec<FileEdit> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let folder = &entry.summary.folder;
    let path = file_edits::relative_path(folder, path);
    file_edits::edits_for(&entry.transcript, folder, &path)
        .into_iter()
        .cloned()
        .collect()
}

/// A read again of the shown file failed, but for a missing file: the text read before stays, and
/// a note says why it did not update. A read lost with the connection goes again once it is back.
fn reread_failed(state: &mut AppState, agent: AgentId, path: &Path, failure: &Failure) -> bool {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return false;
    };
    let shown = matches!(entry.files.get(path), Some(Loadable::Loaded(_)));
    let Some(freshness) = entry.file_freshness.get_mut(path) else {
        return false;
    };
    if !shown || !matches!(freshness.reread, Reread::Reading { .. }) {
        return false;
    }
    if failure.transient {
        freshness.reread = Reread::Wanted;
        return true;
    }
    freshness.reread = Reread::Idle;
    state.ui.report(format!(
        "Cannot read {} again: {}",
        path_style::shown(path),
        failure.message
    ));
    true
}

/// `agent.start` or `sessions.resume` answered: the agent opens, in the project picked for it.
fn started(
    state: &mut AppState,
    method: Method,
    project: Option<ProjectKey>,
    result: Result<ResponseBody, Failure>,
) {
    match result {
        Ok(ResponseBody::AgentStarted { agent }) => {
            if let Some(project) = project {
                projects::pick_for_new_agent(state, agent, project);
            }
            actions::select_agent(state, agent);
            pages::close(state, PageKey::NewAgent);
        }
        other => {
            if let Some(form) = state.ui.pages.new_agent_mut() {
                form.starting = false;
            }
            report(state, method, other);
        }
    }
}

/// What a failed request about a message to send later says: `what` failed, and why.
fn send_later_failure(failure: &Failure, what: &str) -> String {
    if failure.unknown_method {
        return "This machine's daemon is older than the app: update it to send messages later."
            .to_owned();
    }
    format!("{what}: {}", failure.message)
}

fn report(state: &mut AppState, method: Method, result: Result<ResponseBody, Failure>) {
    let failure = Failure::from_result(result);
    state
        .ui
        .report(format!("{method} failed: {}", failure.message));
}

/// Why a request brought nothing usable.
struct Failure {
    message: String,
    /// The connection was missing or dropped: asking again after it comes back may work.
    transient: bool,
    /// The request was sent, and no answer says whether the daemon carried it out.
    unanswered: bool,
    /// The daemon found nothing by that name.
    not_found: bool,
    /// The daemon is older than the method.
    unknown_method: bool,
    /// The daemon read the request, and does not take what it asks.
    refused: bool,
}

impl Failure {
    fn from_request(error: &RequestError, method: Method) -> Self {
        // A daemon that does not know the method cannot decode the request. The error code alone
        // also answers parameters that do not fit, but only this decode error names the method.
        let unknown = Method::unknown_message(method.as_str());
        let invalid = match error {
            RequestError::Failed(body) if body.code == ErrorCode::InvalidRequest => Some(body),
            _ => None,
        };
        let unknown_method = invalid.is_some_and(|body| body.message.starts_with(&unknown));
        Self {
            message: error.to_string(),
            transient: matches!(
                error,
                RequestError::NotConnected | RequestError::Disconnected
            ),
            unanswered: matches!(
                error,
                RequestError::Disconnected | RequestError::InvalidResponse(_)
            ),
            not_found: matches!(
                error,
                RequestError::Failed(body) if body.code == ErrorCode::NotFound
            ),
            unknown_method,
            refused: invalid.is_some() && !unknown_method,
        }
    }

    /// For a result whose expected body was already matched: any other body is unexpected.
    fn from_result(result: Result<ResponseBody, Failure>) -> Self {
        match result {
            Ok(_) => Self {
                message: "the daemon answered with an unexpected response".to_owned(),
                transient: false,
                unanswered: false,
                not_found: false,
                unknown_method: false,
                refused: false,
            },
            Err(failure) => failure,
        }
    }

    fn into_loadable<T>(self) -> Loadable<T> {
        if self.transient {
            Loadable::NotRequested
        } else {
            Loadable::Failed(self.message)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_protocol::{
        AgentStatus, AnswerParams, AnswerState, ApprovalDecision, Catchup, Completeness, Decline,
        DirListing, ErrorBody, ErrorCode, FoundFile, HistoryPage, IgnoredSearched, ItemBody,
        ItemId, NoticeKind, OlderItems, PlanUsage, Prompt, PromptId, Question, Settings, Snapshot,
        TranscriptItem,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::machine::MachineId;
    use crate::prefs::CommentPlacement;
    use crate::state::app_state::ConnectionState;
    use crate::state::docks::Dock;
    use crate::state::file_reread;
    use crate::state::fixtures::{MACHINE, state_with, summary, the_machine_mut};
    use crate::state::folder_field::{self, FieldOwner};
    use crate::state::pages::Page;
    use crate::state::quotes::{self, Passage, QuoteAnchor, QuotePlace};
    use crate::state::ui_state::{Block, FileView};
    use crate::state::utf16_offset::Utf16Offset;

    fn connected_with_selection() -> AppState {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(1));
        state
    }

    fn methods(requests: &[Outgoing]) -> Vec<Method> {
        requests
            .iter()
            .map(|outgoing| outgoing.request.method())
            .collect()
    }

    #[test]
    fn opening_an_agent_asks_for_its_speech_hints_history_details_and_git_once() {
        let mut state = connected_with_selection();

        let first = needed_requests(&mut state);
        let second = needed_requests(&mut state);

        assert_eq!(
            methods(&first),
            [
                // Once per connection, for the machine.
                Method::TasksList,
                Method::ModelServersList,
                Method::MachineHarnesses,
                Method::AgentSpeechHints,
                Method::AgentHistory,
                Method::AgentDetails,
                Method::AgentGitStatus
            ]
        );
        assert!(second.is_empty());
    }

    #[test]
    fn an_app_asks_only_for_what_it_shows() {
        use crate::state::{Shown, ShownServers};

        let asked = |shown: Shown| {
            let mut state = connected_with_selection();
            let mut devbox = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
            devbox.connection = ConnectionState::Connected;
            state.machines.insert(MachineId::new(1), devbox);
            state.ui.shown = shown;
            methods(&needed_requests(&mut state))
        };

        let everything = asked(Shown::EVERYTHING);
        let chat = asked(Shown {
            git: GitShown::None,
            terminals: TerminalsShown::OnScreens,
            dictation: false,
            harnesses: false,
            files: false,
            changed_tabs: false,
            mcp: ShownServers::None,
        });

        let shown_parts = [
            Method::MachineTerminals,
            Method::AgentGitStatus,
            Method::AgentSpeechHints,
            Method::MachineHarnesses,
        ];
        for method in shown_parts {
            assert!(everything.contains(&method), "{method:?} in {everything:?}");
            assert!(!chat.contains(&method), "{method:?} in {chat:?}");
        }
        for method in [Method::AgentHistory, Method::AgentDetails] {
            assert!(chat.contains(&method), "{method:?} in {chat:?}");
        }
    }

    /// The committed text and the blame of a file are large, and only a view of a file's git needs
    /// them.
    #[test]
    fn an_app_that_shows_the_branch_alone_asks_nothing_of_a_files_git() {
        let agent = connected_with_selection().ui.selected.unwrap();
        let asked = |git| {
            let mut state = connected_with_selection();
            let file = PathBuf::from("src/main.rs");
            actions::open_file(&mut state, agent, file.clone(), None);
            let read = FileRead::Text {
                text: "fn main() {}".to_owned(),
                edits: Vec::new(),
            };
            let entry = state.agents.get_mut(&agent).unwrap();
            entry.files.insert(file, Loadable::Loaded(read));
            state.ui.shown.git = git;
            methods(&needed_requests(&mut state))
        };

        let everything = asked(GitShown::Everything);
        let checkouts = asked(GitShown::Checkouts(agent));

        assert!(everything.contains(&Method::AgentGitStatus));
        assert!(everything.contains(&Method::AgentGitFile));
        assert!(checkouts.contains(&Method::AgentGitStatus));
        assert!(!checkouts.contains(&Method::AgentGitFile));
    }

    /// The phone's list opens the menu of an agent whose page is closed.
    #[test]
    fn the_branch_of_an_agent_not_selected_is_asked_for() {
        let mut state = connected_with_selection();
        let agent = state.ui.selected.unwrap();
        actions::select_none(&mut state);
        state.ui.shown.git = GitShown::Checkouts(agent);

        assert!(methods(&needed_requests(&mut state)).contains(&Method::AgentGitStatus));
    }

    #[test]
    fn a_file_no_screen_shows_is_read_once_one_does() {
        let mut state = connected_with_selection();
        let agent = state.ui.selected.unwrap();
        state.ui.shown.files = false;
        actions::open_file(&mut state, agent, PathBuf::from("src/main.rs"), None);
        let reads = |state: &mut AppState| {
            let asked = methods(&needed_requests(state));
            let reads = asked
                .iter()
                .filter(|&&method| method == Method::AgentReadFile);
            reads.count()
        };

        let covered = reads(&mut state);
        file_reread::reread(&mut state, agent);
        let marked = reads(&mut state);
        state.ui.shown.files = true;
        let shown = reads(&mut state);
        let again = reads(&mut state);

        assert_eq!((covered, marked), (0, 0));
        assert_eq!((shown, again), (1, 0));
    }

    #[test]
    fn nothing_is_asked_while_disconnected() {
        let mut state = connected_with_selection();
        the_machine_mut(&mut state).connection = ConnectionState::Connecting { attempt: 1 };

        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn the_open_file_dialog_asks_for_its_folder_and_drops_a_late_answer() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        needed_requests(&mut state);
        crate::state::open_file::toggle(&mut state, &mut Drafts::default());

        let requests = needed_requests(&mut state);

        assert_eq!(methods(&requests), [Method::AgentListDir]);
        let answer = |state: &mut AppState, folder: &str| {
            let listing = DirListing {
                path: PathBuf::from(folder),
                entries: Vec::new(),
                completeness: Completeness::Complete,
            };
            apply_response(
                state,
                &mut Drafts::default(),
                Method::AgentListDir,
                Purpose::ListDir {
                    agent,
                    folder: PathBuf::from(folder),
                },
                Ok(ResponseBody::Directory(listing)),
                MACHINE,
            );
        };
        answer(&mut state, "/work/project-1/src");
        let Some(Dialog::OpenFile(view)) = &state.ui.dialog else {
            panic!("the dialog stays open");
        };
        assert_eq!(view.listing, Loadable::Loading);

        answer(&mut state, "/work/project-1");
        let Some(Dialog::OpenFile(view)) = &state.ui.dialog else {
            panic!("the dialog stays open");
        };
        assert!(matches!(view.listing, Loadable::Loaded(_)));
    }

    #[test]
    fn the_folder_field_asks_for_its_folder_once_and_drops_a_late_answer() {
        let mut state = connected_with_selection();
        let mut drafts = Drafts::default();
        needed_requests(&mut state);
        actions::open_new_agent(&mut state, &mut drafts);
        assert_eq!(
            methods(&needed_requests(&mut state)),
            [Method::ClaudeDefaults, Method::SessionsList]
        );
        drafts.folder_mut(FieldOwner::NewAgent).text = "/home/dev/".to_owned();
        crate::state::folder_field::follow(&mut state, &drafts, FieldOwner::NewAgent);

        let first = needed_requests(&mut state);
        let second = needed_requests(&mut state);

        assert_eq!(
            first,
            [Outgoing {
                request: Request::FoldersList(FoldersListParams {
                    path: PathBuf::from("/home/dev"),
                }),
                purpose: Purpose::Folders {
                    folder: PathBuf::from("/home/dev"),
                },
                to: MACHINE,
            }]
        );
        assert!(second.is_empty());
        let answer = |state: &mut AppState, folder: &str| {
            let listing = DirListing {
                path: PathBuf::from(folder),
                entries: Vec::new(),
                completeness: Completeness::Complete,
            };
            apply_response(
                state,
                &mut Drafts::default(),
                Method::FoldersList,
                Purpose::Folders {
                    folder: PathBuf::from(folder),
                },
                Ok(ResponseBody::Directory(listing)),
                MACHINE,
            );
        };
        let listing = |state: &AppState| {
            let form = state.ui.pages.new_agent()?;
            form.folders.as_ref().map(|list| list.listing.clone())
        };
        answer(&mut state, "/home");
        assert_eq!(listing(&state), Some(Loadable::Loading));

        answer(&mut state, "/home/dev");
        assert!(matches!(listing(&state), Some(Loadable::Loaded(_))));
    }

    #[test]
    fn an_answer_goes_to_the_machine_it_was_asked_for() {
        let devbox = MachineId::new(1);
        let gone = MachineId::new(2);
        let mut state = connected_with_selection();
        let mut drafts = Drafts::default();
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        state.machines.insert(devbox, known);
        actions::open_new_agent(&mut state, &mut drafts);
        drafts.folder_mut(FieldOwner::NewAgent).text = "/srv/".to_owned();
        folder_field::follow(&mut state, &drafts, FieldOwner::NewAgent);
        needed_requests(&mut state);
        // The machine changed while this computer listed the same folder.
        actions::pick_new_agent_machine(&mut state, &mut drafts, devbox);
        folder_field::follow(&mut state, &drafts, FieldOwner::NewAgent);
        let asked = needed_requests(&mut state);
        let listing = DirListing {
            path: PathBuf::from("/srv"),
            entries: Vec::new(),
            completeness: Completeness::Complete,
        };
        let answer = |state: &mut AppState, machine: MachineId, purpose: Purpose, body| {
            let method = Method::FoldersList;
            apply_response(
                state,
                &mut Drafts::default(),
                method,
                purpose,
                Ok(body),
                machine,
            );
        };
        let folders = Purpose::Folders {
            folder: PathBuf::from("/srv"),
        };

        answer(
            &mut state,
            MACHINE,
            folders.clone(),
            ResponseBody::Directory(listing),
        );
        let after_this_computer =
            folder_field::list(&state, FieldOwner::NewAgent).map(|list| list.listing.clone());
        let started = devbox.app_agent(AgentId::new(5));
        answer(
            &mut state,
            gone,
            Purpose::Start { project: None },
            ResponseBody::AgentStarted {
                agent: gone.app_agent(AgentId::new(5)),
            },
        );
        let after_a_removed_machine = state.ui.selected;
        answer(
            &mut state,
            devbox,
            Purpose::Start { project: None },
            ResponseBody::AgentStarted { agent: started },
        );

        assert!(asked.iter().any(|outgoing| outgoing.to == devbox));
        assert_eq!(after_this_computer, Some(Loadable::Loading));
        assert_eq!(after_a_removed_machine, Some(AgentId::new(1)));
        assert_eq!(state.ui.selected, Some(started));
    }

    #[test]
    fn a_daemon_without_folders_list_leaves_the_recent_folders_until_it_reconnects() {
        let mut state = connected_with_selection();
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        let mut type_folder = |state: &mut AppState, text: &str| {
            drafts.folder_mut(FieldOwner::NewAgent).text = text.to_owned();
            folder_field::follow(state, &drafts, FieldOwner::NewAgent);
            needed_requests(state)
        };
        let refuse = |state: &mut AppState, folder: &str, message: &str| {
            let body = ErrorBody::new(ErrorCode::InvalidRequest, message.to_owned());
            apply_response(
                state,
                &mut Drafts::default(),
                Method::FoldersList,
                Purpose::Folders {
                    folder: PathBuf::from(folder),
                },
                Err(RequestError::Failed(body)),
                MACHINE,
            );
        };
        let list = |state: &AppState| folder_field::list(state, FieldOwner::NewAgent).cloned();
        needed_requests(&mut state);

        // A folder the daemon refuses shows why.
        type_folder(&mut state, "/home/dev/notes.txt/");
        refuse(&mut state, "/home/dev/notes.txt", "not a folder");
        let failed = list(&state).map(|list| list.listing);
        assert_eq!(failed, Some(Loadable::Failed("not a folder".to_owned())));

        type_folder(&mut state, "/home/dev/");
        let unknown = "unknown method `folders.list` at line 1 column 61";
        refuse(&mut state, "/home/dev", unknown);
        assert_eq!(list(&state), None);
        assert!(type_folder(&mut state, "/home/").is_empty());
        assert_eq!(list(&state), None);

        crate::state::apply::apply_update(
            &mut state,
            &mut Drafts::default(),
            crate::state::connected_update(Catchup::Replay),
            Instant::now(),
            MACHINE,
        );
        // The new connection also asks Claude Code's defaults and the tasks again.
        assert_eq!(
            methods(&type_folder(&mut state, "/srv/")),
            [
                Method::ClaudeDefaults,
                Method::TasksList,
                Method::ModelServersList,
                Method::MachineHarnesses,
                Method::FoldersList
            ]
        );
    }

    #[test]
    fn a_read_again_that_finds_no_file_shows_it_missing_and_ends() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let path = PathBuf::from("notes.md");
        actions::open_file(&mut state, agent, path.clone(), None);
        let text = FileRead::unedited("one\n");
        actions::show_read_file(
            &mut state,
            agent,
            &path,
            &path,
            text,
            None,
            FoundAmong::ListedFiles,
        );
        file_reread::reread(&mut state, agent);
        needed_requests(&mut state);
        let gone = ErrorBody::new(ErrorCode::NotFound, "notes.md does not exist".to_owned());

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentReadFile,
            Purpose::ReadFile {
                agent,
                path: path.clone(),
                search: None,
            },
            Err(RequestError::Failed(gone)),
            MACHINE,
        );

        let entry = &state.agents[&agent];
        assert_eq!(
            entry.files[&path],
            Loadable::Loaded(FileRead::Missing("notes.md does not exist".to_owned()))
        );
        assert_eq!(entry.file_freshness[&path].reread, Reread::Idle);
    }

    /// The connection dropped while the request waited, as when a laptop sleeps.
    fn lost(state: &mut AppState, method: Method, purpose: Purpose) {
        apply_response(
            state,
            &mut Drafts::default(),
            method,
            purpose,
            Err(RequestError::Disconnected),
            MACHINE,
        );
    }

    /// The text read before stays, no note says it failed, and the read goes again.
    #[test]
    fn a_read_again_lost_with_the_connection_goes_again_without_a_note() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let path = PathBuf::from("notes.md");
        actions::open_file(&mut state, agent, path.clone(), None);
        let text = FileRead::unedited("one\n");
        actions::show_read_file(
            &mut state,
            agent,
            &path,
            &path,
            text.clone(),
            None,
            FoundAmong::ListedFiles,
        );
        file_reread::reread(&mut state, agent);
        needed_requests(&mut state);
        let purpose = Purpose::ReadFile {
            agent,
            path: path.clone(),
            search: None,
        };

        lost(&mut state, Method::AgentReadFile, purpose);
        let away = disconnected_requests(&mut state);
        let again = needed_requests(&mut state);

        let entry = &state.agents[&agent];
        assert_eq!(entry.files[&path], Loadable::Loaded(text));
        assert!(state.ui.errors.is_empty(), "{:?}", state.ui.errors);
        assert!(away.is_empty(), "{away:?}");
        assert!(
            again
                .iter()
                .any(|outgoing| matches!(outgoing.purpose, Purpose::ReadFile { .. })),
            "{again:?}"
        );
    }

    /// The requests that go out while the machine is away, which none should: then it is back.
    fn disconnected_requests(state: &mut AppState) -> Vec<Outgoing> {
        the_machine_mut(state).connection = ConnectionState::Disconnected {
            error: "asleep".to_owned(),
            retry_at: Some(Instant::now()),
        };
        let away = needed_requests(state);
        the_machine_mut(state).connection = ConnectionState::Connected;
        away
    }

    /// The agent's terminals are asked again once the machine is back, and the "+" stays usable.
    #[test]
    fn the_agents_terminals_lost_with_the_connection_are_asked_again_without_a_note() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        terminals::toggle_pane(&mut state);
        needed_requests(&mut state);

        lost(
            &mut state,
            Method::AgentTerminals,
            Purpose::Terminals { agent },
        );
        let away = disconnected_requests(&mut state);
        let again = needed_requests(&mut state);

        let asks = |requests: &[Outgoing]| {
            requests
                .iter()
                .any(|outgoing| matches!(outgoing.purpose, Purpose::Terminals { .. }))
        };
        assert!(state.ui.errors.is_empty(), "{:?}", state.ui.errors);
        assert!(!state.agents[&agent].terminals.opening);
        assert!(!asks(&away), "{away:?}");
        assert!(asks(&again), "{again:?}");
    }

    /// With a second machine, each machine lists its terminals: a list lost with the connection
    /// is asked again, with no note.
    #[test]
    fn a_machines_terminals_lost_with_the_connection_are_asked_again_without_a_note() {
        let mut state = connected_with_selection();
        let mut server = MachineState::new(DaemonLabel::ssh("build-01".to_owned()));
        server.connection = ConnectionState::Connected;
        state.machines.insert(MachineId::new(1), server);
        let asks = |requests: &[Outgoing]| {
            requests.iter().any(|outgoing| {
                outgoing.purpose == Purpose::MachineTerminals && outgoing.to == MACHINE
            })
        };
        let first = needed_requests(&mut state);

        lost(
            &mut state,
            Method::MachineTerminals,
            Purpose::MachineTerminals,
        );
        let away = disconnected_requests(&mut state);
        let again = needed_requests(&mut state);

        assert!(asks(&first), "{first:?}");
        assert!(state.ui.errors.is_empty(), "{:?}", state.ui.errors);
        assert!(!asks(&away), "{away:?}");
        assert!(asks(&again), "{again:?}");
    }

    fn read_answer(
        state: &mut AppState,
        path: &Path,
        search: Option<IgnoredSearchRun>,
        answer: Result<ResponseBody, RequestError>,
    ) {
        let purpose = Purpose::ReadFile {
            agent: AgentId::new(1),
            path: path.to_owned(),
            search,
        };
        let (method, machine) = (Method::AgentReadFile, MACHINE);
        apply_response(
            state,
            &mut Drafts::default(),
            method,
            purpose,
            answer,
            machine,
        );
    }

    fn quick_not_found() -> ResponseBody {
        ResponseBody::FileNotFound {
            ignored: IgnoredSearched::Quick,
        }
    }

    /// The file view of `report.csv`, which the quick lookup found nowhere.
    fn not_found_yet() -> (AppState, PathBuf) {
        let mut state = connected_with_selection();
        let path = PathBuf::from("report.csv");
        actions::open_file(&mut state, AgentId::new(1), path.clone(), None);
        needed_requests(&mut state);
        read_answer(&mut state, &path, None, Ok(quick_not_found()));
        (state, path)
    }

    fn not_found(state: &AppState, path: &Path) -> NotFound {
        match &state.agents[&AgentId::new(1)].files[path] {
            Loadable::Loaded(FileRead::NotFound(not_found)) => not_found.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Starts the search of the ignored files for `path`, as far as `level` goes.
    fn start(state: &mut AppState, path: &Path, level: IgnoredSearch) -> Option<IgnoredSearchRun> {
        let outgoing = actions::search_ignored(state, AgentId::new(1), path, level);
        match outgoing.as_slice() {
            [
                Outgoing {
                    purpose: Purpose::ReadFile { search, .. },
                    ..
                },
            ] => *search,
            _ => None,
        }
    }

    #[test]
    fn a_search_of_the_ignored_files_runs_once_and_stop_drops_its_answer() {
        let (mut state, path) = not_found_yet();
        let agent = AgentId::new(1);

        let first = start(&mut state, &path, IgnoredSearch::All);
        let again = start(&mut state, &path, IgnoredSearch::All);
        actions::stop_search(&mut state, agent, &path);
        let late = ResponseBody::IgnoredFileMatches {
            matches: Vec::new(),
            cut_short: false,
        };
        read_answer(&mut state, &path, first, Ok(late));

        assert_eq!(first.map(|run| run.level), Some(IgnoredSearch::All));
        assert_eq!(again, None);
        assert_eq!(not_found(&state, &path).search, None);
        assert_eq!(not_found(&state, &path).searched, IgnoredSearched::Quick);
    }

    /// The first search, stopped, may have missed a file that the second one finds.
    #[test]
    fn a_search_started_again_takes_only_its_own_answer() {
        let (mut state, path) = not_found_yet();
        let agent = AgentId::new(1);
        let first = start(&mut state, &path, IgnoredSearch::All);
        actions::stop_search(&mut state, agent, &path);
        let second = start(&mut state, &path, IgnoredSearch::All);
        let nothing = ResponseBody::FileNotFound {
            ignored: IgnoredSearched::All { files: 9 },
        };

        read_answer(&mut state, &path, first, Ok(nothing));

        assert_eq!(not_found(&state, &path).search, second);
    }

    #[test]
    fn a_search_that_finds_nothing_says_how_far_it_went() {
        let (mut state, path) = not_found_yet();
        let run = start(&mut state, &path, IgnoredSearch::All);
        let cut_short = IgnoredSearched::CutShort {
            files: 2_100_000,
            seconds: 15,
        };

        let answer = ResponseBody::FileNotFound { ignored: cut_short };
        read_answer(&mut state, &path, run, Ok(answer));

        assert_eq!(not_found(&state, &path), NotFound::new(cut_short));
    }

    /// A search cut short found one file: the view lists it, and says that others may exist.
    #[test]
    fn a_file_found_by_a_search_cut_short_is_listed_with_a_warning() {
        let (mut state, path) = not_found_yet();
        let run = start(&mut state, &path, IgnoredSearch::All);
        let matches = vec![FoundFile {
            path: PathBuf::from("/work/out/report.csv"),
            modified: None,
            bytes: Some(4),
        }];
        let answer = ResponseBody::IgnoredFileMatches {
            matches: matches.clone(),
            cut_short: true,
        };

        read_answer(&mut state, &path, run, Ok(answer));

        assert_eq!(
            state.agents[&AgentId::new(1)].files[&path],
            Loadable::Loaded(FileRead::IgnoredChoices {
                matches,
                cut_short: true
            })
        );
    }

    #[test]
    fn a_failed_search_keeps_the_card_and_says_why() {
        let (mut state, path) = not_found_yet();
        let run = start(&mut state, &path, IgnoredSearch::All);
        let failure = ErrorBody::new(ErrorCode::Internal, "the daemon is busy".to_owned());

        read_answer(&mut state, &path, run, Err(RequestError::Failed(failure)));

        assert_eq!(not_found(&state, &path).search, None);
        assert!(state.ui.errors.iter().any(|note| {
            note.text
                .contains("The search of the git-ignored files failed: the daemon is busy")
        }));
    }

    /// The bar says the file is git-ignored, and still does once another tab showed and the file
    /// reads again by its full path, which needs no lookup.
    #[test]
    fn an_ignored_file_found_takes_the_tab_and_keeps_its_chip() {
        let (mut state, path) = not_found_yet();
        let agent = AgentId::new(1);
        // As the agent's daemon writes it, on Linux, whatever the app's platform.
        let found = PathBuf::from("/work/project-1/.db/report.csv");
        let relative = PathBuf::from(".db/report.csv");
        let run = start(&mut state, &path, IgnoredSearch::Longer);
        let file = |ignored: bool| ResponseBody::File {
            path: Some(found.clone()),
            text: "a,b\n".to_owned(),
            edits: Some(Vec::new()),
            ignored,
        };

        read_answer(&mut state, &path, run, Ok(file(true)));
        let shown = state.ui.file_view(agent).map(|view| view.path.clone());
        actions::open_file(&mut state, agent, PathBuf::from("src/main.rs"), None);
        needed_requests(&mut state);
        actions::open_file(&mut state, agent, relative.clone(), None);
        needed_requests(&mut state);
        read_answer(&mut state, &relative, None, Ok(file(false)));

        let entry = &state.agents[&agent];
        assert_eq!(shown, Some(relative.clone()));
        assert_eq!(
            entry.files[&relative],
            Loadable::Loaded(FileRead::unedited("a,b\n"))
        );
        assert!(entry.ignored_files.contains(&relative));
    }

    /// The agent's change may have made the file: a name found nowhere looks again. A search,
    /// which looks only at the ignored files, runs on, and the lookup follows it.
    #[test]
    fn a_change_looks_again_for_a_name_once_the_search_ends() {
        let (mut state, path) = not_found_yet();
        let agent = AgentId::new(1);

        file_reread::reread(&mut state, agent);
        let looked_again = state.agents[&agent].files[&path].clone();
        needed_requests(&mut state);
        read_answer(&mut state, &path, None, Ok(quick_not_found()));
        let run = start(&mut state, &path, IgnoredSearch::All);
        file_reread::reread(&mut state, agent);
        let during = not_found(&state, &path);
        let nothing = ResponseBody::FileNotFound {
            ignored: IgnoredSearched::All { files: 9 },
        };
        read_answer(&mut state, &path, run, Ok(nothing));

        assert_eq!(looked_again, Loadable::NotRequested);
        assert_eq!(during.search, run);
        assert!(during.look_again);
        assert_eq!(state.agents[&agent].files[&path], Loadable::NotRequested);
    }

    #[test]
    fn stop_runs_the_lookup_the_agents_change_asked_for() {
        let (mut state, path) = not_found_yet();
        let agent = AgentId::new(1);
        start(&mut state, &path, IgnoredSearch::All);
        file_reread::reread(&mut state, agent);

        actions::stop_search(&mut state, agent, &path);

        assert_eq!(state.agents[&agent].files[&path], Loadable::NotRequested);
    }

    #[test]
    fn asking_the_agent_puts_the_question_after_the_draft() {
        let (state, path) = not_found_yet();
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Thanks.".to_owned();

        actions::ask_where_file_is(&state, &mut drafts, agent, &path);

        assert_eq!(
            drafts.draft(agent).map(|draft| draft.text.as_str()),
            Some("Thanks. Where is report.csv? Give me its full path.")
        );
    }

    #[test]
    fn an_open_file_view_asks_for_the_file() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        state.ui.file_views.insert(
            (agent, Dock::Side),
            FileView::new(PathBuf::from("src/main.rs"), Some(3), Default::default()),
        );

        let requests = needed_requests(&mut state);

        let read = Purpose::ReadFile {
            agent,
            path: PathBuf::from("src/main.rs"),
            search: None,
        };
        assert!(requests.iter().any(|outgoing| outgoing.purpose == read));
    }

    /// Agent 1's `notes.md`, read, in a window of its own, while the main window shows agent 2.
    fn popped_out_behind_another_agent() -> (AppState, AgentId, PathBuf) {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let (agent, path) = (AgentId::new(1), PathBuf::from("notes.md"));
        state.ui.selected = Some(agent);
        actions::open_file(&mut state, agent, path.clone(), None);
        let text = FileRead::unedited("one\n");
        actions::show_read_file(
            &mut state,
            agent,
            &path,
            &path,
            text,
            None,
            FoundAmong::ListedFiles,
        );
        actions::pop_out_file(&mut state, agent, &path);
        actions::select_agent(&mut state, AgentId::new(2));
        needed_requests(&mut state);
        (state, agent, path)
    }

    #[test]
    fn a_window_reads_its_file_again_while_the_main_window_shows_another_agent() {
        let (mut state, agent, path) = popped_out_behind_another_agent();

        file_reread::reread(&mut state, agent);
        let requests = needed_requests(&mut state);

        let read = Purpose::ReadFile {
            agent,
            path,
            search: None,
        };
        assert!(requests.iter().any(|outgoing| outgoing.purpose == read));
    }

    #[test]
    fn a_windows_preview_asks_for_its_images_while_the_main_window_shows_another_agent() {
        let (mut state, agent, _) = popped_out_behind_another_agent();
        let key = ImageKey::new(None, PathBuf::from("docs/plan.png"));

        chat_images::show(&mut state, agent, &key);
        let requests = needed_requests(&mut state);

        let image = Purpose::ChatImage { agent, key };
        assert!(requests.iter().any(|outgoing| outgoing.purpose == image));
    }

    #[test]
    fn a_window_asks_for_its_file_and_details_after_a_snapshot() {
        let (mut state, agent, path) = popped_out_behind_another_agent();

        crate::state::apply::apply_catchup(
            &mut state,
            &mut Drafts::default(),
            Catchup::Snapshot(Snapshot {
                agents: vec![summary(1, AgentStatus::Idle), summary(2, AgentStatus::Idle)],
                plan_usage: PlanUsage::default(),
                settings: Settings::default(),
                last_seq: None,
                profiles: Vec::new(),
                other_plan_usage: Vec::new(),
            }),
            MACHINE,
        );
        let requests = needed_requests(&mut state);

        let read = Purpose::ReadFile {
            agent,
            path,
            search: None,
        };
        assert!(requests.iter().any(|outgoing| outgoing.purpose == read));
        assert!(
            requests
                .iter()
                .any(|outgoing| outgoing.purpose == Purpose::Details { agent })
        );
        let asks_history = |outgoing: &Outgoing| match outgoing.purpose {
            Purpose::History { agent: asked, .. } => asked == agent,
            _ => false,
        };
        assert!(!requests.iter().any(asks_history), "a window shows no chat");
    }

    #[test]
    fn an_older_page_that_fails_keeps_its_error_until_a_retry_asks_again() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        needed_requests(&mut state);
        let page = HistoryPage {
            items: vec![TranscriptItem {
                id: ItemId::new(40),
                parent: None,
                body: ItemBody::Notice {
                    text: "compacted".to_owned(),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            }],
            older_items: OlderItems::Exist,
            ancestors: Vec::new(),
        };
        let answer = |state: &mut AppState, older: bool, result| {
            apply_response(
                state,
                &mut Drafts::default(),
                Method::AgentHistory,
                Purpose::History { agent, older },
                result,
                MACHINE,
            );
        };
        answer(&mut state, false, Ok(ResponseBody::History(page)));

        let first = actions::load_older(&mut state, agent);
        let while_loading = actions::load_older(&mut state, agent);
        let busy = ErrorBody::new(ErrorCode::Internal, "the daemon is busy".to_owned());
        answer(&mut state, true, Err(RequestError::Failed(busy)));
        let failed = state.agents[&agent].transcript.history().clone();
        let retry = actions::load_older(&mut state, agent);

        assert_eq!(methods(&first), [Method::AgentHistory]);
        assert!(while_loading.is_empty());
        assert_eq!(
            failed,
            HistoryState::OlderFailed("the daemon is busy".to_owned())
        );
        assert_eq!(methods(&retry), [Method::AgentHistory]);
        assert_eq!(
            state.agents[&agent].transcript.history(),
            &HistoryState::LoadingOlder
        );
    }

    #[test]
    fn a_history_page_loads_and_a_dropped_connection_asks_again() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        needed_requests(&mut state);
        let page = HistoryPage {
            items: vec![TranscriptItem {
                id: ItemId::new(1),
                parent: None,
                body: ItemBody::Notice {
                    text: "compacted".to_owned(),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            }],
            older_items: OlderItems::None,
            ancestors: Vec::new(),
        };

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentHistory,
            Purpose::History {
                agent,
                older: false,
            },
            Ok(ResponseBody::History(page)),
            MACHINE,
        );
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentDetails,
            Purpose::Details { agent },
            Err(RequestError::Disconnected),
            MACHINE,
        );

        let entry = &state.agents[&agent];
        assert_eq!(
            entry.transcript.history(),
            &HistoryState::Loaded { has_older: false }
        );
        assert_eq!(entry.details, Loadable::NotRequested);
        assert_eq!(
            methods(&needed_requests(&mut state)),
            [Method::AgentDetails]
        );
    }

    #[test]
    fn a_refused_request_shows_an_error_note() {
        let mut state = connected_with_selection();

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentInterrupt,
            Purpose::Action,
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::AgentExited,
                "the agent exited".to_owned(),
            ))),
            MACHINE,
        );

        let texts: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(texts, ["agent.interrupt failed: the agent exited"]);
    }

    #[test]
    fn a_failed_prompt_gives_the_draft_back() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let mut quoted = Drafts::default();
        quotes::start(
            &mut quoted,
            agent,
            Passage {
                anchor: QuotePlace::Chat(QuoteAnchor {
                    item: ItemId::new(4),
                    start: Utf16Offset::new(0),
                    end: Utf16Offset::new(5),
                }),
                raw: "cache".to_owned(),
                text: "cache".to_owned(),
                code: false,
            },
        );
        quotes::commit(&mut quoted, CommentPlacement::Beside);
        let draft = Draft {
            text: "Run the tests".to_owned(),
            images: Vec::new(),
            quotes: quoted
                .draft(agent)
                .map(|draft| draft.quotes.clone())
                .unwrap_or_default(),
        };
        assert_eq!(draft.quotes.len(), 1);
        let mut drafts = Drafts::default();

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentPrompt,
            Purpose::Prompt {
                agent,
                draft: draft.clone(),
                sending: SendingId::first(),
            },
            Err(RequestError::NotConnected),
            MACHINE,
        );

        assert_eq!(drafts.draft(agent), Some(&draft));
        assert_eq!(drafts.composer_writes(agent), 1);
        assert_eq!(state.ui.errors.len(), 1);
    }

    /// The composer shows another agent: a restored draft must not rewrite its text while its
    /// keystrokes are on their way.
    #[test]
    fn a_failed_prompt_for_another_agent_leaves_the_composer_alone() {
        let mut state = connected_with_selection();
        let mut drafts = Drafts::default();
        let shown = state.ui.selected.expect("the helper selects an agent");
        let other = AgentId::new(shown.get() + 1);

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentPrompt,
            Purpose::Prompt {
                agent: other,
                draft: Draft {
                    text: "Run the tests".to_owned(),
                    images: Vec::new(),
                    quotes: Vec::new(),
                },
                sending: SendingId::first(),
            },
            Err(RequestError::NotConnected),
            MACHINE,
        );

        assert_eq!(drafts.composer_writes(shown), 0);
        assert_eq!(drafts.composer_writes(other), 1);
    }

    #[test]
    fn a_started_agent_opens_and_closes_the_page() {
        let mut state = connected_with_selection();
        state.ui.pages.open(Page::NewAgent(Default::default()));
        // What the agent shown before had open.
        state.ui.badge = Some(Block::Mcp);
        state.ui.mcp.detail = Some("search".to_owned());

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentStart,
            Purpose::Start { project: None },
            Ok(ResponseBody::AgentStarted {
                agent: AgentId::new(9),
            }),
            MACHINE,
        );

        assert_eq!(state.ui.selected, Some(AgentId::new(9)));
        assert_eq!(state.ui.pages.new_agent(), None);
        assert_eq!(state.ui.badge, None);
        assert_eq!(state.ui.mcp.detail, None);
    }

    #[test]
    fn mcp_status_updates_loaded_details() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        if let Some(entry) = state.agents.get_mut(&agent) {
            entry.details = Loadable::Loaded(AgentDetails::default());
        }

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentCommands,
            Purpose::Commands { agent },
            Ok(ResponseBody::Done),
            MACHINE,
        );

        assert_eq!(
            state.ui.errors.first().map(|note| note.text.as_str()),
            Some("agent.commands failed: the daemon answered with an unexpected response")
        );
    }

    #[test]
    fn what_follows_a_change_adds_the_needed_requests_and_drops_an_answer_on_its_way() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-7".to_owned());
        let allow = || actions::answer_approval(agent, pending.clone(), ApprovalDecision::Allow);
        let answers = |requests: &[Outgoing]| {
            let answer = |method: &Method| *method == Method::AgentAnswer;
            methods(requests)
                .iter()
                .filter(|method| answer(method))
                .count()
        };

        let first = follow_up(&mut state, allow());
        let second = follow_up(&mut state, allow());

        assert_eq!(answers(&first), 1);
        assert!(methods(&first).contains(&Method::AgentDetails), "{first:?}");
        assert_eq!(answers(&second), 0, "{second:?}");
    }

    #[test]
    fn a_card_sends_its_answer_once_unless_the_daemon_refuses_it() {
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-7".to_owned());
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let allow = || actions::answer_approval(agent, pending.clone(), ApprovalDecision::Allow);
        let sent = |state: &mut AppState, mut requests: Vec<Outgoing>| {
            keep_first_answers(state, &mut requests);
            requests.len()
        };
        let reply = |state: &mut AppState, result: Result<ResponseBody, RequestError>| {
            apply_response(
                state,
                &mut Drafts::default(),
                Method::AgentAnswer,
                Purpose::Answer {
                    agent,
                    pending: pending.clone(),
                },
                result,
                MACHINE,
            );
        };

        let first = sent(&mut state, allow());
        let second = sent(&mut state, allow());
        reply(
            &mut state,
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::Internal,
                "claude is gone".to_owned(),
            ))),
        );
        let after_refusal = sent(&mut state, allow());
        reply(&mut state, Ok(ResponseBody::Done));
        let after_done = sent(&mut state, allow());

        assert_eq!(first, 1);
        assert_eq!(second, 0, "a second Enter before the update sends nothing");
        assert_eq!(after_refusal, 1, "a refused answer can be sent again");
        assert_eq!(after_done, 0, "the daemon's update closes the card");
    }

    /// The card names what is on its way on the button that sent it, and an answer can follow a
    /// refusal that failed.
    #[test]
    fn a_card_tells_its_refusal_from_its_answer_while_either_is_on_its_way() {
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-7".to_owned());
        let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
        let send = |state: &mut AppState, answer: Answer| {
            let mut requests = vec![Outgoing {
                request: Request::AgentAnswer(AnswerParams {
                    agent,
                    pending: pending.clone(),
                    answer,
                }),
                purpose: Purpose::Answer {
                    agent,
                    pending: pending.clone(),
                },
                to: MACHINE,
            }];
            keep_first_answers(state, &mut requests);
            let entry = state.agents.get(&agent).unwrap();
            entry.answers_sent.get(&pending).copied()
        };
        let answers = || Answer::Question {
            answers: Vec::new(),
        };

        let declined = send(&mut state, Answer::Decline);
        let entered = send(&mut state, answers());
        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentAnswer,
            Purpose::Answer {
                agent,
                pending: pending.clone(),
            },
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::Internal,
                "the program is gone".to_owned(),
            ))),
            MACHINE,
        );
        let after_refusal = send(&mut state, answers());

        assert_eq!(declined, Some(SentAnswer::Decline));
        assert_eq!(entered, Some(SentAnswer::Decline), "the first one counts");
        assert_eq!(after_refusal, Some(SentAnswer::Answer));
    }

    #[test]
    fn a_question_that_waits_says_why_its_answer_was_refused() {
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-7".to_owned());
        let question = Question {
            pending: pending.clone(),
            questions: Vec::new(),
            answer: AnswerState::Waiting,
            decline: Decline::Unavailable,
        };
        let mut state = state_with(vec![summary(1, AgentStatus::NeedsYou)]);
        let entry = state.agents.get_mut(&agent).unwrap();
        entry.transcript.append(TranscriptItem {
            id: ItemId::new(1),
            parent: None,
            body: ItemBody::Question(question),
        });
        let refuse = |state: &mut AppState, pending: &PendingId, error: RequestError| {
            let purpose = Purpose::Answer {
                agent,
                pending: pending.clone(),
            };
            let mut drafts = Drafts::default();
            let method = Method::AgentAnswer;
            apply_response(state, &mut drafts, method, purpose, Err(error), MACHINE);
            let entry = state.agents.get(&agent).unwrap();
            (
                entry.answers_refused.get(pending).cloned(),
                state.ui.errors.len(),
            )
        };
        let refused = || {
            let why = "Hours takes a whole number".to_owned();
            RequestError::Failed(ErrorBody::new(ErrorCode::InvalidRequest, why))
        };
        let gone = PendingId::new("request-8".to_owned());

        let on_the_card = refuse(&mut state, &pending, refused());
        let mut again = actions::answer_approval(agent, pending.clone(), ApprovalDecision::Allow);
        keep_first_answers(&mut state, &mut again);
        let sent_again = state.agents[&agent].answers_refused.clone();
        let not_sent = refuse(&mut state, &pending, RequestError::NotConnected);
        let without_a_card = refuse(&mut state, &gone, refused());

        assert_eq!(
            on_the_card,
            (Some("Hours takes a whole number".to_owned()), 0)
        );
        assert!(sent_again.is_empty(), "a new answer takes the reason away");
        assert_eq!(not_sent, (None, 1));
        assert_eq!(without_a_card, (None, 2));
    }

    /// The daemon answers a folder that is gone with `NotFound`: the bar then offers to move the
    /// agent. Any other refusal only says why.
    #[test]
    fn a_refused_resume_says_whether_the_folder_is_gone() {
        use crate::state::resume::{self, FolderState, Resume};

        let agent = AgentId::new(1);
        let folder = PathBuf::from("/work/shop");
        let mut exited = summary(1, AgentStatus::Exited);
        exited.folder.clone_from(&folder);
        let mut state = state_with(vec![exited]);
        let reply = |state: &mut AppState, result: Result<ResponseBody, RequestError>| {
            let _ = resume::send(state, agent);
            apply_response(
                state,
                &mut Drafts::default(),
                Method::AgentResume,
                Purpose::Resume {
                    agent,
                    folder: folder.clone(),
                },
                result,
                MACHINE,
            );
            resume::refusal(&state.agents[&agent]).map(|refusal| refusal.folder_state)
        };
        let refused = |code: ErrorCode, message: &str| {
            Err(RequestError::Failed(ErrorBody::new(
                code,
                message.to_owned(),
            )))
        };

        let gone = reply(
            &mut state,
            refused(
                ErrorCode::NotFound,
                "the folder /work/shop no longer exists",
            ),
        );
        let failed = reply(
            &mut state,
            refused(ErrorCode::HarnessFailed, "cannot start claude"),
        );
        let done = reply(&mut state, Ok(ResponseBody::Done));

        assert_eq!(gone, Some(FolderState::Gone));
        assert_eq!(failed, Some(FolderState::Unknown));
        assert_eq!(done, None);
        assert_eq!(
            state.agents[&agent].resume,
            Resume::Sending,
            "Resuming… stays until the agent's update"
        );
        assert!(state.ui.errors.is_empty(), "the bar says it, not a note");
    }

    /// A Resume that never reached the daemon says nothing about the agent: the bar offers Resume
    /// again, and a note says why it did not go.
    #[test]
    fn a_resume_without_a_connection_leaves_the_bar_as_it_was() {
        use crate::state::resume::{self, Resume};

        let agent = AgentId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Exited)]);
        let _ = resume::send(&mut state, agent);
        let folder = state.agents[&agent].summary.folder.clone();

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentResume,
            Purpose::Resume { agent, folder },
            Err(RequestError::NotConnected),
            MACHINE,
        );

        assert_eq!(state.agents[&agent].resume, Resume::NotAsked);
        assert_eq!(
            state.ui.errors.first().map(|note| note.text.as_str()),
            Some("agent.resume failed: not connected to the daemon")
        );
    }

    /// The session picked in "Resume a session" belongs to an exited agent whose folder is gone:
    /// that agent opens, and its bar says why and offers to move it.
    #[test]
    fn a_session_whose_agent_lost_its_folder_opens_that_agent() {
        use crate::state::resume::{self, FolderState};

        let session = SessionId::new("session-1".to_owned());
        let mut exited = summary(1, AgentStatus::Exited);
        exited.session = Some(session.clone());
        let mut state = state_with(vec![summary(2, AgentStatus::Idle), exited]);
        state.ui.selected = Some(AgentId::new(2));
        let resume_session = |state: &mut AppState, session: SessionId| {
            let gone = ErrorBody::new(
                ErrorCode::NotFound,
                "the folder /work/project-1 no longer exists".to_owned(),
            );
            apply_response(
                state,
                &mut Drafts::default(),
                Method::SessionsResume,
                Purpose::ResumeSession {
                    project: None,
                    session,
                    profile: ProfileId::DEFAULT,
                },
                Err(RequestError::Failed(gone)),
                MACHINE,
            );
        };

        resume_session(&mut state, SessionId::new("session-9".to_owned()));
        let notes_for_another_session = state.ui.errors.len();
        resume_session(&mut state, session);

        assert_eq!(notes_for_another_session, 1, "no agent holds it: a note");
        assert_eq!(state.ui.selected, Some(AgentId::new(1)));
        assert_eq!(
            resume::refusal(&state.agents[&AgentId::new(1)]).map(|refusal| refusal.folder_state),
            Some(FolderState::Gone)
        );
        assert_eq!(state.ui.errors.len(), 1, "the bar says it, not a note");
    }

    fn draft_of(text: &str) -> Draft {
        Draft {
            text: text.to_owned(),
            ..Draft::default()
        }
    }

    #[test]
    fn a_refused_schedule_brings_the_message_back_after_the_text_typed_since() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Also run the linter".to_owned();
        let body = ErrorBody::new(
            ErrorCode::InvalidRequest,
            "a message can wait at most 30 days".to_owned(),
        );

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentSchedulePrompt,
            Purpose::Schedule {
                agent,
                draft: draft_of("Deploy the fix"),
            },
            Err(RequestError::Failed(body)),
            MACHINE,
        );

        assert_eq!(
            drafts.draft(agent).map(|draft| draft.text.as_str()),
            Some("Also run the linter\n\nDeploy the fix")
        );
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(
            notes,
            ["The message was not scheduled: a message can wait at most 30 days"]
        );
    }

    #[test]
    fn an_older_daemon_asks_for_its_update_to_send_later() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        let unknown = "unknown method `agent.schedule_prompt` at line 1 column 34";

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentSchedulePrompt,
            Purpose::Schedule {
                agent,
                draft: draft_of("Deploy the fix"),
            },
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::InvalidRequest,
                unknown.to_owned(),
            ))),
            MACHINE,
        );

        assert_eq!(drafts.draft(agent), Some(&draft_of("Deploy the fix")));
        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(
            notes,
            ["This machine's daemon is older than the app: update it to send messages later."]
        );
    }

    /// "Send now" of a message that waits for the turn's end is no send-later request.
    #[test]
    fn a_queued_message_refused_says_why_without_naming_send_later() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let pending = send_later::Pending::Queued {
            agent,
            prompt: PromptId::new(4),
        };
        let unknown = "unknown method `agent.send_queued` at line 1 column 30";

        apply_response(
            &mut state,
            &mut Drafts::default(),
            Method::AgentSendQueued,
            Purpose::Pending { pending },
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::InvalidRequest,
                unknown.to_owned(),
            ))),
            MACHINE,
        );

        let notes: Vec<&str> = state
            .ui
            .errors
            .iter()
            .map(|note| note.text.as_str())
            .collect();
        assert_eq!(notes, [format!("agent.send_queued failed: {unknown}")]);
    }

    #[test]
    fn an_edited_message_comes_back_to_the_composer() {
        let mut state = connected_with_selection();
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();

        apply_response(
            &mut state,
            &mut drafts,
            Method::AgentCancelScheduled,
            Purpose::EditScheduled {
                agent,
                prompt: ScheduledPromptId::new(1),
            },
            Ok(ResponseBody::CancelledPrompt {
                prompt: Prompt {
                    text: "Deploy the fix".to_owned(),
                    images: Vec::new(),
                },
            }),
            MACHINE,
        );

        assert_eq!(drafts.draft(agent), Some(&draft_of("Deploy the fix")));
        assert!(state.ui.errors.is_empty());
    }
}
