//! The reading of the lines `claude` writes, and of a session file's lines, into an agent's view.
//! The reader holds what only Claude Code's lines need: the tool calls by their ids, the prompts
//! whose echo must not show, the cost Claude Code counts, and the context a line announces.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use claude_protocol::{
    AssistantMessage, CanUseTool, ContentBlock, ContextUsage as ClaudeContextUsage,
    ControlRequestId, ConversationReset, ImageBlock, ImageSource, IncomingControlRequest,
    IncomingRequest, InitializeResponse, InputLine, InterruptNotice, McpStatus, MessageOrigin,
    OpenWord, OriginKind, OutputLine, ReloadPluginsResponse, ReloadSkillsResponse, ResetTrigger,
    ResultMessage, SessionState, SlashCommand as ClaudeSlashCommand, SystemEvent, SystemInit,
    TaskId, TaskNotification, TaskNotificationText, TaskProgress, TaskStarted, TaskUsage,
    TerminalReason, ToolInput, ToolName, ToolResultBlock, ToolUseBlock, ToolUseId, TypedCommand,
    Usage, UserMessage as ClaudeUserMessage,
};
use cockpit_protocol::{
    AllowOnce, Answer, AnswerState, Approval, BackgroundTaskId, BackgroundTaskStatus, Base64,
    CommandChanges, ContextUsage, CostUsd, Decline, HarnessVersion, Image, ItemBody, ItemId,
    McpServer, NoticeKind, PendingId, Plan, Question, SessionId, SlashCommand, SubagentRun,
    SubagentStatus, SubagentToolCall, Timestamp, TokenUsage, ToolCall, ToolCallStatus, TurnEnd,
    TurnOutcome,
};
use serde_json::{Map, Value};
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::harness::claude::{answers, details, notices, tools, words};
use crate::harness::{Answered, Line, PlanUsageReport, ProcessSession, SubagentCall};
use crate::transcript::details::{command_changes, commands_from_names, mark_skills};
use crate::transcript::tools::{ChangedLines, changed_lines, without_large_texts};
use crate::transcript::{
    ANSWER_KIND_MISMATCH, AgentView, AnswerError, Asked, CLEARED_NOTICE, COMPACTED_NOTICE,
    FollowUp, SUMMARY_TITLE, SubagentStart, TaskCounts, TurnEnding, user_message,
};
use crate::{read_file, sessions};

/// `system` subtypes the reader reads that `claude_protocol` leaves untyped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
enum UntypedSystemSubtype {
    CompactBoundary,
    /// A local command's output, in a session file. On stdout it comes as a synthetic assistant
    /// message.
    LocalCommand,
    /// Claude Code named the session, after `/rename`.
    SessionTitleChanged,
    /// The session's commands changed: a skill file Claude Code watches, or a reload. The line
    /// lists every command.
    CommandsChanged,
}

const SUBTYPE_KEY: &str = "subtype";
/// The text of a `local_command` line.
const CONTENT_KEY: &str = "content";
/// The new name in a `session_title_changed` line.
const TITLE_KEY: &str = "title";
/// The commands of a `commands_changed` line.
const COMMANDS_KEY: &str = "commands";
/// The model of an assistant message Claude Code writes itself, such as a slash command's output
/// or an API error.
const SYNTHETIC_MODEL: &str = "<synthetic>";
/// The `error` of an assistant message whose API call found no valid login.
const AUTHENTICATION_FAILED: &str = "authentication_failed";
/// The error of a turn that found no valid login, in place of Claude Code's advice to run
/// `/login`, which a cockpit agent cannot.
const NOT_SIGNED_IN_ERROR: &str = "The profile is not signed in";
/// What Claude Code writes in an `authentication_failed` message when the API, or Cloudflare in
/// front of it, refused the request with a 403. No sign-in fixes that: the login is fine.
const REFUSED_STATUS: &str = "API Error: 403";
/// The notice of a refused request, with Claude Code's text as its detail.
const REFUSED_NOTICE: &str =
    "The API refused the request (HTTP 403). No sign-in fixes it: send the message again.";
/// Ends the error of a turn in which auto mode could not check some calls, so they did not run.
/// Claude Code reports that error even when Claude went on and finished its turn.
const UNCHECKED_CALLS_TAG: &str = "[auto_mode_unchecked]";
/// Titles context Claude Code adds that no line before it explains.
const CONTEXT_TITLE: &str = "Context added by Claude Code";
/// A new conversation for a reason this daemon does not know.
const RESET_NOTICE: &str = "New conversation";
/// Where a session file shows that the user stopped a turn: it holds no turn end to say it.
const PAST_STOP_NOTICE: &str = "Stopped";
/// Prompts sent and not yet echoed back. Older ones are forgotten: Claude Code does not echo
/// every prompt, such as some slash commands.
const MAX_AWAITED_ECHOES: usize = 32;

/// What the next synthetic `user` line holds, as the line before it says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpectedContext {
    /// The instructions of the skill a `Skill` call just loaded, such as `review`.
    Skill(String),
    /// The summary that follows a compaction.
    Summary,
}

/// Whether a hidden prompt's output shows as a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiddenOutput {
    Shown,
    Quiet,
}

/// Where a line comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineSource {
    /// `claude`'s stdout, which marks a prompt it echoes with `isReplay`.
    Process,
    /// A session file, which writes a prompt the user typed without it.
    SessionFile,
}

/// How an API call failed to authenticate, as Claude Code reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthFailure {
    /// The login is missing or expired: the agent waits for a sign-in.
    NotSignedIn,
    /// The API or Cloudflare refused the request (403), as it can for a while for one session.
    /// Claude Code still marks it `authentication_failed`, but the login is fine.
    Refused,
}

/// What the lines of one agent's `claude`, or of one session file, need to be read.
#[derive(Debug)]
pub(crate) struct Reader {
    /// The item of each tool call, by its id.
    tool_calls: HashMap<ToolUseId, ItemId>,
    /// The subagents that handed back a report. From then on, the result Claude Code gives for
    /// each of their runs only says that the report was delivered, even without a new report.
    reported: BTreeSet<ItemId>,
    /// The subagent of each task, from Claude Code's records of the calls. A session file holds no
    /// other line that ties a subagent's report to its call.
    subagent_tasks: HashMap<TaskId, ItemId>,
    /// The input of each `can_use_tool` request that waits, which an answer that allows the call
    /// sends back.
    inputs: HashMap<PendingId, Map<String, Value>>,
    /// The `total_cost_usd` of the current process so far: Claude Code counts from its start, or
    /// from the cost it restores with a resumed session.
    process_cost: f64,
    /// The part of the agent's cost that the process's `total_cost_usd` does not count: the
    /// earlier processes' cost after a new session, what Claude Code did not restore after a
    /// resumed one, and what came before a `/clear`.
    cost_before_process: f64,
    /// Until the process's first `result`, the cost a resumed session restores can still become
    /// the first turn's base.
    awaits_restored_cost: bool,
    /// The total of the process's first result, which came before the restored cost: what it
    /// spent is known once that cost is.
    unsettled_total: Option<f64>,
    /// Claude Code restates the session's saved name as it starts, before it answers
    /// `initialize`: that name must not replace one the agent got while it was stopped.
    takes_session_titles: bool,
    /// The name Claude Code restated as the process started, until it answers `initialize`.
    restated_title: Option<String>,
    /// Set by a `Skill` call's result or a compaction, for the synthetic `user` line after it.
    expected_context: Option<ExpectedContext>,
    /// The current turn found no valid login.
    sign_in_failed: bool,
    awaited_echoes: VecDeque<String>,
    /// The prompts the hub sent without an item, such as `/rename`, whose `result` has not come,
    /// oldest first.
    hidden_prompts: VecDeque<HiddenOutput>,
    /// The skills' names, from the latest `system/init` or `reload_skills`.
    skills: BTreeSet<String>,
    prompt_cache_ttl: Duration,
}

impl Reader {
    pub(crate) fn new(prompt_cache_ttl: Duration) -> Self {
        Self {
            tool_calls: HashMap::new(),
            reported: BTreeSet::new(),
            subagent_tasks: HashMap::new(),
            inputs: HashMap::new(),
            process_cost: 0.0,
            cost_before_process: 0.0,
            awaits_restored_cost: false,
            unsettled_total: None,
            takes_session_titles: false,
            restated_title: None,
            expected_context: None,
            sign_in_failed: false,
            awaited_echoes: VecDeque::new(),
            hidden_prompts: VecDeque::new(),
            skills: BTreeSet::new(),
            prompt_cache_ttl,
        }
    }

    /// The reader of an agent read back from its event log, whose cost so far is `cost`.
    pub(crate) fn restored(
        prompt_cache_ttl: Duration,
        cost: CostUsd,
        subagent_calls: &[SubagentCall],
    ) -> Self {
        let tool_calls: HashMap<ToolUseId, ItemId> = subagent_calls
            .iter()
            .map(|started| (started.call.clone(), started.item))
            .collect();
        let reported: BTreeSet<ItemId> = subagent_calls
            .iter()
            .filter(|started| started.reported)
            .map(|started| started.item)
            .collect();
        Self {
            tool_calls,
            reported,
            cost_before_process: cost.get(),
            ..Self::new(prompt_cache_ttl)
        }
    }

    /// Reads one line from `claude`.
    pub(crate) fn apply(
        &mut self,
        view: &mut AgentView,
        line: OutputLine,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        self.apply_from(view, line, LineSource::Process, now)
    }

    /// Reads one line of a session file. Its lines read as on stdout, except a prompt the user
    /// typed, which has no `isReplay` there. A line without a `timestamp` gives its text no time.
    /// A subagent's report comes from the origin of the message that brought it to Claude.
    pub(crate) fn apply_session_line(&mut self, view: &mut AgentView, line: OutputLine) {
        match line {
            OutputLine::System(SystemEvent::Other(value))
                if untyped_subtype(&value) == Some(UntypedSystemSubtype::LocalCommand) =>
            {
                let output = value
                    .get(CONTENT_KEY)
                    .and_then(Value::as_str)
                    .and_then(claude_protocol::local_command_output);
                if let Some(output) = output.filter(|output| !output.is_empty()) {
                    view.add_notice(output.to_owned());
                }
            }
            OutputLine::Unknown(line) => {
                if let Some(origin) = MessageOrigin::from_queued_message(&line) {
                    self.report_delivered(view, &origin);
                }
            }
            line => {
                // A session file holds no `result` line, so nothing follows up.
                self.apply_from(
                    view,
                    line,
                    LineSource::SessionFile,
                    Timestamp::from_unix_millis(0),
                );
            }
        }
    }

    fn apply_from(
        &mut self,
        view: &mut AgentView,
        line: OutputLine,
        source: LineSource,
        now: Timestamp,
    ) -> Vec<FollowUp> {
        let mut follow_ups = Vec::new();
        match line {
            OutputLine::System(event) => self.apply_system(view, event, now),
            OutputLine::Assistant(message) => {
                let sign_in_failed = auth_failure(&message) == Some(AuthFailure::NotSignedIn);
                if sign_in_failed && !self.sign_in_failed {
                    follow_ups.push(FollowUp::SignInNeeded);
                }
                self.sign_in_failed |= sign_in_failed;
                self.apply_assistant(view, message, source, now, &mut follow_ups);
            }
            OutputLine::User(message) => self.apply_user(view, message, source, now),
            OutputLine::Result(result) => {
                if source == LineSource::Process
                    && let Some(cost) = self.spent_by(&result)
                {
                    follow_ups.push(FollowUp::Spent(cost));
                }
                if self.apply_result(view, &result, now) {
                    follow_ups.push(FollowUp::TurnEnded);
                }
            }
            OutputLine::RateLimitEvent(event) => {
                follow_ups.push(FollowUp::PlanUsage(PlanUsageReport::Claude(
                    event.rate_limit_info,
                )));
            }
            OutputLine::ControlRequest(request) => self.apply_control_request(view, request, now),
            OutputLine::ControlCancelRequest(cancel) => {
                let pending = PendingId::new(cancel.request_id.as_str().to_owned());
                self.inputs.remove(&pending);
                view.cancel_pending(&pending);
            }
            OutputLine::ConversationReset(reset) => self.reset_conversation(view, &reset),
            OutputLine::StreamEvent(_)
            | OutputLine::ControlResponse(_)
            | OutputLine::Unknown(_) => {}
        }
        // A line between turns, such as a background task's progress, says nothing of a turn.
        if view.is_working() {
            view.note_output(now);
        }
        follow_ups
    }

    /// A prompt the transcript shows went to `claude`: its echo must not show it again.
    pub(crate) fn prompt_sent(&mut self, text: String) {
        self.expect_echo(text);
    }

    /// A prompt the hub sent between turns that shows no item, such as `/effort high`. Claude
    /// Code runs it without Claude: its lines start no turn, and its `result` ends none.
    pub(crate) fn hidden_prompt_sent(&mut self, text: String) {
        self.expect_echo(text);
        self.hidden_prompts.push_back(HiddenOutput::Shown);
    }

    /// A hidden prompt whose output shows no notice either, such as the `/rename` that gives a
    /// new agent's session the name it started with: the user renamed nothing.
    pub(crate) fn quiet_prompt_sent(&mut self, text: String) {
        self.expect_echo(text);
        self.hidden_prompts.push_back(HiddenOutput::Quiet);
    }

    /// Whether the output that comes now is a quiet hidden prompt's: Claude Code runs hidden
    /// prompts in order, so the oldest one not answered yet wrote it.
    fn in_quiet_prompt(&self) -> bool {
        self.hidden_prompts.front() == Some(&HiddenOutput::Quiet)
    }

    /// A prompt whose echo must not show.
    fn expect_echo(&mut self, text: String) {
        if self.awaited_echoes.len() == MAX_AWAITED_ECHOES {
            self.awaited_echoes.pop_front();
        }
        self.awaited_echoes.push_back(text);
    }

    fn take_echo(&mut self, text: &str) -> bool {
        match self
            .awaited_echoes
            .iter()
            .position(|awaited| same_words(awaited, text))
        {
            Some(index) => {
                self.awaited_echoes.remove(index);
                true
            }
            None => false,
        }
    }

    /// Answers a pending approval, question or plan, and marks its item answered.
    pub(crate) fn answer(
        &mut self,
        view: &mut AgentView,
        pending: &PendingId,
        answer: Answer,
    ) -> Result<Answered, AnswerError> {
        let asked = view.answer(pending, answer.clone())?;
        let input = self.inputs.remove(pending).unwrap_or_default();
        let (decision, then_mode) = match (asked, answer) {
            (ItemBody::Approval(_), Answer::Approval(answer)) => {
                (answers::approval(input, &answer), None)
            }
            (ItemBody::Question(question), Answer::Question { answers }) => (
                answers::questions(input, &question.questions, &answers),
                None,
            ),
            (ItemBody::Plan(_), Answer::Plan(answer)) => answers::plan(input, &answer),
            // The view checks that the answer's kind matches what waits.
            (_, _) => {
                return Err(AnswerError::Mismatch(ANSWER_KIND_MISMATCH.to_owned()));
            }
        };
        Ok(Answered {
            lines: vec![Line::Claude(InputLine::permission(
                ControlRequestId::new(pending.as_str().to_owned()),
                decision,
            ))],
            then_mode,
        })
    }

    /// A new `claude` process runs for the agent.
    pub(crate) fn process_started(&mut self, view: &mut AgentView, session: ProcessSession) {
        view.process_started();
        self.cost_before_process = match session {
            ProcessSession::New => view.summary().cost.get(),
            ProcessSession::Resumed | ProcessSession::TakenUp => 0.0,
        };
        self.process_cost = 0.0;
        self.awaits_restored_cost = session == ProcessSession::Resumed;
        self.unsettled_total = None;
        self.takes_session_titles = false;
        self.restated_title = None;
        self.hidden_prompts.clear();
        self.expected_context = None;
        self.sign_in_failed = false;
        self.inputs.clear();
        // Claude can resume a subagent of an earlier process. Its lines still name the call that
        // first started it.
        self.tool_calls.retain(|_, item| view.has_subagent(*item));
        self.reported.retain(|item| view.has_subagent(*item));
    }

    /// The process answered `initialize`: from now on, a name Claude Code gives the session, as
    /// after a `/rename`, renames the agent. True when the name Claude Code restated for the
    /// session as it started is not the agent's, as after a rename made while the agent was
    /// stopped: the session needs a `/rename`.
    #[must_use]
    pub(crate) fn initialized(&mut self, view: &AgentView) -> bool {
        self.takes_session_titles = true;
        self.restated_title
            .take()
            .is_some_and(|restated| restated != view.summary().title)
    }

    /// The cost Claude Code restored with a resumed session, read from the session file. It is
    /// the base of the first turn's cost, unless a `result` came first: the first turn's cost then
    /// counts from 0.
    ///
    /// The agent's cost keeps what the agent counted, which can be more than Claude Code restores:
    /// a process killed with the daemon writes no `cost-state`, and a `/clear` starts a session
    /// whose cost leaves out the one before. The agent's total can then read higher than Claude
    /// Code's own `/cost`.
    ///
    /// Returns what the process spent up to its first result, when that result came first: the
    /// profile's spend counts it from the restored cost, not from 0.
    pub(crate) fn set_restored_cost(
        &mut self,
        view: &mut AgentView,
        cost: CostUsd,
    ) -> Option<CostUsd> {
        if !self.awaits_restored_cost {
            let total = self.unsettled_total.take()?;
            return spent(total - cost.get());
        }
        self.awaits_restored_cost = false;
        self.process_cost = cost.get();
        self.cost_before_process = (view.summary().cost.get() - cost.get()).max(0.0);
        view.set_cost(CostUsd::new(self.cost_before_process + cost.get()));
        None
    }

    /// What the result adds to the profile's spend: what Claude Code's total grew by since the
    /// last result. A resumed process's first result before the restored cost is known waits for
    /// it, since its total holds the session's past cost.
    fn spent_by(&mut self, result: &ResultMessage) -> Option<CostUsd> {
        let total = result.total_cost_usd?;
        if self.awaits_restored_cost {
            self.unsettled_total = Some(total);
            return None;
        }
        spent(total - self.process_cost)
    }

    pub(crate) fn set_commands(&self, view: &mut AgentView, response: &InitializeResponse) {
        view.set_commands(details::commands(&response.commands, &self.skills));
    }

    /// The answer's skills become the agent's skills, in place of the skills among its commands.
    /// Its other commands stay. A skill keeps its place in the list, and a new one comes last.
    /// The changes are against `before`, the commands when the request left.
    pub(crate) fn reload_skills(
        &mut self,
        view: &mut AgentView,
        response: &ReloadSkillsResponse,
        before: &[SlashCommand],
    ) -> CommandChanges {
        let skills: BTreeSet<String> = response
            .skills
            .iter()
            .map(|skill| skill.name.clone())
            .collect();
        let fresh = details::commands(&response.skills, &skills);
        let mut commands = Vec::with_capacity(view.commands().len() + fresh.len());
        for command in view.commands() {
            match fresh.iter().find(|skill| skill.name == command.name) {
                Some(skill) => commands.push(skill.clone()),
                None if self.skills.contains(&command.name) => {}
                None => commands.push(command.clone()),
            }
        }
        let new_skills: Vec<SlashCommand> = fresh
            .into_iter()
            .filter(|skill| !commands.iter().any(|command| command.name == skill.name))
            .collect();
        commands.extend(new_skills);
        self.skills = skills;
        view.replace_commands(commands);
        command_changes(before, view.commands())
    }

    /// The answer lists every command, the plugins' included. The skills stay those of the latest
    /// `system/init` or `reload_skills`. The changes are against `before`, as for a skills reload.
    pub(crate) fn reload_plugins(
        &self,
        view: &mut AgentView,
        response: &ReloadPluginsResponse,
        before: &[SlashCommand],
    ) -> CommandChanges {
        view.replace_commands(details::commands(&response.commands, &self.skills));
        command_changes(before, view.commands())
    }

    pub(crate) fn skill_count(&self) -> usize {
        self.skills.len()
    }

    pub(crate) fn set_context(view: &mut AgentView, usage: &ClaudeContextUsage) -> ContextUsage {
        let usage = details::context_usage(usage);
        view.set_context(usage.clone());
        usage
    }

    pub(crate) fn set_mcp_status(view: &mut AgentView, status: &McpStatus) -> Vec<McpServer> {
        let servers: Vec<McpServer> = status
            .mcp_servers
            .iter()
            .map(|server| details::mcp_server(server, view.mcp_calls()))
            .collect();
        view.set_mcp_servers(servers.clone());
        servers
    }

