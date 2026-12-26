//! Rewrites the agent ids a message carries. An app that reaches several daemons gives each
//! daemon's agents ids of their own, and translates them as messages come and go.

use crate::event::Event;
use crate::ids::AgentId;
use crate::machine_load::MachineLoad;
use crate::move_progress::MoveProgress;
use crate::request::Request;
use crate::response::ResponseBody;
use crate::session::Snapshot;
use crate::terminal::TerminalUpdate;

impl Request {
    /// The agent the request is about, if any. `agent.move` names the agent it moves.
    pub fn agent_mut(&mut self) -> Option<&mut AgentId> {
        let agent = match self {
            Self::AgentPrompt(params) => &mut params.agent,
            Self::AgentCancelQueued(params) | Self::AgentSendQueued(params) => &mut params.agent,
            Self::AgentSchedulePrompt(params) => &mut params.agent,
            Self::AgentCancelScheduled(params) | Self::AgentSendScheduled(params) => {
                &mut params.agent
            }
            Self::AgentAnswer(params) => &mut params.agent,
            Self::AgentInterrupt(params)
            | Self::AgentStop(params)
            | Self::AgentResume(params)
            | Self::AgentRestart(params)
            | Self::AgentRemove(params)
            | Self::AgentClose(params)
            | Self::AgentDetails(params)
            | Self::AgentContextUsage(params)
            | Self::AgentMcpStatus(params)
            | Self::AgentCommands(params)
            | Self::AgentReloadSkills(params)
            | Self::AgentReloadPlugins(params)
            | Self::AgentGitStatus(params)
            | Self::AgentTerminals(params)
            | Self::TerminalListShared(params) => &mut params.agent,
            Self::AgentTerminalOpen(params) => &mut params.agent,
            Self::TerminalAttach(params)
            | Self::TerminalDetach(params)
            | Self::TerminalClose(params) => {
                return params.agent.as_mut();
            }
            Self::TerminalInput(params) => return params.agent.as_mut(),
            Self::TerminalResize(params) => return params.agent.as_mut(),
            Self::TerminalShare(params) => &mut params.agent,
            Self::TerminalRename(params) => return params.agent.as_mut(),
            Self::TerminalReadText(params) => &mut params.agent,
            Self::AgentHistory(params) => &mut params.agent,
            Self::AgentSetModel(params) => &mut params.agent,
            Self::AgentSetEffort(params) => &mut params.agent,
            Self::AgentSetMode(params) => &mut params.agent,
            Self::AgentSetOption(params) => &mut params.agent,
            Self::AgentRename(params) => &mut params.agent,
            Self::AgentMark(params) => &mut params.agent,
            Self::AgentFork(params) | Self::AgentChangeFolder(params) => &mut params.agent,
            Self::AgentConversation(params) => &mut params.agent,
            Self::AgentExportStart(params) => &mut params.agent,
            Self::AgentMove(params) => &mut params.agent,
            Self::AgentStopTask(params) => &mut params.agent,
            Self::AgentStopProcess(params) => &mut params.agent,
            Self::AgentMcpReconnect(params) => &mut params.agent,
            Self::AgentMcpToggle(params) => &mut params.agent,
            Self::AgentMcpSignIn(params) => &mut params.agent,
            Self::AgentMcpSignInCallback(params) => &mut params.agent,
            Self::AgentReadFile(params) => &mut params.agent,
            Self::AgentListDir(params) => &mut params.agent,
            Self::AgentFindFiles(params) => &mut params.agent,
            Self::AgentLocateFiles(params) => &mut params.agent,
            Self::AgentSpeechHints(params) => &mut params.agent,
            Self::AgentGitFile(params)
            | Self::AgentGitBlame(params)
            | Self::AgentGitLog(params) => &mut params.agent,
            Self::AgentGitShow(params) => &mut params.agent,
            Self::McpRemove(params) => &mut params.agent,
            Self::AgentStart(_)
            | Self::SettingsSet(_)
            | Self::DaemonSetClaudeCommand(_)
            | Self::SessionsList
            | Self::SessionsResume(_)
            | Self::SessionsSearch(_)
            | Self::SessionsSearchCancel
            | Self::SessionsLookup(_)
            | Self::SessionsOlder(_)
            | Self::SessionsExportRead(_)
            | Self::SessionsExportEnd(_)
            | Self::SessionsImportStart(_)
            | Self::SessionsImportWrite(_)
            | Self::SessionsImportFinish(_)
            | Self::SessionsImportCancel(_)
            | Self::FoldersList(_)
            | Self::ClaudeDefaults(_)
            // The owner is an agent of another daemon, by that daemon's id.
            | Self::MachineTerminalOpen(_)
            | Self::MachineLoad
            | Self::MachineHarnesses
            | Self::MachineUpdateHarness(_)
            | Self::MachineTerminals
            | Self::ProfilesList
            | Self::ProfilesAdd(_)
            | Self::ProfilesChange(_)
            | Self::ProfilesRemove(_)
            | Self::ProfilesRefreshUsage(_)
            | Self::ProfilesResetSpend(_)
            | Self::ProfilesModels(_)
            | Self::ProfilesSignIn(_)
            | Self::ProfilesSignInCancel(_)
            | Self::ModelServersList
            | Self::ModelServersAdd(_)
            | Self::ModelServersChange(_)
            | Self::ModelServersRemove(_)
            | Self::ModelServersStart(_)
            | Self::ModelServersStop(_)
            // A task names its machine by `to`, and `map_agents` maps its picked agent.
            | Self::TasksList
            | Self::TasksSave(_)
            | Self::TasksRemove(_)
            | Self::TasksRunNow(_)
            | Self::TasksSetPaused(_)
            | Self::TasksImages(_) => return None,
        };
        Some(agent)
    }

