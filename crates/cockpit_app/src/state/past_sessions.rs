//! The "Resume a session" tab beyond its local filter: the search inside the conversations, the
//! session a pasted id names, and the sessions older than those listed.
//!
//! A daemon that gives each profile's count with `sessions.list` knows all three
//! (`MachineState::session_counts`). Against an older one the tab lists what `sessions.list`
//! gave, filtered by title or folder.
//!
//! The daemon reads the sessions of Claude Code itself, and counts them. A program that keeps its
//! own has no count until it is asked: the tab then asks for its first page with
//! `sessions.older`, once it opens on such a profile, as the daemon starts the program for it.
//!
//! The search and the lookup follow the page: a keystroke and the pause after it set what the
//! form wants (`ResumeForm::settled`, `ResumeForm::lookup`), and [`needed_requests`] asks the
//! daemon, or cancels a search that nothing shows any more.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cockpit_protocol::{
    AcpProgram, Capability, HarnessKind, MIN_SEARCH_QUERY_CHARS, MatchedLine, PastSession, Profile,
    ProfileId, Request, SearchOutcome, SearchScope, SessionCount, SessionCursor, SessionId,
    SessionLookupParams, SessionMatch, SessionSearchEnd, SessionSearchId, SessionSearchParams,
    SessionSearchProgress, SessionsOlderParams, Speaker, Timestamp,
};

use super::app_state::{self, AppState, Loadable, MachineState};
use super::drafts::Drafts;
use super::product::Product;
use super::requests::{Outgoing, Purpose};
use super::ui_state::{NewAgentForm, NewAgentTab};
use super::{actions, harnesses, profiles};
use crate::daemon_label::DaemonPlace;
use crate::format;
use crate::machine::MachineId;

/// How long the search field must stay still before the search inside the conversations starts.
pub const SEARCH_PAUSE: Duration = Duration::from_millis(500);

/// The headings of the tab's sections.
pub const TITLED_HEADING: &str = "Title or folder";
pub const FOUND_HEADING: &str = "Found inside conversations";
pub const ID_HEADING: &str = "Session with this ID";

pub const SHOW_OLDER: &str = "Show older sessions";

/// The placeholder of the search field. `searches`: the daemon searches the conversations.
pub fn search_placeholder(searches: bool) -> &'static str {
    if searches {
        "Find a session by its title, folder or what was said, or paste its ID"
    } else {
        "Find a session by its title or folder"
    }
}

/// What the tab says it lists.
pub fn listed_note(state: &AppState, machine: &str) -> String {
    let whose = match profiles::resume_profile(state) {
        Some(_) => "This profile's sessions",
        None => "Sessions",
    };
    format!("{whose} on {machine} that no agent runs now, newest first.")
}

/// What the tab says when it lists nothing.
pub fn nothing_listed(state: &AppState, drafts: &Drafts) -> &'static str {
    if drafts.new_agent.sessions.is_searching() {
        "No session matches."
    } else if profiles::resume_profile(state).is_some() {
        "No past session of this profile."
    } else {
        "No past session."
    }
}

/// What the "Resume a session" tab keeps of its search and lookup, on the new agent form.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResumeForm {
    /// The box "Include Claude's answers" is ticked.
    pub include_answers: bool,
    /// The query once the field stayed still for [`SEARCH_PAUSE`], trimmed: the search inside the
    /// conversations it wants. `None` while the user types, and for a query too short or an id.
    pub settled: Option<String>,
    /// The session the query names by its id.
    pub lookup: Option<SessionLookup>,
}

impl ResumeForm {
    pub fn scope(&self) -> SearchScope {
        if self.include_answers {
            SearchScope::PromptsAndAnswers
        } else {
            SearchScope::Prompts
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLookup {
    pub session: SessionId,
    /// The machine asked, which a change of the page's machine asks again.
    pub machine: MachineId,
    /// The session in each profile that has it.
    pub found: Loadable<Vec<PastSession>>,
}

/// A search inside the conversations of one profile of a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationSearch {
    pub id: SessionSearchId,
    pub profile: ProfileId,
    pub query: String,
    pub scope: SearchScope,
    pub searched: u32,
    pub total: u32,
    /// Newest session first, one per session.
    pub found: Vec<SessionMatch>,
    pub run: SearchRun,
    /// `found` is the previous search's, which stays on screen until this one first reports.
    pub carried: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchRun {
    Running,
    Ended(SearchOutcome),
    /// The app stopped it: a keystroke, or the tab or the page closed. The same query searches
    /// again.
    Cancelled,
    Failed(String),
}

/// `sessions.older` for one profile, while it runs or after it failed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum OlderSessions {
    #[default]
    Idle,
    /// Asked for at that moment.
    Loading(Instant),
    Failed(String),
}

impl OlderSessions {
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }
}

/// The program the daemon starts to ask it for its sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartingProgram {
    /// "Starting opencode to list its sessions".
    pub words: String,
    pub since: Instant,
}

impl StartingProgram {
    /// "45 s".
    pub fn waited(&self, now: Instant) -> String {
        format::duration(now.saturating_duration_since(self.since))
    }
}

/// What the tab shows under its search field, once the past sessions loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeView {
    /// The sessions whose title or folder holds the query, without headings: the query is too
    /// short for a search, or the daemon predates it.
    Plain(Vec<PastSession>),
    Sections {
        titled: Vec<PastSession>,
        found: FoundSection,
    },
    /// The query is a session's id.
    Id(IdSection),
}

impl ResumeView {
    /// Every row the keys and the pointer move through, in their order on screen.
    pub fn rows(&self) -> Vec<&PastSession> {
        match self {
            Self::Plain(sessions) => sessions.iter().collect(),
            Self::Sections { titled, found } => titled
                .iter()
                .chain(found.rows.iter().map(|row| &row.session))
                .collect(),
            Self::Id(IdSection::Found(session)) => vec![session],
            Self::Id(_) => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundSection {
    pub rows: Vec<SessionMatch>,
    pub status: SearchStatus,
}

/// What the head of "Found inside conversations" says beside its title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchStatus {
    /// With a spinner: "212 of 540 sessions".
    Running(String),
    /// Once the search ended: why it stopped, or that nothing matched.
    Ended(String),
    Quiet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdSection {
    Loading,
    Found(PastSession),
    /// An agent runs the session: the tab does not offer it.
    Running,
    /// Only other profiles have it, or none, as the sentence says.
    Missing(String),
    Failed(String),
}

impl IdSection {
    /// What the section says in the place of a session.
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Loading => Some("Looking for this session…".to_owned()),
            Self::Found(_) => None,
            Self::Running => Some("An agent runs this session now.".to_owned()),
            Self::Missing(text) => Some(text.clone()),
            Self::Failed(message) => Some(format!("The session could not be looked up: {message}")),
        }
    }
}

/// "The 100 newest of 540 sessions." under the list, with "Show older sessions".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foot {
    pub text: String,
    pub older: OlderSessions,
}

/// Whether the daemon knows the search, the lookup and `sessions.older`: it gave the counts with
/// the sessions. `None` until the sessions load.
pub fn supports(known: &MachineState) -> Option<bool> {
    match &known.sessions {
        Loadable::Loaded(_) => Some(known.session_counts.is_some()),
        Loadable::NotRequested | Loadable::Loading | Loadable::Failed(_) => None,
    }
}

/// `sessions.list` answered: the counts tell a daemon that knows the rest.
pub fn listed(known: &mut MachineState, totals: Option<Vec<SessionCount>>) {
    known.session_counts = totals.map(|totals| {
        totals
            .into_iter()
            .map(|count| (count.profile, count.sessions))
            .collect()
    });
    // A page on its way still brings its sessions: asking for it again would start the program
    // twice.
    known.older_sessions.retain(|_, older| older.is_loading());
}

/// What the tab lists for the page's profile, as far as it loaded: `sessions.list`, and the first
/// page of a program that keeps its own sessions.
pub fn listing(state: &AppState) -> Loadable<()> {
    let Some(form) = form(state) else {
        return Loadable::NotRequested;
    };
    let Some(known) = state.machines.get(form.machine) else {
        return Loadable::NotRequested;
    };
    match &known.sessions {
        Loadable::Loaded(_) => {}
        Loadable::NotRequested => return Loadable::NotRequested,
        Loadable::Loading => return Loadable::Loading,
        Loadable::Failed(message) => return Loadable::Failed(message.clone()),
    }
    let profile = profiles::new_agent_profile(state, form);
    let counted = known
        .session_counts
        .as_ref()
        .is_none_or(|counts| counts.contains_key(&profile));
    let harness = harness(state);
    if counted || !harnesses::offers(state, form.machine, harness, Capability::PastSessions) {
        return Loadable::Loaded(());
    }
    match known.older_sessions.get(&profile) {
        None | Some(OlderSessions::Idle) => Loadable::NotRequested,
        Some(OlderSessions::Loading(_)) => Loadable::Loading,
        Some(OlderSessions::Failed(message)) => Loadable::Failed(message.clone()),
    }
}

/// What the tab says while the daemon starts the profile's program to ask it for its sessions,
/// which can take long. It reads those of Claude Code itself.
pub fn starting_program(state: &AppState) -> Option<StartingProgram> {
    let form = form(state)?;
    let profile = profiles::new_agent_profile(state, form);
    let known = state.machines.get(form.machine)?;
    let Some(&OlderSessions::Loading(since)) = known.older_sessions.get(&profile) else {
        return None;
    };
    (harness(state) != HarnessKind::ClaudeCode).then(|| {
        let program = profiles::product(state, form.machine, profile);
        StartingProgram {
            words: format!("Starting {} to list its sessions", program.named()),
            since,
        }
    })
}