    fn apply_system(&mut self, view: &mut AgentView, event: SystemEvent, now: Timestamp) {
        match event {
            SystemEvent::Init(init) => self.apply_init(view, init, now),
            SystemEvent::TaskStarted(task) => self.task_started(view, task, now),
            SystemEvent::TaskProgress(progress) => self.task_progressed(view, progress),
            SystemEvent::TaskNotification(notification) => {
                task_notified(view, notification, now);
            }
            SystemEvent::TaskUpdated(updated) => {
                if let Some(OpenWord::Known(status)) = updated.patch.status
                    && let Some(status) = words::ended_task_status(status)
                {
                    let id = BackgroundTaskId::new(updated.task_id.as_str().to_owned());
                    view.end_task(&id, status, None, None, now);
                }
            }
            SystemEvent::SessionStateChanged(changed) => match changed.state {
                OpenWord::Known(SessionState::Running) => self.begin_work_unless_hidden(view, now),
                // As at a turn's end: Claude Code starts the next turn with a prompt Claude has
                // not read.
                OpenWord::Known(SessionState::Idle) => view.go_idle(),
                OpenWord::Known(SessionState::RequiresAction) | OpenWord::Unknown(_) => {}
            },
            SystemEvent::ApiRetry(retry) => {
                let status = retry
                    .error_status
                    .map_or_else(String::new, |status| format!(" {status}"));
                view.set_activity(Some(format!("Retrying after API error{status}")));
            }
            SystemEvent::Other(value) => match untyped_subtype(&value) {
                Some(UntypedSystemSubtype::CompactBoundary) => {
                    view.add_notice(COMPACTED_NOTICE.to_owned());
                    self.expected_context = Some(ExpectedContext::Summary);
                }
                Some(UntypedSystemSubtype::SessionTitleChanged) => {
                    let title = value.get(TITLE_KEY).and_then(Value::as_str).map(str::trim);
                    if let Some(title) = title.filter(|title| !title.is_empty()) {
                        let title = sessions::shorten(title);
                        if self.takes_session_titles {
                            view.set_title(title);
                        } else {
                            self.restated_title = Some(title);
                        }
                    }
                }
                Some(UntypedSystemSubtype::CommandsChanged) => {
                    use serde::Deserialize;

                    let commands: Option<Vec<ClaudeSlashCommand>> = value
                        .get(COMMANDS_KEY)
                        .and_then(|list| Vec::deserialize(list).ok());
                    if let Some(commands) = commands {
                        view.replace_commands(details::commands(&commands, &self.skills));
                    }
                }
                Some(UntypedSystemSubtype::LocalCommand) | None => {}
            },
            SystemEvent::ThinkingTokens(_)
            | SystemEvent::HookStarted(_)
            | SystemEvent::HookProgress(_)
            | SystemEvent::HookResponse(_) => {}
        }
    }

    /// Claude Code starts a new conversation, as `/clear` does. Its total cost counts from 0
    /// again, so the agent's cost so far becomes the base, even when a resumed session's restored
    /// cost was not read yet.
    fn reset_conversation(&mut self, view: &mut AgentView, reset: &ConversationReset) {
        self.cost_before_process = view.summary().cost.get();
        self.process_cost = 0.0;
        self.awaits_restored_cost = false;
        let text = match reset.trigger {
            Some(OpenWord::Known(ResetTrigger::Clear)) => CLEARED_NOTICE,
            Some(OpenWord::Unknown(_)) | None => RESET_NOTICE,
        };
        view.add_notice(text.to_owned());
    }

    /// `system/init` starts each turn and says what the session uses.
    fn apply_init(&mut self, view: &mut AgentView, init: SystemInit, now: Timestamp) {
        self.begin_work_unless_hidden(view, now);
        view.set_session(SessionId::new(init.session_id.as_str().to_owned()));
        if let Some(model) = init.model {
            view.set_model(model);
        }
        if let Some(OpenWord::Known(mode)) = init.permission_mode {
            view.set_mode(words::mode_to_cockpit(mode));
        }
        if let Some(version) = init.claude_code_version {
            view.set_harness_version(HarnessVersion::new(version));
        }
        self.skills = init.skills.into_iter().collect();
        let commands = if view.commands().is_empty() {
            commands_from_names(&init.slash_commands, &self.skills)
        } else {
            let mut commands = view.commands().to_vec();
            mark_skills(&mut commands, &self.skills);
            commands
        };
        view.replace_commands(commands);
        let mut servers = view.details().mcp_servers.clone();
        details::merge_init_servers(&mut servers, &init.mcp_servers);
        if servers != view.details().mcp_servers {
            view.set_mcp_servers(servers);
        }
    }

    fn apply_assistant(
        &mut self,
        view: &mut AgentView,
        message: AssistantMessage,
        source: LineSource,
        now: Timestamp,
        follow_ups: &mut Vec<FollowUp>,
    ) {
        let Ok(parent) = self.parent_item(message.parent_tool_use_id.as_ref()) else {
            return;
        };
        self.expected_context = None;
        let sent_at = written_at(message.timestamp.as_deref(), source, now);
        let synthetic = message.message.model.as_deref() == Some(SYNTHETIC_MODEL);
        if message.parent_tool_use_id.is_none() {
            if synthetic {
                self.begin_work_unless_hidden(view, now);
            } else {
                view.note_work(now);
                view.set_cache_expiry(Some(add(now, self.prompt_cache_ttl)));
            }
        }
        // The notice the hub adds for a failed login takes the place of Claude Code's text, and a
        // refused request's notice says what happened, Claude Code's text below it.
        let failure = auth_failure(&message);
        for block in message.message.content {
            match block {
                ContentBlock::Text(_) if failure == Some(AuthFailure::NotSignedIn) => {}
                ContentBlock::Text(text) if failure == Some(AuthFailure::Refused) => {
                    view.push_item(
                        parent,
                        ItemBody::Notice {
                            text: REFUSED_NOTICE.to_owned(),
                            detail: Some(text.text),
                            kind: NoticeKind::Plain,
                        },
                    );
                }
                ContentBlock::Text(_) if synthetic && self.in_quiet_prompt() => {}
                ContentBlock::Text(text) if synthetic && !text.text.trim().is_empty() => {
                    view.push_item(parent, notice(text.text));
                }
                ContentBlock::Text(text) if !text.text.trim().is_empty() => {
                    view.push_item(
                        parent,
                        ItemBody::AssistantText {
                            markdown: text.text,
                            sent_at,
                        },
                    );
                }
                ContentBlock::Thinking(thinking) if !thinking.thinking.trim().is_empty() => {
                    view.push_item(
                        parent,
                        ItemBody::Thinking {
                            text: thinking.thinking,
                        },
                    );
                }
                ContentBlock::ToolUse(tool_use) => {
                    self.start_tool_call(view, tool_use, parent, now, follow_ups);
                }
                ContentBlock::Text(_)
                | ContentBlock::Thinking(_)
                | ContentBlock::ToolResult(_)
                | ContentBlock::Image(_)
                | ContentBlock::Unknown(_) => {}
            }
        }
    }

    fn start_tool_call(
        &mut self,
        view: &mut AgentView,
        tool_use: ToolUseBlock,
        parent: Option<ItemId>,
        now: Timestamp,
        follow_ups: &mut Vec<FollowUp>,
    ) {
        let ToolUseBlock { id, name, input } = tool_use;
        // A malformed input still shows, as an unknown tool's would.
        let parsed = ToolInput::parse(&name, &input).unwrap_or(ToolInput::Unknown);
        let summary = tools::summary(&input, &view.summary().folder);
        let input = Value::Object(input);
        let kind = tools::tool_kind(&name, &input, &view.details().mcp_servers);
        let call = ToolCall {
            tool: name.clone(),
            summary: summary.clone(),
            kind: Some(kind),
            input,
            status: ToolCallStatus::Running,
            output: None,
            exit_code: None,
            edit: tools::file_edit(&parsed).map(without_large_texts),
        };
        let item = view.start_tool_call(parent, call);
        if let Some(owner) = parent {
            let call = SubagentToolCall {
                item: Some(item),
                tool: name.clone(),
                summary: summary.clone(),
            };
            view.note_subagent_call(owner, call);
            if let ToolInput::SubagentHandback(handback) = &parsed {
                view.set_subagent_result(owner, handback.message.clone());
                if self.reported.insert(owner) {
                    follow_ups.push(FollowUp::SubagentReported(owner));
                }
            }
        }
        if let ToolInput::Agent(input) = &parsed {
            view.start_subagent(
                SubagentStart {
                    item,
                    parent,
                    summary: summary.clone(),
                    description: input.description.clone(),
                    agent_type: input.subagent_type.clone(),
                    background: input.run_in_background,
                },
                now,
            );
            follow_ups.push(FollowUp::SubagentStarted(SubagentCall {
                call: id.clone(),
                item,
                reported: false,
            }));
        }
        self.tool_calls.insert(id, item);
        if let ToolInput::TodoWrite(todo_write) = &parsed {
            view.set_task_list(details::task_list(&todo_write.todos));
        } else if summary.is_empty() {
            view.set_activity(Some(name));
        } else {
            view.set_activity(Some(format!("{name}: {summary}")));
        }
    }

    fn apply_user(
        &mut self,
        view: &mut AgentView,
        message: ClaudeUserMessage,
        source: LineSource,
        now: Timestamp,
    ) {
        let Ok(parent) = self.parent_item(message.parent_tool_use_id.as_ref()) else {
            return;
        };
        let ClaudeUserMessage {
            message: body,
            is_replay,
            origin,
            is_synthetic,
            tool_use_result,
            timestamp,
            ..
        } = message;
        let line_time = line_time(timestamp.as_deref());
        let mut texts: Vec<String> = Vec::new();
        let mut images: Vec<Image> = Vec::new();
        for block in body.content {
            match block {
                ContentBlock::ToolResult(result) => {
                    self.finish_tool_call(view, &result, tool_use_result.as_ref(), now);
                }
                ContentBlock::Text(text) => texts.push(text.text),
                ContentBlock::Image(image) => images.extend(cockpit_image(&image)),
                ContentBlock::Thinking(_) | ContentBlock::ToolUse(_) | ContentBlock::Unknown(_) => {
                }
            }
        }
        if texts.is_empty() && images.is_empty() {
            return;
        }
        let text = texts.join("\n");
        let task_notification = origin
            .as_ref()
            .is_some_and(|origin| origin.kind == OpenWord::Known(OriginKind::TaskNotification));
        if task_notification {
            self.subagent_tasks_notified(view, &text, now);
        }
        if source == LineSource::SessionFile
            && let Some(origin) = &origin
        {
            self.report_delivered(view, origin);
        }
        if let Some(notices) = notices::notices(origin.as_ref(), &text) {
            // A message another source wrote whole, such as a subagent's report, unfolds to it.
            let detail = match notices.as_slice() {
                [(_, NoticeKind::Message)] => notices::message_body(&text),
                _ => (is_synthetic && notices.len() == 1).then(|| text.clone()),
            };
            for (notice, kind) in notices {
                view.push_item(
                    parent,
                    ItemBody::Notice {
                        text: notice,
                        detail: detail.clone(),
                        kind,
                    },
                );
            }
            return;
        }
        if is_synthetic {
            let expected = self.expected_context.take();
            // A session file marks other context the same way, such as reminders: it stays hidden.
            if expected.is_some() || source == LineSource::Process {
                let body = ItemBody::Notice {
                    text: context_title(expected),
                    detail: Some(text),
                    kind: NoticeKind::Plain,
                };
                view.push_item(parent, body);
            }
            return;
        }
        if let Some(output) = claude_protocol::local_command_output(&text) {
            // Shown as `/effort`'s output is, which comes as a synthetic assistant message.
            if !output.is_empty() && !self.in_quiet_prompt() {
                view.push_item(parent, notice(output.to_owned()));
            }
            return;
        }
        // A slash command reads as the user typed it, which is also the prompt its echo matches.
        let text = match TypedCommand::parse(&text) {
            Some(command) => command.to_string(),
            None => text,
        };
        let interrupt = text.trim().parse::<InterruptNotice>().is_ok();
        if source == LineSource::SessionFile {
            let body = if interrupt {
                notice(PAST_STOP_NOTICE.to_owned())
            } else {
                user_message(text, images, line_time, None)
            };
            view.push_item(parent, body);
            return;
        }
        // The turn end says the user stopped the turn.
        if !is_replay && interrupt {
            return;
        }
        if is_replay {
            if self.take_echo(&text) {
                return;
            }
            // A sent prompt, which Claude reads now, or one typed elsewhere. A line Claude Code
            // wrote without a time is one it just wrote.
            let read = view.take_read_prompt(&text);
            let read_at = read.as_ref().and_then(|read| read.sent_at);
            let sent_at = read_at.or(line_time).or(Some(now));
            let origin = read.and_then(|read| read.origin);
            view.note_work(now);
            view.push_item(parent, user_message(text, images, sent_at, origin));
        } else if parent.is_some() {
            // A subagent's prompt, which the agent just wrote.
            view.push_item(
                parent,
                user_message(text, images, line_time.or(Some(now)), None),
            );
        } else {
            // Claude Code's own lines.
            view.push_item(None, notice(text));
        }
    }

    fn finish_tool_call(
        &mut self,
        view: &mut AgentView,
        result: &ToolResultBlock,
        tool_use_result: Option<&Value>,
        now: Timestamp,
    ) {
        let Some(&item_id) = self.tool_calls.get(&result.tool_use_id) else {
            return;
        };
        let skill = view.item(item_id).and_then(|item| match &item.body {
            ItemBody::ToolCall(call) => tools::loaded_skill(&call.tool, &call.input),
            ItemBody::UserMessage(_)
            | ItemBody::AssistantText { .. }
            | ItemBody::Thinking { .. }
            | ItemBody::Subagent(_)
            | ItemBody::Approval(_)
            | ItemBody::Question(_)
            | ItemBody::Plan(_)
            | ItemBody::TurnEnd(_)
            | ItemBody::Notice { .. } => None,
        });
        if let Some(skill) = skill.filter(|_| !result.is_error) {
            self.expected_context = Some(ExpectedContext::Skill(skill));
        }
        let output = tools::result_text(&result.content);
        // Claude Code's record says that the call runs in the background, or its input asked for it.
        let ending = if result.is_error {
            CallEnding::Failed
        } else if tools::launched_in_background(tool_use_result)
            || view.subagent_run(item_id) == Some(SubagentRun::Background)
        {
            CallEnding::Launched
        } else {
            CallEnding::Done
        };
        if ending == CallEnding::Launched {
            view.subagent_runs_in_background(item_id);
        }
        view.subagent_call_finished(item_id, result.is_error, &output, now);
        if view.has_subagent(item_id) {
            if let Some(task) = tools::subagent_task(tool_use_result) {
                self.subagent_tasks.insert(task, item_id);
            }
            if let Some(report) = tools::handed_back_report(tool_use_result) {
                view.set_subagent_result(item_id, report);
                self.reported.insert(item_id);
            }
        }
        let mut changed_file = None;
        if let Some(item) = view.item_mut(item_id)
            && let ItemBody::ToolCall(call) | ItemBody::Subagent(call) = &mut item.body
        {
            let report = call.output.take_if(|_| self.reported.contains(&item_id));
            changed_file = finish_call(call, ending, output, tool_use_result);
            if ending != CallEnding::Failed && report.is_some() {
                call.output = report;
            }
        }
        // A question or a plan has no call to finish: its item shows the answer.
        if let Some((path, lines)) = changed_file {
            view.add_changed_file(&path, lines);
        }
    }

    /// Returns whether the result ends a turn.
    #[must_use]
    fn apply_result(
        &mut self,
        view: &mut AgentView,
        result: &ResultMessage,
        now: Timestamp,
    ) -> bool {
        let total = result.total_cost_usd.unwrap_or(self.process_cost);
        if self.awaits_restored_cost {
            // The restored cost is unknown: the total keeps what the agent counted.
            self.cost_before_process = (view.summary().cost.get() - total).max(0.0);
        }
        self.awaits_restored_cost = false;
        let turn_cost = (total - self.process_cost).max(0.0);
        self.process_cost = total;
        view.set_cost(CostUsd::new(self.cost_before_process + total));
        if result.num_turns == 0 && self.hidden_prompts.pop_front().is_some() {
            // A prompt sent after the hidden one started a turn, which goes on.
            if view.is_working() {
                return false;
            }
        }
        // The result says it rather than the daemon's own `interrupt`, which may arrive after the
        // turn ended.
        let interrupted = matches!(
            result.terminal_reason,
            Some(OpenWord::Known(
                TerminalReason::AbortedStreaming | TerminalReason::AbortedTools
            ))
        );
        let failure = turn_error(result, interrupted);
        if failure.is_some() || interrupted {
            view.fail_running_calls();
        }
        let subagents = if interrupted {
            SubagentStatus::Stopped
        } else if failure.is_some() {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Done
        };
        let not_signed_in = self.sign_in_failed && !interrupted;
        let error = if not_signed_in {
            Some(NOT_SIGNED_IN_ERROR.to_owned())
        } else {
            failure
        };
        // The apps take a notice just before a `NotSignedIn` end for the one about the sign-in.
        if !interrupted && !not_signed_in {
            let unchecked_notices = result
                .errors
                .iter()
                .filter_map(|error| unchecked_calls(error));
            for notice in unchecked_notices {
                view.add_notice(notice.to_owned());
            }
        }
        let outcome = if interrupted {
            TurnOutcome::Stopped
        } else if not_signed_in {
            TurnOutcome::NotSignedIn
        } else if error.is_some() {
            TurnOutcome::Failed
        } else {
            TurnOutcome::Completed
        };
        self.sign_in_failed = false;
        self.inputs.clear();
        // A slash command Claude Code runs itself, such as `/effort`, makes no API call: it is not
        // a turn of the conversation.
        let of_conversation = result.num_turns != 0 || result.is_error || interrupted;
        let record = of_conversation.then(|| TurnEnd {
            duration: result.duration.unwrap_or_default(),
            cost: CostUsd::new(turn_cost),
            usage: token_usage(result.usage),
            outcome,
            error: error.clone(),
            ended_at: Some(now),
        });
        view.end_turn(
            TurnEnding {
                subagents,
                error,
                not_signed_in,
                still_asked: Vec::new(),
                record,
            },
            now,
        );
        true
    }

    fn apply_control_request(
        &mut self,
        view: &mut AgentView,
        request: IncomingControlRequest,
        now: Timestamp,
    ) {
        // The process task answers the other subtypes itself.
        if let IncomingRequest::CanUseTool(can_use_tool) = request.request {
            self.ask(view, &request.request_id, can_use_tool, now);
        }
    }

    /// Claude Code asks whether a tool call may run.
    fn ask(
        &mut self,
        view: &mut AgentView,
        request_id: &ControlRequestId,
        request: CanUseTool,
        now: Timestamp,
    ) {
        let pending = PendingId::new(request_id.as_str().to_owned());
        let tool_item = self.tool_calls.get(&request.tool_use_id).copied();
        let parent = tool_item
            .and_then(|id| view.item(id))
            .and_then(|item| item.parent);
        let parsed =
            ToolInput::parse(&request.tool_name, &request.input).unwrap_or(ToolInput::Unknown);
        let body = match &parsed {
            ToolInput::AskUserQuestion(_) => ItemBody::Question(Question {
                pending: pending.clone(),
                questions: answers::asked_questions(&parsed).unwrap_or_default(),
                answer: AnswerState::Waiting,
                decline: Decline::Unavailable,
            }),
            ToolInput::ExitPlanMode(plan) => ItemBody::Plan(Plan {
                pending: pending.clone(),
                markdown: plan.plan.clone().unwrap_or_default(),
                answer: AnswerState::Waiting,
            }),
            ToolInput::TodoWrite(_)
            | ToolInput::Edit(_)
            | ToolInput::Write(_)
            | ToolInput::Bash(_)
            | ToolInput::Read(_)
            | ToolInput::Skill(_)
            | ToolInput::Agent(_)
            | ToolInput::SubagentHandback(_)
            | ToolInput::Unknown => ItemBody::Approval(Approval {
                pending: pending.clone(),
                tool: request.tool_name.clone(),
                summary: tools::summary(&request.input, &view.summary().folder),
                input: Value::Object(request.input.clone()),
                edit: tools::file_edit(&parsed).map(without_large_texts),
                reason: request.decision_reason.clone().or_else(|| {
                    request
                        .blocked_path
                        .as_ref()
                        .and_then(|path| outside_reason(path, &view.summary().folder))
                }),
                answer: AnswerState::Waiting,
                tool_call: tool_item,
                always: Vec::new(),
                allow_once: AllowOnce::Offered,
            }),
        };
        // A question or a plan takes the place of its tool call's item, which says nothing more.
        let replaces =
            tool_item.filter(|_| matches!(body, ItemBody::Question(_) | ItemBody::Plan(_)));
        view.ask(
            pending.clone(),
            body,
            Asked {
                parent,
                replaces,
                tool: request.tool_name,
            },
            now,
        );
        self.inputs.insert(pending, request.input);
    }

