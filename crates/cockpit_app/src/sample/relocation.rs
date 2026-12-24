//! The demo's forks and moves, as the daemons would play them: one on the agent's own machine goes
//! through its steps over a few seconds, and a conversation goes to another machine chunk by chunk.

use std::time::Duration;

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, AgentStatus, Base64, ByteCount, Conversation, ErrorBody, ErrorCode, ExportOutcome,
    MAX_CHUNK_BYTES, MoveProgress, MoveStep, PlaceParams, Request, ResponseBody, TransferAction,
    TransferFile, TransferId, TransferPart,
};

use crate::machine::MachineId;
use crate::state::{AgentEntry, AppState, RelocateAction};

/// How long a step of a move on one machine takes, but the copy.
const STEP: Duration = Duration::from_millis(900);
/// The copy's ten parts take this long each.
const COPY_PART: Duration = Duration::from_millis(300);
/// The session file the demo copies or sends.
const SESSION_BYTES: u64 = 13 * 1024 * 1024;
/// Its side files: a subagent's conversation.
const SIDE_BYTES: u64 = 4 * 1024 * 1024;
/// A move to a folder under this one fails as its copy is half done, to show a failure.
const READ_ONLY_FOLDER: &str = "/mnt/readonly";
const READ_ONLY_ERROR: &str =
    "cannot copy the session: cannot write the session's files: Permission denied (os error 13)";

fn refused(code: ErrorCode, message: &str) -> RequestError {
    RequestError::Failed(ErrorBody::new(code, message.to_owned()))
}

/// A word of the daemon on a fork or a move, and how long until its next one or its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub progress: MoveProgress,
    pub lasts: Duration,
}

/// What a daemon says of a move on its machine, then its answer.
#[derive(Debug)]
pub struct Play {
    pub reports: Vec<Report>,
    pub answer: Result<ResponseBody, RequestError>,
}

/// Plays `agent.change_folder` as its daemon would: each step with its progress, and the copy's
/// bytes a few times a second.
pub fn play_move(state: &AppState, params: &PlaceParams) -> Play {
    let known = state.agents.get(&params.agent);
    let runs = known.is_some_and(|entry| entry.summary.status != AgentStatus::Exited);
    let steps = if runs {
        vec![
            MoveStep::Stop,
            MoveStep::Copy,
            MoveStep::Start,
            MoveStep::SetAside,
        ]
    } else {
        vec![MoveStep::Copy, MoveStep::SetAside]
    };
    let report = |step, bytes, lasts| Report {
        progress: MoveProgress {
            agent: params.agent,
            action: TransferAction::Move,
            steps: steps.clone(),
            step,
            bytes,
        },
        lasts,
    };
    let fails = params.folder.starts_with(READ_ONLY_FOLDER);
    let copied = if fails { 5 } else { 10 };
    let mut reports = Vec::new();
    for &step in &steps {
        if step != MoveStep::Copy {
            reports.push(report(step, None, STEP));
            continue;
        }
        reports.push(report(step, None, COPY_PART));
        reports.extend((1..=copied).map(|tenth| {
            let bytes = ByteCount {
                done: SESSION_BYTES * tenth / 10,
                total: SESSION_BYTES,
            };
            report(step, Some(bytes), COPY_PART)
        }));
        if fails {
            break;
        }
    }
    let answer = if fails {
        Err(refused(ErrorCode::Internal, READ_ONLY_ERROR))
    } else {
        Ok(ResponseBody::Done)
    };
    Play { reports, answer }
}

/// How long a step of a transfer takes, as both daemons would.
pub fn latency(request: &Request) -> Option<Duration> {
    let millis = match request {
        // The agent stops.
        Request::AgentExportStart(_) => 800,
        Request::SessionsExportRead(_) | Request::SessionsImportWrite(_) => 350,
        // The agent's program starts there.
        Request::SessionsImportFinish(_) => 1200,
        // The original is put away.
        Request::SessionsExportEnd(_) => 600,
        _ => return None,
    };
    Some(Duration::from_millis(millis))
}

