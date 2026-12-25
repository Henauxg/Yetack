//! What the demo's daemons answer to the new agent form: made-up folders and past sessions, and an
//! agent that starts or resumes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use cockpit_app::machine::MachineId;
use cockpit_app::sample::{self, SampleAgent};
use cockpit_app::state::{AgentEntry, AppState};
use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentDetails, AgentId, AgentStatus, AgentSummary, ClaudeDefaults, Completeness, CostUsd,
    DirEntry, DirListing, Effort, EffortSource, EntryKind, EntryLink, ErrorBody, ErrorCode,
    GitIgnore, Mark, MatchedLine, PastSession, PermissionMode, Position, ProfileId, Request,
    ResponseBody, SearchOutcome, SearchScope, SessionCount, SessionId, SessionMatch,
    SessionSearchEnd, SessionSearchParams, SessionUse, SignInWait, Speaker, StartParams, Timestamp,
    default_title,
};

/// The folders of the demo's machines, each with the folders above it.
const FOLDERS: [&str; 9] = [
    "/home/dev/projects/calc-parser",
    "/home/dev/projects/calc-service",
    "/home/dev/projects/calc-stream",
    "/home/dev/src/ledger-api",
    "/home/dev/src/ledger-web",
    "/home/dev/src/legacy-import",
    "/home/dev/src/tide-charts",
    "/home/dev/notes",
    "/srv/www",
];

/// The model a new agent runs with unless the form names one.
const DEFAULT_MODEL: &str = "claude-opus-5-5";

struct DemoSession {
    id: &'static str,
    title: &'static str,
    folder: &'static str,
    hours_ago: u64,
    turns: u32,
    /// What its agent answered last.
    answer: &'static str,
}

/// Newest first. The list holds the first `LISTED` of them, and "Show older sessions" the others.
const SESSIONS: [DemoSession; 7] = [
    DemoSession {
        id: "5b1e7c02-93a4-4f6d-8a10-6de2f4b7c901",
        title: "Split the billing report",
        folder: "/home/dev/src/ledger-api",
        hours_ago: 3,
        turns: 41,
        answer: "The report is now one file per customer, and the totals still match.",
    },
    DemoSession {
        id: "c47d9e13-08bb-4d25-b7f3-1a5c60e8d242",
        title: "Speed up the PDF tests",
        folder: "/home/dev/src/ledger-api",
        hours_ago: 26,
        turns: 18,
        answer: "The tests share one renderer, and take 9 seconds in place of 70.",
    },
    DemoSession {
        id: "e2f80a56-7c31-49de-9b64-d38b1f7a0c15",
        title: "Currency rounding bug",
        folder: "/home/dev/src/ledger-api",
        hours_ago: 50,
        turns: 9,
        answer: "The export rounded each line of the report before it added them up.",
    },
    DemoSession {
        id: "19c6b4d8-e5f2-4a07-8c9e-72d0a3f51b68",
        title: "Draft the API changelog",
        folder: "/home/dev/src/ledger-web",
        hours_ago: 98,
        turns: 6,
        answer: "The changelog has a section per version.",
    },
    DemoSession {
        id: "a80f35e7-2b9c-4c16-94d1-05e7c8b26fa3",
        title: "Upgrade the web framework",
        folder: "/home/dev/src/ledger-web",
        hours_ago: 194,
        turns: 73,
        answer: "Every page renders on the new version.",
    },
    DemoSession {
        id: "7d24c9f1-60ea-4b83-a5d7-e91f38c0b476",
        title: "Tide table for March",
        folder: "/home/dev/src/tide-charts",
        hours_ago: 310,
        turns: 12,
        answer: "The night of the clock change has its missing hour again.",
    },
    DemoSession {
        id: "3e95ab70-d1c8-4f52-86b9-4c7a20f6e8d3",
        title: "Import the old invoices",
        folder: "/home/dev/src/legacy-import",
        hours_ago: 400,
        turns: 27,
        answer: "All but two invoices came over: their dates are damaged.",
    },
];

const LISTED: usize = 5;

/// How long a daemon takes for `request`, so that the wait shows.
pub fn answer_time(request: &Request) -> Duration {
    let millis = match request {
        Request::AgentStart(_) | Request::SessionsResume(_) => 900,
        Request::SessionsList | Request::SessionsOlder(_) | Request::SessionsSearch(_) => 500,
        Request::FoldersList(_) => 150,
        _ => 0,
    };
    Duration::from_millis(millis)
}