/// Whether the search inside the conversations and the lookup of an id work for the page's
/// profile.
pub fn searches(state: &AppState) -> bool {
    form(state).is_some_and(|form| {
        state.machines.get(form.machine).and_then(supports) == Some(true)
            && !harnesses::lacks(
                state,
                form.machine,
                harness(state),
                Capability::SessionSearch,
            )
    })
}

/// The daemon answered `unknown method` to one of the requests that came with the counts: it is
/// older than they are.
fn older_daemon(known: &mut MachineState) {
    known.session_counts = None;
    known.session_search = None;
    known.older_sessions.clear();
}

/// A session id, as Claude Code names sessions: a UUID, in either case.
pub fn parse_session_id(query: &str) -> Option<SessionId> {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let text = query.trim();
    let groups: Vec<&str> = text.split('-').collect();
    let is_id = groups.len() == GROUPS.len()
        && groups.iter().zip(GROUPS).all(|(group, length)| {
            group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
        });
    is_id.then(|| SessionId::new(text.to_ascii_lowercase()))
}

/// The query, trimmed, when it is long enough to search the conversations and names no session.
fn searchable(query: &str) -> Option<&str> {
    let text = query.trim();
    (text.chars().count() >= MIN_SEARCH_QUERY_CHARS && parse_session_id(text).is_none())
        .then_some(text)
}

fn form(state: &AppState) -> Option<&NewAgentForm> {
    state.ui.pages.new_agent()
}

/// The program of the page's profile.
pub fn harness(state: &AppState) -> HarnessKind {
    form(state).map_or_else(HarnessKind::default, |form| {
        let profile = profiles::new_agent_profile(state, form);
        profiles::harness(state, form.machine, profile)
    })
}

/// Why the tab lists nothing for the page's profile: its program keeps no sessions the daemon can
/// list.
pub fn unavailable(state: &AppState) -> Option<String> {
    let form = form(state)?;
    let harness = harness(state);
    harnesses::lacks(state, form.machine, harness, Capability::PastSessions).then(|| {
        let id = profiles::new_agent_profile(state, form);
        let program = profiles::product(state, form.machine, id);
        format!(
            "Yetack does not list the past sessions of {}.",
            program.named()
        )
    })
}

fn form_mut(state: &mut AppState) -> Option<&mut NewAgentForm> {
    state.ui.pages.new_agent_mut()
}

/// The query changed: whether the state must change too. A keystroke otherwise changes the drafts
/// alone, so that typing does not render the rest of the window.
pub fn typed_needs_state(state: &AppState, drafts: &Drafts) -> bool {
    let mut copy = ResumeChange::default();
    plan_typed(state, drafts, &mut copy);
    copy != ResumeChange::default()
}

/// What a keystroke changes in the state: a search that no longer fits the query stops, and an
/// id is looked up.
pub fn typed(state: &mut AppState, drafts: &Drafts) {
    let mut change = ResumeChange::default();
    plan_typed(state, drafts, &mut change);
    if let Some(form) = form_mut(state) {
        if change.unsettle {
            form.resume.settled = None;
        }
        if let Some(lookup) = change.lookup {
            form.resume.lookup = lookup;
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ResumeChange {
    unsettle: bool,
    lookup: Option<Option<SessionLookup>>,
}

fn plan_typed(state: &AppState, drafts: &Drafts, change: &mut ResumeChange) {
    let Some(form) = form(state) else {
        return;
    };
    let query = drafts.new_agent.sessions.query.trim();
    // After a failure, a keystroke lets the same query settle again and search again.
    if form
        .resume
        .settled
        .as_deref()
        .is_some_and(|settled| settled != query || search_failed(state, form.machine))
    {
        change.unsettle = true;
    }
    let wanted = parse_session_id(query);
    let asked = form.resume.lookup.as_ref().map(|lookup| &lookup.session);
    if wanted.as_ref() != asked {
        change.lookup = Some(wanted.map(|session| SessionLookup {
            session,
            machine: form.machine,
            found: Loadable::NotRequested,
        }));
    }
}

/// Whether the field has stayed still long enough for its query to search the conversations.
pub fn pause_ended(state: &AppState, drafts: &Drafts, now: Instant) -> bool {
    let Some(form) = form(state) else {
        return false;
    };
    let draft = &drafts.new_agent;
    let still = draft
        .session_typed_at
        .is_none_or(|typed| now.saturating_duration_since(typed) >= SEARCH_PAUSE);
    let query = searchable(&draft.sessions.query);
    still && query.is_some() && form.resume.settled.as_deref() != query
}

/// The pause after the last keystroke ended: the form wants its query searched, again after a
/// failure.
pub fn settle(state: &mut AppState, drafts: &Drafts, now: Instant) {
    if !pause_ended(state, drafts, now) {
        return;
    }
    let query = searchable(&drafts.new_agent.sessions.query).map(str::to_owned);
    let Some(form) = form_mut(state) else {
        return;
    };
    form.resume.settled = query;
    let machine = form.machine;
    if let Some(search) = state
        .machines
        .get_mut(machine)
        .and_then(|known| known.session_search.as_mut())
        .filter(|search| matches!(search.run, SearchRun::Failed(_)))
    {
        search.run = SearchRun::Cancelled;
    }
}

fn search_failed(state: &AppState, machine: MachineId) -> bool {
    state
        .machines
        .get(machine)
        .and_then(|known| known.session_search.as_ref())
        .is_some_and(|search| matches!(search.run, SearchRun::Failed(_)))
}

/// The box of the agent's answers was ticked or unticked: the search runs again at once.
pub fn toggle_answers(state: &mut AppState, drafts: &Drafts) {
    let query = searchable(&drafts.new_agent.sessions.query).map(str::to_owned);
    if let Some(form) = form_mut(state) {
        form.resume.include_answers = !form.resume.include_answers;
        form.resume.settled = query;
    }
}

/// What the search wants of the daemon and what it no longer wants, and the lookup.
pub fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    let mut wanted = wanted_search(state);
    let page_open = form(state).is_some();
    let machines: Vec<MachineId> = state.machines.all().map(|(id, _)| id).collect();
    for machine in machines {
        let ours = wanted.take_if(|(at, _)| *at == machine).map(|(_, key)| key);
        let Some(known) = state.machines.get_mut(machine) else {
            continue;
        };
        if let Some(key) = ours {
            let fits = known
                .session_search
                .as_ref()
                .is_some_and(|search| key.matches(search) && search.run != SearchRun::Cancelled);
            if !fits {
                requests.push(start_search(known, machine, key));
            }
            continue;
        }
        if let Some(search) = known
            .session_search
            .as_mut()
            .filter(|search| search.run == SearchRun::Running)
        {
            search.run = SearchRun::Cancelled;
            requests.push(Outgoing {
                request: Request::SessionsSearchCancel,
                purpose: Purpose::SessionSearchCancel,
                to: machine,
            });
        }
        // The page that opens next starts without these results.
        if !page_open {
            known.session_search = None;
        }
    }
    requests.extend(lookup_request(state));
    let on_the_tab = form(state).is_some_and(|form| form.tab == NewAgentTab::Resume);
    if on_the_tab && listing(state) == Loadable::NotRequested {
        requests.extend(first_page_request(state));
    }
    requests
}

/// The first page of a program that keeps its own sessions, once `sessions.list` answered.
fn first_page_request(state: &mut AppState) -> Vec<Outgoing> {
    let listed = form(state)
        .and_then(|form| state.machines.get(form.machine))
        .is_some_and(|known| known.sessions.loaded().is_some());
    if listed {
        show_older(state)
    } else {
        Vec::new()
    }
}

/// What tells one search from another: its profile, its query and its scope.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchKey {
    profile: ProfileId,
    query: String,
    scope: SearchScope,
}

impl SearchKey {
    fn matches(&self, search: &ConversationSearch) -> bool {
        self.profile == search.profile && self.query == search.query && self.scope == search.scope
    }
}

/// The search the open "Resume a session" tab shows, on its machine, once the daemon is known
/// to have it.
fn wanted_search(state: &AppState) -> Option<(MachineId, SearchKey)> {
    let form = form(state).filter(|form| form.tab == NewAgentTab::Resume)?;
    let query = form.resume.settled.clone()?;
    let known = state.machines.get(form.machine)?;
    if !known.is_connected() || !searches(state) {
        return None;
    }
    let key = SearchKey {
        profile: profiles::new_agent_profile(state, form),
        query,
        scope: form.resume.scope(),
    };
    Some((form.machine, key))
}

fn start_search(known: &mut MachineState, machine: MachineId, key: SearchKey) -> Outgoing {
    let id = known.next_search;
    known.next_search = id.next();
    let previous = known
        .session_search
        .take()
        .filter(|search| search.profile == key.profile);
    let (found, total, carried) = match previous {
        Some(search) => (search.found, search.total, true),
        None => (Vec::new(), 0, false),
    };
    known.session_search = Some(ConversationSearch {
        id,
        profile: key.profile,
        query: key.query.clone(),
        scope: key.scope,
        searched: 0,
        total,
        found,
        run: SearchRun::Running,
        carried,
    });
    Outgoing {
        request: Request::SessionsSearch(SessionSearchParams {
            search: id,
            profile: key.profile,
            query: key.query,
            scope: key.scope,
        }),
        purpose: Purpose::SessionSearch { search: id },
        to: machine,
    }
}

fn lookup_request(state: &mut AppState) -> Option<Outgoing> {
    let machine = form(state)?.machine;
    let connected = state
        .machines
        .get(machine)
        .is_some_and(MachineState::is_connected);
    let supported = connected && searches(state);
    let form = form_mut(state)?;
    let lookup = form.resume.lookup.as_mut()?;
    if lookup.machine != machine {
        lookup.machine = machine;
        lookup.found = Loadable::NotRequested;
    }
    if !supported || lookup.found != Loadable::NotRequested {
        return None;
    }
    lookup.found = Loadable::Loading;
    let session = lookup.session.clone();
    Some(Outgoing {
        request: Request::SessionsLookup(SessionLookupParams {
            session: session.clone(),
        }),
        purpose: Purpose::SessionLookup { session },
        to: machine,
    })
}

/// Progress of a search from `machine`'s daemon. Only the machine's current search takes it.
/// After the answer, a late one adds its matches alone.
pub fn progress(state: &mut AppState, machine: MachineId, progress: SessionSearchProgress) {
    let Some(search) = state
        .machines
        .get_mut(machine)
        .and_then(|known| known.session_search.as_mut())
        .filter(|search| search.id == progress.search)
    else {
        return;
    };
    take_over(search);
    if search.run == SearchRun::Running {
        search.searched = progress.searched;
        search.total = progress.total;
    }
    merge(&mut search.found, progress.found);
}

/// The search's first progress or answer: the previous search's results go.
fn take_over(search: &mut ConversationSearch) {
    if search.carried {
        search.found.clear();
        search.carried = false;
    }
}

fn merge(found: &mut Vec<SessionMatch>, more: Vec<SessionMatch>) {
    for one in more {
        let known = found.iter().any(|kept| {
            kept.session.id == one.session.id && kept.session.profile == one.session.profile
        });
        if !known {
            found.push(one);
        }
    }
}

/// What `sessions.search` answered.
pub enum SearchAnswer {
    Ended(SessionSearchEnd),
    OlderDaemon,
    /// The connection dropped: the search runs again once it is back.
    Lost,
    Failed(String),
}

pub fn search_answered(
    state: &mut AppState,
    machine: MachineId,
    search: SessionSearchId,
    answer: SearchAnswer,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    if let SearchAnswer::OlderDaemon = answer {
        older_daemon(known);
        return;
    }
    let Some(current) = known
        .session_search
        .as_mut()
        .filter(|current| current.id == search)
    else {
        return;
    };
    match answer {
        SearchAnswer::Ended(end) => {
            take_over(current);
            current.searched = end.searched;
            current.total = end.total;
            merge(&mut current.found, end.found);
            current.run = match end.outcome {
                SearchOutcome::Cancelled => SearchRun::Cancelled,
                outcome => SearchRun::Ended(outcome),
            };
        }
        SearchAnswer::Lost => current.run = SearchRun::Cancelled,
        SearchAnswer::Failed(message) => {
            take_over(current);
            current.run = SearchRun::Failed(message);
        }
        SearchAnswer::OlderDaemon => {}
    }
}

/// What `sessions.lookup` answered.
pub enum LookupAnswer {
    Found(Vec<PastSession>),
    OlderDaemon,
    Lost,
    Failed(String),
}

pub fn lookup_answered(
    state: &mut AppState,
    machine: MachineId,
    session: &SessionId,
    answer: LookupAnswer,
) {
    if let LookupAnswer::OlderDaemon = answer
        && let Some(known) = state.machines.get_mut(machine)
    {
        older_daemon(known);
    }
    let Some(lookup) = form_mut(state)
        .and_then(|form| form.resume.lookup.as_mut())
        .filter(|lookup| lookup.machine == machine && lookup.session == *session)
    else {
        return;
    };
    lookup.found = match answer {
        LookupAnswer::Found(sessions) => Loadable::Loaded(sessions),
        LookupAnswer::Lost => Loadable::NotRequested,
        LookupAnswer::OlderDaemon => Loadable::Loaded(Vec::new()),
        LookupAnswer::Failed(message) => Loadable::Failed(message),
    };
}

/// "Show older sessions": the next 100 sessions of the page's profile.
pub fn show_older(state: &mut AppState) -> Vec<Outgoing> {
    let Some(form) = form(state) else {
        return Vec::new();
    };
    let machine = form.machine;
    let profile = profiles::new_agent_profile(state, form);
    let Some(known) = state.machines.get_mut(machine) else {
        return Vec::new();
    };
    let older = known.older_sessions.get(&profile);
    if older.is_some_and(OlderSessions::is_loading) || !known.is_connected() {
        return Vec::new();
    }
    let oldest = known
        .sessions
        .loaded()
        .into_iter()
        .flatten()
        .filter(|session| session.profile == profile)
        .min_by(|left, right| {
            (left.last_activity, &left.id).cmp(&(right.last_activity, &right.id))
        });
    // When `sessions.list` gave none of the profile's sessions, the page starts from the newest.
    let cursor = oldest.map(|oldest| SessionCursor {
        last_activity: oldest.last_activity,
        id: oldest.id.clone(),
    });
    let page = OlderPage {
        profile,
        program: program_of(known, profile).cloned(),
        after: cursor.as_ref().map(|cursor| cursor.id.clone()),
    };
    let loading = OlderSessions::Loading(Instant::now());
    known.older_sessions.insert(profile, loading);
    vec![Outgoing {
        request: Request::SessionsOlder(SessionsOlderParams {
            profile,
            after: cursor,
        }),
        purpose: Purpose::OlderSessions(page),
        to: machine,
    }]
}

/// A page of older sessions on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OlderPage {
    pub profile: ProfileId,
    /// The program asked, of a profile that names one.
    pub program: Option<AcpProgram>,
    /// The session the page follows. `None` for a page from the newest.
    pub after: Option<SessionId>,
}