/// The conversation of the agent the export names: its session file and a subagent's.
fn conversation(state: &AppState, agent: AgentId) -> Option<Conversation> {
    let summary = &state.agents.get(&agent)?.summary;
    Some(Conversation {
        session: summary.session.clone()?,
        title: summary.title.clone(),
        model: summary.model.clone(),
        effort: None,
        mode: None,
        mark: summary.mark,
        running: summary.status != AgentStatus::Exited,
        files: vec![
            TransferFile {
                part: TransferPart::Session,
                name: String::new(),
                bytes: SESSION_BYTES,
            },
            TransferFile {
                part: TransferPart::Side,
                name: "subagents/agent-1.jsonl".to_owned(),
                bytes: SIDE_BYTES,
            },
        ],
        harness: summary.harness,
    })
}

/// What a daemon answers a step of a transfer, on `machine`.
pub fn answer(
    state: &AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    let answer = match request {
        Request::AgentExportStart(params) => match conversation(state, params.agent) {
            Some(conversation) => Ok(ResponseBody::ExportStarted {
                transfer: TransferId::new(1),
                conversation,
            }),
            None => Err(refused(
                ErrorCode::InvalidRequest,
                "the agent has no session yet",
            )),
        },
        Request::SessionsImportStart(params) if params.folder.starts_with(READ_ONLY_FOLDER) => {
            Err(refused(ErrorCode::Internal, READ_ONLY_ERROR))
        }
        Request::SessionsImportStart(_) => Ok(ResponseBody::ImportStarted {
            transfer: TransferId::new(2),
        }),
        Request::SessionsExportRead(params) => {
            let size = if params.file == 0 {
                SESSION_BYTES
            } else {
                SIDE_BYTES
            };
            let left = size.saturating_sub(params.offset);
            let length = usize::try_from(left)
                .unwrap_or(MAX_CHUNK_BYTES)
                .min(MAX_CHUNK_BYTES);
            Ok(ResponseBody::TransferChunk {
                data: Base64::encode(&vec![b' '; length]),
            })
        }
        Request::SessionsImportWrite(_)
        | Request::SessionsImportCancel(_)
        | Request::SessionsExportEnd(_) => Ok(ResponseBody::Done),
        Request::SessionsImportFinish(_) => Ok(ResponseBody::AgentStarted {
            agent: next_agent(state, machine),
        }),
        _ => return None,
    };
    Some(answer)
}

/// The id the daemon of `machine` gives its next agent.
pub fn next_agent(state: &AppState, machine: MachineId) -> AgentId {
    let last = state
        .agents
        .keys()
        .filter(|agent| MachineId::of(**agent) == machine)
        .map(|agent| MachineId::daemon_agent(*agent).get())
        .max()
        .unwrap_or(0);
    machine.app_agent(AgentId::new(last.saturating_add(1)))
}

/// What the daemons' events would change after a move on one machine, or a step of a transfer: the
/// agent changes folder, or the one there starts, and the one here closes once its export ends.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
    if let Request::AgentChangeFolder(params) = request {
        if let Some(entry) = state.agents.get_mut(&params.agent) {
            entry.summary.folder.clone_from(&params.folder);
            if let Some(profile) = params.profile {
                entry.summary.profile = profile;
            }
        }
        return;
    }
    let Some(run) = &state.transfer else {
        return;
    };
    let (from, folder, action) = (run.agent, run.destination().folder, run.action);
    match request {
        Request::SessionsImportFinish(_) => {
            let Some(mut summary) = state.agents.get(&from).map(|entry| entry.summary.clone())
            else {
                return;
            };
            summary.id = next_agent(state, machine);
            summary.folder = folder;
            summary.status = AgentStatus::Idle;
            summary.activity = None;
            if action == RelocateAction::Fork {
                summary.title = format!("{} (fork)", summary.title);
            }
            state.agents.insert(summary.id, AgentEntry::new(summary));
        }
        Request::SessionsExportEnd(params)
            if params.outcome == ExportOutcome::Arrived && action == RelocateAction::Move =>
        {
            state.agents.remove(&from);
        }
        _ => {}
    }
}
