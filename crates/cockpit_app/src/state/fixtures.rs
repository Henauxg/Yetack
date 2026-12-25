//! Values the tests build a state from, for this crate's tests and the apps'.

use std::path::PathBuf;

use cockpit_client::{SessionUpdate, Welcome};
use cockpit_protocol::{
    AcpProgram, AgentDetails, AgentId, AgentStatus, AgentSummary, AllowOnce, AnswerState, Approval,
    BackgroundTaskId, BuildCommit, Capability, Catchup, ClaudeCommandLine, CostUsd,
    CredentialSource, DaemonId, EffortSource, HarnessInfo, HarnessKind, ItemBody, ItemId, Mark,
    ModelServerLogin, PendingId, PermissionMode, Position, Profile, ProfileId, ReleaseVersion,
    SessionUse, SignInWait, Subagent, SubagentRun, SubagentStatus, Timestamp, TranscriptItem,
};
use serde_json::Value;

use super::app_state::{AgentEntry, AppState, Loadable, MachineState};
use super::update_offer::ProgramBuild;
use crate::daemon_label::DaemonLabel;
use crate::machine::MachineId;

pub fn summary(id: u32, status: AgentStatus) -> AgentSummary {
    AgentSummary {
        id: AgentId::new(id),
        title: format!("Agent {id}"),
        folder: PathBuf::from(format!("/work/project-{id}")),
        status,
        activity: None,
        pending_count: 0,
        model: None,
        effort: None,
        effort_source: EffortSource::Chosen,
        mode: PermissionMode::Default,
        task_progress: None,
        context_percent: None,
        cache_expires_at: None,
        turns: 0,
        cost: CostUsd::new(0.0),
        started_at: Timestamp::from_unix_millis(u64::from(id) * 1000),
        last_activity_at: None,
        quiet_since: None,
        turn_started_at: None,
        session: None,
        session_use: SessionUse::Own,
        position: Position::default(),
        profile: ProfileId::DEFAULT,
        harness: HarnessKind::ClaudeCode,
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

/// A profile of `harness`, which signs in.
pub fn profile_of(harness: HarnessKind, id: u32, name: &str) -> Profile {
    Profile {
        id: ProfileId::new(id),
        name: name.to_owned(),
        folder: PathBuf::from(format!("/home/sam/.config-{id}")),
        credentials: CredentialSource::SignIn,
        harness,
        program: None,
        model_server: None,
        model_server_login: ModelServerLogin::Placeholder,
    }
}

/// The app with `summaries`, built as the daemon of `connected_update`, so that a connection
/// finds nothing to update.
pub fn state_with(summaries: Vec<AgentSummary>) -> AppState {
    let mut state = state_on(DaemonLabel::ssh("build-box".to_owned()));
    state.app_build = ProgramBuild {
        version: ReleaseVersion::new(DAEMON_VERSION.to_owned()),
        commit: Some(BuildCommit::new(DAEMON_COMMIT.to_owned())),
    };
    for summary in summaries {
        state.agents.insert(summary.id, AgentEntry::new(summary));
    }
    state
}

/// As `state_with`, every agent in Codex, on a daemon that says what Codex has.
pub fn codex_state(summaries: Vec<AgentSummary>) -> AppState {
    let codex = summaries.into_iter().map(|summary| AgentSummary {
        harness: HarnessKind::Codex,
        ..summary
    });
    let mut state = state_with(codex.collect());
    the_machine_mut(&mut state).harnesses = vec![HarnessInfo {
        kind: HarnessKind::Codex,
        capabilities: vec![
            Capability::Fork,
            Capability::ChangeFolder,
            Capability::Transfer,
            Capability::PastSessions,
            Capability::PlanUsage,
            Capability::McpServers,
            Capability::ReloadSkills,
            Capability::SlashCommands,
            Capability::StopTask,
            Capability::CodeSignIn,
            Capability::ModelList,
        ],
    }];
    state
}

/// As `codex_state`, on an older daemon, which has neither commands nor past sessions for Codex, and
/// neither forks nor moves its agents, nor stops their subagents.
pub fn codex_state_on_an_older_daemon(summaries: Vec<AgentSummary>) -> AppState {
    let mut state = codex_state(summaries);
    for harness in &mut the_machine_mut(&mut state).harnesses {
        harness.capabilities.retain(|capability| {
            !matches!(
                capability,
                Capability::Fork
                    | Capability::ChangeFolder
                    | Capability::Transfer
                    | Capability::PastSessions
                    | Capability::ReloadSkills
                    | Capability::SlashCommands
                    | Capability::StopTask
            )
        });
    }
    state
}

/// As `state_with`, every agent in the ACP program that `command` starts, on a daemon that says
/// what such a program has.
#[expect(
    clippy::expect_used,
    reason = "a test fails at once on a command that is none"
)]
pub fn acp_state(command: &str, summaries: Vec<AgentSummary>) -> AppState {
    let acp = summaries.into_iter().map(|summary| AgentSummary {
        harness: HarnessKind::Acp,
        ..summary
    });
    let mut state = state_with(acp.collect());
    let command = ClaudeCommandLine::parse(command).ok().flatten();
    let program = AcpProgram {
        command: command.expect("a program's command"),
        folder_variables: Vec::new(),
    };
    let machine = the_machine_mut(&mut state);
    machine.harnesses = vec![HarnessInfo {
        kind: HarnessKind::Acp,
        capabilities: vec![
            Capability::Fork,
            Capability::PastSessions,
            Capability::SlashCommands,
            Capability::StopTask,
        ],
    }];
    machine.profiles = vec![Profile {
        program: Some(program),
        ..profile_of(HarnessKind::Acp, ProfileId::DEFAULT.get(), "Local")
    }];
    state
}