fn program_of(known: &MachineState, profile: ProfileId) -> Option<&AcpProgram> {
    known
        .profiles
        .iter()
        .find(|listed| listed.id == profile)?
        .program
        .as_ref()
}

/// Whether the page still continues the profile's list. The profile may have another program
/// since, and a list read again may not hold the session the page follows: the page would then
/// leave out the ones between.
pub fn page_follows(state: &AppState, machine: MachineId, page: &OlderPage) -> bool {
    let Some(known) = state.machines.get(machine) else {
        return false;
    };
    let listed = |after: &SessionId| {
        known.sessions.loaded().is_some_and(|sessions| {
            sessions
                .iter()
                .any(|session| session.profile == page.profile && session.id == *after)
        })
    };
    program_of(known, page.profile) == page.program.as_ref()
        && page.after.as_ref().is_none_or(listed)
}

/// "Try again" under a list that did not load: forgets the failure of `sessions.list`, else the
/// one of the program that keeps its own sessions. [`needed_requests`] then asks again, once the
/// machine is connected.
pub fn list_again(state: &mut AppState) {
    let Some(form) = form(state) else {
        return;
    };
    let machine = form.machine;
    let profile = profiles::new_agent_profile(state, form);
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    if matches!(known.sessions, Loadable::Failed(_)) {
        known.sessions = Loadable::NotRequested;
    } else if matches!(
        known.older_sessions.get(&profile),
        Some(OlderSessions::Failed(_))
    ) {
        known.older_sessions.remove(&profile);
    }
}

/// The machine's profiles are now `profiles`: the sessions of one that is gone, or that has
/// another program now, are forgotten.
pub(super) fn profiles_changed(known: &mut MachineState, profiles: &[Profile]) {
    let kept = |before: &Profile| {
        profiles
            .iter()
            .any(|now| now.id == before.id && now.program == before.program)
    };
    let gone: Vec<ProfileId> = known
        .profiles
        .iter()
        .filter(|before| !kept(before))
        .map(|before| before.id)
        .collect();
    for profile in gone {
        if let Some(sessions) = known.sessions.loaded_mut() {
            sessions.retain(|session| session.profile != profile);
        }
        if let Some(counts) = &mut known.session_counts {
            counts.remove(&profile);
        }
        // The answer of a page on its way is dropped: see [`page_follows`].
        let older = known.older_sessions.get(&profile);
        if !older.is_some_and(OlderSessions::is_loading) {
            known.older_sessions.remove(&profile);
        }
    }
}

/// What `sessions.older` answered.
pub enum OlderAnswer {
    Sessions {
        sessions: Vec<PastSession>,
        totals: Option<Vec<SessionCount>>,
    },
    OlderDaemon,
    /// The connection dropped, or the page no longer follows the list ([`page_follows`]): the
    /// button, or the tab, asks again.
    Lost,
    Failed(String),
}

pub fn older_answered(
    state: &mut AppState,
    machine: MachineId,
    profile: ProfileId,
    answer: OlderAnswer,
) {
    let Some(known) = state.machines.get_mut(machine) else {
        return;
    };
    match answer {
        OlderAnswer::Sessions { sessions, totals } => {
            known.older_sessions.remove(&profile);
            let mut ended = None;
            if let Some(listed) = known.sessions.loaded_mut() {
                let held: BTreeSet<(SessionId, ProfileId)> = listed
                    .iter()
                    .map(|session| (session.id.clone(), session.profile))
                    .collect();
                let before = listed.len();
                listed.extend(
                    sessions
                        .into_iter()
                        .filter(|session| !held.contains(&(session.id.clone(), session.profile))),
                );
                // The count includes files that are not sessions, which no page brings: an empty
                // page ends the list, and the count becomes what is listed.
                if listed.len() == before {
                    let of_profile = listed
                        .iter()
                        .filter(|session| session.profile == profile)
                        .count();
                    ended = Some(u32::try_from(of_profile).unwrap_or(u32::MAX));
                }
            }
            if let Some(counts) = &mut known.session_counts {
                for count in totals.into_iter().flatten() {
                    counts.insert(count.profile, count.sessions);
                }
                if let Some(listed) = ended {
                    counts.insert(profile, listed);
                }
            }
        }
        OlderAnswer::OlderDaemon => older_daemon(known),
        OlderAnswer::Lost => {
            known.older_sessions.remove(&profile);
        }
        OlderAnswer::Failed(message) => {
            known
                .older_sessions
                .insert(profile, OlderSessions::Failed(message));
        }
    }
}

