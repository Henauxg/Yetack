//! What the demo's daemons answer to a fork, a move, and the working folder's menu: made-up git, and
//! the steps of a conversation on its way.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use cockpit_app::machine::MachineId;
use cockpit_app::sample::relocation::{self, Report};
use cockpit_app::sample::{self, GONE_FOLDER, LEXER_FILE, SampleAgent};
use cockpit_app::state::{AgentEntry, AppState, resume};
use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, AgentStatus, BranchState, CheckoutKind, CheckoutState, Completeness, ConversationSize,
    ErrorBody, ErrorCode, FileChange, FileStatus, GitStatus, LineCounts, Notes, Remote, Repository,
    Request, ResponseBody, Upstream,
};

/// The branch of every checkout of the demo.
const BRANCH: &str = "fix/tide-offset";
const REPOSITORY: &str = "github.com/acme/tides";
const UNPUSHED: u32 = 2;
const CONVERSATION_BYTES: u64 = 4_400_000;

/// How long a daemon takes for `request`, so that the wait shows.
pub fn answer_time(request: &Request) -> Option<Duration> {
    let millis = match request {
        Request::AgentGitStatus(_) | Request::AgentResume(_) => 400,
        Request::AgentFork(_) => 900,
        _ => return relocation::latency(request),
    };
    Some(Duration::from_millis(millis))
}

/// What a daemon says of the move that `request` asks for, before it answers.
pub fn reports(state: &AppState, request: &Request) -> Vec<Report> {
    match request {
        Request::AgentChangeFolder(params) => relocation::play_move(state, params).reports,
        _ => Vec::new(),
    }
}

/// What `machine`'s daemon answers. What it changes shows in `state`, as after its events, and an
/// agent that starts there has the conversation of the one it comes from in `samples`.
pub fn answer(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    match request {
        Request::AgentGitStatus(params) => {
            let folder = &state.agents.get(&params.agent)?.summary.folder;
            Some(Ok(ResponseBody::GitStatus(git_status(folder))))
        }
        Request::AgentConversation(_) => Some(Ok(ResponseBody::Conversation(ConversationSize {
            bytes: CONVERSATION_BYTES,
            notes: Notes::Apart,
        }))),
        Request::AgentResume(params) => {
            let entry = state.agents.get_mut(&params.agent)?;
            if entry.summary.folder == Path::new(GONE_FOLDER) {
                let reason = format!("{GONE_FOLDER} is not a folder on this machine");
                let error = ErrorBody::new(ErrorCode::NotFound, reason);
                return Some(Err(RequestError::Failed(error)));
            }
            entry.summary.status = AgentStatus::Idle;
            resume::summary_changed(entry);
            Some(Ok(ResponseBody::Done))
        }
        Request::AgentFork(params) => {
            let mut summary = state.agents.get(&params.agent)?.summary.clone();
            summary.id = relocation::next_agent(state, machine);
            summary.title = format!("{} (fork)", summary.title);
            summary.folder.clone_from(&params.folder);
            summary.profile = params.profile.unwrap_or(summary.profile);
            let agent = summary.id;
            state.agents.insert(agent, AgentEntry::new(summary));
            copy_sample(samples, state, params.agent, agent);
            Some(Ok(ResponseBody::AgentStarted { agent }))
        }
        Request::AgentChangeFolder(params) => {
            let answer = relocation::play_move(state, params).answer;
            if answer.is_ok() {
                relocation::apply(state, machine, request);
            }
            Some(answer)
        }
        _ => {
            let answer = relocation::answer(state, machine, request)?;
            if answer.is_ok() {
                let from = state.transfer.as_ref().map(|run| run.agent);
                relocation::apply(state, machine, request);
                if let (Some(from), Ok(ResponseBody::AgentStarted { agent })) = (from, &answer) {
                    copy_sample(samples, state, from, *agent);
                }
            }
            Some(answer)
        }
    }
}

pub fn copy_sample(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &AppState,
    from: AgentId,
    to: AgentId,
) {
    let sample = samples.get(&from).cloned();
    if let (Some(sample), Some(entry)) = (sample, state.agents.get(&to)) {
        let summary = entry.summary.clone();
        samples.insert(to, SampleAgent { summary, ..sample });
    }
}

/// Every folder is a checkout on the same branch, with commits to push and uncommitted files.
fn git_status(folder: &Path) -> GitStatus {
    let file = |name: &str, change, added, removed| FileStatus {
        path: sample::in_folder(&folder.to_string_lossy(), name),
        change,
        counts: Some(LineCounts { added, removed }),
    };
    GitStatus {
        checkouts: vec![CheckoutState {
            root: folder.to_owned(),
            remote: Some(Remote {
                name: "origin".to_owned(),
                repository: Repository::from_remote(REPOSITORY),
                unpushed: Vec::new(),
                unpushed_completeness: Completeness::Complete,
            }),
            kind: CheckoutKind::MainWorktree,
            branch: BranchState {
                name: Some(BRANCH.to_owned()),
                head: None,
                upstream: Some(Upstream {
                    name: format!("origin/{BRANCH}"),
                    ahead: UNPUSHED,
                    behind: 0,
                }),
            },
            files: vec![
                file(LEXER_FILE, FileChange::Modified, 3, 3),
                file("src/parser.rs", FileChange::Modified, 5, 2),
                file("tests/columns.rs", FileChange::Untracked, 8, 0),
            ],
            completeness: Completeness::Complete,
        }],
    }
}
