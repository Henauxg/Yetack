//! The demo's forks and moves, as the daemons would play them: a move on this computer goes
//! through its steps over a few seconds, and a conversation goes to the server chunk by chunk.

use std::time::Duration;

use cockpit_app::machine::MachineId;
use cockpit_app::state::{
    self, AgentEntry, AppState, Drafts, Outgoing, RelocateAction, move_progress,
};
use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, AgentStatus, Base64, ByteCount, Conversation, ErrorCode, ExportOutcome,
    MAX_CHUNK_BYTES, MoveProgress, MoveStep, Request, ResponseBody, TransferAction, TransferFile,
    TransferId, TransferPart,
};
use dioxus::prelude::{ReadableExt, Signal, WritableExt};

/// How long a step of a move on this computer takes, but the copy.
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

/// Plays `agent.change_folder` on this computer as its daemon would: each step with its progress,
/// the copy's bytes a few times a second, then the answer.
pub async fn play_move(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    mut outgoing: Outgoing,
) {
    let machine = outgoing.machine();
    let Outgoing {
        request, purpose, ..
    } = outgoing;
    let Request::AgentChangeFolder(params) = &request else {
        return;
    };
    let agent = params.agent;
    let runs = state
        .peek()
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.summary.status != AgentStatus::Exited);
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
    let fails = params.folder.starts_with(READ_ONLY_FOLDER);
    let mut report = |step, bytes| {
        let progress = MoveProgress {
            agent,
            action: TransferAction::Move,
            steps: steps.clone(),
            step,
            bytes,
        };
        move_progress::arrived(&mut state.write(), progress);
    };
    let mut failed = false;
    'steps: for step in steps.clone() {
        report(step, None);
        if step != MoveStep::Copy {
            tokio::time::sleep(STEP).await;
            continue;
        }
        for tenth in 1..=10 {
            tokio::time::sleep(COPY_PART).await;
            let bytes = ByteCount {
                done: SESSION_BYTES * tenth / 10,
                total: SESSION_BYTES,
            };
            report(MoveStep::Copy, Some(bytes));
            if fails && tenth == 5 {
                failed = true;
                break 'steps;
            }
        }
    }
    let result = if failed {
        Err(super::refused(ErrorCode::Internal, READ_ONLY_ERROR))
    } else {
        Ok(ResponseBody::Done)
    };
    let mut state = state.write();
    if result.is_ok() {
        super::apply(&mut state, machine, &request);
    }
    let method = request.method();
    state::apply_response(
        &mut state,
        &mut drafts.write(),
        method,
        purpose,
        result,
        machine,
    );
}

/// How long a step of a transfer takes, as both daemons would.
pub fn latency(request: &Request) -> Option<Duration> {
    let millis = match request {
        // The agent stops.
        Request::AgentExportStart(_) => 800,
        Request::SessionsExportRead(_) | Request::SessionsImportWrite(_) => 350,
        // Claude Code starts there.
        Request::SessionsImportFinish(_) => 1200,
        // The original is set aside.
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
            None => Err(super::refused(
                ErrorCode::InvalidRequest,
                "the agent has no Claude session yet",
            )),
        },
        Request::SessionsImportStart(params) if params.folder.starts_with(READ_ONLY_FOLDER) => {
            Err(super::refused(ErrorCode::Internal, READ_ONLY_ERROR))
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
fn next_agent(state: &AppState, machine: MachineId) -> AgentId {
    let last = state
        .agents
        .keys()
        .filter(|agent| MachineId::of(**agent) == machine)
        .map(|agent| MachineId::daemon_agent(*agent).get())
        .max()
        .unwrap_or(0);
    machine.app_agent(AgentId::new(last.saturating_add(1)))
}

/// What the daemons' events would change after a step of a transfer: the agent there starts, and
/// the one here closes once its export ends.
pub fn apply(state: &mut AppState, machine: MachineId, request: &Request) {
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