/// The sessions agents run now, which the tab does not offer.
fn running_sessions(state: &AppState) -> BTreeSet<&SessionId> {
    state
        .agents
        .values()
        .filter_map(|entry| app_state::own_session(&entry.summary))
        .collect()
}

/// What the tab shows under its search field.
pub fn view(state: &AppState, drafts: &Drafts) -> ResumeView {
    let titled: Vec<PastSession> = actions::listed_sessions(state, drafts)
        .into_iter()
        .cloned()
        .collect();
    let Some(form) = form(state) else {
        return ResumeView::Plain(titled);
    };
    let known = state.machines.get(form.machine);
    let supported = searches(state);
    let query = &drafts.new_agent.sessions.query;
    if supported && let Some(lookup) = &form.resume.lookup {
        return ResumeView::Id(id_section(state, form, lookup));
    }
    let profile = profiles::new_agent_profile(state, form);
    let search = known
        .and_then(|known| known.session_search.as_ref())
        .filter(|search| search.profile == profile);
    let (true, Some(_), Some(search)) = (supported, searchable(query), search) else {
        return ResumeView::Plain(titled);
    };
    let running = running_sessions(state);
    let shown: BTreeSet<&SessionId> = titled.iter().map(|session| &session.id).collect();
    let rows: Vec<SessionMatch> = search
        .found
        .iter()
        .filter(|row| !running.contains(&row.session.id) && !shown.contains(&row.session.id))
        .cloned()
        .collect();
    let status = search_status(search, rows.is_empty());
    ResumeView::Sections {
        titled,
        found: FoundSection { rows, status },
    }
}

/// `no_rows` is true when the section shows none of the matches, as they are listed above or
/// running.
fn search_status(search: &ConversationSearch, no_rows: bool) -> SearchStatus {
    let sessions = |count: u32| {
        format::count(
            usize::try_from(count).unwrap_or(usize::MAX),
            "session",
            "sessions",
        )
    };
    let searched = |reason: String| {
        format!(
            "Searched {} of {}: {reason}.",
            search.searched,
            sessions(search.total)
        )
    };
    match &search.run {
        SearchRun::Running => {
            SearchStatus::Running(format!("{} of {}", search.searched, sessions(search.total)))
        }
        SearchRun::Ended(SearchOutcome::TimeLimit { seconds }) => {
            SearchStatus::Ended(searched(format!("stopped after {seconds} s")))
        }
        SearchRun::Ended(SearchOutcome::MatchLimit { matches }) => {
            SearchStatus::Ended(searched(format!("stopped at {matches} matches")))
        }
        SearchRun::Ended(SearchOutcome::Complete) if search.found.is_empty() => {
            SearchStatus::Ended("No conversation mentions it.".to_owned())
        }
        SearchRun::Ended(SearchOutcome::Complete) if no_rows => {
            SearchStatus::Ended("No other conversation mentions it.".to_owned())
        }
        SearchRun::Failed(message) => SearchStatus::Ended(format!("The search failed: {message}")),
        SearchRun::Ended(SearchOutcome::Complete | SearchOutcome::Cancelled)
        | SearchRun::Cancelled => SearchStatus::Quiet,
    }
}

fn id_section(state: &AppState, form: &NewAgentForm, lookup: &SessionLookup) -> IdSection {
    let sessions = match &lookup.found {
        Loadable::NotRequested | Loadable::Loading => return IdSection::Loading,
        Loadable::Failed(message) => return IdSection::Failed(message.clone()),
        Loadable::Loaded(sessions) => sessions,
    };
    let machine = form.machine;
    let profile = profiles::new_agent_profile(state, form);
    if let Some(session) = sessions.iter().find(|session| session.profile == profile) {
        if running_sessions(state).contains(&session.id) {
            return IdSection::Running;
        }
        return IdSection::Found(session.clone());
    }
    let place = match profiles::known(state, machine).map(|known| &known.daemon) {
        Some(daemon) if daemon.place != DaemonPlace::Ssh => "this computer".to_owned(),
        Some(daemon) => daemon.machine.clone(),
        None => String::new(),
    };
    let name = |id: ProfileId| {
        profiles::label_of(state, machine, id)
            .map_or_else(|| "this profile".to_owned(), |label| label.name)
    };
    let other = sessions
        .iter()
        .find(|session| profiles::profile(state, machine, session.profile).is_some());
    let text = match other {
        Some(other) => format!(
            "No session of {} has this ID on {place}. {} has it: switch the profile above.",
            name(profile),
            name(other.profile)
        ),
        None => format!("No session has this ID on {place}."),
    };
    IdSection::Missing(text)
}

/// The foot under the list, while the profile has sessions older than those listed.
pub fn foot(state: &AppState, view: &ResumeView) -> Option<Foot> {
    if matches!(view, ResumeView::Id(_)) {
        return None;
    }
    let form = form(state)?;
    let known = state.machines.get(form.machine)?;
    let counts = known.session_counts.as_ref()?;
    let profile = profiles::new_agent_profile(state, form);
    let count = *counts.get(&profile)?;
    let running = running_sessions(state);
    let (mut shown, mut held) = (0_u32, 0_u32);
    let of_profile = known
        .sessions
        .loaded()?
        .iter()
        .filter(|session| session.profile == profile);
    for session in of_profile {
        if running.contains(&session.id) {
            held = held.saturating_add(1);
        } else {
            shown = shown.saturating_add(1);
        }
    }
    let total = count.saturating_sub(held);
    (shown < total).then(|| Foot {
        text: format!(
            "The {shown} newest of {}.",
            format::count(
                usize::try_from(total).unwrap_or(usize::MAX),
                "session",
                "sessions"
            )
        ),
        older: known
            .older_sessions
            .get(&profile)
            .cloned()
            .unwrap_or_default(),
    })
}

/// The counts of `sessions.list`, by profile.
pub type SessionCounts = BTreeMap<ProfileId, u32>;

/// The matched line as one text, for a tooltip: "Claude: …the login form keeps…".
pub fn matched_text(harness: HarnessKind, line: &MatchedLine) -> String {
    format!(
        "{}: {}{}{}",
        speaker_label(harness, line),
        line.before,
        line.matched,
        line.after
    )
}

pub fn speaker_label(harness: HarnessKind, line: &MatchedLine) -> &'static str {
    match line.speaker {
        Speaker::User => "You",
        Speaker::Agent => Product::from(harness).speaker(),
    }
}

/// When the session was last used, unless its program did not say.
pub fn last_used(session: &PastSession) -> Option<Timestamp> {
    (session.last_activity != Timestamp::from_unix_millis(0)).then_some(session.last_activity)
}

/// "12 turns", unless nothing counted them.
pub fn turns_text(session: &PastSession) -> Option<String> {
    let turns = usize::try_from(session.turns).unwrap_or(usize::MAX);
    (turns > 0).then(|| format::count(turns, "turn", "turns"))
}