/// What `machine`'s daemon answers to a request of the form. An agent it starts joins `state`, as
/// the daemon's event does, and `samples`.
pub fn answer(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let answer = match request {
        Request::SessionsList => Ok(sessions(state, machine, &SESSIONS[..LISTED])),
        Request::SessionsOlder(_) => Ok(sessions(state, machine, &SESSIONS[LISTED..])),
        Request::SessionsLookup(params) => {
            let named = SESSIONS
                .iter()
                .filter(|known| params.session.as_str() == known.id);
            Ok(ResponseBody::Sessions {
                sessions: named.map(past).collect(),
                totals: None,
            })
        }
        Request::SessionsSearch(params) => Ok(ResponseBody::SessionSearchEnded(search(params))),
        Request::FoldersList(params) => list(&params.path).map(ResponseBody::Directory),
        Request::ClaudeDefaults(_) => Ok(ResponseBody::ClaudeDefaults(ClaudeDefaults {
            model: Some(DEFAULT_MODEL.to_owned()),
            effort: Some(Effort::High),
        })),
        Request::AgentStart(params) => {
            start(samples, state, machine, params).map(|agent| ResponseBody::AgentStarted { agent })
        }
        Request::SessionsResume(params) => {
            let known = SESSIONS
                .iter()
                .find(|known| params.session.as_str() == known.id);
            known
                .map(|known| resume(samples, state, machine, known, params.profile))
                .map(|agent| ResponseBody::AgentStarted { agent })
                .ok_or_else(|| not_found("The demo has no such session."))
        }
        _ => return None,
    };
    Some(answer)
}

fn not_found(message: &str) -> RequestError {
    RequestError::Failed(ErrorBody::new(ErrorCode::NotFound, message.to_owned()))
}

fn past(session: &DemoSession) -> PastSession {
    let since = Duration::from_secs(session.hours_ago * 60 * 60);
    let last_activity = Timestamp::from_system_time(SystemTime::now() - since);
    PastSession {
        id: SessionId::new(session.id.to_owned()),
        title: session.title.to_owned(),
        folder: session.folder.into(),
        last_activity: last_activity.unwrap_or_else(|| Timestamp::from_unix_millis(0)),
        turns: session.turns,
        first_prompt: None,
        profile: ProfileId::DEFAULT,
    }
}

/// A page of the first profile's sessions, with every profile's count: the app asks again for one
/// without a count.
fn sessions(state: &AppState, machine: MachineId, page: &[DemoSession]) -> ResponseBody {
    let total = u32::try_from(SESSIONS.len()).unwrap_or(u32::MAX);
    let known = state.machines.get(machine).into_iter();
    let totals = known.flat_map(|known| &known.profiles).map(|profile| {
        let kept = profile.id == ProfileId::DEFAULT;
        SessionCount {
            profile: profile.id,
            sessions: if kept { total } else { 0 },
        }
    });
    ResponseBody::Sessions {
        sessions: page.iter().map(past).collect(),
        totals: Some(totals.collect()),
    }
}

/// The sessions whose answer holds the query, when the search reads the answers. The demo keeps no
/// prompt but the titles, which the app finds itself.
fn search(params: &SessionSearchParams) -> SessionSearchEnd {
    let total = u32::try_from(SESSIONS.len()).unwrap_or(u32::MAX);
    let query = params.query.to_ascii_lowercase();
    let read: &[DemoSession] = match params.scope {
        SearchScope::Prompts => &[],
        SearchScope::PromptsAndAnswers => &SESSIONS,
    };
    let found = read.iter().filter_map(|session| {
        let at = session.answer.to_ascii_lowercase().find(&query)?;
        let (before, rest) = session.answer.split_at_checked(at)?;
        let (matched, after) = rest.split_at_checked(query.len())?;
        Some(SessionMatch {
            session: past(session),
            line: MatchedLine {
                speaker: Speaker::Agent,
                before: before.to_owned(),
                matched: matched.to_owned(),
                after: after.to_owned(),
            },
        })
    });
    SessionSearchEnd {
        search: params.search,
        searched: total,
        total,
        found: found.collect(),
        outcome: SearchOutcome::Complete,
    }
}