    fn task_started(&self, view: &mut AgentView, task: TaskStarted, now: Timestamp) {
        let id = BackgroundTaskId::new(task.task_id.as_str().to_owned());
        let call = task
            .tool_use_id
            .as_ref()
            .and_then(|call| self.tool_calls.get(call).copied());
        view.start_task(
            id,
            details::background_kind(task.task_type.as_deref()),
            task.description,
            call,
            now,
        );
    }

    fn task_progressed(&self, view: &mut AgentView, progress: TaskProgress) {
        let id = BackgroundTaskId::new(progress.task_id.as_str().to_owned());
        view.progress_task(
            &id,
            progress.description,
            progress.usage.map(task_counts),
            progress.last_tool_name,
        );
    }

    /// The `<task-notification>` elements of a message Claude Code writes when background tasks
    /// end. Each names its task. It also names the call that started the run, unless Claude Code
    /// woke the subagent by itself.
    fn subagent_tasks_notified(&self, view: &mut AgentView, text: &str, now: Timestamp) {
        for notification in TaskNotificationText::parse_all(text) {
            let task = notification
                .task_id
                .map(|task| BackgroundTaskId::new(task.as_str().to_owned()));
            let item = notification
                .tool_use_id
                .and_then(|call| self.tool_calls.get(&call).copied())
                .filter(|&item| view.has_subagent(item))
                .or_else(|| view.subagent_of_task(task.as_ref()?));
            let status = match notification.status {
                Some(OpenWord::Known(status)) => words::ended_task_status(status),
                Some(OpenWord::Unknown(_)) | None => None,
            };
            let (Some(item), Some(status)) = (item, status) else {
                continue;
            };
            // The end of a subagent's task ends the subagent. This notification can come later,
            // when the subagent works again.
            if !view.subagent_has_task(item) {
                view.end_subagent(item, status, notification.summary, now);
            }
            if let Some(result) = notification.result
                && view.subagent_run(item) == Some(SubagentRun::Background)
                && !self.reported.contains(&item)
            {
                view.set_subagent_result(item, result);
            }
        }
    }

    /// Reads the report in a message of a session file, whose transcript leaves out the subagents'
    /// own lines.
    fn report_delivered(&mut self, view: &mut AgentView, origin: &MessageOrigin) {
        if let Some(report) = &origin.handback_report_text
            && let Some(task) = &origin.sender_task_id
            && let Some(&item) = self.subagent_tasks.get(task)
        {
            view.set_subagent_result(item, report.clone());
            self.reported.insert(item);
        }
    }

    /// The item of the subagent call a line runs under, `None` for the agent's own line.
    fn parent_item(
        &self,
        parent_tool_use: Option<&ToolUseId>,
    ) -> Result<Option<ItemId>, UnknownParent> {
        parent_tool_use
            .map(|call| self.tool_calls.get(call).copied().ok_or(UnknownParent))
            .transpose()
    }

    /// A line a hidden prompt writes too, such as `system/init`: between turns, it starts one
    /// only once the hidden prompts have their `result`.
    fn begin_work_unless_hidden(&self, view: &mut AgentView, now: Timestamp) {
        if self.hidden_prompts.is_empty() || view.is_working() {
            view.note_work(now);
        }
    }
}

fn task_notified(view: &mut AgentView, notification: TaskNotification, now: Timestamp) {
    // A notification reports the end of a task: completed when it does not say otherwise.
    let status = match notification.status {
        Some(OpenWord::Known(status)) => {
            words::ended_task_status(status).unwrap_or(BackgroundTaskStatus::Done)
        }
        Some(OpenWord::Unknown(_)) | None => BackgroundTaskStatus::Done,
    };
    let id = BackgroundTaskId::new(notification.task_id.as_str().to_owned());
    let summary = Some(notification.summary).filter(|summary| !summary.is_empty());
    view.end_task(
        &id,
        status,
        notification.usage.map(task_counts),
        summary,
        now,
    );
}

/// A line names a parent call that is not in `Reader::tool_calls`. The transcript leaves the line
/// out, because without its parent it would read as the agent's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnknownParent;

/// What a call's result says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallEnding {
    Done,
    Failed,
    /// Its work goes on in the background.
    Launched,
}

/// Finishes a call with its result, and returns the file it changed with its line counts.
fn finish_call(
    call: &mut ToolCall,
    ending: CallEnding,
    output: String,
    tool_use_result: Option<&Value>,
) -> Option<(PathBuf, ChangedLines)> {
    if ending == CallEnding::Failed {
        call.status = ToolCallStatus::Failed;
        if call.tool.parse::<ToolName>() == Ok(ToolName::Bash) {
            call.exit_code = tools::exit_code(&output);
        }
        call.output = Some(output);
        return None;
    }
    call.status = ToolCallStatus::Done;
    // A background launch returns Claude Code's notes for Claude, such as the subagent's id:
    // the subagent's own lines and its end say what it did.
    call.output = (ending != CallEnding::Launched).then_some(output);
    call.edit.as_ref()?;
    // The item's edit may have lost its texts to the size limit: the input still holds them.
    let mut edit = tools::input_edit(&call.tool, &call.input)?;
    if edit.old_text.is_empty()
        && let Some(original) = tools::original_file(tool_use_result)
    {
        edit.old_text = original;
    }
    let lines = changed_lines(&edit.old_text, &edit.new_text);
    let path = edit.path.clone();
    call.edit = Some(without_large_texts(edit));
    Some((path, lines))
}

fn notice(text: String) -> ItemBody {
    ItemBody::Notice {
        text,
        detail: None,
        kind: NoticeKind::Plain,
    }
}

fn task_counts(usage: TaskUsage) -> TaskCounts {
    TaskCounts {
        tokens: usage.total_tokens,
        tool_uses: usage.tool_uses,
    }
}

/// The title of context Claude Code adds, such as `Skill instructions: /review`.
fn context_title(expected: Option<ExpectedContext>) -> String {
    match expected {
        Some(ExpectedContext::Skill(skill)) => cockpit_protocol::skill_instructions_title(&skill),
        Some(ExpectedContext::Summary) => SUMMARY_TITLE.to_owned(),
        None => CONTEXT_TITLE.to_owned(),
    }
}

fn untyped_subtype(value: &Value) -> Option<UntypedSystemSubtype> {
    value.get(SUBTYPE_KEY)?.as_str()?.parse().ok()
}

/// Whether a sent prompt and an echo hold the same words. Claude Code trims a slash command's
/// arguments, so `/greet  world` comes back as `/greet world`.
fn same_words(sent: &str, echo: &str) -> bool {
    sent.split_whitespace().eq(echo.split_whitespace())
}

fn line_time(timestamp: Option<&str>) -> Option<Timestamp> {
    timestamp
        .and_then(claude_protocol::line_time_millis)
        .map(Timestamp::from_unix_millis)
}

/// When Claude wrote a line's text: the line's own time, else `now` for a line `claude` just
/// wrote. A session file's line without a time has none.
fn written_at(timestamp: Option<&str>, source: LineSource, now: Timestamp) -> Option<Timestamp> {
    line_time(timestamp).or(match source {
        LineSource::Process => Some(now),
        LineSource::SessionFile => None,
    })
}

fn cockpit_image(image: &ImageBlock) -> Option<Image> {
    let ImageSource::Base64(base64) = &image.source else {
        return None;
    };
    Some(Image {
        media_type: words::media_type_from_word(&base64.media_type)?,
        data: Base64::new(base64.data.clone()),
    })
}

/// `None` for nothing spent.
fn spent(dollars: f64) -> Option<CostUsd> {
    (dollars > 0.0).then(|| CostUsd::new(dollars))
}

fn token_usage(usage: Option<Usage>) -> TokenUsage {
    let usage = usage.unwrap_or_default();
    TokenUsage {
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_creation: usage.cache_creation_input_tokens,
        cache_read: usage.cache_read_input_tokens,
    }
}

fn auth_failure(message: &AssistantMessage) -> Option<AuthFailure> {
    if message.error.as_deref() != Some(AUTHENTICATION_FAILED) {
        return None;
    }
    let refused = message.message.content.iter().any(
        |block| matches!(block, ContentBlock::Text(text) if text.text.contains(REFUSED_STATUS)),
    );
    Some(if refused {
        AuthFailure::Refused
    } else {
        AuthFailure::NotSignedIn
    })
}

/// Why the turn failed. Returns `None` when it succeeded or the user stopped it. Calls that auto
/// mode could not check do not fail a turn that ended well.
fn turn_error(result: &ResultMessage, interrupted: bool) -> Option<String> {
    if interrupted || !result.is_error {
        return None;
    }
    let errors: Vec<&str> = result
        .errors
        .iter()
        .map(String::as_str)
        .filter(|error| unchecked_calls(error).is_none())
        .collect();
    if !errors.is_empty() {
        return Some(errors.join("; "));
    }
    let ended_well = matches!(
        result.terminal_reason,
        Some(OpenWord::Known(
            TerminalReason::Completed
                | TerminalReason::HookStopped
                | TerminalReason::StopHookPrevented
        ))
    );
    if ended_well && !result.errors.is_empty() {
        return None;
    }
    if let Some(text) = result.result.as_ref().filter(|text| !text.is_empty()) {
        return Some(text.clone());
    }
    Some(result.subtype.as_str().to_owned())
}

/// Claude Code's sentence about the calls auto mode could not check, without its tag. Returns
/// `None` for any other error.
fn unchecked_calls(error: &str) -> Option<&str> {
    error
        .trim_end()
        .strip_suffix(UNCHECKED_CALLS_TAG)
        .map(str::trim_end)
}

/// Why an approval for `path` is needed, or `None` for a path in the agent's `folder`. Claude Code
/// also names the files that a command writes in that folder. A path with a `..` could lead out of
/// the folder, so it counts as outside.
fn outside_reason(path: &Path, folder: &Path) -> Option<String> {
    let goes_up = path
        .components()
        .any(|component| component == Component::ParentDir);
    let outside = goes_up || !read_file::is_inside(path, folder);
    outside.then(|| format!("{} is outside the allowed folders", path.display()))
}

fn add(time: Timestamp, duration: Duration) -> Timestamp {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    Timestamp::from_unix_millis(time.unix_millis().saturating_add(millis))
}

#[cfg(test)]
mod tests {
    use std::ops::{Deref, DerefMut};

    use claude_protocol::PermissionDecision;
    use cockpit_protocol::{
        AgentDetails, AgentId, AgentStatus, AgentSummary, ApprovalAnswer, ApprovalDecision,
        BackgroundTaskKind, CommandKind, EditTexts, Effort, EffortSource, Event, FileEdit,
        HarnessKind, ImageMediaType, Mark, McpServerStatus, MessageOrigin, PermissionMode,
        PlanAnswer, PlanDecision, Position, ProfileId, Prompt, PromptId, QuestionAnswer,
        SessionUse, SignInWait, Subagent, TaskId, TaskProgress, TaskStatus, WaitingState,
    };
    use serde_json::json;

    use super::*;
    use crate::transcript::UNREAD_PROMPT_NOTICE;

    /// An agent's view and the reader of its lines, which the tests drive as the hub does.
    struct TestAgent {
        view: AgentView,
        reader: Reader,
    }

    impl Deref for TestAgent {
        type Target = AgentView;

        fn deref(&self) -> &AgentView {
            &self.view
        }
    }

    impl DerefMut for TestAgent {
        fn deref_mut(&mut self) -> &mut AgentView {
            &mut self.view
        }
    }

    impl TestAgent {
        fn new(summary: AgentSummary, prompt_cache_ttl: Duration) -> Self {
            Self {
                view: AgentView::new(summary),
                reader: Reader::new(prompt_cache_ttl),
            }
        }

        /// An agent read back from its event log, as the hub restores it.
        fn restored(view: AgentView) -> Self {
            Self::restored_with(view, &[])
        }

        fn restored_with(view: AgentView, subagent_calls: &[SubagentCall]) -> Self {
            let cost = view.summary().cost;
            let reader = Reader::restored(Duration::from_secs(60), cost, subagent_calls);
            Self { view, reader }
        }

        fn apply(&mut self, line: OutputLine, now: Timestamp) -> Vec<FollowUp> {
            self.reader.apply(&mut self.view, line, now)
        }

        fn add_prompt(&mut self, prompt: &Prompt, now: Timestamp) -> ItemId {
            let item = self.view.add_prompt(prompt, now);
            self.reader.prompt_sent(prompt.text.clone());
            item
        }

        fn queued_prompt_started(&mut self, id: PromptId, prompt: &Prompt, now: Timestamp) {
            self.view.queued_prompt_started(id, prompt, now);
            self.reader.prompt_sent(prompt.text.clone());
        }

        fn hidden_prompt_sent(&mut self, text: String) {
            self.reader.hidden_prompt_sent(text);
        }

        fn quiet_prompt_sent(&mut self, text: String) {
            self.reader.quiet_prompt_sent(text);
        }

        fn answer(&mut self, pending: &PendingId, answer: Answer) -> Result<Answered, AnswerError> {
            self.reader.answer(&mut self.view, pending, answer)
        }

        fn process_started(&mut self, session: ProcessSession) {
            self.reader.process_started(&mut self.view, session);
        }

        fn initialized(&mut self) -> bool {
            self.reader.initialized(&self.view)
        }

        fn set_restored_cost(&mut self, cost: CostUsd) -> Option<CostUsd> {
            self.reader.set_restored_cost(&mut self.view, cost)
        }

        fn set_commands(&mut self, response: &InitializeResponse) {
            self.reader.set_commands(&mut self.view, response);
        }

        fn reload_skills(
            &mut self,
            response: &ReloadSkillsResponse,
            before: &[SlashCommand],
        ) -> CommandChanges {
            self.reader.reload_skills(&mut self.view, response, before)
        }

        fn reload_plugins(
            &mut self,
            response: &ReloadPluginsResponse,
            before: &[SlashCommand],
        ) -> CommandChanges {
            self.reader.reload_plugins(&mut self.view, response, before)
        }

        fn skill_count(&self) -> usize {
            self.reader.skill_count()
        }
    }

    const FOLDER: &str = "/srv/work/shop";

    fn view() -> TestAgent {
        view_in(FOLDER)
    }

    fn view_in(folder: &str) -> TestAgent {
        let summary = AgentSummary {
            id: AgentId::new(4),
            title: "Shop".to_owned(),
            folder: PathBuf::from(folder),
            status: AgentStatus::Idle,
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
            started_at: Timestamp::from_unix_millis(0),
            last_activity_at: None,
            quiet_since: None,
            turn_started_at: None,
            session: None,
            session_use: SessionUse::Own,
            position: Position::default(),
            profile: ProfileId::DEFAULT,
            harness: HarnessKind::ClaudeCode,
            sign_in_wait: SignInWait::NotWaiting,
            mark: Mark::Unmarked,
            repository: None,
            background_running: 0,
            harness_version: None,
            fork_support: None,
            starting_since: None,
            next_scheduled_at: None,
            task: None,
            model_wait: None,
        };
        let mut view = TestAgent::new(summary, Duration::from_secs(3600));
        view.mark_published();
        view
    }

    fn now() -> Timestamp {
        Timestamp::from_unix_millis(10_000)
    }

    fn apply(view: &mut TestAgent, line: Value) -> Vec<FollowUp> {
        let parsed: OutputLine = line.to_string().parse().unwrap();
        view.apply(parsed, now())
    }

    fn prompt(text: &str) -> Prompt {
        Prompt {
            text: text.to_owned(),
            images: Vec::new(),
        }
    }

    fn bodies(view: &AgentView) -> Vec<&ItemBody> {
        view.items().iter().map(|item| &item.body).collect()
    }

    fn init() -> Value {
        json!({
            "type": "system", "subtype": "init", "session_id": "session-1",
            "model": "claude-test-model", "permissionMode": "default",
            "slash_commands": ["review", "tidy"], "skills": ["tidy"],
            "mcp_servers": [{"name": "notes", "status": "connected"}]
        })
    }

    fn echo(text: &str) -> Value {
        json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": text}})
    }