/// The line under a session's title in the list: its first prompt, unless the title already
/// is that prompt.
pub fn prompt_line(session: &PastSession) -> Option<&str> {
    let prompt = session.first_prompt.as_deref()?;
    let title = session.title.as_str();
    let repeated = prompt == title
        || title
            .strip_suffix('…')
            .is_some_and(|start| prompt.starts_with(start));
    (!repeated).then_some(prompt)
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AgentId, AgentStatus, CredentialSource, Event, EventRecord, HarnessKind, ModelServerLogin,
        ResponseBody, Seq, SessionResumeParams,
    };

    use super::*;
    use crate::daemon_label::DaemonLabel;
    use crate::state::app_state::ConnectionState;
    use crate::state::fixtures::{
        MACHINE, acp_state, codex_state_on_an_older_daemon, here, profile_of, state_with, summary,
        the_machine, the_machine_mut,
    };
    use crate::state::pages::PageKey;
    use crate::state::{AgentEntry, apply, requests};

    const LOOKED_UP: &str = "0f9e8d7c-6b5a-4938-8271-605f4e3d2c1b";

    fn past(id: &str, title: &str, minutes_ago: u64) -> PastSession {
        PastSession {
            id: SessionId::new(id.to_owned()),
            title: title.to_owned(),
            folder: "/work/parser".into(),
            last_activity: Timestamp::from_unix_millis(100_000_000 - minutes_ago * 60_000),
            turns: 4,
            first_prompt: Some(format!("{title}, please")),
            profile: ProfileId::DEFAULT,
        }
    }

    fn found(id: &str, title: &str) -> SessionMatch {
        SessionMatch {
            session: past(id, title, 90),
            line: MatchedLine {
                speaker: Speaker::User,
                before: "…why does the ".to_owned(),
                matched: "lexer".to_owned(),
                after: " stop…".to_owned(),
            },
        }
    }

    fn count(sessions: u32) -> Option<Vec<SessionCount>> {
        Some(vec![SessionCount {
            profile: ProfileId::DEFAULT,
            sessions,
        }])
    }

    /// The new agent page on its "Resume a session" tab, with the sessions of a daemon that
    /// counts them.
    fn resume_tab(sessions: Vec<PastSession>) -> (AppState, Drafts) {
        let mut running = summary(7, AgentStatus::Idle);
        running.session = Some(SessionId::new("running".to_owned()));
        let mut state = state_with(vec![running]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let mut drafts = Drafts::default();
        actions::open_new_agent(&mut state, &mut drafts);
        if let Some(form) = form_mut(&mut state) {
            form.tab = NewAgentTab::Resume;
        }
        let known = the_machine_mut(&mut state);
        known.sessions = Loadable::Loaded(sessions);
        listed(known, count(250));
        (state, drafts)
    }

    fn sessions() -> Vec<PastSession> {
        vec![
            past("lexer", "Speed up the lexer", 30),
            past("running", "The lexer again", 5),
            past("docs", "Rewrite the error page", 60),
        ]
    }

    fn type_in(
        state: &mut AppState,
        drafts: &mut Drafts,
        text: &str,
        at: Instant,
    ) -> Vec<Outgoing> {
        actions::session_query(drafts, text.to_owned(), at);
        if typed_needs_state(state, drafts) {
            typed(state, drafts);
        }
        needed_requests(state)
    }

    /// Types `text`, waits for the pause, and gives the requests that follow.
    fn search_for(state: &mut AppState, drafts: &mut Drafts, text: &str) -> Vec<Outgoing> {
        let at = Instant::now();
        let mut requests = type_in(state, drafts, text, at);
        settle(state, drafts, at + SEARCH_PAUSE);
        requests.extend(needed_requests(state));
        requests
    }

    fn methods(requests: &[Outgoing]) -> Vec<&'static str> {
        requests
            .iter()
            .map(|outgoing| outgoing.request.method().as_str())
            .collect()
    }

    fn search(state: &AppState) -> &ConversationSearch {
        the_machine(state).session_search.as_ref().unwrap()
    }

    fn ended(state: &mut AppState, found: Vec<SessionMatch>, outcome: SearchOutcome) {
        let id = search(state).id;
        let end = SessionSearchEnd {
            search: id,
            searched: 40,
            total: 250,
            found,
            outcome,
        };
        search_answered(state, MACHINE, id, SearchAnswer::Ended(end));
    }

    fn ids(sessions: &[&PastSession]) -> Vec<String> {
        sessions
            .iter()
            .map(|session| session.id.as_str().to_owned())
            .collect()
    }

    #[test]
    fn a_program_without_past_sessions_searches_and_looks_up_nothing() {
        let (mut state, mut drafts) = resume_tab(Vec::new());
        the_machine_mut(&mut state).harnesses =
            the_machine(&codex_state_on_an_older_daemon(Vec::new()))
                .harnesses
                .clone();
        let mut asked = |state: &mut AppState, query: &str| {
            type_in(state, &mut drafts, query, Instant::now()).len()
        };

        assert_eq!(unavailable(&state), None);
        assert_eq!(asked(&mut state, LOOKED_UP), 1);
        the_machine_mut(&mut state).profiles = vec![profile_of(HarnessKind::Codex, 0, "Main")];
        asked(&mut state, "");
        assert_eq!(asked(&mut state, LOOKED_UP), 0);
        assert_eq!(
            unavailable(&state).as_deref(),
            Some("Yetack does not list the past sessions of Codex.")
        );
    }

    #[test]
    fn the_tab_says_what_it_lists_and_why_it_lists_nothing() {
        let (mut state, mut drafts) = resume_tab(Vec::new());
        let one_profile = (
            listed_note(&state, "atlas"),
            nothing_listed(&state, &drafts),
        );
        the_machine_mut(&mut state).profiles = vec![
            profile_of(HarnessKind::ClaudeCode, 0, "Personal"),
            profile_of(HarnessKind::ClaudeCode, 1, "Work"),
        ];

        let several = (
            listed_note(&state, "atlas"),
            nothing_listed(&state, &drafts),
        );
        actions::session_query(&mut drafts, "lexer".to_owned(), Instant::now());

        assert_eq!(
            one_profile,
            (
                "Sessions on atlas that no agent runs now, newest first.".to_owned(),
                "No past session."
            )
        );
        assert_eq!(
            several,
            (
                "This profile's sessions on atlas that no agent runs now, newest first.".to_owned(),
                "No past session of this profile."
            )
        );
        assert_eq!(nothing_listed(&state, &drafts), "No session matches.");
    }

    #[test]
    fn a_page_without_past_sessions_names_the_program_of_its_profile() {
        let said = |command: &str| {
            let (mut state, _) = resume_tab(Vec::new());
            let known = acp_state(command, Vec::new());
            the_machine_mut(&mut state).harnesses = the_machine(&known).harnesses.clone();
            the_machine_mut(&mut state).profiles = the_machine(&known).profiles.clone();
            for harness in &mut the_machine_mut(&mut state).harnesses {
                harness.capabilities.clear();
            }
            unavailable(&state).unwrap_or_default()
        };

        assert_eq!(
            said("opencode acp"),
            "Yetack does not list the past sessions of opencode."
        );
        assert_eq!(
            said("my-agent acp"),
            "Yetack does not list the past sessions of the agent."
        );
    }

    fn program() -> ProfileId {
        ProfileId::new(2)
    }

    /// The tab on the profile of a program that keeps its own sessions, beside one of Claude Code.
    fn program_tab() -> (AppState, Drafts) {
        let (mut state, drafts) = resume_tab(sessions());
        let known = acp_state("opencode acp", Vec::new());
        let opencode = the_machine(&known).profiles.first().unwrap().clone();
        the_machine_mut(&mut state).harnesses = the_machine(&known).harnesses.clone();
        the_machine_mut(&mut state).profiles = vec![
            profile(ProfileId::DEFAULT, "Personal"),
            Profile {
                id: program(),
                ..opencode
            },
        ];
        form_mut(&mut state).unwrap().profile = Some(program());
        (state, drafts)
    }

    fn program_answers(state: &mut AppState, sessions: Vec<PastSession>, total: u32) {
        let answer = OlderAnswer::Sessions {
            sessions,
            totals: Some(vec![SessionCount {
                profile: program(),
                sessions: total,
            }]),
        };
        older_answered(state, MACHINE, program(), answer);
    }

    fn of_program(id: &str, title: &str) -> PastSession {
        PastSession {
            profile: program(),
            ..past(id, title, 40)
        }
    }

    #[test]
    fn a_program_that_keeps_its_own_sessions_is_asked_once_the_tab_opens_on_its_profile() {
        let (mut state, drafts) = program_tab();
        form_mut(&mut state).unwrap().tab = NewAgentTab::Start;
        let elsewhere = needed_requests(&mut state);
        form_mut(&mut state).unwrap().tab = NewAgentTab::Resume;

        let asked = needed_requests(&mut state);
        let again = needed_requests(&mut state);
        let while_asked = listing(&state);
        program_answers(&mut state, vec![of_program("ses_1", "Fix the lexer")], 130);

        assert!(elsewhere.is_empty(), "{elsewhere:?}");
        assert_eq!(
            asked.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsOlder(SessionsOlderParams {
                profile: program(),
                after: None,
            }))
        );
        assert!(again.is_empty(), "{again:?}");
        assert_eq!(while_asked, Loadable::Loading);
        assert_eq!(listing(&state), Loadable::Loaded(()));
        let shown = view(&state, &drafts);
        assert_eq!(ids(&shown.rows()), ["ses_1"]);
        assert_eq!(
            foot(&state, &shown).map(|foot| foot.text),
            Some("The 1 newest of 130 sessions.".to_owned())
        );
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_program_that_keeps_no_session_is_asked_once() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);

        program_answers(&mut state, Vec::new(), 0);

        assert_eq!(listing(&state), Loadable::Loaded(()));
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_program_that_fails_is_asked_again_by_hand_and_a_lost_connection_by_itself() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);
        let failed = OlderAnswer::Failed("opencode did not start".to_owned());
        older_answered(&mut state, MACHINE, program(), failed);

        let shown = listing(&state);
        let by_itself = needed_requests(&mut state);
        let by_hand = show_older(&mut state);
        older_answered(&mut state, MACHINE, program(), OlderAnswer::Lost);
        let after_the_loss = needed_requests(&mut state);

        assert_eq!(shown, Loadable::Failed("opencode did not start".to_owned()));
        assert!(by_itself.is_empty(), "{by_itself:?}");
        assert_eq!(methods(&by_hand), ["sessions.older"]);
        assert_eq!(methods(&after_the_loss), ["sessions.older"]);
    }

    /// The page opened again while the program answered.
    #[test]
    fn a_new_list_keeps_waiting_for_the_program_asked_before_it() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);

        listed(the_machine_mut(&mut state), count(250));

        assert!(needed_requests(&mut state).is_empty());
        assert_eq!(listing(&state), Loadable::Loading);
    }

    /// The page opened again while a later page was on its way: alone, that page would leave out
    /// the newest sessions.
    #[test]
    fn a_later_page_that_arrives_after_a_new_list_starts_again_from_the_newest() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);
        program_answers(&mut state, vec![of_program("ses_1", "Fix the lexer")], 130);
        let later = show_older(&mut state).remove(0);
        let known = the_machine_mut(&mut state);
        known.sessions = Loadable::Loaded(sessions());
        listed(known, count(250));

        let older = PastSession {
            profile: program(),
            ..past("ses_2", "Rename the parser", 90)
        };
        requests::apply_response(
            &mut state,
            &mut Drafts::default(),
            later.request.method(),
            later.purpose,
            Ok(ResponseBody::Sessions {
                sessions: vec![older],
                totals: Some(vec![SessionCount {
                    profile: program(),
                    sessions: 130,
                }]),
            }),
            MACHINE,
        );
        let asked = needed_requests(&mut state);

        assert_eq!(
            asked.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsOlder(SessionsOlderParams {
                profile: program(),
                after: None,
            }))
        );
    }

    #[test]
    fn try_again_without_a_connection_asks_once_it_is_back() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);
        let failed = OlderAnswer::Failed("opencode did not start".to_owned());
        older_answered(&mut state, MACHINE, program(), failed);
        the_machine_mut(&mut state).connection = ConnectionState::Disconnected {
            error: "the server went away".to_owned(),
            retry_at: None,
        };

        list_again(&mut state);
        let offline = needed_requests(&mut state);
        let shown = listing(&state);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let back = needed_requests(&mut state);

        assert!(offline.is_empty(), "{offline:?}");
        assert_eq!(shown, Loadable::NotRequested);
        assert_eq!(methods(&back), ["sessions.older"]);
    }

    #[test]
    fn a_page_of_the_program_a_profile_had_before_is_dropped() {
        let (mut state, drafts) = program_tab();
        let asked = needed_requests(&mut state).remove(0);
        let mut profiles = the_machine(&state).profiles.clone();
        let qwen = acp_state("qwen --acp", Vec::new());
        profiles[1].program = the_machine(&qwen).profiles[0].program.clone();
        change_profiles(&mut state, profiles);

        requests::apply_response(
            &mut state,
            &mut Drafts::default(),
            asked.request.method(),
            asked.purpose,
            Ok(ResponseBody::Sessions {
                sessions: vec![of_program("ses_1", "Fix the lexer")],
                totals: None,
            }),
            MACHINE,
        );

        assert!(view(&state, &drafts).rows().is_empty());
        assert_eq!(methods(&needed_requests(&mut state)), ["sessions.older"]);
    }

    #[test]
    fn try_again_asks_once() {
        let (mut state, _) = program_tab();
        needed_requests(&mut state);
        let failed = OlderAnswer::Failed("opencode did not start".to_owned());
        older_answered(&mut state, MACHINE, program(), failed);

        list_again(&mut state);
        let asked = needed_requests(&mut state);
        let again = needed_requests(&mut state);

        assert_eq!(methods(&asked), ["sessions.older"]);
        assert!(again.is_empty(), "{again:?}");
        assert_eq!(listing(&state), Loadable::Loading);
    }

    fn change_profiles(state: &mut AppState, profiles: Vec<Profile>) {
        let record = EventRecord {
            seq: Seq::new(1),
            event: Event::ProfilesChanged { profiles },
        };
        apply::apply(state, &mut Drafts::default(), record, MACHINE);
    }

    #[test]
    fn a_profile_that_goes_takes_its_sessions_along() {
        let (mut state, drafts) = program_tab();
        needed_requests(&mut state);
        program_answers(&mut state, vec![of_program("ses_1", "Fix the lexer")], 1);

        change_profiles(&mut state, vec![profile(ProfileId::DEFAULT, "Personal")]);

        assert_eq!(ids(&view(&state, &drafts).rows()), ["lexer", "docs"]);
    }

    #[test]
    fn a_profile_whose_program_changes_lists_the_sessions_of_the_new_one() {
        let (mut state, drafts) = program_tab();
        needed_requests(&mut state);
        program_answers(&mut state, vec![of_program("ses_1", "Fix the lexer")], 1);
        let mut profiles = the_machine(&state).profiles.clone();
        profiles[0].name = "Home".to_owned();
        profiles[1].name = "Lab".to_owned();
        change_profiles(&mut state, profiles.clone());
        let renamed = ids(&view(&state, &drafts).rows());

        let qwen = acp_state("qwen --acp", Vec::new());
        profiles[1].program = the_machine(&qwen).profiles[0].program.clone();
        change_profiles(&mut state, profiles);

        assert_eq!(renamed, ["ses_1"]);
        assert!(view(&state, &drafts).rows().is_empty());
        assert_eq!(methods(&needed_requests(&mut state)), ["sessions.older"]);
    }

    #[test]
    fn a_program_without_a_search_filters_its_sessions_by_title_folder_and_id() {
        let (mut state, mut drafts) = program_tab();
        needed_requests(&mut state);
        let kept = vec![
            of_program("ses_1", "Fix the lexer"),
            of_program(LOOKED_UP, "Rewrite the error page"),
        ];
        program_answers(&mut state, kept, 2);

        let by_title = search_for(&mut state, &mut drafts, "lexer");
        let titled = ids(&view(&state, &drafts).rows());
        search_for(&mut state, &mut drafts, " ses_1 ");
        let named = ids(&view(&state, &drafts).rows());
        let by_id = search_for(&mut state, &mut drafts, LOOKED_UP);

        assert!(!searches(&state));
        assert!(by_title.is_empty(), "{by_title:?}");
        assert_eq!(titled, ["ses_1"]);
        assert_eq!(named, ["ses_1"]);
        assert!(by_id.is_empty(), "{by_id:?}");
        assert_eq!(ids(&view(&state, &drafts).rows()), [LOOKED_UP]);
    }

    #[test]
    fn a_row_leaves_out_the_date_and_the_turns_its_program_does_not_tell() {
        let known = past("a", "Speed up the lexer", 1);
        let unknown = PastSession {
            last_activity: Timestamp::from_unix_millis(0),
            turns: 0,
            ..known.clone()
        };

        assert_eq!(last_used(&known), Some(known.last_activity));
        assert_eq!(turns_text(&known).as_deref(), Some("4 turns"));
        assert_eq!(last_used(&unknown), None);
        assert_eq!(turns_text(&unknown), None);
    }

    #[test]
    fn the_search_waits_for_a_pause_and_three_characters() {
        let (mut state, mut drafts) = resume_tab(sessions());
        let start = Instant::now();

        type_in(&mut state, &mut drafts, "  le ", start);
        assert!(!pause_ended(&state, &drafts, start + SEARCH_PAUSE * 4));
        type_in(&mut state, &mut drafts, "lex", start);
        assert!(!pause_ended(
            &state,
            &drafts,
            start + Duration::from_millis(400)
        ));
        type_in(
            &mut state,
            &mut drafts,
            "lexe",
            start + Duration::from_millis(300),
        );
        assert!(!pause_ended(
            &state,
            &drafts,
            start + Duration::from_millis(700)
        ));
        assert!(pause_ended(
            &state,
            &drafts,
            start + Duration::from_millis(800)
        ));
        settle(&mut state, &drafts, start + Duration::from_millis(800));
        let requests = needed_requests(&mut state);

        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsSearch(SessionSearchParams {
                search: SessionSearchId::new(1),
                profile: ProfileId::DEFAULT,
                query: "lexe".to_owned(),
                scope: SearchScope::Prompts,
            }))
        );
        assert!(
            needed_requests(&mut state).is_empty(),
            "one search per query"
        );
    }

    #[test]
    fn found_sessions_show_below_those_whose_title_matches_once() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        let id = search(&state).id;

        progress(
            &mut state,
            MACHINE,
            SessionSearchProgress {
                search: id,
                searched: 12,
                total: 250,
                found: vec![
                    found("lexer", "Speed up the lexer"),
                    found("docs", "Rewrite the error page"),
                ],
            },
        );
        let running = view(&state, &drafts);
        ended(
            &mut state,
            vec![
                found("docs", "Rewrite the error page"),
                found("running", "The lexer again"),
                found("old", "An older one"),
            ],
            SearchOutcome::TimeLimit { seconds: 20 },
        );
        let done = view(&state, &drafts);

        let ResumeView::Sections {
            titled,
            found: section,
        } = &running
        else {
            panic!("two sections, not {running:?}");
        };
        let titles: Vec<&PastSession> = titled.iter().collect();
        assert_eq!(ids(&titles), ["lexer"]);
        assert_eq!(section.rows.len(), 1);
        assert_eq!(
            section.status,
            SearchStatus::Running("12 of 250 sessions".to_owned())
        );
        assert_eq!(ids(&done.rows()), ["lexer", "docs", "old"]);
        let ResumeView::Sections { found: section, .. } = &done else {
            panic!("two sections, not {done:?}");
        };
        assert_eq!(
            section.status,
            SearchStatus::Ended("Searched 40 of 250 sessions: stopped after 20 s.".to_owned())
        );
    }

    #[test]
    fn a_search_that_finds_nothing_says_so_and_one_cut_at_its_matches_says_where() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "zebra");
        ended(&mut state, Vec::new(), SearchOutcome::Complete);
        let nothing = view(&state, &drafts);
        search_for(&mut state, &mut drafts, "zebras");
        ended(
            &mut state,
            Vec::new(),
            SearchOutcome::MatchLimit { matches: 100 },
        );
        let cut = view(&state, &drafts);

        let status = |view: &ResumeView| match view {
            ResumeView::Sections { found, .. } => found.status.clone(),
            other => panic!("two sections, not {other:?}"),
        };
        assert_eq!(
            status(&nothing),
            SearchStatus::Ended("No conversation mentions it.".to_owned())
        );
        assert_eq!(
            status(&cut),
            SearchStatus::Ended("Searched 40 of 250 sessions: stopped at 100 matches.".to_owned())
        );
    }

    #[test]
    fn a_search_whose_matches_are_all_listed_above_says_no_other_conversation_mentions_it() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        ended(
            &mut state,
            vec![
                found("lexer", "Speed up the lexer"),
                found("running", "The lexer again"),
            ],
            SearchOutcome::Complete,
        );

        let ResumeView::Sections { found: section, .. } = view(&state, &drafts) else {
            panic!("two sections");
        };
        assert!(section.rows.is_empty());
        assert_eq!(
            section.status,
            SearchStatus::Ended("No other conversation mentions it.".to_owned())
        );
    }

    #[test]
    fn a_keystroke_cancels_the_running_search_and_its_results_stay_until_the_next_ones() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "error");
        let first = search(&state).id;
        progress(
            &mut state,
            MACHINE,
            SessionSearchProgress {
                search: first,
                searched: 3,
                total: 250,
                found: vec![found("old", "An older one")],
            },
        );

        let at = Instant::now();
        let typing = type_in(&mut state, &mut drafts, "error p", at);
        let kept = view(&state, &drafts).rows().len();
        settle(&mut state, &drafts, at + SEARCH_PAUSE);
        let next = needed_requests(&mut state);
        let second = search(&state).id;
        let carried = view(&state, &drafts).rows().len();
        progress(
            &mut state,
            MACHINE,
            SessionSearchProgress {
                search: first,
                searched: 9,
                total: 250,
                found: vec![found("late", "From the old search")],
            },
        );
        let after_old = view(&state, &drafts).rows().len();
        progress(
            &mut state,
            MACHINE,
            SessionSearchProgress {
                search: second,
                searched: 1,
                total: 250,
                found: Vec::new(),
            },
        );

        assert_eq!(methods(&typing), ["sessions.search_cancel"]);
        assert_eq!((kept, carried, after_old), (2, 2, 2));
        assert_eq!(methods(&next), ["sessions.search"]);
        assert_eq!(ids(&view(&state, &drafts).rows()), ["docs"]);
        type_in(&mut state, &mut drafts, "er", Instant::now());
        assert!(matches!(view(&state, &drafts), ResumeView::Plain(_)));
    }

    #[test]
    fn leaving_the_tab_closing_the_page_or_another_profile_cancels_the_search() {
        let leave_tab = |state: &mut AppState| {
            if let Some(form) = form_mut(state) {
                form.tab = NewAgentTab::Start;
            }
        };
        let close = |state: &mut AppState| {
            state.ui.pages.close(PageKey::NewAgent);
        };
        let other_profile = |state: &mut AppState| {
            the_machine_mut(state).profiles = vec![
                profile(ProfileId::DEFAULT, "Personal"),
                profile(ProfileId::new(2), "Work"),
            ];
            if let Some(form) = form_mut(state) {
                form.profile = Some(ProfileId::new(2));
            }
        };
        let changes: [&dyn Fn(&mut AppState); 3] = [&leave_tab, &close, &other_profile];
        for change in changes {
            let (mut state, mut drafts) = resume_tab(sessions());
            search_for(&mut state, &mut drafts, "lexer");

            change(&mut state);
            let requests = needed_requests(&mut state);

            let wanted = if form(&state).is_some_and(|form| form.tab == NewAgentTab::Resume) {
                vec!["sessions.search"]
            } else {
                vec!["sessions.search_cancel"]
            };
            assert_eq!(methods(&requests), wanted);
            assert!(needed_requests(&mut state).is_empty());
        }
    }

    #[test]
    fn the_pause_after_typing_searches_nothing_once_the_page_closed() {
        let (mut state, mut drafts) = resume_tab(sessions());
        let at = Instant::now();
        type_in(&mut state, &mut drafts, "lexer", at);

        state.ui.pages.close(PageKey::NewAgent);
        settle(&mut state, &drafts, at + SEARCH_PAUSE);

        assert!(!pause_ended(&state, &drafts, at + SEARCH_PAUSE));
        assert!(needed_requests(&mut state).is_empty());
        assert_eq!(the_machine(&state).session_search, None);
    }

    #[test]
    fn a_reopened_page_shows_nothing_the_closed_one_found() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        ended(
            &mut state,
            vec![found("old", "An older one")],
            SearchOutcome::Complete,
        );
        state.ui.pages.close(PageKey::NewAgent);
        needed_requests(&mut state);

        actions::open_new_agent(&mut state, &mut drafts);
        if let Some(form) = form_mut(&mut state) {
            form.tab = NewAgentTab::Resume;
        }
        let known = the_machine_mut(&mut state);
        known.sessions = Loadable::Loaded(sessions());
        listed(known, count(250));
        type_in(&mut state, &mut drafts, "page", Instant::now());

        assert!(matches!(view(&state, &drafts), ResumeView::Plain(_)));
    }

    #[test]
    fn another_machine_cancels_the_search_on_the_first() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        let devbox = MachineId::new(1);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        state.machines.insert(devbox, known);

        actions::pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let requests = needed_requests(&mut state);

        assert_eq!(methods(&requests), ["sessions.search_cancel"]);
        assert_eq!(requests[0].to, MACHINE);
        assert_eq!(search(&state).run, SearchRun::Cancelled);
    }

    #[test]
    fn claudes_answers_search_again_at_once() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");

        toggle_answers(&mut state, &drafts);
        let requests = needed_requests(&mut state);

        let Some(Request::SessionsSearch(params)) =
            requests.first().map(|outgoing| &outgoing.request)
        else {
            panic!("a search, not {requests:?}");
        };
        assert_eq!(params.scope, SearchScope::PromptsAndAnswers);
        assert_eq!(params.search, SessionSearchId::new(2));
    }

    #[test]
    fn the_highlight_goes_on_into_the_found_rows_and_enter_resumes_one() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        ended(
            &mut state,
            vec![found("docs", "Rewrite the error page")],
            SearchOutcome::Complete,
        );

        actions::session_move(&state, &mut drafts, actions::Direction::Down);
        actions::session_move(&state, &mut drafts, actions::Direction::Down);
        let requests = actions::session_pick(&mut state, &drafts, None);

        assert_eq!(drafts.new_agent.sessions.highlighted, 1);
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsResume(SessionResumeParams {
                session: SessionId::new("docs".to_owned()),
                profile: ProfileId::DEFAULT,
            }))
        );
    }

    fn profile(id: ProfileId, name: &str) -> Profile {
        Profile {
            id,
            name: name.to_owned(),
            folder: format!("/home/dev/.claude-{name}").into(),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::ClaudeCode,
            program: None,
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        }
    }

    fn with_profiles(state: &mut AppState) {
        the_machine_mut(state).profiles = vec![
            profile(ProfileId::DEFAULT, "Personal"),
            profile(ProfileId::new(2), "Work"),
        ];
    }

    fn looked_up(
        state: &mut AppState,
        drafts: &mut Drafts,
        sessions: Vec<PastSession>,
    ) -> ResumeView {
        let requests = type_in(
            state,
            drafts,
            &format!("  {} ", LOOKED_UP.to_uppercase()),
            Instant::now(),
        );
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsLookup(SessionLookupParams {
                session: SessionId::new(LOOKED_UP.to_owned()),
            }))
        );
        let session = SessionId::new(LOOKED_UP.to_owned());
        lookup_answered(state, MACHINE, &session, LookupAnswer::Found(sessions));
        view(state, drafts)
    }

    fn of(profile: ProfileId) -> PastSession {
        PastSession {
            profile,
            ..past(LOOKED_UP, "Found by its id", 900)
        }
    }

    #[test]
    fn a_pasted_id_shows_its_session_alone_and_enter_resumes_it() {
        let (mut state, mut drafts) = resume_tab(sessions());

        let shown = looked_up(&mut state, &mut drafts, vec![of(ProfileId::DEFAULT)]);
        let requests = actions::session_pick(&mut state, &drafts, None);

        assert_eq!(
            shown,
            ResumeView::Id(IdSection::Found(of(ProfileId::DEFAULT)))
        );
        assert!(matches!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(Request::SessionsResume(params)) if params.session.as_str() == LOOKED_UP
        ));
        assert!(
            search_for(&mut state, &mut drafts, LOOKED_UP).is_empty(),
            "no search for an id"
        );
    }

    #[test]
    fn an_id_of_another_profile_or_of_none_says_so() {
        let (mut state, mut drafts) = resume_tab(sessions());
        with_profiles(&mut state);
        the_machine_mut(&mut state).daemon = here();

        let other = looked_up(&mut state, &mut drafts, vec![of(ProfileId::new(2))]);
        type_in(&mut state, &mut drafts, "", Instant::now());
        let none = looked_up(&mut state, &mut drafts, Vec::new());

        assert_eq!(
            other,
            ResumeView::Id(IdSection::Missing(
                "No session of Personal has this ID on this computer. Work has it: switch the profile above."
                    .to_owned()
            ))
        );
        assert_eq!(
            none,
            ResumeView::Id(IdSection::Missing(
                "No session has this ID on this computer.".to_owned()
            ))
        );
    }

    #[test]
    fn an_id_on_a_server_names_it_and_one_an_agent_runs_is_not_offered() {
        let mut held = summary(9, AgentStatus::Idle);
        held.session = Some(SessionId::new(LOOKED_UP.to_owned()));
        let (mut state, mut drafts) = resume_tab(sessions());
        state.agents.insert(held.id, AgentEntry::new(held));
        let running = looked_up(&mut state, &mut drafts, vec![of(ProfileId::DEFAULT)]);
        state.agents.remove(&AgentId::new(9));
        let devbox = MachineId::new(1);
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        known.sessions = Loadable::Loaded(Vec::new());
        listed(&mut known, count(0));
        state.machines.insert(devbox, known);
        actions::pick_new_agent_machine(&mut state, &mut drafts, devbox);
        let before_its_list = needed_requests(&mut state);
        let known = state.machines.get_mut(devbox).unwrap();
        known.sessions = Loadable::Loaded(Vec::new());
        listed(known, count(0));
        let again = needed_requests(&mut state);
        lookup_answered(
            &mut state,
            devbox,
            &SessionId::new(LOOKED_UP.to_owned()),
            LookupAnswer::Found(Vec::new()),
        );

        assert_eq!(running, ResumeView::Id(IdSection::Running));
        assert!(
            before_its_list.is_empty(),
            "the lookup waits for the machine's list"
        );
        assert_eq!(methods(&again), ["sessions.lookup"]);
        assert_eq!(
            view(&state, &drafts),
            ResumeView::Id(IdSection::Missing(
                "No session has this ID on devbox.".to_owned()
            ))
        );
    }

    #[test]
    fn the_foot_counts_the_sessions_shown_and_older_ones_come_a_page_at_a_time() {
        let (mut state, drafts) = resume_tab(sessions());
        let before = foot(&state, &view(&state, &drafts));

        let requests = show_older(&mut state);
        let again = show_older(&mut state);
        let loading = foot(&state, &view(&state, &drafts)).map(|foot| foot.older);
        older_answered(
            &mut state,
            MACHINE,
            ProfileId::DEFAULT,
            OlderAnswer::Sessions {
                sessions: vec![
                    past("docs", "Rewrite the error page", 60),
                    past("older", "Older", 600),
                ],
                totals: count(5),
            },
        );
        let after = foot(&state, &view(&state, &drafts));
        older_answered(
            &mut state,
            MACHINE,
            ProfileId::DEFAULT,
            OlderAnswer::Sessions {
                sessions: vec![past("oldest", "Oldest", 900)],
                totals: count(5),
            },
        );

        assert_eq!(
            before.map(|foot| foot.text),
            Some("The 2 newest of 249 sessions.".to_owned())
        );
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsOlder(SessionsOlderParams {
                profile: ProfileId::DEFAULT,
                after: Some(SessionCursor {
                    last_activity: past("docs", "", 60).last_activity,
                    id: SessionId::new("docs".to_owned()),
                }),
            }))
        );
        assert!(again.is_empty(), "one page at a time");
        assert!(loading.is_some_and(|older| older.is_loading()));
        assert_eq!(
            after.map(|foot| foot.text),
            Some("The 3 newest of 4 sessions.".to_owned())
        );
        assert_eq!(foot(&state, &view(&state, &drafts)), None);
        assert_eq!(the_machine(&state).sessions.loaded().map(Vec::len), Some(5));
    }

    #[test]
    fn an_older_daemon_gets_no_search_no_lookup_and_no_foot() {
        let (mut state, mut drafts) = resume_tab(sessions());
        listed(the_machine_mut(&mut state), None);

        let searched = search_for(&mut state, &mut drafts, "lexer");
        let shown = view(&state, &drafts);
        let looked = type_in(&mut state, &mut drafts, LOOKED_UP, Instant::now());

        assert!(searched.is_empty());
        assert!(matches!(shown, ResumeView::Plain(_)));
        assert!(looked.is_empty());
        assert!(matches!(view(&state, &drafts), ResumeView::Plain(_)));
        assert_eq!(foot(&state, &view(&state, &drafts)), None);
    }

    #[test]
    fn a_daemon_that_does_not_know_the_search_turns_it_off() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "lexer");
        let id = search(&state).id;

        search_answered(&mut state, MACHINE, id, SearchAnswer::OlderDaemon);

        assert_eq!(supports(the_machine(&state)), Some(false));
        assert!(matches!(view(&state, &drafts), ResumeView::Plain(_)));
        assert!(needed_requests(&mut state).is_empty());
    }

    #[test]
    fn a_first_prompt_that_the_title_repeats_shows_no_second_line() {
        let named = past("a", "Speed up the lexer", 1);
        let unnamed = PastSession {
            title: "Why does the lexer stop…".to_owned(),
            first_prompt: Some("Why does the lexer stop at a tab? It drops the rest".to_owned()),
            ..past("b", "", 1)
        };

        assert_eq!(prompt_line(&named), Some("Speed up the lexer, please"));
        assert_eq!(prompt_line(&unnamed), None);
    }

    /// `sessions.list` gives the newest sessions of all the profiles: another profile may have
    /// none of them.
    #[test]
    fn a_profile_with_no_listed_session_pages_from_its_newest() {
        let (mut state, drafts) = resume_tab(sessions());
        with_profiles(&mut state);
        let work = ProfileId::new(2);
        the_machine_mut(&mut state)
            .session_counts
            .as_mut()
            .unwrap()
            .insert(work, 130);
        form_mut(&mut state).unwrap().profile = Some(work);

        let shown = foot(&state, &view(&state, &drafts)).map(|foot| foot.text);
        let requests = show_older(&mut state);

        assert_eq!(shown, Some("The 0 newest of 130 sessions.".to_owned()));
        assert_eq!(
            requests.first().map(|outgoing| &outgoing.request),
            Some(&Request::SessionsOlder(SessionsOlderParams {
                profile: work,
                after: None,
            }))
        );
    }

    /// The count holds files that read as no session, which no page brings.
    #[test]
    fn a_page_that_brings_no_session_ends_the_foot() {
        let (mut state, drafts) = resume_tab(sessions());

        show_older(&mut state);
        older_answered(
            &mut state,
            MACHINE,
            ProfileId::DEFAULT,
            OlderAnswer::Sessions {
                sessions: vec![past("docs", "Rewrite the error page", 60)],
                totals: count(250),
            },
        );

        assert_eq!(foot(&state, &view(&state, &drafts)), None);
        assert_eq!(the_machine(&state).sessions.loaded().map(Vec::len), Some(3));
    }

    #[test]
    fn a_search_that_fails_drops_the_previous_results() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "error");
        ended(
            &mut state,
            vec![found("old", "An older one")],
            SearchOutcome::Complete,
        );
        search_for(&mut state, &mut drafts, "error p");
        let id = search(&state).id;

        search_answered(
            &mut state,
            MACHINE,
            id,
            SearchAnswer::Failed("the request timed out".to_owned()),
        );

        let ResumeView::Sections { found, .. } = view(&state, &drafts) else {
            panic!("two sections");
        };
        assert!(found.rows.is_empty(), "{:?}", found.rows);
        assert_eq!(
            found.status,
            SearchStatus::Ended("The search failed: the request timed out".to_owned())
        );
    }

    fn fail(state: &mut AppState) {
        let id = search(state).id;
        search_answered(
            state,
            MACHINE,
            id,
            SearchAnswer::Failed("the request timed out".to_owned()),
        );
    }

    #[test]
    fn a_failed_search_searches_again_once_the_same_query_settles_again() {
        let (mut state, mut drafts) = resume_tab(sessions());
        search_for(&mut state, &mut drafts, "error");
        fail(&mut state);
        let on_its_own = needed_requests(&mut state);

        type_in(&mut state, &mut drafts, "erro", Instant::now());
        let retried = search_for(&mut state, &mut drafts, "error");
        fail(&mut state);
        let after_second_failure = needed_requests(&mut state);
        let spaced = search_for(&mut state, &mut drafts, "error ");

        assert!(on_its_own.is_empty(), "{on_its_own:?}");
        assert!(matches!(
            retried.first().map(|outgoing| &outgoing.request),
            Some(Request::SessionsSearch(params)) if params.query == "error"
        ));
        assert!(after_second_failure.is_empty(), "{after_second_failure:?}");
        assert_eq!(methods(&spaced), ["sessions.search"]);
    }

    #[test]
    fn the_tab_names_the_program_the_daemon_starts_for_its_sessions() {
        let (mut state, _) = program_tab();
        let before = starting_program(&state);
        needed_requests(&mut state);
        let started = starting_program(&state).unwrap();
        let loading = OlderSessions::Loading(started.since);
        the_machine_mut(&mut state)
            .older_sessions
            .insert(ProfileId::DEFAULT, loading);
        form_mut(&mut state).unwrap().profile = Some(ProfileId::DEFAULT);

        assert_eq!(before, None);
        assert_eq!(started.words, "Starting opencode to list its sessions");
        let later = started.since + Duration::from_secs(75);
        assert_eq!(started.waited(later), "1 min 15 s");
        assert_eq!(starting_program(&state), None, "Claude Code starts nothing");
        the_machine_mut(&mut state).profiles = vec![profile_of(HarnessKind::Codex, 0, "Personal")];
        assert_eq!(
            starting_program(&state).map(|starting| starting.words),
            Some("Starting Codex to list its sessions".to_owned())
        );
    }

    #[test]
    fn older_sessions_load_and_fail_per_profile() {
        let (mut state, drafts) = resume_tab(sessions());
        with_profiles(&mut state);
        let work = ProfileId::new(2);
        the_machine_mut(&mut state)
            .session_counts
            .as_mut()
            .unwrap()
            .insert(work, 130);
        show_older(&mut state);

        form_mut(&mut state).unwrap().profile = Some(work);
        let work_while_loading = foot(&state, &view(&state, &drafts)).map(|foot| foot.older);
        let work_requests = show_older(&mut state);
        older_answered(
            &mut state,
            MACHINE,
            ProfileId::DEFAULT,
            OlderAnswer::Failed("the request timed out".to_owned()),
        );
        let work_after_failure = foot(&state, &view(&state, &drafts)).map(|foot| foot.older);
        form_mut(&mut state).unwrap().profile = Some(ProfileId::DEFAULT);
        let default_after_failure = foot(&state, &view(&state, &drafts)).map(|foot| foot.older);

        assert_eq!(work_while_loading, Some(OlderSessions::Idle));
        assert!(matches!(
            work_requests.first().map(|outgoing| &outgoing.request),
            Some(Request::SessionsOlder(params)) if params.profile == work
        ));
        assert!(work_after_failure.is_some_and(|older| older.is_loading()));
        assert_eq!(
            default_after_failure,
            Some(OlderSessions::Failed("the request timed out".to_owned()))
        );
    }
}