/// The folders inside the one at `path`.
fn list(path: &Path) -> Result<DirListing, RequestError> {
    if !is_folder(path) {
        return Err(not_found("This folder does not exist"));
    }
    let mut names: Vec<String> = FOLDERS
        .iter()
        .filter_map(|folder| Path::new(folder).strip_prefix(path).ok()?.iter().next())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.dedup();
    let entries = names.into_iter().map(|name| DirEntry {
        name,
        kind: EntryKind::Folder,
        size: None,
        link: EntryLink::Direct,
        ignore: GitIgnore::Kept,
    });
    Ok(DirListing {
        path: path.to_owned(),
        entries: entries.collect(),
        completeness: Completeness::Complete,
    })
}

fn is_folder(path: &Path) -> bool {
    let mut folders = FOLDERS.iter().map(Path::new);
    folders.any(|folder| folder.starts_with(path))
}

fn start(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    machine: MachineId,
    params: &StartParams,
) -> Result<AgentId, RequestError> {
    let mut agents = state.agents.values();
    if !is_folder(&params.folder) && !agents.any(|known| known.summary.folder == params.folder) {
        let folder = params.folder.display();
        return Err(not_found(&format!(
            "{folder} is not a folder on this machine."
        )));
    }
    let prompt = params.prompt.as_ref().map(|prompt| prompt.text.as_str());
    let title = params.title.clone();
    let title = title.unwrap_or_else(|| default_title(prompt, &params.folder));
    let started = new_summary(state, machine, title, params.folder.clone(), params.profile);
    let status = if prompt.is_some() {
        AgentStatus::Working
    } else {
        AgentStatus::Idle
    };
    let summary = AgentSummary {
        status,
        model: params.model.clone().or(started.model.clone()),
        effort: params.effort.or(started.effort),
        mode: params.mode.unwrap_or_default(),
        turn_started_at: started.last_activity_at.filter(|_| prompt.is_some()),
        ..started
    };
    let message = prompt.map(|text| sample::item(1, None, sample::user(text)));
    let items = message.into_iter().collect();
    Ok(join(
        samples,
        state,
        SampleAgent {
            summary,
            items,
            details: AgentDetails::default(),
        },
    ))
}

fn resume(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    machine: MachineId,
    session: &DemoSession,
    profile: ProfileId,
) -> AgentId {
    let title = session.title.to_owned();
    let summary = AgentSummary {
        turns: session.turns,
        session: Some(SessionId::new(session.id.to_owned())),
        ..new_summary(state, machine, title, session.folder.into(), profile)
    };
    let items = vec![
        sample::item(1, None, sample::user(session.title)),
        sample::item(2, None, sample::text(session.answer)),
    ];
    join(
        samples,
        state,
        SampleAgent {
            summary,
            items,
            details: AgentDetails::default(),
        },
    )
}

fn join(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    sample: SampleAgent,
) -> AgentId {
    let agent = sample.summary.id;
    state
        .agents
        .insert(agent, AgentEntry::new(sample.summary.clone()));
    samples.insert(agent, sample);
    agent
}

fn new_summary(
    state: &AppState,
    machine: MachineId,
    title: String,
    folder: PathBuf,
    profile: ProfileId,
) -> AgentSummary {
    let mut ids = (1..).map(|id| machine.app_agent(AgentId::new(id)));
    let free = ids.find(|id| !state.agents.contains_key(id));
    let first = state
        .agents
        .values()
        .map(|entry| entry.summary.position)
        .min();
    let now = Timestamp::from_system_time(SystemTime::now());
    AgentSummary {
        id: free.unwrap_or_else(|| machine.app_agent(AgentId::new(u32::MAX))),
        title,
        folder,
        status: AgentStatus::Idle,
        activity: None,
        pending_count: 0,
        model: Some(DEFAULT_MODEL.to_owned()),
        effort: Some(Effort::High),
        effort_source: EffortSource::Chosen,
        mode: PermissionMode::Default,
        task_progress: None,
        context_percent: None,
        cache_expires_at: None,
        turns: 0,
        cost: CostUsd::new(0.0),
        started_at: now.unwrap_or_else(|| Timestamp::from_unix_millis(0)),
        last_activity_at: now,
        quiet_since: None,
        turn_started_at: None,
        session: None,
        session_use: SessionUse::Own,
        position: first.unwrap_or(Position::new(1)),
        profile,
        harness: cockpit_app::state::profiles::harness(state, machine, profile),
        sign_in_wait: SignInWait::NotWaiting,
        background_running: 0,
        mark: Mark::Unmarked,
        repository: None,
        harness_version: None,
        fork_support: None,
        starting_since: None,
        next_scheduled_at: None,
        task: None,
        model_wait: None,
    }
}