    #[test]
    fn a_message_takes_its_lines_time_or_the_time_it_came() {
        let mut view = view();
        let timed = json!({
            "type": "user", "isReplay": true, "timestamp": "1970-01-01T00:00:05.000Z",
            "message": {"role": "user", "content": "Typed in another app"}
        });

        apply(&mut view, timed);
        apply(&mut view, echo("Without a time"));

        let times: Vec<Option<Timestamp>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.sent_at),
                _ => None,
            })
            .collect();
        assert_eq!(
            times,
            [Some(Timestamp::from_unix_millis(5_000)), Some(now())]
        );
    }

    #[test]
    fn an_image_in_claude_codes_line_keeps_its_base64_text() {
        let mut view = view();
        let typed = json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": [
            {"type": "image", "source": {
                "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="
            }},
            {"type": "text", "text": "What is on this screen?"}
        ]}});

        apply(&mut view, typed);

        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };
        assert_eq!(
            bodies(&view),
            [&user_message(
                "What is on this screen?".to_owned(),
                vec![image],
                Some(now()),
                None
            )]
        );
    }

    fn assistant(content: Value) -> Value {
        json!({"type": "assistant", "message": {"content": content}})
    }

    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        assistant(json!([{"type": "tool_use", "id": id, "name": name, "input": input}]))
    }

    fn tool_result(id: &str, text: &str, is_error: bool) -> Value {
        json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": is_error}
        ]}})
    }

    fn can_use_tool(request_id: &str, tool_use_id: &str, name: &str, input: Value) -> Value {
        json!({"type": "control_request", "request_id": request_id, "request": {
            "subtype": "can_use_tool", "tool_name": name, "tool_use_id": tool_use_id, "input": input
        }})
    }

    fn result(total_cost: f64) -> Value {
        json!({
            "type": "result", "subtype": "success", "is_error": false, "duration_ms": 1500,
            "num_turns": 1, "total_cost_usd": total_cost,
            "usage": {"input_tokens": 10, "output_tokens": 20,
                      "cache_creation_input_tokens": 30, "cache_read_input_tokens": 40}
        })
    }

    fn interrupted_result() -> Value {
        json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming", "errors": ["internal detail"]
        })
    }

    #[test]
    fn a_plain_turn_shows_the_prompt_the_answer_and_its_end() {
        let mut view = view();

        view.add_prompt(&prompt("Fix the cart total"), now());
        assert_eq!(
            view.summary().status,
            AgentStatus::Idle,
            "refreshed on publish"
        );
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
        apply(&mut view, init());
        apply(&mut view, echo("Fix the cart total"));
        apply(
            &mut view,
            assistant(json!([{"type": "thinking", "thinking": ""}])),
        );
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "The total is fixed."}])),
        );
        let follow_ups = apply(&mut view, result(0.25));
        let events = view.take_events();

        assert_eq!(
            follow_ups,
            [FollowUp::Spent(CostUsd::new(0.25)), FollowUp::TurnEnded]
        );
        assert_eq!(
            bodies(&view),
            [
                &user_message(
                    "Fix the cart total".to_owned(),
                    Vec::new(),
                    Some(now()),
                    None
                ),
                &ItemBody::AssistantText {
                    markdown: "The total is fixed.".to_owned(),
                    sent_at: Some(now()),
                },
                &ItemBody::TurnEnd(TurnEnd {
                    duration: Duration::from_millis(1500),
                    cost: CostUsd::new(0.25),
                    usage: TokenUsage {
                        input: 10,
                        output: 20,
                        cache_creation: 30,
                        cache_read: 40,
                    },
                    outcome: TurnOutcome::Completed,
                    error: None,
                    ended_at: Some(now()),
                }),
            ]
        );
        let summary = view.summary();
        assert_eq!(summary.status, AgentStatus::Idle);
        assert_eq!(summary.turns, 1);
        assert_eq!(summary.cost, CostUsd::new(0.25));
        assert_eq!(
            summary.session.as_ref().map(SessionId::as_str),
            Some("session-1")
        );
        assert_eq!(summary.model.as_deref(), Some("claude-test-model"));
        assert_eq!(
            summary.cache_expires_at,
            Some(Timestamp::from_unix_millis(10_000 + 3_600_000))
        );
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                Event::TranscriptAppended { .. } => "appended",
                Event::TranscriptChanged { .. } => "changed",
                Event::DetailsChanged { .. } => "details",
                Event::CommandsChanged { .. } => "commands",
                Event::AgentUpdated(_) => "updated",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            ["appended", "appended", "details", "commands", "updated"]
        );
    }

    #[test]
    fn the_agents_text_takes_its_lines_time_else_the_arrival_and_the_turn_end_the_arrival() {
        let mut view = view();
        let arrived = Timestamp::from_unix_millis(1_893_456_009_000);
        let line = |line: Value| line.to_string().parse::<OutputLine>().unwrap();

        view.add_prompt(&prompt("Fix the cart total"), now());
        view.apply(line(init()), now());
        view.apply(
            line(json!({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "Reading the cart."}]},
                "timestamp": "2030-01-01T00:00:05.000Z",
            })),
            arrived,
        );
        view.apply(
            line(assistant(
                json!([{"type": "text", "text": "The total is fixed."}]),
            )),
            arrived,
        );
        view.apply(line(result(0.25)), arrived);

        let times: Vec<(&str, Option<Timestamp>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::AssistantText { markdown, sent_at } => {
                    Some((markdown.as_str(), *sent_at))
                }
                ItemBody::TurnEnd(end) => Some(("end", end.ended_at)),
                _ => None,
            })
            .collect();
        assert_eq!(
            times,
            [
                (
                    "Reading the cart.",
                    Some(Timestamp::from_unix_millis(1_893_456_005_000))
                ),
                ("The total is fixed.", Some(arrived)),
                ("end", Some(arrived)),
            ]
        );
    }

    #[test]
    fn init_lists_commands_skills_and_mcp_servers() {
        let mut view = view();

        apply(&mut view, init());

        let commands: Vec<(&str, CommandKind)> = view
            .commands()
            .iter()
            .map(|command| (command.name.as_str(), command.kind))
            .collect();
        assert_eq!(
            commands,
            [
                ("review", CommandKind::Command),
                ("tidy", CommandKind::Skill)
            ]
        );
        let details = view.details();
        assert_eq!(details.mcp_servers.len(), 1);
        assert_eq!(details.mcp_servers[0].status, McpServerStatus::Connected);
    }

    /// Claude Code watches the skill files and sends the whole new list: a removed skill goes, a
    /// new command comes, and a skill stays one.
    #[test]
    fn a_commands_changed_line_replaces_the_commands() {
        let mut view = view();
        apply(&mut view, init());
        view.take_events();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": [
                {"name": "tidy", "description": "Tidy the code", "argumentHint": ""},
                {"name": "ship-check", "description": "Check before shipping", "argumentHint": ""}
            ]}),
        );
        let changed = view
            .take_events()
            .iter()
            .any(|event| matches!(event, Event::CommandsChanged { .. }));

        assert!(changed);
        assert_eq!(
            command_kinds(&view),
            [
                ("tidy", "Tidy the code", CommandKind::Skill),
                ("ship-check", "Check before shipping", CommandKind::Command),
            ]
        );
    }

    fn command_kinds(view: &AgentView) -> Vec<(&str, &str, CommandKind)> {
        view.commands()
            .iter()
            .map(|command| {
                (
                    command.name.as_str(),
                    command.description.as_str(),
                    command.kind,
                )
            })
            .collect()
    }

    fn commands_changed(view: &mut AgentView) -> bool {
        view.take_events()
            .iter()
            .any(|event| matches!(event, Event::CommandsChanged { .. }))
    }

    /// The commands of `init()`, as `initialize` describes them, with one more.
    fn initialized_view() -> TestAgent {
        let mut view = view();
        apply(&mut view, init());
        let initialize = json!({"commands": [
            {"name": "review", "description": "Review the changes"},
            {"name": "tidy", "description": "Tidy the code"},
            {"name": "compact", "description": "Summarize the conversation"}
        ]});
        view.set_commands(&InitializeResponse::try_from(&initialize).unwrap());
        view.take_events();
        view
    }

    #[test]
    fn a_skills_reload_replaces_the_skills_and_keeps_the_other_commands() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [
            {"name": "ship-check", "description": "Check the branch before it ships"},
            {"name": "lint-fix", "description": "Fix the lints"}
        ]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(
            command_kinds(&view),
            [
                ("review", "Review the changes", CommandKind::Command),
                (
                    "compact",
                    "Summarize the conversation",
                    CommandKind::Command
                ),
                (
                    "ship-check",
                    "Check the branch before it ships",
                    CommandKind::Skill
                ),
                ("lint-fix", "Fix the lints", CommandKind::Skill),
            ]
        );
        assert_eq!(changes.added, ["lint-fix", "ship-check"]);
        assert_eq!(changes.removed, ["tidy"]);
        assert_eq!(view.skill_count(), 2);
        assert!(commands_changed(&mut view));
    }

    #[test]
    fn a_skills_reload_that_finds_the_same_skills_sends_no_commands() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [{"name": "tidy", "description": "Tidy the code"}]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes, CommandChanges::default());
        assert!(!commands_changed(&mut view));
    }

    /// Claude Code sends `commands_changed` before it answers the reload.
    #[test]
    fn a_skills_reload_reports_the_changes_since_it_was_sent() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": [
                {"name": "review", "description": "Review the changes"},
                {"name": "compact", "description": "Summarize the conversation"},
                {"name": "ship-check", "description": "Check the branch"}
            ]}),
        );
        let answer = json!({"skills": [{"name": "ship-check", "description": "Check the branch"}]});

        let changes =
            view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes.added, ["ship-check"]);
        assert_eq!(changes.removed, ["tidy"]);
        assert_eq!(
            command_kinds(&view)[2],
            ("ship-check", "Check the branch", CommandKind::Skill)
        );
    }

    #[test]
    fn the_next_init_keeps_the_reloaded_skills_marked_by_its_own_list() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({"skills": [{"name": "tidy"}, {"name": "ship-check"}]});
        view.reload_skills(&ReloadSkillsResponse::try_from(&answer).unwrap(), &before);
        let mut next_init = init();
        next_init["skills"] = json!(["tidy", "ship-check"]);

        apply(&mut view, next_init);

        let kinds: Vec<(&str, CommandKind)> = command_kinds(&view)
            .into_iter()
            .map(|(name, _, kind)| (name, kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("review", CommandKind::Command),
                ("tidy", CommandKind::Skill),
                ("compact", CommandKind::Command),
                ("ship-check", CommandKind::Skill),
            ]
        );
    }

    #[test]
    fn a_plugins_reload_replaces_every_command_and_marks_the_known_skills() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let answer = json!({
            "commands": [
                {"name": "review", "description": "Review the changes"},
                {"name": "tidy", "description": "Tidy the code"},
                {"name": "notes:search", "description": "Search the notes"}
            ],
            "plugins": [{"name": "notes", "path": "/plugins/notes"}],
            "error_count": 2
        });

        let changes =
            view.reload_plugins(&ReloadPluginsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(
            command_kinds(&view),
            [
                ("review", "Review the changes", CommandKind::Command),
                ("tidy", "Tidy the code", CommandKind::Skill),
                ("notes:search", "Search the notes", CommandKind::Command),
            ]
        );
        assert_eq!(changes.added, ["notes:search"]);
        assert_eq!(changes.removed, ["compact"]);
        assert!(commands_changed(&mut view));
    }

    #[test]
    fn a_plugins_reload_reports_the_changes_since_it_was_sent() {
        let mut view = initialized_view();
        let before = view.commands().to_vec();
        let commands = json!([
            {"name": "review", "description": "Review the changes"},
            {"name": "tidy", "description": "Tidy the code"},
            {"name": "notes:search", "description": "Search the notes"}
        ]);
        apply(
            &mut view,
            json!({"type": "system", "subtype": "commands_changed", "session_id": "session-1",
            "commands": commands}),
        );
        let answer = json!({"commands": commands, "plugins": [], "error_count": 0});

        let changes =
            view.reload_plugins(&ReloadPluginsResponse::try_from(&answer).unwrap(), &before);

        assert_eq!(changes.added, ["notes:search"]);
        assert_eq!(changes.removed, ["compact"]);
    }

    #[test]
    fn the_summary_carries_the_claude_code_version_of_the_latest_init() {
        let mut view = view();
        let sent_versions = |view: &mut AgentView| -> Vec<Option<HarnessVersion>> {
            view.take_events()
                .into_iter()
                .filter_map(|event| match event {
                    Event::AgentUpdated(summary) => Some(summary.harness_version),
                    _ => None,
                })
                .collect()
        };
        let init_of = |version: &str| {
            let mut line = init();
            line["claude_code_version"] = json!(version);
            line
        };
        let version = |text: &str| Some(HarnessVersion::new(text.to_owned()));

        let before = view.summary().harness_version.clone();
        apply(&mut view, init_of("9.9.9"));
        let first = sent_versions(&mut view);
        apply(&mut view, result(0.25));
        sent_versions(&mut view);
        apply(&mut view, init());
        let without = view.summary().harness_version.clone();
        apply(&mut view, init_of("9.10.0"));
        let later = sent_versions(&mut view);

        assert_eq!(before, None, "no version before claude reports one");
        assert_eq!(first, [version("9.9.9")]);
        assert_eq!(without, version("9.9.9"), "an init without one keeps it");
        assert_eq!(later, [version("9.10.0")]);
    }

    #[test]
    fn a_failed_command_shows_its_exit_code() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "cargo test"})),
        );
        assert_eq!(view.summary().activity.as_deref(), Some("Bash: cargo test"));
        apply(
            &mut view,
            tool_result("t1", "Exit code 101\ntest failed", true),
        );

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        assert_eq!(call.status, ToolCallStatus::Failed);
        assert_eq!(call.exit_code, Some(101));
        assert_eq!(call.summary, "cargo test");
    }

    #[test]
    fn a_write_records_the_changed_file() {
        let mut view = view();
        let path = format!("{FOLDER}/notes.txt");

        apply(
            &mut view,
            tool_use(
                "t1",
                "Write",
                json!({"file_path": path, "content": "one\ntwo\n"}),
            ),
        );
        let mut done = tool_result("t1", "File written", false);
        done["tool_use_result"] = json!({"type": "update", "originalFile": "one\n"});
        apply(&mut view, done);

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        assert_eq!(call.summary, "notes.txt");
        let edit = call.edit.as_ref().unwrap();
        assert_eq!(edit.old_text, "one\n");
        assert_eq!(edit.texts, EditTexts::Kept);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (1, 0));
    }

    #[test]
    fn a_write_over_a_large_file_keeps_its_path_and_line_counts_and_marks_its_texts_too_large() {
        let mut view = view();
        let path = format!("{FOLDER}/prices.csv");
        apply(
            &mut view,
            tool_use(
                "t1",
                "Write",
                json!({"file_path": path, "content": "sku,price\n"}),
            ),
        );
        let mut done = tool_result("t1", "File written", false);
        // 1.2 MB, over the limit of an edit's text.
        let original = "A-1,10\n".repeat(170_000);
        done["tool_use_result"] = json!({"type": "update", "originalFile": original});

        apply(&mut view, done);

        let ItemBody::ToolCall(call) = &view.items()[0].body else {
            panic!("expected a tool call");
        };
        let edit = call.edit.as_ref().unwrap();
        assert_eq!(edit.path, PathBuf::from(&path));
        assert_eq!((edit.old_text.as_str(), edit.new_text.as_str()), ("", ""));
        assert_eq!(edit.texts, EditTexts::TooLarge);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (1, 170_000));
    }

    #[test]
    fn a_large_new_text_is_left_out_of_the_call_and_its_approval_which_say_so() {
        let mut view = view();
        let path = format!("{FOLDER}/prices.csv");
        // 1.4 MB, over the limit of an edit's text.
        let input = json!({"file_path": path, "content": "A-1,10\n".repeat(200_000)});
        apply(&mut view, tool_use("t1", "Write", input.clone()));
        apply(&mut view, can_use_tool("req-1", "t1", "Write", input));

        apply(&mut view, tool_result("t1", "File created", false));

        let edits: Vec<&FileEdit> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::ToolCall(call) => call.edit.as_ref(),
                ItemBody::Approval(approval) => approval.edit.as_ref(),
                _ => None,
            })
            .collect();
        let too_large = FileEdit {
            path: PathBuf::from(&path),
            old_text: String::new(),
            new_text: String::new(),
            texts: EditTexts::TooLarge,
        };
        assert_eq!(edits, [&too_large, &too_large]);
        let file = &view.details().changed_files[0];
        assert_eq!((file.lines_added, file.lines_removed), (200_000, 0));
    }

    #[test]
    fn each_approval_names_its_own_call_among_identical_parallel_calls() {
        let mut view = view();
        let input = json!({"command": "touch same.txt"});
        apply(&mut view, tool_use("t1", "Bash", input.clone()));
        apply(&mut view, tool_use("t2", "Bash", input.clone()));

        apply(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", input.clone()),
        );
        apply(&mut view, can_use_tool("req-1", "t1", "Bash", input));

        let calls: Vec<ItemId> = view.items()[..2].iter().map(|item| item.id).collect();
        let links: Vec<Option<ItemId>> = view.items()[2..]
            .iter()
            .map(|item| match &item.body {
                ItemBody::Approval(approval) => approval.tool_call,
                other => panic!("expected an approval, got {other:?}"),
            })
            .collect();
        assert_eq!(links, [Some(calls[1]), Some(calls[0])]);
    }

    #[test]
    fn an_approval_without_a_known_call_names_none() {
        let mut view = view();

        apply(
            &mut view,
            can_use_tool("req-1", "t9", "Bash", json!({"command": "ls"})),
        );

        let [item] = view.items() else {
            panic!("expected one item, got {:?}", view.items());
        };
        assert!(matches!(
            &item.body,
            ItemBody::Approval(Approval {
                tool_call: None,
                ..
            })
        ));
    }

    /// The agent's folder in the tests of an approval's reason. On Windows it needs a drive,
    /// because `is_inside` accepts only absolute paths.
    const LOCAL_FOLDER: &str = if cfg!(windows) {
        r"C:\Work\École"
    } else {
        "/srv/work/shop"
    };

    /// The reason on the card of a command that writes `blocked_path`, with Claude Code's own
    /// reason if it gives one. The agent works in [`LOCAL_FOLDER`].
    fn reason_for(blocked_path: &str, decision_reason: Option<&str>) -> Option<String> {
        let mut view = view_in(LOCAL_FOLDER);
        let mut asks = can_use_tool("req-1", "t1", "Bash", json!({"command": "make"}));
        asks["request"]["blocked_path"] = json!(blocked_path);
        asks["request"]["decision_reason"] = json!(decision_reason);
        apply(&mut view, asks);
        let [item] = view.items() else {
            panic!("expected one item, got {:?}", view.items());
        };
        let ItemBody::Approval(approval) = &item.body else {
            panic!("expected an approval, got {:?}", item.body);
        };
        approval.reason.clone()
    }

    #[test]
    fn an_approval_of_a_path_outside_the_agents_folder_says_so() {
        let paths = [
            "/etc/hosts".to_owned(),
            format!("{LOCAL_FOLDER}-old/color.txt"),
            format!("{LOCAL_FOLDER}/../other/color.txt"),
        ];

        for path in paths {
            assert_eq!(
                reason_for(&path, None),
                Some(format!("{path} is outside the allowed folders"))
            );
        }
    }

    /// Claude Code names the path of each file a command writes, also in the agent's folder.
    #[test]
    fn an_approval_of_a_path_in_the_agents_folder_gives_no_reason() {
        assert_eq!(reason_for(&format!("{LOCAL_FOLDER}/color.txt"), None), None);
    }

    #[cfg(windows)]
    #[test]
    fn an_approval_of_a_path_in_the_agents_folder_ignores_its_case_and_slashes() {
        assert_eq!(reason_for("c:/work/école/color.txt", None), None);
    }

    #[test]
    fn an_approval_keeps_the_reason_claude_code_gives() {
        let own = "The path goes through a symlink";

        let reason = reason_for(&format!("{LOCAL_FOLDER}/color.txt"), Some(own));

        assert_eq!(reason.as_deref(), Some(own));
    }

    #[test]
    fn an_approval_waits_then_allows_with_the_input() {
        let mut view = view();
        view.add_prompt(&prompt("Clean up"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "rm -r build"})),
        );

        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "rm -r build"})),
        );
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::NeedsYou);
        assert_eq!(view.summary().pending_count, 1);
        let ItemBody::Approval(approval) = &view.items()[2].body else {
            panic!("expected an approval, got {:?}", view.items()[2].body);
        };
        assert_eq!(approval.summary, "rm -r build");
        assert_eq!(approval.answer, AnswerState::Waiting);

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        let answered = view
            .answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();
        view.take_events();

        assert_eq!(
            answered.lines[0],
            Line::Claude(InputLine::permission(
                ControlRequestId::new("req-1".to_owned()),
                PermissionDecision::allow(object(json!({"command": "rm -r build"})))
            ))
        );
        assert_eq!(view.summary().status, AgentStatus::Working);
        let ItemBody::Approval(approval) = &view.items()[2].body else {
            panic!("expected an approval");
        };
        assert!(matches!(approval.answer, AnswerState::Answered(_)));
        let again = view.answer(
            &PendingId::new("req-1".to_owned()),
            Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Deny,
                message: None,
                always: None,
            }),
        );
        assert!(
            matches!(again, Err(AnswerError::AlreadyAnswered(_))),
            "{again:?}"
        );
    }

    #[test]
    fn a_repeated_answer_is_judged_on_the_newest_item_under_its_id() {
        let mut view = view();
        let allow = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        let pending = PendingId::new("req-1".to_owned());
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "make"})),
        );
        view.answer(&pending, allow.clone()).unwrap();
        assert_eq!(
            view.answer(&pending, allow.clone()),
            Err(AnswerError::AlreadyGiven("req-1".to_owned()))
        );

        // A later process reuses the id for a request it then cancels.
        view.process_started(ProcessSession::Resumed);
        apply(
            &mut view,
            can_use_tool("req-1", "t2", "Bash", json!({"command": "make check"})),
        );
        apply(
            &mut view,
            json!({"type": "control_cancel_request", "request_id": "req-1"}),
        );

        let again = view.answer(&pending, allow);
        assert!(matches!(again, Err(AnswerError::NotFound(_))), "{again:?}");
    }

    #[test]
    fn a_question_replaces_its_tool_call_and_takes_one_answer_per_question() {
        let mut view = view();
        let input = json!({"questions": [{
            "question": "Which store?", "header": "Store",
            "options": [{"label": "Paris"}, {"label": "Lyon"}]
        }]});
        apply(&mut view, tool_use("t1", "AskUserQuestion", input.clone()));

        apply(
            &mut view,
            can_use_tool("req-2", "t1", "AskUserQuestion", input),
        );

        assert_eq!(view.items().len(), 1);
        let ItemBody::Question(question) = &view.items()[0].body else {
            panic!("expected a question");
        };
        assert_eq!(question.questions[0].text, "Which store?");
        assert_eq!(question.questions[0].options.len(), 2);
        let pending = PendingId::new("req-2".to_owned());
        let wrong = view.answer(
            &pending,
            Answer::Question {
                answers: Vec::new(),
            },
        );
        assert!(matches!(wrong, Err(AnswerError::Mismatch(_))), "{wrong:?}");
        let mismatched_kind = view.answer(
            &pending,
            Answer::Approval(ApprovalAnswer {
                decision: ApprovalDecision::Allow,
                message: None,
                always: None,
            }),
        );
        assert!(matches!(mismatched_kind, Err(AnswerError::Mismatch(_))));
        let declined = view.answer(&pending, Answer::Decline);
        assert!(
            matches!(declined, Err(AnswerError::Mismatch(_))),
            "{declined:?}"
        );
        let blank = |selected: &[&str], other: Option<&str>| Answer::Question {
            answers: vec![QuestionAnswer {
                selected: selected.iter().map(|&label| label.to_owned()).collect(),
                other: other.map(str::to_owned),
            }],
        };
        let needs = || Err(AnswerError::Mismatch("Store needs an answer".to_owned()));
        for empty in [blank(&[], None), blank(&[""], None), blank(&[], Some(" "))] {
            assert_eq!(
                view.answer(&pending, empty).map(|answered| answered.lines),
                needs()
            );
        }

        let answers = vec![QuestionAnswer {
            selected: vec!["Lyon".to_owned()],
            other: None,
        }];
        let answered = view.answer(&pending, Answer::Question { answers }).unwrap();

        let Line::Claude(InputLine::ControlResponse(response)) = &answered.lines[0] else {
            panic!("expected a control response");
        };
        let text = serde_json::to_value(response).unwrap();
        assert_eq!(
            text["response"]["response"]["updatedInput"]["answers"],
            json!({"Which store?": "Lyon"})
        );
        // The tool's own result is not a tool call's: the question already shows the answer.
        apply(&mut view, tool_result("t1", "User answered", false));
        assert!(matches!(view.items()[0].body, ItemBody::Question(_)));
    }

    #[test]
    fn a_blank_label_answers_and_a_question_without_a_header_goes_by_its_place() {
        let mut view = view();
        let input = json!({"questions": [
            {"question": "Which prefix?", "header": "Prefix", "options": [{"label": ""}]},
            {"question": "Which store?", "options": [{"label": "Paris"}]}
        ]});
        apply(&mut view, tool_use("t1", "AskUserQuestion", input.clone()));
        apply(
            &mut view,
            can_use_tool("req-2", "t1", "AskUserQuestion", input),
        );
        let pending = PendingId::new("req-2".to_owned());
        let mut answer = |store: &[&str]| {
            let picked = |labels: &[&str]| QuestionAnswer {
                selected: labels.iter().map(|&label| label.to_owned()).collect(),
                other: None,
            };
            let answers = vec![picked(&[""]), picked(store)];
            let answered = view.answer(&pending, Answer::Question { answers });
            answered.map(|answered| answered.lines.len())
        };

        let why = "question 2 needs an answer".to_owned();
        assert_eq!(answer(&[]), Err(AnswerError::Mismatch(why)));
        assert_eq!(answer(&["Paris"]), Ok(1));
    }

    #[test]
    fn an_accepted_plan_asks_for_the_mode_change() {
        let mut view = view();
        let input = json!({"plan": "1. Read\n2. Fix"});

        apply(
            &mut view,
            can_use_tool("req-3", "t9", "ExitPlanMode", input),
        );

        let ItemBody::Plan(plan) = &view.items()[0].body else {
            panic!("expected a plan");
        };
        assert_eq!(plan.markdown, "1. Read\n2. Fix");
        let answered = view
            .answer(
                &PendingId::new("req-3".to_owned()),
                Answer::Plan(PlanAnswer {
                    decision: PlanDecision::AcceptEdits,
                    message: None,
                }),
            )
            .unwrap();
        assert_eq!(answered.then_mode, Some(PermissionMode::AcceptEdits));
    }

    #[test]
    fn an_interrupt_cancels_what_waits_and_fails_what_runs() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "make deploy"})),
        );
        apply(
            &mut view,
            tool_use("t2", "Bash", json!({"command": "make check"})),
        );
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "make deploy"})),
        );
        apply(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", json!({"command": "make check"})),
        );

        apply(
            &mut view,
            json!({"type": "control_cancel_request", "request_id": "req-1"}),
        );
        for notice in [
            "[Request interrupted by user for tool use]",
            "[Request interrupted by user]",
        ] {
            apply(
                &mut view,
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "text", "text": notice}
                ]}}),
            );
        }
        apply(&mut view, interrupted_result());
        view.take_events();

        let answers: Vec<&AnswerState<ApprovalAnswer>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Approval(approval) => Some(&approval.answer),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [&AnswerState::Cancelled, &AnswerState::Cancelled]);
        assert!(matches!(
            &view.items()[1].body,
            ItemBody::ToolCall(ToolCall {
                status: ToolCallStatus::Failed,
                ..
            })
        ));
        assert!(
            !view
                .items()
                .iter()
                .any(|item| matches!(item.body, ItemBody::Notice { .. })),
            "the turn end says the user stopped the turn"
        );
        let ends: Vec<&TurnEnd> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end),
                _ => None,
            })
            .collect();
        let [end] = ends.as_slice() else {
            panic!("expected one turn end, got {ends:?}");
        };
        assert_eq!(end.outcome, TurnOutcome::Stopped);
        assert_eq!(end.error, None);
        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(view.summary().pending_count, 0);
    }

    #[test]
    fn a_failed_turn_carries_its_error() {
        let mut view = view();
        view.add_prompt(&prompt("Refactor everything"), now());

        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "error_max_turns", "is_error": true,
                "terminal_reason": "max_turns", "num_turns": 30,
                "errors": ["Reached the maximum number of turns"]
            }),
        );

        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.outcome, TurnOutcome::Failed);
        assert_eq!(
            end.error.as_deref(),
            Some("Reached the maximum number of turns")
        );
    }

    const UNCHECKED_ERROR: &str = "Auto mode could not check some actions Claude tried, so they did not run: Bash (2 calls). To run them, try again or use another permission mode. [auto_mode_unchecked]";
    const UNCHECKED_NOTICE: &str = "Auto mode could not check some actions Claude tried, so they did not run: Bash (2 calls). To run them, try again or use another permission mode.";

    /// The notices and the last turn's end.
    fn notices_and_end(view: &AgentView) -> (Vec<&str>, &TurnEnd) {
        let notices = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        (notices, end)
    }

    #[test]
    fn a_turn_with_calls_auto_mode_could_not_check_is_done_with_a_notice() {
        for (reason, text) in [
            ("completed", "The branches are tidy."),
            ("stop_hook_prevented", "The branches are tidy."),
            ("hook_stopped", ""),
        ] {
            let mut view = view();
            view.add_prompt(&prompt("Tidy the branches"), now());
            apply(
                &mut view,
                tool_use("toolu_1", "Bash", json!({"command": "sleep 60"})),
            );
            apply(&mut view, agent_call("toolu_2", "Look around", false));

            apply(
                &mut view,
                json!({
                    "type": "result", "subtype": "success", "is_error": true, "num_turns": 4,
                    "terminal_reason": reason, "result": text, "errors": [UNCHECKED_ERROR]
                }),
            );

            let (notices, end) = notices_and_end(&view);
            assert_eq!(notices, [UNCHECKED_NOTICE], "{reason}");
            assert_eq!(end.outcome, TurnOutcome::Completed, "{reason}");
            assert_eq!(end.error, None, "{reason}");
            assert_eq!(subagent_statuses(&view), [SubagentStatus::Done], "{reason}");
            let call = view.items().iter().find_map(|item| match &item.body {
                ItemBody::ToolCall(call) => Some(call.status),
                _ => None,
            });
            assert_eq!(
                call,
                Some(ToolCallStatus::Running),
                "{reason}: a call that outlives the turn, such as a background subagent's, did not fail"
            );
        }
    }

    #[test]
    fn a_stopped_or_signed_out_turn_shows_no_notice_of_unchecked_calls() {
        let mut stopped = view();
        stopped.add_prompt(&prompt("Tidy the branches"), now());
        let mut signed_out = view();
        signed_out.add_prompt(&prompt("Tidy the branches"), now());
        apply(
            &mut signed_out,
            json!({
                "type": "assistant", "error": "authentication_failed",
                "message": {"model": "<synthetic>", "content": [
                    {"type": "text", "text": "Not logged in · Please run /login"}
                ]}
            }),
        );

        apply(
            &mut stopped,
            json!({
                "type": "result", "subtype": "error_during_execution", "is_error": true,
                "terminal_reason": "aborted_tools", "errors": [UNCHECKED_ERROR]
            }),
        );
        apply(
            &mut signed_out,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "terminal_reason": "api_error", "errors": [UNCHECKED_ERROR]
            }),
        );

        for (view, outcome) in [
            (&stopped, TurnOutcome::Stopped),
            (&signed_out, TurnOutcome::NotSignedIn),
        ] {
            let (notices, end) = notices_and_end(view);
            assert!(notices.is_empty(), "{outcome:?}: {notices:?}");
            assert_eq!(end.outcome, outcome);
        }
    }

    #[test]
    fn a_turn_that_failed_for_another_reason_keeps_that_reason_beside_the_unchecked_calls() {
        let ended = |result: Value| {
            let mut view = view();
            view.add_prompt(&prompt("Tidy the branches"), now());
            apply(&mut view, result);
            let (notices, end) = notices_and_end(&view);
            assert_eq!(notices, [UNCHECKED_NOTICE]);
            assert_eq!(end.outcome, TurnOutcome::Failed);
            end.error.clone()
        };

        let api_error = ended(json!({
            "type": "result", "subtype": "success", "is_error": true, "num_turns": 4,
            "terminal_reason": "api_error", "api_error_status": 529, "result": "Overloaded",
            "errors": [UNCHECKED_ERROR]
        }));
        let max_turns = ended(json!({
            "type": "result", "subtype": "error_max_turns", "is_error": true, "num_turns": 30,
            "terminal_reason": "max_turns",
            "errors": ["Reached the maximum number of turns", UNCHECKED_ERROR]
        }));

        assert_eq!(api_error.as_deref(), Some("Overloaded"));
        assert_eq!(
            max_turns.as_deref(),
            Some("Reached the maximum number of turns")
        );
    }

    /// Claude Code's own text says to run `/login`, which an agent of the cockpit cannot: the
    /// hub's notice takes its place.
    #[test]
    fn a_failed_login_asks_for_the_sign_in_notice_once_and_names_the_turns_error() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        let failed_line = json!({
            "type": "assistant", "error": "authentication_failed",
            "message": {"model": "<synthetic>", "content": [
                {"type": "text", "text": "Not logged in · Please run /login"}
            ]}
        });

        let first = apply(&mut view, failed_line.clone());
        let second = apply(&mut view, failed_line);
        view.add_notice("The profile Work is not signed in.".to_owned());
        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": "Not logged in · Please run /login"
            }),
        );

        assert_eq!(first, [FollowUp::SignInNeeded]);
        assert!(second.is_empty(), "{second:?}");
        let texts: Vec<String> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["The profile Work is not signed in."]);
        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.error.as_deref(), Some(NOT_SIGNED_IN_ERROR));
    }

    /// A 403, as Cloudflare's block page in front of the API gives, is no missing login: the turn
    /// fails with Claude Code's text kept, and nothing waits for a sign-in.
    #[test]
    fn a_refused_request_is_no_missing_login() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        let refused = "Failed to authenticate. API Error: 403 Attention Required! | Cloudflare";

        let follow_ups = apply(
            &mut view,
            json!({
                "type": "assistant", "error": "authentication_failed",
                "message": {"model": "<synthetic>", "content": [{"type": "text", "text": refused}]}
            }),
        );
        apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": refused
            }),
        );

        assert!(follow_ups.is_empty(), "{follow_ups:?}");
        assert_eq!(view.summary().sign_in_wait, SignInWait::NotWaiting);
        let notices: Vec<(&str, Option<&str>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } => Some((text.as_str(), detail.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(notices, [(REFUSED_NOTICE, Some(refused))]);
        let Some(ItemBody::TurnEnd(end)) = view.items().last().map(|item| &item.body) else {
            panic!("expected a turn end");
        };
        assert_eq!(end.outcome, TurnOutcome::Failed);
        assert_eq!(end.error.as_deref(), Some(refused));
    }

    /// The agent's profile needs you: it waits until a message goes to Claude, or until the
    /// profile's login is written after the failed turn.
    #[test]
    fn a_failed_login_waits_for_you_until_a_message_or_a_later_login() {
        let failed_turn = |view: &mut TestAgent| {
            view.add_prompt(&prompt("Hello"), now());
            apply(
                view,
                json!({
                    "type": "assistant", "error": "authentication_failed",
                    "message": {"model": "<synthetic>", "content": [
                        {"type": "text", "text": "Not logged in · Please run /login"}
                    ]}
                }),
            );
            apply(
                view,
                json!({"type": "result", "subtype": "success", "is_error": true, "num_turns": 1}),
            );
            view.take_events();
        };
        let mut view = view();

        failed_turn(&mut view);
        let waiting = view.summary().clone();
        let ended = view.items().last().map(|item| item.body.clone());
        view.add_prompt(&prompt("Hello again"), now());
        view.take_events();
        let after_message = view.summary().clone();
        failed_turn(&mut view);
        let failed_at = view.summary().last_activity_at.unwrap();
        let earlier = Timestamp::from_unix_millis(failed_at.unix_millis() - 1);
        let later = Timestamp::from_unix_millis(failed_at.unix_millis() + 1);
        let stale_login = view.profile_signed_in(earlier);
        let new_login = view.profile_signed_in(later);
        view.take_events();

        assert_eq!(waiting.sign_in_wait, SignInWait::Waiting);
        assert_eq!(waiting.status, AgentStatus::NeedsYou);
        assert_eq!(waiting.pending_count, 0);
        assert!(
            matches!(ended, Some(ItemBody::TurnEnd(end)) if end.outcome == TurnOutcome::NotSignedIn)
        );
        assert_eq!(after_message.sign_in_wait, SignInWait::NotWaiting);
        assert_eq!(after_message.status, AgentStatus::Working);
        assert!(!stale_login);
        assert!(new_login);
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    /// A stop and a resume after the failed turn are activity, but the login still counts from
    /// the failed turn.
    #[test]
    fn a_login_after_the_failed_turn_ends_the_wait_after_a_stop_and_a_resume() {
        let mut view = view();
        view.add_prompt(&prompt("Hello"), now());
        apply(
            &mut view,
            json!({
                "type": "assistant", "error": "authentication_failed",
                "message": {"model": "<synthetic>", "content": [
                    {"type": "text", "text": "Not logged in · Please run /login"}
                ]}
            }),
        );
        apply(
            &mut view,
            json!({"type": "result", "subtype": "success", "is_error": true, "num_turns": 1}),
        );
        let at = |millis| Timestamp::from_unix_millis(now().unix_millis() + millis);
        view.process_exited("claude exited".to_owned(), at(10));
        view.resumed_by_user(at(30));
        view.process_started(ProcessSession::Resumed);

        let ended = view.profile_signed_in(at(20));
        view.take_events();

        assert!(ended);
        assert_eq!(view.summary().sign_in_wait, SignInWait::NotWaiting);
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    #[test]
    fn subagent_lines_nest_under_their_call() {
        let mut view = view();

        apply(
            &mut view,
            tool_use(
                "t1",
                "Task",
                json!({"description": "Survey the tests", "prompt": "Look"}),
            ),
        );
        let mut nested = assistant(json!([{"type": "text", "text": "Found 12 tests."}]));
        nested["parent_tool_use_id"] = json!("t1");
        apply(&mut view, nested);
        let mut nested_prompt =
            json!({"type": "user", "message": {"role": "user", "content": "Look"}});
        nested_prompt["parent_tool_use_id"] = json!("t1");
        apply(&mut view, nested_prompt);

        let subagent = view.items()[0].id;
        assert!(matches!(view.items()[0].body, ItemBody::Subagent(_)));
        assert_eq!(view.items()[1].parent, Some(subagent));
        assert_eq!(view.items()[2].parent, Some(subagent));
        assert!(matches!(view.items()[2].body, ItemBody::UserMessage(_)));
    }

    #[test]
    fn todo_write_fills_the_task_list_and_the_progress() {
        let mut view = view();

        apply(
            &mut view,
            tool_use(
                "t1",
                "TodoWrite",
                json!({"todos": [
                    {"content": "Read", "status": "completed", "activeForm": "Reading"},
                    {"content": "Fix", "status": "in_progress", "activeForm": "Fixing the total"},
                    {"content": "Test", "status": "pending"}
                ]}),
            ),
        );

        assert_eq!(
            view.summary().task_progress,
            Some(TaskProgress { done: 1, total: 3 })
        );
        assert_eq!(view.summary().activity.as_deref(), Some("Fixing the total"));
        let statuses: Vec<TaskStatus> = view
            .details()
            .tasks
            .iter()
            .map(|task| task.status)
            .collect();
        assert_eq!(
            statuses,
            [
                TaskStatus::Completed,
                TaskStatus::InProgress,
                TaskStatus::Pending
            ]
        );
        assert_eq!(view.details().tasks[2].active_form, "Test");
    }

    /// A line of `claude_protocol`'s fixtures.
    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    const AGENT_CALL: &str =
        include_str!("../../../../claude_protocol/tests/fixtures/assistant_agent_tool_use.json");
    const CALL_IN_SUBAGENT: &str = include_str!(
        "../../../../claude_protocol/tests/fixtures/assistant_tool_use_in_subagent.json"
    );
    const TASK_STARTED: &str =
        include_str!("../../../../claude_protocol/tests/fixtures/system_task_started.json");
    const TASK_PROGRESS: &str =
        include_str!("../../../../claude_protocol/tests/fixtures/system_task_progress.json");
    const TASK_NOTIFICATION: &str =
        include_str!("../../../../claude_protocol/tests/fixtures/system_task_notification.json");
    const USER_TASK_NOTIFICATION: &str =
        include_str!("../../../../claude_protocol/tests/fixtures/user_task_notification.json");

    /// The tool call id the fixtures of a subagent share.
    const FIXTURE_CALL: &str = "toolu_00000000000000000000000001";

    fn agent_call(id: &str, description: &str, background: bool) -> Value {
        tool_use(
            id,
            "Agent",
            json!({"description": description, "prompt": "Look", "run_in_background": background}),
        )
    }

    fn nested(mut line: Value, parent: &str) -> Value {
        line["parent_tool_use_id"] = json!(parent);
        line
    }

    fn subagent(view: &AgentView, item: ItemId) -> &Subagent {
        view.details()
            .subagents
            .iter()
            .find(|subagent| subagent.item == item)
            .unwrap()
    }

    fn subagent_statuses(view: &AgentView) -> Vec<SubagentStatus> {
        view.details()
            .subagents
            .iter()
            .map(|subagent| subagent.status)
            .collect()
    }

    fn has_details_event(events: &[Event]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, Event::DetailsChanged { .. }))
    }

    #[test]
    fn a_subagent_follows_its_call_its_own_lines_and_its_task() {
        let mut view = view();
        view.add_prompt(&prompt("Survey the tests"), at(100));

        apply(&mut view, fixture(AGENT_CALL));
        apply(&mut view, fixture(TASK_STARTED));
        apply(&mut view, fixture(CALL_IN_SUBAGENT));
        let item = view.items()[1].id;
        let running = subagent(&view, item).clone();
        apply(&mut view, fixture(TASK_PROGRESS));
        let progressed = subagent(&view, item).clone();
        apply(
            &mut view,
            tool_result(FIXTURE_CALL, "Found 12 test files", false),
        );
        apply(&mut view, fixture(TASK_NOTIFICATION));

        assert_eq!(running.description, "Survey the test folder");
        assert_eq!(running.agent_type.as_deref(), Some("Explore"));
        assert_eq!(running.run, SubagentRun::Foreground);
        assert_eq!(running.status, SubagentStatus::Running);
        assert_eq!(running.parent, None);
        assert_eq!(running.turn, 1);
        assert_eq!(
            running.task,
            Some(BackgroundTaskId::new("task-0001".to_owned()))
        );
        assert_eq!(running.tokens, None, "no usage reported yet");
        assert_eq!(running.tool_calls, 1);
        let edit = view.items()[2].id;
        assert_eq!(
            running.last_tool,
            Some(SubagentToolCall {
                item: Some(edit),
                tool: "Edit".to_owned(),
                summary: "/home/user/project/src/main.rs".to_owned(),
            })
        );
        assert_eq!(progressed.tokens, Some(12_000));
        assert_eq!(progressed.tool_calls, 3);
        assert_eq!(
            progressed.last_tool.map(|call| call.tool),
            Some("Read".to_owned())
        );
        let ended = subagent(&view, item);
        assert_eq!(ended.status, SubagentStatus::Done);
        assert_eq!(ended.ended_at, Some(now()));
        assert_eq!(
            ended.tokens,
            Some(15_000),
            "the notification's usage counts"
        );
        assert_eq!(ended.tool_calls, 5);
        assert_eq!(ended.error, None);
    }

    fn task_started(task: &str, call: &str) -> Value {
        json!({
            "type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": call,
            "description": "Update the docs", "task_type": "local_agent"
        })
    }

    /// Claude sends a message to the subagent of the call `t1`, which works again and reads a file.
    /// The new task names the message's call, and the subagent's lines name the first call.
    fn resume_subagent(view: &mut TestAgent) {
        apply(
            view,
            tool_use(
                "m1",
                "SendMessage",
                json!({"to": "task-1", "message": "Go on"}),
            ),
        );
        apply(view, task_started("task-1", "m1"));
        apply(
            view,
            nested(
                tool_use("t2", "Read", json!({"file_path": "/srv/a.rs"})),
                "t1",
            ),
        );
    }

    /// An agent with a background subagent, and the calls that its reader reports for the agent's
    /// record.
    fn view_with_background_subagent() -> (TestAgent, Vec<SubagentCall>) {
        let mut view = view();
        let follow_ups = apply(&mut view, agent_call("t1", "Update the docs", true));
        apply(&mut view, task_started("task-1", "t1"));
        let calls: Vec<SubagentCall> = follow_ups
            .into_iter()
            .filter_map(|follow_up| match follow_up {
                FollowUp::SubagentStarted(call) => Some(call),
                _ => None,
            })
            .collect();
        (view, calls)
    }

    #[test]
    fn a_subagent_resumed_by_the_next_process_keeps_its_lines_under_its_call() {
        let (mut view, _) = view_with_background_subagent();
        let item = view.items()[0].id;
        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::Resumed);

        resume_subagent(&mut view);

        let read = view.items().last().unwrap();
        assert!(matches!(read.body, ItemBody::ToolCall(_)));
        assert_eq!(read.parent, Some(item));
        assert_eq!(subagent(&view, item).tool_calls, 1);
    }

    #[test]
    fn a_subagent_resumed_under_the_next_daemon_keeps_its_lines_under_its_call() {
        let (live, calls) = view_with_background_subagent();
        let item = live.items()[0].id;
        let mut view = TestAgent::restored_with(
            AgentView::restore(
                live.summary().clone(),
                live.details().clone(),
                live.commands().to_vec(),
                live.items().to_vec(),
            ),
            &calls,
        );
        view.process_started(ProcessSession::Resumed);

        resume_subagent(&mut view);

        assert_eq!(view.items().last().unwrap().parent, Some(item));
        assert_eq!(subagent(&view, item).tool_calls, 1);
    }

    #[test]
    fn a_resumed_subagent_runs_until_its_new_task_ends() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Update the docs", false));
        apply(&mut view, task_started("task-1", "t1"));
        apply(&mut view, tool_result("t1", "Updated.", false));
        let item = view.items()[0].id;
        let ended = subagent(&view, item).status;

        resume_subagent(&mut view);
        apply(&mut view, result(0.1));
        let resumed = subagent(&view, item).clone();
        apply(&mut view, task_ended("task-1", "m1"));

        assert_eq!(ended, SubagentStatus::Done);
        assert_eq!(
            resumed.status,
            SubagentStatus::Running,
            "the agent's turn ends without it"
        );
        assert_eq!(resumed.ended_at, None);
        assert_eq!(subagent(&view, item).status, SubagentStatus::Done);
    }

    fn task_ended(task: &str, call: &str) -> Value {
        json!({
            "type": "system", "subtype": "task_notification", "task_id": task,
            "tool_use_id": call, "status": "completed", "summary": "Updated"
        })
    }

    /// Claude Code wakes a subagent by itself when a command it left in the background ends.
    #[test]
    fn a_subagent_woken_under_its_first_call_runs_again_in_the_background() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Update the docs", false));
        apply(&mut view, task_started("task-1", "t1"));
        let item = view.items()[0].id;
        apply(&mut view, task_ended("task-1", "t1"));
        let ended = subagent(&view, item).status;

        apply(&mut view, task_started("task-1", "t1"));
        apply(&mut view, result(0.1));

        assert_eq!(ended, SubagentStatus::Done);
        assert_eq!(subagent(&view, item).status, SubagentStatus::Running);
    }

    #[test]
    fn the_time_of_a_resumed_subagent_is_its_latest_runs() {
        let mut view = view();
        apply_at(&mut view, agent_call("t1", "Update the docs", true), 10);
        apply_at(&mut view, task_started("task-1", "t1"), 11);
        apply_at(&mut view, task_ended("task-1", "t1"), 70);

        apply_at(&mut view, task_started("task-1", "m1"), 86_000);
        apply_at(&mut view, task_ended("task-1", "m1"), 86_010);

        let subagent = &view.details().subagents[0];
        assert_eq!(subagent.started_at, at(86_000));
        assert_eq!(subagent.ended_at, Some(at(86_010)));
    }

    /// Claude reads the notification of a task's end after the task's own event. The subagent can
    /// already work again by then.
    #[test]
    fn a_late_notification_of_the_first_run_leaves_a_resumed_subagent_running() {
        let (mut view, _) = view_with_background_subagent();
        let item = view.items()[0].id;
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, task_ended("task-1", "t1"));
        resume_subagent(&mut view);
        let text = "<task-notification>\n<task-id>task-1</task-id>\n\
                    <tool-use-id>t1</tool-use-id>\n<status>completed</status>\n\
                    <summary>Updated</summary>\n<result>Two pages.</result>\n\
                    </task-notification>";

        apply(
            &mut view,
            json!({
                "type": "user", "origin": {"kind": "task-notification"},
                "message": {"role": "user", "content": text}
            }),
        );

        assert_eq!(subagent(&view, item).status, SubagentStatus::Running);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected the subagent's call");
        };
        assert_eq!(call.output.as_deref(), Some("Two pages."));
    }

    /// What Claude Code gives as the result of a run that handed back its report.
    const DELIVERED: &str = "This agent's report was delivered to you as a message.";

    fn handback(call: &str, report: &str) -> Value {
        nested(
            tool_use("h1", "SubagentHandback", json!({"message": report})),
            call,
        )
    }

    /// The notification of a task's end. It names no call when Claude Code woke the subagent.
    fn task_notified_with(call: Option<&str>, result: &str) -> Value {
        let call = call.map_or_else(String::new, |call| {
            format!("<tool-use-id>{call}</tool-use-id>\n")
        });
        let text = format!(
            "<task-notification>\n<task-id>task-1</task-id>\n{call}\
             <status>completed</status>\n<summary>Done</summary>\n<result>{result}</result>\n\
             </task-notification>"
        );
        json!({
            "type": "user", "origin": {"kind": "task-notification"},
            "message": {"role": "user", "content": text}
        })
    }

    fn first_calls_output(view: &AgentView) -> Option<&str> {
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected the subagent's call");
        };
        call.output.as_deref()
    }

    #[test]
    fn each_run_of_a_subagent_replaces_the_report_of_the_one_before() {
        let (mut view, _) = view_with_background_subagent();
        apply(&mut view, handback("t1", "First report"));
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, task_ended("task-1", "t1"));
        apply(&mut view, task_notified_with(Some("t1"), DELIVERED));
        let first = first_calls_output(&view).map(str::to_owned);

        resume_subagent(&mut view);
        apply(&mut view, handback("t1", "Second report"));
        apply(&mut view, task_ended("task-1", "m1"));
        apply(&mut view, task_notified_with(Some("m1"), DELIVERED));

        assert_eq!(first.as_deref(), Some("First report"));
        assert_eq!(first_calls_output(&view), Some("Second report"));
    }

    #[test]
    fn a_resumed_run_without_a_report_gives_the_result_it_ended_with() {
        let (mut view, _) = view_with_background_subagent();
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, task_ended("task-1", "t1"));
        apply(&mut view, task_notified_with(Some("t1"), "First result"));

        resume_subagent(&mut view);
        apply(&mut view, task_ended("task-1", "m1"));
        apply(&mut view, task_notified_with(Some("m1"), "Second result"));

        assert_eq!(first_calls_output(&view), Some("Second result"));
    }

    #[test]
    fn a_woken_run_without_a_report_gives_the_result_it_ended_with() {
        let (mut view, _) = view_with_background_subagent();
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, task_ended("task-1", "t1"));
        apply(&mut view, task_notified_with(Some("t1"), "First result"));

        apply(&mut view, task_started("task-1", "t1"));
        apply(&mut view, task_ended("task-1", "t1"));
        apply(&mut view, task_notified_with(None, "Second result"));

        assert_eq!(first_calls_output(&view), Some("Second result"));
    }

    /// After a first report, Claude Code gives this result for each later run, even for one that
    /// handed back no report.
    #[test]
    fn a_report_stays_when_a_later_run_only_says_that_it_was_delivered() {
        let (mut view, _) = view_with_background_subagent();
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, handback("t1", "First report"));
        apply(&mut view, task_ended("task-1", "t1"));

        apply(&mut view, task_started("task-1", "t1"));
        apply(&mut view, task_notified_with(Some("t1"), DELIVERED));
        let late = first_calls_output(&view).map(str::to_owned);
        apply(&mut view, task_ended("task-1", "t1"));
        apply(&mut view, task_notified_with(None, DELIVERED));
        let woken = first_calls_output(&view).map(str::to_owned);
        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::Resumed);
        apply(&mut view, task_notified_with(Some("t1"), DELIVERED));

        assert_eq!(late.as_deref(), Some("First report"));
        assert_eq!(woken.as_deref(), Some("First report"));
        assert_eq!(first_calls_output(&view), Some("First report"));
    }

    #[test]
    fn a_late_result_of_an_earlier_run_leaves_the_latest_report() {
        let (mut view, _) = view_with_background_subagent();
        apply(&mut view, tool_result("t1", "Launched", false));
        apply(&mut view, task_ended("task-1", "t1"));
        resume_subagent(&mut view);
        apply(&mut view, handback("t1", "Second report"));

        apply(&mut view, task_notified_with(Some("t1"), "First result"));

        assert_eq!(first_calls_output(&view), Some("Second report"));
    }

    /// The message that brings Claude an earlier report can come once the subagent handed back
    /// another.
    #[test]
    fn a_late_message_with_an_earlier_report_leaves_the_latest_report() {
        let (mut view, _) = view_with_background_subagent();
        let mut launched = tool_result("t1", "Launched", false);
        launched["tool_use_result"] = json!({"status": "async_launched", "agentId": "task-1"});
        apply(&mut view, launched);
        apply(&mut view, handback("t1", "First report"));
        apply(&mut view, task_ended("task-1", "t1"));
        resume_subagent(&mut view);
        apply(&mut view, handback("t1", "Second report"));

        apply(
            &mut view,
            json!({
                "type": "user", "isSynthetic": true,
                "origin": {"kind": "peer", "senderTaskId": "task-1",
                           "handbackReportText": "First report"},
                "message": {"role": "user", "content": "First report"}
            }),
        );

        assert_eq!(first_calls_output(&view), Some("Second report"));
    }

    #[test]
    fn a_report_stays_under_the_next_daemon() {
        let (mut live, mut calls) = view_with_background_subagent();
        apply(&mut live, tool_result("t1", "Launched", false));
        let follow_ups = apply(&mut live, handback("t1", "First report"));
        let item = live.items()[0].id;
        assert_eq!(follow_ups, [FollowUp::SubagentReported(item)]);
        calls[0].reported = true;
        let mut view = TestAgent::restored_with(
            AgentView::restore(
                live.summary().clone(),
                live.details().clone(),
                live.commands().to_vec(),
                live.items().to_vec(),
            ),
            &calls,
        );
        view.process_started(ProcessSession::Resumed);

        apply(&mut view, task_notified_with(Some("t1"), DELIVERED));

        assert_eq!(first_calls_output(&view), Some("First report"));
    }

    #[test]
    fn a_foreground_subagents_report_is_its_calls_output() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Update the docs", false));
        apply(&mut view, task_started("task-1", "t1"));

        apply(&mut view, handback("t1", "Two pages updated."));
        apply(&mut view, tool_result("t1", DELIVERED, false));

        assert_eq!(first_calls_output(&view), Some("Two pages updated."));
        assert_eq!(subagent_statuses(&view), [SubagentStatus::Done]);
    }

    #[test]
    fn a_line_under_an_unknown_call_stays_out_of_the_transcript() {
        let mut view = view();
        let command = json!({"command": "ls"});

        apply(
            &mut view,
            nested(tool_use("t2", "Bash", command.clone()), "unknown"),
        );
        apply(
            &mut view,
            nested(tool_result("t2", "a.rs", false), "unknown"),
        );
        apply(
            &mut view,
            nested(
                json!({"type": "user", "message": {"role": "user", "content": "Look"}}),
                "unknown",
            ),
        );
        assert_eq!(view.items(), []);

        apply(&mut view, can_use_tool("req-1", "t2", "Bash", command));

        assert!(
            matches!(bodies(&view).as_slice(), [ItemBody::Approval(_)]),
            "what it asks still needs an answer"
        );
    }

    #[test]
    fn a_subagent_without_task_events_shows_its_calls_and_no_tokens() {
        let mut view = view();

        apply(&mut view, agent_call("t1", "Map the request path", false));
        apply(
            &mut view,
            nested(
                tool_use("t2", "Read", json!({"file_path": "/srv/a.rs"})),
                "t1",
            ),
        );
        apply(
            &mut view,
            nested(tool_use("t3", "Grep", json!({"pattern": "limit"})), "t1"),
        );
        apply(
            &mut view,
            tool_result("t1", "API error 529: overloaded\nmore", true),
        );

        let failed = subagent(&view, view.items()[0].id);
        assert_eq!(failed.status, SubagentStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some("API error 529: overloaded"));
        assert_eq!(failed.tool_calls, 2);
        assert_eq!(failed.tokens, None);
    }

    #[test]
    fn a_background_subagent_runs_on_after_its_call_returns() {
        let mut view = view();

        apply(
            &mut view,
            agent_call("toolu_01Example", "Wait a minute", true),
        );
        apply(
            &mut view,
            tool_result("toolu_01Example", "Async agent launched", false),
        );
        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(call.output, None, "the launch's notes are for Claude");

        apply(&mut view, fixture(USER_TASK_NOTIFICATION));

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Stopped]);
    }

    #[test]
    fn a_background_subagent_shows_the_result_its_task_ended_with() {
        let mut view = view();
        apply(&mut view, agent_call("toolu_01Example", "Review", true));
        apply(
            &mut view,
            tool_result("toolu_01Example", "Async agent launched", false),
        );

        let mut ended = fixture(USER_TASK_NOTIFICATION);
        ended["message"]["content"] = json!(
            "<task-notification>\n<task-id>a1b2c3</task-id>\n\
             <tool-use-id>toolu_01Example</tool-use-id>\n<status>completed</status>\n\
             <summary>Agent \"Review\" finished</summary>\n\
             <result>The change holds. One test was missing.</result>\n</task-notification>"
        );
        apply(&mut view, ended);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Done]);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(
            call.output.as_deref(),
            Some("The change holds. One test was missing.")
        );
    }

    #[test]
    fn a_task_result_leaves_the_call_of_a_foreground_subagent_alone() {
        let mut view = view();
        apply(&mut view, agent_call("toolu_01Example", "Review", false));

        let mut ended = fixture(USER_TASK_NOTIFICATION);
        ended["message"]["content"] = json!(
            "<task-notification>\n<tool-use-id>toolu_01Example</tool-use-id>\n\
             <status>completed</status>\n<result>Not this call's output.</result>\n\
             </task-notification>"
        );
        apply(&mut view, ended);

        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(
            (call.status, call.output.as_deref()),
            (ToolCallStatus::Running, None),
            "the call's own result gives its output"
        );
    }

    #[test]
    fn a_subagent_claude_code_starts_in_the_background_runs_on_and_shows_no_launch_notes() {
        let mut view = view();
        apply(
            &mut view,
            tool_use(
                "toolu_01Example",
                "Agent",
                json!({"description": "Review the change", "prompt": "Look"}),
            ),
        );

        let mut launched = tool_result(
            "toolu_01Example",
            "Async agent launched successfully. agentId: a1b2c3",
            false,
        );
        launched["tool_use_result"] =
            json!({"isAsync": true, "status": "async_launched", "agentId": "a1b2c3"});
        apply(&mut view, launched);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
        let ItemBody::Subagent(call) = &view.items()[0].body else {
            panic!("expected a subagent");
        };
        assert_eq!(call.status, ToolCallStatus::Done);
        assert_eq!(call.output, None);
    }

    #[test]
    fn a_session_files_record_of_a_background_launch_reads_as_the_streams_does() {
        let mut view = view();
        apply(
            &mut view,
            tool_use(
                "toolu_01Example",
                "Agent",
                json!({"description": "Review the change", "prompt": "Look"}),
            ),
        );

        let mut launched = tool_result(
            "toolu_01Example",
            "Async agent launched successfully. agentId: a1b2c3",
            false,
        );
        launched["toolUseResult"] =
            json!({"isAsync": true, "status": "async_launched", "agentId": "a1b2c3"});
        apply(&mut view, launched);

        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert_eq!(view.details().subagents[0].run, SubagentRun::Background);
    }

    #[test]
    fn a_nested_subagent_names_its_parent_and_is_its_parents_last_call() {
        let mut view = view();

        apply(&mut view, agent_call("t1", "Implement the bucket", true));
        apply(
            &mut view,
            nested(agent_call("t2", "Write the property tests", false), "t1"),
        );

        let (outer, inner) = (view.items()[0].id, view.items()[1].id);
        assert_eq!(subagent(&view, inner).parent, Some(outer));
        let outer = subagent(&view, outer);
        assert_eq!(outer.tool_calls, 1);
        assert_eq!(
            outer.last_tool.as_ref().and_then(|call| call.item),
            Some(inner)
        );
    }

    #[test]
    fn a_subagent_waits_for_you_while_its_approval_waits() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Clean up", false));
        apply(
            &mut view,
            nested(
                tool_use("t2", "Bash", json!({"command": "rm -r build"})),
                "t1",
            ),
        );

        apply(
            &mut view,
            can_use_tool("req-1", "t2", "Bash", json!({"command": "rm -r build"})),
        );
        view.take_events();
        assert_eq!(subagent_statuses(&view), [SubagentStatus::NeedsYou]);

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        view.answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();
        let events = view.take_events();
        assert_eq!(subagent_statuses(&view), [SubagentStatus::Running]);
        assert!(has_details_event(&events));
    }

    #[test]
    fn an_interrupt_stops_the_foreground_subagents_and_an_exit_the_others() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Review the change", false));
        apply(&mut view, agent_call("t2", "Benchmark", true));
        apply(&mut view, tool_result("t2", "Async agent launched", false));

        apply(&mut view, interrupted_result());
        assert_eq!(
            subagent_statuses(&view),
            [SubagentStatus::Stopped, SubagentStatus::Running]
        );

        view.process_exited("claude exited".to_owned(), now());
        assert_eq!(
            subagent_statuses(&view),
            [SubagentStatus::Stopped, SubagentStatus::Stopped]
        );
    }

    #[test]
    fn a_turn_end_leaves_the_foreground_subagents_of_a_background_one() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Watch the build", true));
        apply(&mut view, tool_result("t1", "Async agent launched", false));
        apply(
            &mut view,
            nested(agent_call("t2", "Read the build log", false), "t1"),
        );
        apply(
            &mut view,
            nested(agent_call("t3", "Find the failing test", false), "t2"),
        );

        apply(&mut view, result(0.1));
        apply(&mut view, interrupted_result());
        let after_turns = subagent_statuses(&view);
        apply(
            &mut view,
            nested(tool_result("t3", "Found it", false), "t2"),
        );

        assert_eq!(after_turns, [SubagentStatus::Running; 3]);
        assert_eq!(
            subagent_statuses(&view),
            [
                SubagentStatus::Running,
                SubagentStatus::Running,
                SubagentStatus::Done
            ]
        );
    }

    #[test]
    fn a_subagents_text_sends_no_details() {
        let mut view = view();
        apply(&mut view, agent_call("t1", "Survey", false));
        view.take_events();

        apply(
            &mut view,
            nested(
                assistant(json!([{"type": "text", "text": "Reading the tests."}])),
                "t1",
            ),
        );
        let after_text = view.take_events();
        apply(
            &mut view,
            nested(
                tool_use("t2", "Read", json!({"file_path": "/srv/a.rs"})),
                "t1",
            ),
        );
        let after_call = view.take_events();

        assert!(!has_details_event(&after_text));
        assert!(has_details_event(&after_call));
    }

    #[test]
    fn a_subagent_belongs_to_the_turn_it_started_in() {
        let mut view = view();
        apply(&mut view, result(0.1));
        apply(&mut view, result(0.2));

        apply(&mut view, agent_call("t1", "Survey", false));

        assert_eq!(view.details().subagents[0].turn, 3);
    }

    #[test]
    fn background_tasks_follow_their_events() {
        let mut view = view();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "bg-1",
                   "description": "Watch the build", "task_type": "local_bash"}),
        );
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_progress", "task_id": "bg-1",
                   "description": "", "usage": {"total_tokens": 5, "tool_uses": 3}}),
        );
        let running = view.details().background_tasks[0].clone();
        let counted = |view: &mut AgentView| {
            view.take_events()
                .into_iter()
                .find_map(|event| match event {
                    Event::AgentUpdated(summary) => Some(summary.background_running),
                    _ => None,
                })
        };
        assert_eq!(counted(&mut view), Some(1));
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_notification", "task_id": "bg-1",
                   "status": "failed", "summary": "The build broke"}),
        );
        assert_eq!(counted(&mut view), Some(0));

        assert_eq!(running.status, BackgroundTaskStatus::Running);
        assert_eq!(running.kind, BackgroundTaskKind::Command);
        assert_eq!(running.tool_calls, 3);
        let ended = &view.details().background_tasks[0];
        assert_eq!(ended.status, BackgroundTaskStatus::Failed);
        assert_eq!(ended.ended_at, Some(now()));
    }

    #[test]
    fn a_task_names_the_call_that_started_it() {
        let mut view = view();
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "cargo build"})),
        );
        let call = view.items().last().map(|item| item.id);

        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "fg-1",
                   "description": "Build", "task_type": "local_bash", "tool_use_id": "t1",
                   "is_backgrounded": false}),
        );
        apply(
            &mut view,
            json!({"type": "system", "subtype": "task_started", "task_id": "bg-2",
                   "description": "Watch", "task_type": "local_bash", "tool_use_id": "t9"}),
        );

        let calls: Vec<Option<ItemId>> = view
            .details()
            .background_tasks
            .iter()
            .map(|task| task.call)
            .collect();
        assert_eq!(calls, [call, None]);
    }

    fn user_texts(view: &AgentView) -> Vec<&str> {
        view.items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn waiting(view: &AgentView) -> Vec<(&str, WaitingState)> {
        view.details()
            .waiting_prompts
            .iter()
            .map(|prompt| (prompt.text.as_str(), prompt.state))
            .collect()
    }

    #[test]
    fn a_steered_prompt_joins_the_transcript_where_claude_reads_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        apply(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "make"})),
        );

        view.add_waiting_prompt(&prompt("Also check the docs"), WaitingState::Sent, now());
        assert_eq!(
            waiting(&view),
            [("Also check the docs", WaitingState::Sent)]
        );
        assert_eq!(user_texts(&view), ["First"]);
        apply(&mut view, tool_result("t1", "built", false));
        apply(&mut view, echo("Also check the docs"));

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First", "Also check the docs"]);
        assert!(matches!(
            view.items().last().map(|item| &item.body),
            Some(ItemBody::UserMessage(_))
        ));
    }

    #[test]
    fn an_unread_prompt_keeps_the_agent_working_past_the_turn_end() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Second"), WaitingState::Sent, now());

        apply(&mut view, result(0.1));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
        apply(&mut view, echo("Second"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(user_texts(&view), ["First", "Second"]);
    }

    #[test]
    fn an_echo_that_joins_two_sent_prompts_reads_both() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("The title is fine"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("2.\nPost the review"), WaitingState::Sent, now());

        apply(&mut view, result(0.1));
        apply(&mut view, echo("The title is fine\n2.\nPost the review"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
        assert_eq!(
            user_texts(&view),
            ["First", "The title is fine\n2.\nPost the review"]
        );
    }

    #[test]
    fn a_stop_releases_the_sent_prompts_claude_code_no_longer_holds() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("First"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Lost on the way"), WaitingState::Sent, now());
        apply(&mut view, result(0.1));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);

        view.release_unheld_prompts();
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
        // "First" is in the transcript already: only the other one says it was not sent.
        let notices: Vec<Option<&str>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } if text == UNREAD_PROMPT_NOTICE => {
                    Some(detail.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notices, [Some("Lost on the way")]);
    }

    #[test]
    fn an_echo_joins_the_sent_prompts_in_the_order_claude_code_got_them() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Queued"), WaitingState::Queued, now());
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, now());
        view.queued_prompt_steered(queued);

        apply(&mut view, result(0.1));
        apply(&mut view, echo("Steered\nQueued"));
        apply(&mut view, result(0.2));
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert!(view.details().waiting_prompts.is_empty());
    }

    #[test]
    fn a_stop_counts_a_prompt_read_only_as_whole_lines_of_a_message() {
        let mut view = view();
        view.add_prompt(&prompt("Ship it, ok"), now());
        view.add_waiting_prompt(&prompt("ok"), WaitingState::Sent, now());
        apply(&mut view, result(0.1));

        view.release_unheld_prompts();

        let notices: Vec<Option<&str>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, detail, .. } if text == UNREAD_PROMPT_NOTICE => {
                    Some(detail.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notices, [Some("ok")]);
    }

    #[test]
    fn a_stop_during_a_turn_keeps_the_prompt_sent_during_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, now());

        view.release_unheld_prompts();

        assert_eq!(view.details().waiting_prompts.len(), 1);
    }

    #[test]
    fn an_unread_prompt_keeps_the_agent_working_past_an_idle_state() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Second"), WaitingState::Sent, now());

        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
        );
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Working);
        assert!(view.is_busy());
    }

    #[test]
    fn an_echo_with_other_text_takes_the_oldest_sent_prompt() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Later"), WaitingState::Queued, now());
        view.add_waiting_prompt(&prompt("Second "), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Third"), WaitingState::Sent, now());

        apply(&mut view, echo("Second"));

        assert_eq!(
            waiting(&view),
            [
                ("Later", WaitingState::Queued),
                ("Third", WaitingState::Sent)
            ]
        );
    }

    #[test]
    fn a_queued_prompt_starts_the_next_turn_and_its_echo_adds_nothing() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());

        apply(&mut view, result(0.1));
        assert!(!view.is_busy());
        view.queued_prompt_started(queued, &prompt("Second"), now());
        apply(&mut view, echo("Second"));

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First", "Second"]);
        assert!(matches!(view.items()[1].body, ItemBody::TurnEnd(_)));
        assert!(view.is_busy());
    }

    /// A run of a task sends its prompt to a working agent: the message names the task where
    /// Claude reads it, whether the queue sends it after the turn or Claude reads it during it.
    #[test]
    fn a_waiting_prompt_keeps_what_sent_it_until_claude_reads_it() {
        let mut view = view();
        let task = |name: &str| MessageOrigin::Task {
            task: TaskId::new(4),
            name: name.to_owned(),
        };
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt_from(
            &prompt("Queued"),
            WaitingState::Queued,
            Some(task("Queued run")),
            now(),
        );
        view.add_waiting_prompt_from(
            &prompt("Steered"),
            WaitingState::Sent,
            Some(task("Steered run")),
            now(),
        );

        apply(&mut view, echo("Steered"));
        apply(&mut view, result(0.1));
        view.queued_prompt_started(queued, &prompt("Queued"), now());

        let origins: Vec<(&str, Option<&MessageOrigin>)> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => {
                    Some((message.text.as_str(), message.origin.as_ref()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            origins,
            [
                ("First", None),
                ("Steered", Some(&task("Steered run"))),
                ("Queued", Some(&task("Queued run"))),
            ]
        );
        assert!(!view.keeps_origins());
    }

    #[test]
    fn a_steered_queued_prompt_waits_for_its_echo() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());

        view.queued_prompt_steered(queued);

        assert_eq!(waiting(&view), [("Second", WaitingState::Sent)]);
        assert!(view.has_unread_prompts());
    }

    #[test]
    fn a_cancelled_prompt_leaves_no_trace() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        let queued = view.add_waiting_prompt(&prompt("Later"), WaitingState::Queued, now());
        view.take_events();

        view.remove_waiting_prompt(queued);
        let events = view.take_events();

        assert!(waiting(&view).is_empty());
        assert_eq!(user_texts(&view), ["First"]);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::DetailsChanged { .. }))
        );
    }

    #[test]
    fn the_prompts_an_ended_process_never_read_become_notices() {
        let mut view = view();
        view.add_prompt(&prompt("First"), now());
        view.add_waiting_prompt(&prompt("Sent one"), WaitingState::Sent, now());
        view.add_waiting_prompt(&prompt("Queued one"), WaitingState::Queued, now());

        view.process_exited("claude exited".to_owned(), now());

        assert!(waiting(&view).is_empty());
        let notices: Vec<&ItemBody> = view.items().iter().skip(2).map(|item| &item.body).collect();
        assert_eq!(
            notices,
            [
                &ItemBody::Notice {
                    text: UNREAD_PROMPT_NOTICE.to_owned(),
                    detail: Some("Sent one".to_owned()),
                    kind: NoticeKind::Plain,
                },
                &ItemBody::Notice {
                    text: UNREAD_PROMPT_NOTICE.to_owned(),
                    detail: Some("Queued one".to_owned()),
                    kind: NoticeKind::Plain,
                },
            ]
        );
    }

    #[test]
    fn the_cost_adds_up_across_processes() {
        let mut view = view();
        apply(&mut view, result(0.5));
        apply(&mut view, result(0.75));

        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::New);
        apply(&mut view, result(0.25));

        assert_eq!(view.summary().cost, CostUsd::new(1.0));
        assert_eq!(view.summary().turns, 3);
        let costs: Vec<CostUsd> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end.cost),
                _ => None,
            })
            .collect();
        assert_eq!(
            costs,
            [CostUsd::new(0.5), CostUsd::new(0.25), CostUsd::new(0.25)]
        );
    }

    #[test]
    fn a_resumed_session_counts_from_the_cost_claude_code_restores() {
        let mut view = view();
        apply(&mut view, result(0.5));
        view.process_exited("claude exited".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(86.0));
        let restored = view.summary().cost;
        apply(&mut view, result(88.5));
        apply(&mut view, result(89.0));

        assert_eq!(restored, CostUsd::new(86.0));
        assert_eq!(view.summary().cost, CostUsd::new(89.0));
        assert_eq!(
            turn_costs(&view),
            [CostUsd::new(0.5), CostUsd::new(2.5), CostUsd::new(0.5)]
        );
    }

    #[test]
    fn a_restored_cost_after_the_first_result_changes_nothing() {
        let mut view = view();
        view.process_started(ProcessSession::Resumed);

        apply(&mut view, result(88.5));
        view.set_restored_cost(CostUsd::new(86.0));
        apply(&mut view, result(89.0));

        assert_eq!(view.summary().cost, CostUsd::new(89.0));
        assert_eq!(turn_costs(&view), [CostUsd::new(88.5), CostUsd::new(0.5)]);
    }

    #[test]
    fn a_clear_before_the_restored_cost_keeps_the_cost_spent() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::Resumed);

        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1"}),
        );
        view.set_restored_cost(CostUsd::new(2.0));
        apply(&mut view, result(0.25));

        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(turn_costs(&view), [CostUsd::new(2.0), CostUsd::new(0.25)]);
    }

    /// A process killed with the daemon writes no `cost-state`, so Claude Code restores less than
    /// the agent spent, here nothing.
    #[test]
    fn a_resume_after_a_kill_keeps_the_cost_the_agent_counted() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude was killed by signal 9".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(0.0));
        let restored = view.summary().cost;
        apply(&mut view, result(0.25));

        assert_eq!(restored, CostUsd::new(2.0));
        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(turn_costs(&view), [CostUsd::new(2.0), CostUsd::new(0.25)]);
    }

    /// The daemon reads the restored cost from the session file, which may take longer than the
    /// first turn, or not be found.
    #[test]
    fn a_first_result_before_the_restored_cost_keeps_the_cost_the_agent_counted() {
        let mut view = view();
        apply(&mut view, result(2.0));
        view.process_exited("claude was killed by signal 9".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, result(0.25));
        let first = view.summary().cost;
        apply(&mut view, result(0.75));

        assert_eq!(first, CostUsd::new(2.0));
        assert_eq!(view.summary().cost, CostUsd::new(2.5));
    }

    /// Claude Code restores the cost of the conversation a `/clear` started, not of the one
    /// before it.
    #[test]
    fn a_resume_after_a_clear_keeps_the_cost_spent_before_it() {
        let mut view = view();
        apply(&mut view, result(1.5));
        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1"}),
        );
        apply(&mut view, result(0.25));
        view.process_exited("claude exited".to_owned(), now());

        view.process_started(ProcessSession::Resumed);
        view.set_restored_cost(CostUsd::new(0.25));
        let restored = view.summary().cost;
        apply(&mut view, result(0.75));

        assert_eq!(restored, CostUsd::new(1.75));
        assert_eq!(view.summary().cost, CostUsd::new(2.25));
        assert_eq!(
            turn_costs(&view),
            [CostUsd::new(1.5), CostUsd::new(0.25), CostUsd::new(0.5)]
        );
    }

    /// What the follow-ups of `lines` say the agent spent.
    fn spent_by(view: &mut TestAgent, lines: impl IntoIterator<Item = Value>) -> f64 {
        let mut spent = 0.0;
        for line in lines {
            for follow_up in apply(view, line) {
                if let FollowUp::Spent(cost) = follow_up {
                    spent += cost.get();
                }
            }
        }
        spent
    }

    /// Each result spends what Claude Code's total grew by, across processes and a `/clear`, and
    /// a slash command that makes no API call spends nothing.
    #[test]
    fn each_result_spends_what_the_total_grew_by() {
        let mut view = view();
        let mut local = result(0.75);
        local["num_turns"] = json!(0);
        let first = spent_by(&mut view, [result(0.5), result(0.75), local]);
        view.process_exited("claude exited".to_owned(), now());
        view.process_started(ProcessSession::New);
        let after_a_new_session = spent_by(
            &mut view,
            [
                result(0.25),
                json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1"}),
                result(0.125),
            ],
        );

        assert_eq!(first, 0.75);
        assert_eq!(after_a_new_session, 0.375);
    }

    /// A resumed session's total holds its past cost, which the profile spent before.
    #[test]
    fn a_resumed_session_spends_from_the_cost_claude_code_restores() {
        let mut view = view();
        view.process_started(ProcessSession::Resumed);

        let before_restored = view.set_restored_cost(CostUsd::new(86.0));
        let spent = spent_by(&mut view, [result(88.5), result(89.0)]);

        assert_eq!(before_restored, None);
        assert_eq!(spent, 3.0);
    }

    /// A first result before the restored cost waits for it, and the restored cost settles it
    /// once. The results after it spend as usual.
    #[test]
    fn a_first_result_before_the_restored_cost_spends_once_it_comes() {
        let mut view = view();
        view.process_started(ProcessSession::Resumed);

        let first = spent_by(&mut view, [result(88.5)]);
        let second = spent_by(&mut view, [result(89.0)]);
        let settled = view.set_restored_cost(CostUsd::new(86.0));
        let again = view.set_restored_cost(CostUsd::new(86.0));

        assert_eq!(first, 0.0);
        assert_eq!(second, 0.5);
        assert_eq!(settled, Some(CostUsd::new(2.5)));
        assert_eq!(again, None);
    }

    /// A new process drops what the last one left unsettled: the hub drops that process's
    /// restored cost.
    #[test]
    fn a_new_process_drops_what_the_last_one_left_unsettled() {
        let mut view = view();
        view.process_started(ProcessSession::Resumed);
        spent_by(&mut view, [result(88.5)]);
        view.process_exited("claude exited".to_owned(), now());

        view.process_started(ProcessSession::New);
        let settled = view.set_restored_cost(CostUsd::new(86.0));

        assert_eq!(settled, None);
    }

    fn turn_costs(view: &AgentView) -> Vec<CostUsd> {
        view.items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::TurnEnd(end) => Some(end.cost),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_exit_cancels_what_waits_and_shows_a_notice() {
        let mut view = view();
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
        );

        view.process_exited("claude exited with status 1".to_owned(), now());
        view.take_events();

        assert_eq!(view.summary().status, AgentStatus::Exited);
        assert!(matches!(
            &view.items()[0].body,
            ItemBody::Approval(Approval {
                answer: AnswerState::Cancelled,
                ..
            })
        ));
        assert_eq!(
            view.items()[1].body,
            ItemBody::Notice {
                text: "claude exited with status 1".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }
        );
    }

    #[test]
    fn a_restored_agent_continues_its_ids_and_closes_what_was_open() {
        let mut live = view();
        live.add_prompt(&prompt("Go"), now());
        apply(
            &mut live,
            tool_use("t1", "Bash", json!({"command": "sleep 100"})),
        );
        apply(
            &mut live,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "sleep 100"})),
        );
        live.add_waiting_prompt(&prompt("Then this"), WaitingState::Queued, now());
        live.take_events();

        let mut restored = TestAgent::restored(AgentView::restore(
            live.summary().clone(),
            live.details().clone(),
            live.commands().to_vec(),
            live.items().to_vec(),
        ));
        let events = restored.take_events();

        assert_eq!(restored.summary().status, AgentStatus::Exited);
        assert!(matches!(
            &restored.items()[1].body,
            ItemBody::ToolCall(ToolCall {
                status: ToolCallStatus::Failed,
                ..
            })
        ));
        assert!(matches!(
            &restored.items()[2].body,
            ItemBody::Approval(Approval {
                answer: AnswerState::Cancelled,
                ..
            })
        ));
        assert_eq!(
            restored.items()[3].body,
            ItemBody::Notice {
                text: UNREAD_PROMPT_NOTICE.to_owned(),
                detail: Some("Then this".to_owned()),
                kind: NoticeKind::Plain,
            }
        );
        assert!(restored.details().waiting_prompts.is_empty());
        let changed = events
            .iter()
            .filter(|event| matches!(event, Event::TranscriptChanged { .. }))
            .count();
        assert_eq!(changed, 2);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::AgentUpdated(_)))
        );
        restored.process_started(ProcessSession::Resumed);
        let next = restored.add_prompt(&prompt("Again"), now());
        assert_eq!(next, ItemId::new(5));
    }

    #[test]
    fn a_typed_command_reads_as_typed_and_its_echo_adds_nothing() {
        let mut view = view();
        view.add_prompt(&prompt("/greet world"), now());

        apply(
            &mut view,
            echo(
                "<command-message>greet</command-message>\n\
                 <command-name>/greet</command-name>\n<command-args>world</command-args>",
            ),
        );
        apply(
            &mut view,
            echo("<command-message>review</command-message>\n<command-name>/review</command-name>"),
        );

        assert_eq!(
            bodies(&view),
            [
                &user_message("/greet world".to_owned(), Vec::new(), Some(now()), None),
                &user_message("/review".to_owned(), Vec::new(), Some(now()), None),
            ]
        );
    }

    #[test]
    fn a_typed_command_with_extra_spaces_still_matches_its_echo() {
        let mut view = view();
        view.add_prompt(&prompt("/greet  big   world\n"), now());

        apply(
            &mut view,
            echo(
                "<command-message>greet</command-message>\n\
                 <command-name>/greet</command-name>\n<command-args>big   world</command-args>",
            ),
        );

        assert_eq!(user_texts(&view), ["/greet  big   world\n"]);
    }

    #[test]
    fn a_local_commands_output_shows_as_a_notice() {
        let mut view = view();

        apply(
            &mut view,
            echo("<local-command-stdout>Compacted </local-command-stdout>"),
        );
        apply(
            &mut view,
            echo("<local-command-stdout></local-command-stdout>"),
        );

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Compacted".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
    }

    #[test]
    fn untyped_system_subtypes_are_pinned() {
        let words: Vec<&str> = UntypedSystemSubtype::VARIANTS
            .iter()
            .map(|&subtype| subtype.into())
            .collect();

        assert_eq!(
            words,
            [
                "compact_boundary",
                "local_command",
                "session_title_changed",
                "commands_changed",
            ]
        );
    }

    #[test]
    fn a_cleared_conversation_shows_a_notice_and_keeps_the_cost_spent() {
        let mut view = view();
        apply(&mut view, init());
        apply(&mut view, result(0.5));
        view.add_prompt(&prompt("/clear"), now());

        apply(
            &mut view,
            json!({"type": "conversation_reset", "trigger": "clear", "session_id": "session-1",
                   "new_conversation_id": "session-2"}),
        );
        let mut new_session = init();
        new_session["session_id"] = json!("session-2");
        apply(&mut view, new_session);
        let mut empty = result(0.0);
        empty["num_turns"] = json!(0);
        empty["usage"] = json!({});
        apply(&mut view, empty);
        let cleared = view.summary().cost;
        apply(&mut view, result(0.25));

        let kinds: Vec<String> = bodies(&view)
            .into_iter()
            .map(|body| match body {
                ItemBody::TurnEnd(end) => format!("end {}", end.cost.get()),
                ItemBody::UserMessage(message) => format!("user {}", message.text),
                ItemBody::Notice { text, .. } => format!("notice {text}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "end 0.5",
                "user /clear",
                "notice Conversation cleared",
                "end 0.25"
            ]
        );
        assert_eq!(cleared, CostUsd::new(0.5));
        assert_eq!(view.summary().cost, CostUsd::new(0.75));
        assert_eq!(view.summary().turns, 2);
        assert_eq!(
            view.summary().session.as_ref().map(SessionId::as_str),
            Some("session-2")
        );
    }

    #[test]
    fn claude_code_naming_the_session_renames_the_agent() {
        let mut view = view();
        let renames_session = view.initialized();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_title_changed", "title": " Cart fix ",
                   "session_id": "session-1"}),
        );
        let named = view.summary().title.clone();
        apply(
            &mut view,
            json!({"type": "system", "subtype": "session_title_changed", "title": "",
                   "session_id": "session-1"}),
        );

        assert!(!renames_session, "Claude Code restated no name");
        assert_eq!(named, "Cart fix");
        assert_eq!(view.summary().title, "Cart fix");
    }

    fn named(title: &str) -> Value {
        json!({"type": "system", "subtype": "session_title_changed", "title": title,
               "session_id": "session-1"})
    }

    #[test]
    fn the_name_claude_code_restates_as_it_starts_keeps_the_agents_own() {
        let mut view = view();
        view.process_exited("claude exited".to_owned(), now());
        view.set_title("Checkout".to_owned());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, named("Cart total"));
        let at_start = view.summary().title.clone();
        let renames_session = view.initialized();
        apply(&mut view, named("Cart fix"));

        assert_eq!(at_start, "Checkout");
        assert!(renames_session, "the session still has its old name");
        assert_eq!(view.summary().title, "Cart fix");
    }

    #[test]
    fn a_restated_name_that_is_the_agents_needs_no_rename() {
        let mut view = view();
        view.set_title("Checkout".to_owned());

        view.process_started(ProcessSession::Resumed);
        apply(&mut view, named("  Checkout "));
        let same = view.initialized();
        view.process_started(ProcessSession::Resumed);
        let none = view.initialized();

        assert!(!same, "the session has the agent's name");
        assert!(!none, "Claude Code restated no name");
        assert_eq!(view.summary().title, "Checkout");
    }

    #[test]
    fn a_given_effort_replaces_the_default_one_and_is_no_default() {
        let mut view = view();

        view.set_default_effort(Some(Effort::Medium));
        let default = (view.summary().effort, view.summary().effort_source);
        view.set_effort(Effort::High);
        let given = (view.summary().effort, view.summary().effort_source);
        view.set_default_effort(None);
        let unknown = (view.summary().effort, view.summary().effort_source);

        assert_eq!(
            default,
            (Some(Effort::Medium), EffortSource::HarnessDefault)
        );
        assert_eq!(given, (Some(Effort::High), EffortSource::Chosen));
        assert_eq!(unknown, (None, EffortSource::Chosen));
    }

    fn synthetic(text: &str) -> Value {
        json!({"type": "user", "isSynthetic": true, "message": {
            "role": "user", "content": [{"type": "text", "text": text}]
        }})
    }

    fn notice(text: &str, detail: Option<&str>) -> ItemBody {
        ItemBody::Notice {
            text: text.to_owned(),
            detail: detail.map(str::to_owned),
            kind: NoticeKind::Plain,
        }
    }

    const GREET: &str = "# /greet — greet someone by name\n\nAnswer `Hello, <name>!`.";

    #[test]
    fn a_skills_instructions_become_a_titled_notice_that_unfolds_to_them() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Skill", json!({"skill": "greet", "args": "world"})),
        );
        apply(
            &mut view,
            tool_result("t1", "Launching skill: greet", false),
        );
        apply(&mut view, synthetic(GREET));
        apply(&mut view, echo("Hello there"));

        let bodies = bodies(&view);
        assert!(matches!(bodies[0], ItemBody::ToolCall(_)), "{bodies:?}");
        assert_eq!(
            bodies[1..],
            [
                &notice("Skill instructions: /greet", Some(GREET)),
                &user_message("Hello there".to_owned(), Vec::new(), Some(now()), None),
            ]
        );
    }

    #[test]
    fn the_summary_after_a_compaction_becomes_a_titled_notice() {
        let mut view = view();
        let summary = "This session is being continued.\n\n1. The user asked for a parser.";

        apply(
            &mut view,
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {}}),
        );
        apply(&mut view, synthetic(summary));

        assert_eq!(
            bodies(&view),
            [
                &notice(COMPACTED_NOTICE, None),
                &notice(SUMMARY_TITLE, Some(summary)),
            ]
        );
    }

    #[test]
    fn context_nothing_explains_gets_a_plain_title() {
        let mut view = view();

        apply(
            &mut view,
            tool_use("t1", "Skill", json!({"skill": "missing"})),
        );
        apply(&mut view, tool_result("t1", "Unknown skill: missing", true));
        apply(&mut view, synthetic("Some context"));
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Done."}])),
        );
        apply(&mut view, synthetic("More context"));

        let notices: Vec<&ItemBody> = bodies(&view)
            .into_iter()
            .filter(|body| matches!(body, ItemBody::Notice { .. }))
            .collect();
        assert_eq!(
            notices,
            [
                &notice(CONTEXT_TITLE, Some("Some context")),
                &notice(CONTEXT_TITLE, Some("More context")),
            ]
        );
    }

    #[test]
    fn a_report_another_source_wrote_unfolds_to_it() {
        let mut view = view();
        let mut report = synthetic(
            "[Subagent hand-back] The report follows:\n  All tests pass.\n  Nothing is pushed.",
        );
        report["origin"] = json!({"kind": "peer"});
        report["isReplay"] = json!(true);

        apply(&mut view, report);

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "All tests pass.".to_owned(),
                detail: Some("All tests pass.\nNothing is pushed.".to_owned()),
                kind: NoticeKind::Message,
            }]
        );
    }

    #[test]
    fn a_compaction_shows_a_notice() {
        let mut view = view();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {}}),
        );

        assert_eq!(
            view.items()[0].body,
            ItemBody::Notice {
                text: COMPACTED_NOTICE.to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }
        );
    }

    #[test]
    fn a_task_notification_shows_its_summary_as_a_notice() {
        let mut view = view();
        let summary = "Task \"Wait 60 seconds, then print finished\" was stopped by the user or by the app connected to this session";

        apply(
            &mut view,
            json!({
                "type": "user", "isReplay": true, "parent_tool_use_id": null,
                "message": {"role": "user", "content": format!(
                    "<task-notification>\n<task-id>b7k2q</task-id>\n\
                     <tool-use-id>toolu_01Example</tool-use-id>\n\
                     <output-file>/tmp/example/tasks/b7k2q.output</output-file>\n\
                     <status>killed</status>\n<summary>{summary}</summary>\n</task-notification>"
                )},
                "origin": {"kind": "task-notification", "runId": "example-run"}
            }),
        );
        apply(&mut view, echo("Typed in another app"));

        assert_eq!(
            bodies(&view),
            [
                &ItemBody::Notice {
                    text: summary.to_owned(),
                    detail: None,
                    kind: NoticeKind::TaskStopped,
                },
                &user_message(
                    "Typed in another app".to_owned(),
                    Vec::new(),
                    Some(now()),
                    None
                ),
            ]
        );
    }

    /// The answer to a slash command Claude Code runs itself, such as `/effort`.
    fn local_answer(text: &str) -> Value {
        let mut answer = assistant(json!([{"type": "text", "text": text}]));
        answer["message"]["model"] = json!(SYNTHETIC_MODEL);
        answer
    }

    /// The result of a slash command Claude Code runs itself: it makes no API call.
    fn local_result() -> Value {
        let mut done = result(0.0);
        done["num_turns"] = json!(0);
        done
    }

    #[test]
    fn a_local_command_shows_a_notice_and_no_turn() {
        let mut view = view();
        view.hidden_prompt_sent("/effort low".to_owned());

        apply(&mut view, init());
        apply(&mut view, local_answer("Set effort level to low"));
        let busy_before_its_result = view.is_busy();
        let follow_ups = apply(&mut view, local_result());
        view.take_events();

        assert!(!busy_before_its_result, "a local command is no turn");
        assert_eq!(follow_ups, [FollowUp::TurnEnded]);
        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Set effort level to low".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
        assert_eq!(view.summary().turns, 0);
        assert_eq!(view.summary().status, AgentStatus::Idle);
        assert_eq!(view.summary().cache_expires_at, None);
    }

    #[test]
    fn a_quiet_prompt_shows_no_notice_and_the_next_hidden_one_does() {
        let mut view = view();
        view.quiet_prompt_sent("/rename Cart total".to_owned());
        view.hidden_prompt_sent("/rename Checkout".to_owned());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let _ = apply(&mut view, local_result());
        apply(&mut view, local_answer("Session renamed to: Checkout"));
        let _ = apply(&mut view, local_result());

        assert_eq!(
            bodies(&view),
            [&ItemBody::Notice {
                text: "Session renamed to: Checkout".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }]
        );
        assert_eq!(view.summary().status, AgentStatus::Idle);
    }

    /// A new agent's first message goes right after its quiet `/rename`: Claude Code's text in
    /// that message's turn still shows.
    #[test]
    fn the_turn_after_a_quiet_prompt_shows_claude_codes_text() {
        let mut view = view();
        view.quiet_prompt_sent("/rename Cart total".to_owned());
        view.add_prompt(&prompt("Fix the cart"), now());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let _ = apply(&mut view, local_result());
        apply(&mut view, echo("Fix the cart"));
        apply(
            &mut view,
            local_answer("API Error: 500 Internal server error"),
        );
        let follow_ups = apply(
            &mut view,
            json!({
                "type": "result", "subtype": "success", "is_error": true, "num_turns": 1,
                "result": "API Error: 500 Internal server error"
            }),
        );

        let notices: Vec<&ItemBody> = bodies(&view)
            .into_iter()
            .filter(|body| matches!(body, ItemBody::Notice { .. }))
            .collect();
        assert_eq!(
            notices,
            [&notice("API Error: 500 Internal server error", None)]
        );
        assert_eq!(follow_ups, [FollowUp::TurnEnded]);
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn a_prompt_sent_while_a_hidden_one_runs_works_until_its_own_result() {
        let mut view = view();
        view.hidden_prompt_sent("/rename Cart total".to_owned());
        view.add_prompt(&prompt("Fix the cart"), now());

        apply(&mut view, init());
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let after_rename = apply(&mut view, local_result());
        let busy_after_rename = view.is_busy();
        apply(&mut view, echo("Fix the cart"));
        apply(&mut view, init());
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Fixed."}])),
        );
        let after_turn = apply(&mut view, result(0.01));

        assert_eq!(after_rename, []);
        assert!(busy_after_rename, "the prompt's turn runs on");
        assert_eq!(
            after_turn,
            [FollowUp::Spent(CostUsd::new(0.01)), FollowUp::TurnEnded]
        );
        assert!(!view.is_busy());
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn a_turn_claude_code_starts_before_a_hidden_prompt_shows_working() {
        let mut view = view();
        view.hidden_prompt_sent("/rename Cart total".to_owned());

        apply(&mut view, init());
        apply(
            &mut view,
            assistant(json!([{"type": "text", "text": "Resuming."}])),
        );
        let busy_in_its_turn = view.is_busy();
        let after_turn = apply(&mut view, result(0.01));
        apply(&mut view, local_answer("Session renamed to: Cart total"));
        let busy_in_the_rename = view.is_busy();
        apply(&mut view, local_result());

        assert!(busy_in_its_turn);
        assert_eq!(
            after_turn,
            [FollowUp::Spent(CostUsd::new(0.01)), FollowUp::TurnEnded]
        );
        assert!(!busy_in_the_rename);
        assert!(!view.is_busy());
        assert_eq!(view.summary().turns, 1);
    }

    #[test]
    fn an_answer_clears_the_waiting_activity() {
        let mut view = view();
        apply(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
        );
        assert_eq!(
            view.summary().activity.as_deref(),
            Some("Waiting for you: Bash")
        );

        let answer = Answer::Approval(ApprovalAnswer {
            decision: ApprovalDecision::Allow,
            message: None,
            always: None,
        });
        view.answer(&PendingId::new("req-1".to_owned()), answer)
            .unwrap();

        assert_eq!(view.summary().activity, None);
    }

    #[test]
    fn the_waiting_activity_goes_with_the_last_withdrawn_request() {
        let mut view = view();
        for (request, call) in [("req-1", "t1"), ("req-2", "t2")] {
            let asks = can_use_tool(request, call, "Bash", json!({"command": "ls"}));
            apply(&mut view, asks);
        }
        let mut withdraw = |request: &str| {
            let cancel = json!({"type": "control_cancel_request", "request_id": request});
            apply(&mut view, cancel);
            view.summary().activity.clone()
        };

        let one_left = withdraw("req-1");
        let none_left = withdraw("req-2");

        assert_eq!(one_left.as_deref(), Some("Waiting for you: Bash"));
        assert_eq!(none_left, None);
    }

    #[test]
    fn a_rate_limit_event_goes_to_the_hub() {
        let mut view = view();

        let follow_ups = apply(
            &mut view,
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}}),
        );

        assert!(matches!(follow_ups.as_slice(), [FollowUp::PlanUsage(_)]));
    }

    fn at(seconds: u64) -> Timestamp {
        Timestamp::from_unix_millis(seconds * 1000)
    }

    fn apply_at(view: &mut TestAgent, line: Value, seconds: u64) -> Vec<FollowUp> {
        let parsed: OutputLine = line.to_string().parse().unwrap();
        view.apply(parsed, at(seconds))
    }

    /// The summary's last activity and turn start.
    fn times(view: &AgentView) -> (Option<Timestamp>, Option<Timestamp>) {
        let summary = view.summary();
        (summary.last_activity_at, summary.turn_started_at)
    }

    #[test]
    fn a_turn_is_activity_from_its_prompt_to_its_result() {
        let mut view = view();

        view.add_prompt(&prompt("Fix the cart total"), at(100));
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));
        apply_at(&mut view, init(), 101);
        apply_at(
            &mut view,
            assistant(json!([{"type": "text", "text": "Done."}])),
            140,
        );
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));
        apply_at(&mut view, result(0.5), 142);

        assert_eq!(times(&view), (Some(at(142)), None));
    }

    #[test]
    fn a_turn_claude_code_starts_itself_starts_at_its_first_line() {
        let mut view = view();

        apply_at(&mut view, init(), 300);
        apply_at(
            &mut view,
            assistant(json!([{"type": "text", "text": "Again."}])),
            330,
        );

        assert_eq!(times(&view), (None, Some(at(300))));
        view.take_events();
        assert_eq!(view.summary().status, AgentStatus::Working);
    }

    #[test]
    fn the_agent_turns_quiet_after_a_few_seconds_without_a_line() {
        let mut view = view();
        let at = |millis: u64| Timestamp::from_unix_millis(millis);
        view.add_prompt(&prompt("Fix the cart total"), at(100_000));
        let thinking = json!({"type": "system", "subtype": "thinking_tokens",
                              "estimated_tokens": 50, "estimated_tokens_delta": 50});
        let line = |view: &mut TestAgent, millis: u64| {
            let parsed: OutputLine = thinking.to_string().parse().unwrap();
            view.apply(parsed, at(millis));
        };

        line(&mut view, 102_000);
        let early = view.check_quiet(at(106_000));
        let quiet = view.check_quiet(at(107_000));
        let again = view.check_quiet(at(108_000));
        assert_eq!((early, quiet, again), (false, true, false));
        assert_eq!(view.summary().quiet_since, Some(at(102_000)));

        line(&mut view, 109_000);
        assert_eq!(view.summary().quiet_since, None);

        view.note_answer(at(120_000));
        assert!(!view.check_quiet(at(124_000)), "an answer counts as a line");
    }

    #[test]
    fn a_request_that_waits_for_you_keeps_the_agent_from_turning_quiet() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), at(100));
        apply_at(
            &mut view,
            can_use_tool(
                "req-1",
                "toolu_1",
                "Bash",
                json!({"command": "make deploy"}),
            ),
            101,
        );

        assert!(!view.check_quiet(at(200)));
        assert_eq!(view.summary().quiet_since, None);
    }

    #[test]
    fn the_turns_end_clears_the_quiet() {
        let mut view = view();
        view.add_prompt(&prompt("Fix the cart total"), at(100));
        assert!(view.check_quiet(at(110)));

        apply_at(&mut view, result(0.5), 120);

        assert_eq!(view.summary().quiet_since, None);
    }

    #[test]
    fn an_agent_between_turns_is_never_quiet() {
        let mut view = view();
        view.take_events();

        apply(
            &mut view,
            json!({"type": "system", "subtype": "thinking_tokens",
                   "estimated_tokens": 50, "estimated_tokens_delta": 50}),
        );

        assert!(!view.check_quiet(Timestamp::from_unix_millis(u64::MAX / 2)));
        assert_eq!(view.summary().quiet_since, None);
        assert_eq!(view.take_events(), Vec::new());
    }

    #[test]
    fn a_queued_prompt_sent_at_a_turns_end_starts_a_new_turn() {
        let mut view = view();
        view.add_prompt(&prompt("First"), at(100));
        let queued = view.add_waiting_prompt(&prompt("Second"), WaitingState::Queued, now());
        assert_eq!(times(&view), (Some(at(100)), Some(at(100))));

        apply_at(&mut view, result(0.5), 200);
        view.queued_prompt_started(queued, &prompt("Second"), at(200));

        assert_eq!(times(&view), (Some(at(200)), Some(at(200))));
    }

    #[test]
    fn a_prompt_sent_while_claude_works_keeps_the_time_the_user_sent_it() {
        let mut view = view();
        view.add_prompt(&prompt("First"), at(100));
        view.add_waiting_prompt(&prompt("Steered"), WaitingState::Sent, at(110));
        let queued = view.add_waiting_prompt(&prompt("Queued"), WaitingState::Queued, at(120));

        apply_at(&mut view, echo("Steered"), 150);
        apply_at(&mut view, result(0.5), 200);
        view.queued_prompt_started(queued, &prompt("Queued"), at(200));

        let times: Vec<Option<Timestamp>> = view
            .items()
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage(message) => Some(message.sent_at),
                _ => None,
            })
            .collect();
        assert_eq!(times, [Some(at(100)), Some(at(110)), Some(at(120))]);
        assert_eq!(view.summary().turn_started_at, Some(at(200)));
    }

    #[test]
    fn waiting_for_you_counts_from_the_first_request() {
        let mut view = view();
        view.add_prompt(&prompt("Deploy"), at(100));
        apply_at(
            &mut view,
            tool_use("t1", "Bash", json!({"command": "ls"})),
            110,
        );
        apply_at(
            &mut view,
            tool_use("t2", "Bash", json!({"command": "pwd"})),
            110,
        );

        apply_at(
            &mut view,
            can_use_tool("req-1", "t1", "Bash", json!({"command": "ls"})),
            120,
        );
        apply_at(
            &mut view,
            can_use_tool("req-2", "t2", "Bash", json!({"command": "pwd"})),
            125,
        );

        assert_eq!(times(&view), (Some(at(120)), Some(at(100))));
    }

    #[test]
    fn a_command_that_runs_no_turn_moves_no_activity() {
        let mut view = view();
        view.add_prompt(&prompt("Fix it"), at(100));
        apply_at(&mut view, result(0.5), 150);

        apply_at(&mut view, init(), 900);
        apply_at(
            &mut view,
            json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0}),
            901,
        );

        assert_eq!(times(&view), (Some(at(150)), None));
    }

    #[test]
    fn the_session_state_starts_and_ends_a_turn() {
        let mut view = view();
        let state = |state: &str| json!({"type": "system", "subtype": "session_state_changed", "state": state});

        apply_at(&mut view, state("running"), 300);
        let running = times(&view);
        apply_at(&mut view, state("running"), 320);
        let again = times(&view);
        apply_at(&mut view, state("idle"), 340);

        assert_eq!(running, (None, Some(at(300))));
        assert_eq!(again, (None, Some(at(300))), "a turn starts once");
        assert_eq!(times(&view), (None, None));
    }

    #[test]
    fn an_interrupted_turn_is_activity_when_it_ends() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        apply_at(
            &mut view,
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
                   "num_turns": 0, "terminal_reason": "aborted_streaming"}),
            130,
        );

        assert_eq!(times(&view), (Some(at(130)), None));
    }

    #[test]
    fn a_new_process_starts_with_no_turn() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        view.process_started(ProcessSession::Resumed);

        assert_eq!(times(&view), (Some(at(100)), None));
    }

    #[test]
    fn an_exit_is_activity_and_ends_the_turn() {
        let mut view = view();
        view.add_prompt(&prompt("Go"), at(100));

        view.process_exited("claude exited".to_owned(), at(160));

        assert_eq!(times(&view), (Some(at(160)), None));
    }

    #[test]
    fn a_turn_the_daemon_cut_off_was_last_active_at_its_start_or_later() {
        let logged = |last: u64, turn: u64| AgentSummary {
            status: AgentStatus::Working,
            last_activity_at: Some(at(last)),
            quiet_since: None,
            turn_started_at: Some(at(turn)),
            ..view().summary().clone()
        };
        let restore = |summary: AgentSummary| {
            AgentView::restore(summary, AgentDetails::default(), Vec::new(), Vec::new())
        };

        // A turn that started after the last activity, or one that waited for you since.
        assert_eq!(times(&restore(logged(50, 100))), (Some(at(100)), None));
        assert_eq!(times(&restore(logged(130, 100))), (Some(at(130)), None));
    }

    #[test]
    fn a_turn_the_daemon_cut_off_while_quiet_is_no_longer_quiet() {
        let logged = AgentSummary {
            status: AgentStatus::Working,
            quiet_since: Some(at(90)),
            turn_started_at: Some(at(80)),
            ..view().summary().clone()
        };

        let restored = AgentView::restore(logged, AgentDetails::default(), Vec::new(), Vec::new());

        assert_eq!(restored.summary().quiet_since, None);
    }

    fn object(value: Value) -> Map<String, Value> {
        let Value::Object(map) = value else {
            panic!("not an object");
        };
        map
    }

    #[cfg(unix)]
    #[test]
    fn calls_logged_before_kinds_get_theirs_when_read_back() {
        use crate::harness::Harness;

        let mut live = view();
        let path = format!("{FOLDER}/src/cart.rs");
        apply(
            &mut live,
            tool_use("t1", "Read", json!({ "file_path": path })),
        );
        apply(&mut live, tool_result("t1", "fn total() {}", false));
        let mut logged = live.items().to_vec();
        for item in &mut logged {
            if let ItemBody::ToolCall(call) = &mut item.body {
                call.kind = None;
            }
        }
        let mut restored = AgentView::restore(
            live.summary().clone(),
            live.details().clone(),
            live.commands().to_vec(),
            logged,
        );
        assert!(restored.touched_files().is_empty());

        Harness::Claude(Box::new(Reader::new(Duration::ZERO))).classify_tool_calls(&mut restored);

        assert_eq!(restored.touched_files(), [PathBuf::from(path)]);
        assert_eq!(restored.items(), live.items());
    }
}