/// The question whether a command may run, of the subagent whose call is `parent` or of the agent.
pub fn approval_item(id: u32, parent: Option<u32>) -> TranscriptItem {
    TranscriptItem {
        id: ItemId::new(id),
        parent: parent.map(ItemId::new),
        body: ItemBody::Approval(Approval {
            pending: PendingId::new(format!("ask-{id}")),
            tool: "Shell".to_owned(),
            summary: "cargo test".to_owned(),
            input: Value::Null,
            edit: None,
            reason: None,
            answer: AnswerState::Waiting,
            tool_call: None,
            allow_once: AllowOnce::default(),
            always: Vec::new(),
        }),
    }
}

/// Agent 1, of opencode, between two turns: its one subagent waits for the user, and stops by
/// `task`, if it can.
pub fn acp_state_with_a_waiting_subagent(task: Option<&str>) -> AppState {
    let waits = AgentSummary {
        pending_count: 1,
        ..summary(1, AgentStatus::NeedsYou)
    };
    let mut state = acp_state("opencode acp", vec![waits]);
    let subagent = Subagent {
        item: ItemId::new(1),
        parent: None,
        description: "Check the rates".to_owned(),
        agent_type: None,
        run: SubagentRun::Background,
        status: SubagentStatus::NeedsYou,
        started_at: Timestamp::from_unix_millis(1_000),
        ended_at: None,
        tokens: None,
        tool_calls: 1,
        last_tool: None,
        error: None,
        turn: 1,
        task: task.map(|task| BackgroundTaskId::new(task.to_owned())),
    };
    if let Some(entry) = state.agents.get_mut(&AgentId::new(1)) {
        entry.details = Loadable::Loaded(AgentDetails {
            subagents: vec![subagent],
            ..AgentDetails::default()
        });
        entry.transcript.append(approval_item(2, Some(1)));
    }
    state
}

/// The release of the daemon in `connected_update`.
pub const DAEMON_VERSION: &str = "0.4.2";
/// The commit of the daemon in `connected_update`.
pub const DAEMON_COMMIT: &str = "3f9c2e1a7b4d5c6e8f9a0b1c2d3e4f5a6b7c8d9e";

/// A daemon of release `DAEMON_VERSION`, built from `DAEMON_COMMIT`, accepted the connection
/// with `catchup`.
pub fn connected_update(catchup: Catchup) -> SessionUpdate {
    SessionUpdate::Connected(Welcome {
        daemon_version: ReleaseVersion::new(DAEMON_VERSION.to_owned()),
        daemon_commit: Some(BuildCommit::new(DAEMON_COMMIT.to_owned())),
        catchup,
        replayed_through: None,
        agent_tools: false,
        agent_session: None,
        claude_command: None,
        home: None,
        daemon_id: DaemonId::new("this-daemon".to_owned()),
        harnesses: Vec::new(),
    })
}

/// The daemon accepted the connection with a replay, and named `home` its user's home folder.
pub fn connected_with_home(home: &str) -> SessionUpdate {
    let mut update = connected_update(Catchup::Replay);
    if let SessionUpdate::Connected(welcome) = &mut update {
        welcome.home = Some(PathBuf::from(home));
    }
    update
}

pub fn ids(entries: &[&AgentEntry]) -> Vec<u32> {
    entries.iter().map(|entry| entry.id().get()).collect()
}

/// A summary at `position` in the list.
pub fn placed(id: u32, status: AgentStatus, position: u32) -> AgentSummary {
    AgentSummary {
        position: Position::new(position),
        ..summary(id, status)
    }
}

/// The one machine of `state_with` and `state_on`, which every agent of `summary` runs on.
pub const MACHINE: MachineId = MachineId::new(0);

/// A daemon on the app's own machine, as an app names it.
pub fn here() -> DaemonLabel {
    DaemonLabel::here("this machine".to_owned(), "Local", "In this app")
}

/// An app that reaches one machine, [`MACHINE`], whose daemon `daemon` names.
pub fn state_on(daemon: DaemonLabel) -> AppState {
    let mut state = AppState::new();
    state.machines.insert(MACHINE, MachineState::new(daemon));
    state
}

/// What the app knows of [`MACHINE`], which `state_with` and `state_on` give it.
#[expect(
    clippy::expect_used,
    reason = "a test fails at once on a state without the machine it was built with"
)]
pub fn the_machine(state: &AppState) -> &MachineState {
    state
        .machines
        .get(MACHINE)
        .expect("the state has the fixtures' machine")
}

/// What the app knows of [`MACHINE`], to change. A state without it gets one, as `state_with`
/// makes it.
pub fn the_machine_mut(state: &mut AppState) -> &mut MachineState {
    state.machines.get_or_insert(MACHINE, || {
        MachineState::new(DaemonLabel::ssh("build-box".to_owned()))
    })
}