    /// Replaces each agent id the request carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        if let Self::TasksSave(params) = self {
            params.spec.map_agents(&map);
        }
        if let Self::AgentMove(params) = self {
            params.before = params.before.map(&map);
        }
        if let Some(agent) = self.agent_mut() {
            *agent = map(*agent);
        }
    }
}

impl ResponseBody {
    /// Replaces each agent id the answer carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        match self {
            Self::AgentStarted { agent } => *agent = map(*agent),
            Self::MachineLoad(load) => load.map_agents(map),
            Self::Tasks { tasks } => {
                for task in tasks {
                    task.map_agents(&map);
                }
            }
            Self::Task(task) => task.map_agents(map),
            Self::Done
            | Self::CancelledPrompt { .. }
            | Self::Conversation(_)
            | Self::ExportStarted { .. }
            | Self::TransferChunk { .. }
            | Self::ImportStarted { .. }
            | Self::History(_)
            | Self::Details { .. }
            | Self::ContextUsage(_)
            | Self::McpServers { .. }
            | Self::McpSignIn(_)
            | Self::CodeSignIn { .. }
            | Self::Models(_)
            | Self::Commands { .. }
            | Self::SkillsReloaded { .. }
            | Self::PluginsReloaded { .. }
            | Self::TerminalOpened { .. }
            | Self::Terminals { .. }
            | Self::MachineTerminals { .. }
            | Self::TerminalScreen { .. }
            | Self::SharedTerminals { .. }
            | Self::TerminalText { .. }
            | Self::File { .. }
            | Self::Image { .. }
            | Self::Pdf { .. }
            | Self::FileMatches { .. }
            | Self::IgnoredFileMatches { .. }
            | Self::FileLocations { .. }
            | Self::FileNotFound { .. }
            | Self::SpeechHints { .. }
            | Self::Directory(_)
            | Self::GitFile(_)
            | Self::GitBlame(_)
            | Self::GitLog { .. }
            | Self::GitCommitFile(_)
            | Self::GitStatus(_)
            | Self::Sessions { .. }
            | Self::SessionSearchEnded(_)
            | Self::Harnesses { .. }
            | Self::ClaudeDefaults(_)
            | Self::Profiles { .. }
            | Self::Profile(_)
            | Self::ModelServers { .. }
            | Self::ModelServer(_)
            | Self::TaskImages { .. } => {}
        }
    }
}

impl TerminalUpdate {
    /// Replaces the agent id the update carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        self.agent = self.agent.map(map);
    }
}

impl MoveProgress {
    /// Replaces the agent id the progress carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        self.agent = map(self.agent);
    }
}

impl Event {
    /// Replaces each agent id the event carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        match self {
            Self::AgentAdded(summary) | Self::AgentUpdated(summary) => {
                summary.id = map(summary.id);
            }
            Self::AgentRemoved { agent }
            | Self::TranscriptAppended { agent, .. }
            | Self::TranscriptChanged { agent, .. }
            | Self::DetailsChanged { agent, .. }
            | Self::DetailsUpdated { agent, .. }
            | Self::CommandsChanged { agent, .. } => *agent = map(*agent),
            Self::PlanUsageChanged(_)
            | Self::SettingsChanged(_)
            | Self::ProfilePlanUsageChanged(_)
            | Self::ProfileSpendChanged { .. }
            | Self::ProfileSignInEnded { .. }
            | Self::ProfilesChanged { .. }
            | Self::ClaudeCommandChanged { .. } => {}
        }
    }
}

impl Snapshot {
    /// Replaces each agent id the snapshot carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        for summary in &mut self.agents {
            summary.id = map(summary.id);
        }
    }
}

impl MachineLoad {
    /// Replaces each agent id the load carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        for agent in &mut self.agents {
            agent.agent = map(agent.agent);
        }
        for agent in &mut self.history.agents {
            agent.agent = map(agent.agent);
        }
    }
}
