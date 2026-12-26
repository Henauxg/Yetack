//! An idle agent's process ends and starts again on the same session: at `agent.restart`, as after
//! an update of Claude Code, once a Codex agent's profile signed in, and once a profile changed the
//! login its Claude Code sends to a model server. The daemon does it all, so that no agent stays
//! stopped when the client leaves in between.

use std::time::{Duration, Instant, SystemTime};

use cockpit_protocol::{AgentId, ErrorBody, ErrorCode, HarnessVersion, ProfileId, ResponseBody};

use crate::harness::HarnessKind;
use crate::harness::claude::InterruptedTurn;
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::{HubInput, Reply};
use crate::hub::model_servers::ModelGate;
use crate::hub::start::AfterStart;
use crate::hub::state::{self, Agent, Hub};
use crate::scheduled_jobs;
use crate::store::AgentRecord;

/// How long after a refused restart an agent with an old login tries again. A try reads the
/// agent's raw log and runs `claude --version`.
const OLD_LOGIN_RETRY: Duration = Duration::from_secs(5 * 60);
const WAITS_FOR_LOGIN: &str = "New messages wait: this agent has to restart, since its profile changed the login that it sends";

/// A restart under way, by what asked for it.
pub(crate) enum Restart {
    /// `agent.restart`.
    Asked(Reply),
    /// The agent's profile signed in, and its process may have read the login before.
    SignedIn,
    /// The agent's profile changed which login goes to the model server. The messages that wait in
    /// the hub go to the new process.
    LoginChoice,
}

/// An agent's process started before its profile changed which login goes to the model server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OldLogin {
    /// When a restart is tried next.
    next_try: Instant,
    /// A task looks whether the agent can restart.
    checking: bool,
    /// What the chat last said of the messages that wait.
    told: Option<WhyWaits>,
}

/// Why an agent does not restart for its login yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhyWaits {
    ClaudeCodeUpdates,
    BackgroundTask,
    /// The check found a reason of this kind, such as a scheduled job.
    Refused(ErrorCode),
}

impl OldLogin {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            next_try: now,
            checking: false,
            told: None,
        }
    }
}

/// Whether the agent's messages wait for a process with the login its profile chose.
pub(super) fn awaits_restart(agent: &Agent) -> bool {
    agent.restarting.is_some() || agent.old_login.is_some()
}

impl Restart {
    /// Answers the request that waits, if any.
    pub(super) fn answer(self, result: Result<ResponseBody, ErrorBody>) {
        match self {
            Self::Asked(reply) => respond(reply, result),
            Self::SignedIn | Self::LoginChoice => {}
        }
    }

    fn notice(&self, harness: HarnessKind) -> String {
        let name = harness.name();
        match self {
            Self::Asked(_) => format!("{name} restarted"),
            Self::SignedIn => format!("Signed in: {name} restarted with the new login"),
            Self::LoginChoice => {
                format!("{name} restarted: its profile changed the login that it sends")
            }
        }
    }
}

/// What a task found before a restart.
pub(crate) struct RestartChecked {
    agent: AgentId,
    /// The process the task looked at.
    generation: u32,
    /// Whether the agent may hold a scheduled job, which Claude Code keeps in its process.
    holds_job: Result<bool, String>,
    /// The version of Claude Code the new process runs, `None` for another harness.
    version: Option<Result<HarnessVersion, String>>,
}

impl Hub {
    /// Checks the agent, then reads its raw log and Claude Code's version in a task, and goes on
    /// in [`Hub::restart_checked`].
    pub(super) fn restart(&self, id: AgentId, restart: Restart) {
        let (generation, since) = match self.can_restart(id, &restart) {
            Ok(process) => process,
            Err(error) => return restart.answer(Err(error)),
        };
        let claude = self
            .agent(id)
            .is_ok_and(|agent| agent.harness.kind() == HarnessKind::Claude)
            .then(|| self.installed_claude());
        let state_dir = self.config.state_dir.clone();
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let read = tokio::task::spawn_blocking(move || {
                scheduled_jobs::may_hold_scheduled_job(&state_dir, id, since)
            });
            let holds_job = match read.await {
                Ok(Ok(holds)) => Ok(holds),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let version = match claude {
                Some(claude) => Some(claude.version().await),
                None => None,
            };
            let checked = RestartChecked {
                agent: id,
                generation,
                holds_job,
                version,
            };
            let input = HubInput::RestartChecked { checked, restart };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::RestartChecked { restart, .. } = unsent.0
            {
                restart.answer(Err(errors::stopping()));
            }
        });
    }

    /// The generation of the agent's process and when it started, when a restart would cut
    /// nothing short.
    fn can_restart(&self, id: AgentId, restart: &Restart) -> Result<(u32, SystemTime), ErrorBody> {
        let agent = self.agent(id)?;
        let harness = agent.harness.kind();
        if harness == HarnessKind::Claude && self.claude_code.updates() {
            return Err(ErrorBody::new(
                ErrorCode::AgentRunning,
                "Claude Code updates: wait for the update to end".to_owned(),
            ));
        }
        if agent.starting || agent.moving.is_some() || agent.restarting.is_some() {
            return Err(errors::agent_working(id));
        }
        if agent.process.is_none() || !agent.record.running {
            return Err(errors::agent_exited(id));
        }
        let summary = agent.view.summary();
        let is_idle = match restart {
            Restart::Asked(_) | Restart::SignedIn => {
                summary.can_restart() && agent.queue.is_empty()
            }
            // The summary's status is late at a turn's end, and counts a refused login, which the
            // new process may not send.
            Restart::LoginChoice => summary.background_running == 0,
        };
        let rests = is_idle
            && !agent.view.is_busy()
            && !agent.view.has_unread_prompts()
            // The subagents of the other harnesses are no background tasks, which the summary
            // counts.
            && (harness == HarnessKind::Claude || !agent.view.has_running_subagents());
        if !rests {
            return Err(errors::agent_working(id));
        }
        Ok((
            agent.generation,
            agent.process_since.unwrap_or(SystemTime::UNIX_EPOCH),
        ))
    }

    /// Ends the agent's process, unless something came meanwhile. It starts again once it exited,
    /// in [`Hub::restart_exited`].
    pub(super) fn restart_checked(&mut self, checked: RestartChecked, restart: Restart) {
        let RestartChecked {
            agent: id,
            generation,
            holds_job,
            version,
        } = checked;
        if matches!(restart, Restart::LoginChoice) && !self.has_old_login(id, generation) {
            return;
        }
        let ready = self.can_restart(id, &restart).and_then(|(current, _)| {
            if current != generation {
                return Err(errors::agent_working(id));
            }
            // The new process could not start.
            if let Some(Err(error)) = &version {
                return Err(ErrorBody::new(ErrorCode::HarnessFailed, error.clone()));
            }
            match holds_job {
                Ok(false) => Ok(()),
                Ok(true) => Err(ErrorBody::new(
                    ErrorCode::AgentRunning,
                    "it may hold a scheduled job, which a restart would lose".to_owned(),
                )),
                Err(error) => Err(errors::internal(format!(
                    "cannot tell whether it holds a scheduled job: {error}"
                ))),
            }
        });
        if let Err(error) = ready {
            if matches!(restart, Restart::LoginChoice) {
                self.keeps_old_login(id, &error);
            }
            return restart.answer(Err(error));
        }
        if let Some(version) = version {
            self.claude_code_is(version);
        }
        self.begin_restart(id, restart);
    }

    /// Whether the process of this generation still runs, with a login its profile did not choose.
    fn has_old_login(&self, id: AgentId, generation: u32) -> bool {
        self.agents
            .get(&id)
            .is_some_and(|agent| agent.generation == generation && agent.old_login.is_some())
    }

    fn begin_restart(&mut self, id: AgentId, restart: Restart) {
        if let Some(agent) = self.agents.get_mut(&id)
            && let Some(process) = &agent.process
        {
            process.stop();
            agent.restarting = Some(restart);
        }
    }

    /// The profile changed which login its Claude Code sends to the model server. A process keeps
    /// the environment it started with, so each one starts again as soon as it rests.
    pub(super) fn login_choice_changed(&mut self, profile: ProfileId) {
        let now = Instant::now();
        let is_changed = |record: &AgentRecord| {
            record.profile == profile && HarnessKind::from(record.harness) == HarnessKind::Claude
        };
        // Of two choices, a second change is back to the one that the process started with.
        let changed = |old: Option<OldLogin>| match old {
            Some(_) => None,
            None => Some(OldLogin::new(now)),
        };
        let mut up_to_date = Vec::new();
        for (&id, agent) in &mut self.agents {
            if is_changed(&agent.record) && (agent.process.is_some() || agent.starting) {
                agent.old_login = changed(agent.old_login);
                if agent.old_login.is_none() && !agent.view.is_working() {
                    up_to_date.push(id);
                }
            }
        }
        for starting in self.new_agents.values_mut() {
            if is_changed(&starting.record) {
                starting.old_login = changed(starting.old_login);
            }
        }
        self.restart_with_old_login(now);
        for id in up_to_date {
            self.send_next_queued(id);
            self.publish(id);
        }
    }

    /// Called every second.
    pub(super) fn restart_with_old_login(&mut self, now: Instant) {
        let agents = self.agents.iter();
        let old: Vec<AgentId> = agents
            .filter(|(_, agent)| agent.old_login.is_some())
            .map(|(&id, _)| id)
            .collect();
        for id in old {
            self.restarts_for_login(id, now);
        }
    }

    /// Whether the agent has a login that its profile no longer chooses: its messages wait for the
    /// restart. The task that looks whether it can restart starts here, once it is due.
    pub(super) fn restarts_for_login(&mut self, id: AgentId, now: Instant) -> bool {
        let Some(agent) = self.agents.get_mut(&id) else {
            return false;
        };
        let Some(old) = agent.old_login else {
            return false;
        };
        // The server's answer counts for now alone, and the restart takes a while.
        if agent.model_gate == ModelGate::Open {
            agent.model_gate = ModelGate::Ask;
        }
        if old.checking || old.next_try > now {
            return true;
        }
        if self.can_restart(id, &Restart::LoginChoice).is_err() {
            self.tell_what_holds_restart(id);
            return true;
        }
        if let Some(agent) = self.agents.get_mut(&id) {
            agent.old_login = Some(OldLogin {
                next_try: now + OLD_LOGIN_RETRY,
                checking: true,
                ..old
            });
        }
        self.restart(id, Restart::LoginChoice);
        true
    }

    /// Says in the chat, once, what a message waits for that no turn holds.
    fn tell_what_holds_restart(&mut self, id: AgentId) {
        let updates = self.claude_code.updates();
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        let has_message = agent.queue.iter().any(|queued| queued.id.is_some());
        if agent.view.is_working() || !has_message {
            return;
        }
        let (why, words) = if updates {
            (
                WhyWaits::ClaudeCodeUpdates,
                "Claude Code updates. The restart comes after the update.",
            )
        } else if agent.view.summary().background_running > 0 {
            (
                WhyWaits::BackgroundTask,
                "a background task runs. The restart comes once it ends, or once you stop it.",
            )
        } else {
            return;
        };
        if let Some(old) = &mut agent.old_login
            && old.told != Some(why)
        {
            old.told = Some(why);
            agent
                .view
                .add_notice(format!("{WAITS_FOR_LOGIN}, and {words}"));
            self.publish(id);
        }
    }

    /// The agent cannot restart now, and its messages wait. One that works tries again as it rests.
    fn keeps_old_login(&mut self, id: AgentId, refused: &ErrorBody) {
        let works = self.can_restart(id, &Restart::LoginChoice).is_err();
        let Some(agent) = self.agents.get_mut(&id) else {
            return;
        };
        let Some(old) = &mut agent.old_login else {
            return;
        };
        old.checking = false;
        if works {
            old.next_try = Instant::now();
        } else if old.told != Some(WhyWaits::Refused(refused.code)) {
            old.told = Some(WhyWaits::Refused(refused.code));
            let reason = &refused.message;
            // A stopped agent could not start again.
            let what_helps = if refused.code == ErrorCode::HarnessFailed {
                "Yetack tries again every few minutes."
            } else {
                "Stop the agent and resume it to restart it now."
            };
            agent
                .view
                .add_notice(format!("{WAITS_FOR_LOGIN}, and {reason}. {what_helps}"));
        }
        self.publish(id);
    }

    /// Restarts the Codex agents among `agents`, whose profile signed in: a Codex that started
    /// without a login may not look for one again. One that works stays as it is.
    pub(super) fn restart_signed_in(&mut self, agents: &[AgentId]) {
        for &id in agents {
            let is_codex = self
                .agent(id)
                .is_ok_and(|agent| agent.harness.kind() == HarnessKind::Codex);
            if is_codex && self.can_restart(id, &Restart::SignedIn).is_ok() {
                self.begin_restart(id, Restart::SignedIn);
            }
        }
    }

    /// The process of an agent that restarts ended. A stop that came meanwhile leaves the agent
    /// stopped.
    pub(super) fn restart_exited(&mut self, id: AgentId, restart: Restart, notice: String) {
        let Some(agent) = self.agents.get_mut(&id) else {
            return restart.answer(Err(errors::agent_not_found(id)));
        };
        if !agent.record.running {
            agent.queue.clear();
            agent.view.process_exited(notice, state::now());
            self.publish(id);
            return restart.answer(Err(errors::agent_exited(id)));
        }
        let notice = restart.notice(agent.harness.kind());
        agent.view.process_restarts(notice, state::now());
        self.publish(id);
        self.start_process(id, InterruptedTurn::Leave, AfterStart::Restarted(restart));
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use cockpit_protocol::{
        AgentParams, AgentStatus, ClaudeCommandLine, ItemBody, ModelServerChoice,
        ModelServerSettings, ProfileChangeParams, Prompt, PromptDelivery, QueuedPromptParams,
        ReadyAddress, RenameParams, Request, ResponseResult, SignInWait, StartParams,
        SubagentStatus, Timestamp,
    };
    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::harness::Message;
    use crate::hub::{model_servers, start};
    use crate::process::ProcessEvent;
    use crate::store::{self, Direction, RawLog};
    use crate::test_script;
    use crate::transcript::TurnEnding;

    /// A hub whose `claude` has the version that the file `version` of `temp` names, and
    /// otherwise reads its stdin and says nothing. Its stdout stays open: closed, the daemon would
    /// take the process for one that ends.
    async fn hub_with_agent(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>, AgentId) {
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.join("state"));
        let version = temp.join("version");
        std::fs::write(&version, "9.9.8 (Claude Code)\n").unwrap();
        let claude = temp.join("claude");
        test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && exec cat '{}'\nwhile read -r line; do :; done\n",
                version.display()
            ),
        );
        hub.config.claude_program = claude;
        let params = StartParams {
            folder: temp.to_owned(),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        match hub.ask(&mut inputs, Request::AgentStart(params)).await {
            Ok(ResponseBody::AgentStarted { agent }) => (hub, inputs, agent),
            other => panic!("the agent did not start: {other:?}"),
        }
    }

    fn installs(temp: &Path, version: &str) {
        std::fs::write(temp.join("version"), format!("{version} (Claude Code)\n")).unwrap();
    }

    fn shown_version(hub: &Hub, agent: AgentId) -> Option<String> {
        let summary = hub.agents[&agent].view.summary();
        summary.harness_version.as_ref().map(ToString::to_string)
    }

    /// Asks for a restart, and hands the hub its inputs until the agent's process is told to end.
    async fn stopping(
        hub: &mut Hub,
        inputs: &mut mpsc::Receiver<HubInput>,
        agent: AgentId,
    ) -> oneshot::Receiver<ResponseResult> {
        let (reply, answered) = oneshot::channel();
        hub.restart(agent, Restart::Asked(reply));
        while hub.agents[&agent].restarting.is_none() {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            hub.handle(input);
        }
        answered
    }

    #[tokio::test]
    async fn an_idle_agent_starts_again_on_the_new_version() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        hub.ask(&mut inputs, Request::MachineHarnesses)
            .await
            .unwrap();
        let before = shown_version(&hub, agent);
        let active_at = hub.agents[&agent].view.summary().last_activity_at;
        installs(temp.path(), "9.9.9");
        hub.ask(&mut inputs, Request::MachineHarnesses)
            .await
            .unwrap();
        let running_still = shown_version(&hub, agent);
        let generation = hub.agents[&agent].generation;

        let answer = hub
            .ask(&mut inputs, Request::AgentRestart(AgentParams { agent }))
            .await;

        assert_eq!(answer, Ok(ResponseBody::Done));
        let restarted = &hub.agents[&agent];
        assert!(restarted.process.is_some() && restarted.record.running);
        assert_eq!(restarted.generation, generation + 1);
        assert_eq!(restarted.view.summary().status, AgentStatus::Idle);
        assert_eq!(restarted.view.summary().last_activity_at, active_at);
        assert_eq!(before.as_deref(), Some("9.9.8"));
        assert_eq!(running_still.as_deref(), Some("9.9.8"));
        assert_eq!(shown_version(&hub, agent).as_deref(), Some("9.9.9"));
    }

    /// The default profile picks a model server, which gets a made-up token in place of the login.
    fn picks_server(hub: &mut Hub) {
        let added = hub.add_model_server(ModelServerSettings {
            name: "Coder".to_owned(),
            start: ClaudeCommandLine::parse("true").unwrap().unwrap(),
            ready_address: ReadyAddress::parse("http://127.0.0.1:1/").unwrap(),
            stop: None,
            idle_minutes: None,
        });
        let Ok(ResponseBody::ModelServer(status)) = added else {
            panic!("the server is added: {added:?}");
        };
        let (reply, _answer) = oneshot::channel();
        hub.profiles_change(
            ProfileChangeParams {
                profile: ProfileId::DEFAULT,
                name: None,
                credentials: None,
                program: None,
                model_server: Some(ModelServerChoice::Server(status.server.id)),
                model_server_login: None,
            },
            reply,
        );
    }

    /// Hands the hub one input.
    async fn step(hub: &mut Hub, inputs: &mut mpsc::Receiver<HubInput>) {
        let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv()).await;
        hub.handle(input.expect("an input in time").expect("open inputs"));
    }

    /// Its environment holds the login or the made-up token of its start.
    #[tokio::test]
    async fn an_agent_starts_again_at_rest_once_its_profile_changes_the_login_it_sends() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let generation = hub.agents[&agent].generation;
        hub.agents.get_mut(&agent).unwrap().starting = true;

        picks_server(&mut hub);
        let while_starting = (
            hub.agents[&agent].old_login.is_some(),
            hub.can_restart(agent, &Restart::LoginChoice).is_ok(),
        );
        hub.agents.get_mut(&agent).unwrap().starting = false;
        hub.restart_with_old_login(Instant::now());
        while hub.agents[&agent].generation == generation {
            step(&mut hub, &mut inputs).await;
        }

        assert_eq!(while_starting, (true, false));
        assert!(hub.agents[&agent].old_login.is_none());
    }

    /// The user changes the login since the server refuses the one it gets. The agent needs the
    /// user until then, and its next message would be refused too.
    #[tokio::test]
    async fn an_agent_whose_server_refused_the_login_starts_again_with_the_other_one() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let generation = hub.agents[&agent].generation;
        let refused = TurnEnding {
            subagents: SubagentStatus::Done,
            error: None,
            not_signed_in: true,
            still_asked: Vec::new(),
            record: None,
        };
        let view = &mut hub.agents.get_mut(&agent).unwrap().view;
        view.end_turn(refused, Timestamp::from_unix_millis(1_000));
        hub.publish(agent);
        let before = hub.agents[&agent].view.summary().status;

        picks_server(&mut hub);
        while hub.agents[&agent].generation == generation {
            step(&mut hub, &mut inputs).await;
        }

        assert_eq!(before, AgentStatus::NeedsYou);
        let summary = hub.agents[&agent].view.summary();
        assert_eq!(summary.sign_in_wait, SignInWait::NotWaiting);
    }

    /// It is listed only once its `claude` runs, which has the environment of before.
    #[tokio::test]
    async fn a_new_agent_starts_again_when_the_login_changed_while_its_program_started() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, first) = hub_with_agent(temp.path()).await;
        hub.stop(first).unwrap();
        let params = StartParams {
            folder: temp.path().to_owned(),
            title: None,
            model: None,
            effort: None,
            mode: None,
            prompt: None,
            profile: ProfileId::DEFAULT,
        };
        let (reply, _answer) = oneshot::channel();
        hub.request(Request::AgentStart(params), reply);
        while hub.new_agents.is_empty() {
            step(&mut hub, &mut inputs).await;
        }
        let agent = *hub.new_agents.keys().next().unwrap();

        picks_server(&mut hub);
        while !hub.agents.contains_key(&agent) {
            step(&mut hub, &mut inputs).await;
        }
        hub.restart_with_old_login(Instant::now());
        while hub.agents[&agent].generation == start::FIRST_GENERATION {
            step(&mut hub, &mut inputs).await;
        }

        assert!(hub.agents[&agent].old_login.is_none());
    }

    /// What the agent's `claude` got as messages, each after the made-up token of its environment.
    fn got(temp: &Path) -> Vec<String> {
        let lines = std::fs::read_to_string(temp.join("got")).unwrap_or_default();
        let messages = lines.lines().filter(|line| line.contains("Hello"));
        messages
            .map(|line| line.split(' ').next().unwrap_or_default().to_owned())
            .collect()
    }

    /// An agent with a made-up token, whose message waits for a model that does not come.
    async fn hub_with_waiting_message(temp: &Path) -> (Hub, mpsc::Receiver<HubInput>, AgentId) {
        let (mut hub, mut inputs, agent) = hub_with_agent(temp).await;
        test_script::write_script(
            &hub.config.claude_program,
            &format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && exec cat '{0}/version'\nwhile read -r line; do printf '%s %s\\n' \"[$ANTHROPIC_AUTH_TOKEN]\" \"$line\" >> '{0}/got'; done\n",
                temp.display()
            ),
        );
        let generation = hub.agents[&agent].generation;
        picks_server(&mut hub);
        while hub.agents[&agent].generation == generation || hub.agents[&agent].process.is_none() {
            step(&mut hub, &mut inputs).await;
        }
        let hello = Prompt {
            text: "Hello".to_owned(),
            images: Vec::new(),
        };
        hub.prompt(agent, hello, PromptDelivery::Queue).unwrap();
        (hub, inputs, agent)
    }

    fn drops_server(hub: &mut Hub) {
        let (reply, _answer) = oneshot::channel();
        hub.profiles_change(
            ProfileChangeParams {
                profile: ProfileId::DEFAULT,
                name: None,
                credentials: None,
                program: None,
                model_server: Some(ModelServerChoice::None),
                model_server_login: None,
            },
            reply,
        );
    }

    async fn until_got(hub: &mut Hub, inputs: &mut mpsc::Receiver<HubInput>, temp: &Path) {
        let gets_it = async {
            while got(temp).is_empty() {
                tokio::select! {
                    input = inputs.recv() => hub.handle(input.expect("open inputs")),
                    () = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), gets_it)
            .await
            .expect("claude gets the message in time");
    }

    /// The process that runs has the login of before.
    #[tokio::test]
    async fn a_message_that_waits_goes_with_the_login_its_profile_chose_meanwhile() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;

        drops_server(&mut hub);
        until_got(&mut hub, &mut inputs, temp.path()).await;

        assert_eq!(got(temp.path()), ["[]"]);
        assert!(hub.agents[&agent].queue.is_empty());
    }

    /// The notices of the agent's chat that tell of messages that wait.
    fn told(hub: &Hub, agent: AgentId) -> Vec<String> {
        let items = hub.agents[&agent].view.items();
        let notices = items.iter().filter_map(|item| match &item.body {
            ItemBody::Notice { text, .. } => Some(text.clone()),
            _ => None,
        });
        notices
            .filter(|text| text.starts_with(WAITS_FOR_LOGIN))
            .collect()
    }

    #[tokio::test]
    async fn a_message_of_an_agent_that_cannot_restart_waits_and_the_chat_says_why() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        let version = temp.path().join("version");
        std::fs::remove_file(&version).unwrap();

        drops_server(&mut hub);
        for tries in 1..=2 {
            let checked = check_ended(&mut hub, &mut inputs).await;
            hub.handle(checked);
            hub.restart_with_old_login(Instant::now() + OLD_LOGIN_RETRY * tries);
        }
        let while_refused = (got(temp.path()), told(&hub, agent).len());
        let checked = check_ended(&mut hub, &mut inputs).await;
        hub.handle(checked);
        installs(temp.path(), "9.9.9");
        hub.restart_with_old_login(Instant::now() + OLD_LOGIN_RETRY * 3);
        until_got(&mut hub, &mut inputs, temp.path()).await;

        assert_eq!(while_refused, (Vec::new(), 1));
        assert_eq!(got(temp.path()), ["[]"]);
    }

    /// Claude creates a scheduled job, as the agent's raw log tells it.
    fn create_job(hub: &Hub, agent: AgentId) {
        let mut log = RawLog::open(&store::raw_log_path(&hub.config.state_dir, agent)).unwrap();
        log.append(
            state::now(),
            Direction::FromClaude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_made_up","name":"CronCreate","input":{}}]}}"#,
        );
    }

    /// The user can have two reasons to deal with, one after the other. A stop of the agent does not
    /// help while Claude Code does not run.
    #[tokio::test]
    async fn the_chat_says_each_reason_that_refuses_the_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        std::fs::remove_file(temp.path().join("version")).unwrap();

        drops_server(&mut hub);
        let checked = check_ended(&mut hub, &mut inputs).await;
        hub.handle(checked);
        installs(temp.path(), "9.9.9");
        create_job(&hub, agent);
        hub.restart_with_old_login(Instant::now() + OLD_LOGIN_RETRY);
        let checked = check_ended(&mut hub, &mut inputs).await;
        hub.handle(checked);

        let told = told(&hub, agent);
        let [not_running, job] = &told[..] else {
            panic!("expected two notices: {told:?}");
        };
        assert!(not_running.contains("claude --version"), "{not_running}");
        assert!(!not_running.contains("Stop the agent"), "{not_running}");
        assert!(job.contains("scheduled job"), "{job}");
        assert!(job.contains("Stop the agent"), "{job}");
    }

    /// A subagent in the background asks the user whether it may run a command, with no turn.
    fn asks_between_turns(hub: &mut Hub, agent: AgentId) {
        says(hub, agent, &background_task("task_started"));
        says(
            hub,
            agent,
            &json!({
                "type": "control_request", "request_id": "r-1",
                "request": {
                    "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t-1",
                    "input": {"command": "ls"}
                }
            }),
        );
        let view = &hub.agents[&agent].view;
        assert!(view.waits_for_user() && !view.is_working());
    }

    /// Claude Code starts a turn with whatever it gets then.
    #[tokio::test]
    async fn a_message_waits_for_the_restart_while_a_background_subagent_asks_the_user() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_waiting_message(temp.path()).await;
        let message = waiting_message(&hub, agent);
        hub.cancel_queued(message).unwrap();
        asks_between_turns(&mut hub, agent);
        drops_server(&mut hub);

        hub.prompt(agent, hello(), PromptDelivery::Steer).unwrap();
        let steered = hub.agents[&agent].queue.len();
        let second = Prompt {
            text: "Hello again".to_owned(),
            images: Vec::new(),
        };
        hub.prompt(agent, second, PromptDelivery::Queue).unwrap();
        let message = waiting_message(&hub, agent);
        let sent_now = hub.send_queued(message);

        assert_eq!(steered, 1);
        assert_eq!(sent_now, Ok(ResponseBody::Done));
        assert_eq!(hub.agents[&agent].queue.len(), 2);
        let told = told(&hub, agent);
        assert!(matches!(&told[..], [text] if text.contains("a background task runs")));
    }

    #[tokio::test]
    async fn the_chat_says_what_a_message_waits_for_once_per_reason_and_nothing_without_one() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_waiting_message(temp.path()).await;
        let message = waiting_message(&hub, agent);
        hub.cancel_queued(message).unwrap();
        says(&mut hub, agent, &background_task("task_started"));

        drops_server(&mut hub);
        hub.restart_with_old_login(Instant::now());
        let without_message = told(&hub, agent).len();
        hub.prompt(agent, hello(), PromptDelivery::Queue).unwrap();
        hub.restart_with_old_login(Instant::now());
        let with_message = told(&hub, agent).len();
        hub.claude_code.set_updates_for_tests(true);
        for _ in 0..2 {
            hub.restart_with_old_login(Instant::now());
        }

        assert_eq!((without_message, with_message), (0, 1));
        let told = told(&hub, agent);
        assert!(
            matches!(&told[..], [_, text] if text.contains("Claude Code updates")),
            "{told:?}"
        );
    }

    #[tokio::test]
    async fn a_choice_taken_back_sends_the_message_while_a_background_subagent_asks_the_user() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_agent(temp.path()).await;
        asks_between_turns(&mut hub, agent);
        picks_server(&mut hub);
        hub.prompt(agent, hello(), PromptDelivery::Queue).unwrap();
        let waited = hub.agents[&agent].queue.len();

        drops_server(&mut hub);

        assert_eq!((waited, hub.agents[&agent].queue.len()), (1, 0));
    }

    /// What Claude Code says as a background task starts or ends.
    fn background_task(subtype: &str) -> Value {
        json!({
            "type": "system", "subtype": subtype, "task_id": "b1",
            "description": "Serve the docs", "status": "completed", "is_backgrounded": true,
            "uuid": "u-1", "session_id": "s-1"
        })
    }

    /// A restart would end the task.
    #[tokio::test]
    async fn a_message_waits_for_the_background_task_that_holds_the_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        says(&mut hub, agent, &background_task("task_started"));
        let runs = hub.agents[&agent].view.summary().background_running;

        drops_server(&mut hub);
        hub.restart_with_old_login(Instant::now());
        let while_it_runs = (got(temp.path()), told(&hub, agent));
        says(&mut hub, agent, &background_task("task_notification"));
        hub.restart_with_old_login(Instant::now());
        until_got(&mut hub, &mut inputs, temp.path()).await;

        assert_eq!(runs, 1);
        assert!(while_it_runs.0.is_empty());
        assert!(matches!(&while_it_runs.1[..], [text] if text.contains("a background task runs")));
        assert_eq!(got(temp.path()), ["[]"]);
    }

    #[tokio::test]
    async fn a_message_waits_for_the_update_of_claude_code_that_holds_the_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        hub.claude_code.set_updates_for_tests(true);

        drops_server(&mut hub);
        hub.restart_with_old_login(Instant::now());
        let while_it_updates = (got(temp.path()), told(&hub, agent));
        hub.claude_code.set_updates_for_tests(false);
        hub.restart_with_old_login(Instant::now());
        until_got(&mut hub, &mut inputs, temp.path()).await;

        assert!(while_it_updates.0.is_empty());
        assert!(matches!(&while_it_updates.1[..], [text] if text.contains("Claude Code updates")));
        assert_eq!(got(temp.path()), ["[]"]);
    }

    /// Hands the hub its inputs until a check of a restart ends, which it returns.
    async fn check_ended(hub: &mut Hub, inputs: &mut mpsc::Receiver<HubInput>) -> HubInput {
        loop {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv()).await;
            let input = input.expect("an input in time").expect("open inputs");
            if matches!(input, HubInput::RestartChecked { .. }) {
                return input;
            }
            hub.handle(input);
        }
    }

    fn says(hub: &mut Hub, agent: AgentId, line: &Value) {
        hub.handle(HubInput::Process {
            agent,
            generation: hub.agents[&agent].generation,
            event: ProcessEvent::Message(Message::claude(&line.to_string())),
        });
    }

    fn hello() -> Prompt {
        Prompt {
            text: "Hello".to_owned(),
            images: Vec::new(),
        }
    }

    fn waiting_message(hub: &Hub, agent: AgentId) -> QueuedPromptParams {
        let prompt = hub.agents[&agent].view.details().waiting_prompts[0].id;
        QueuedPromptParams { agent, prompt }
    }

    /// `agent.send_queued` writes to the process at once in a turn.
    #[tokio::test]
    async fn a_message_the_user_sends_now_still_waits_for_the_new_process() {
        for while_it_ends in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
            drops_server(&mut hub);
            while while_it_ends && hub.agents[&agent].restarting.is_none() {
                step(&mut hub, &mut inputs).await;
            }

            let message = waiting_message(&hub, agent);
            let sent = hub.send_queued(message);
            until_got(&mut hub, &mut inputs, temp.path()).await;

            assert_eq!(sent, Ok(ResponseBody::Done));
            assert_eq!(got(temp.path()), ["[]"], "while it ends: {while_it_ends}");
        }
    }

    /// The turn's end sends it before the agent's summary shows the end. A turn that the server
    /// refused leaves the agent waiting for a sign-in. "Send now" changes nothing.
    #[tokio::test]
    async fn a_message_sent_during_a_turn_goes_to_the_new_process() {
        let cases = [
            (false, PromptDelivery::Queue),
            (true, PromptDelivery::Queue),
            (false, PromptDelivery::Steer),
        ];
        for (refused, delivery) in cases {
            let temp = tempfile::tempdir().unwrap();
            let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
            let message = waiting_message(&hub, agent);
            hub.cancel_queued(message).unwrap();
            let view = &mut hub.agents.get_mut(&agent).unwrap().view;
            view.note_work(state::now());
            hub.publish(agent);
            drops_server(&mut hub);
            hub.prompt(agent, hello(), delivery).unwrap();
            let message = waiting_message(&hub, agent);
            hub.send_queued(message).unwrap();

            if refused {
                says(
                    &mut hub,
                    agent,
                    &json!({
                        "type": "assistant", "error": "authentication_failed",
                        "message": {"model": "<synthetic>", "content": []}
                    }),
                );
            }
            says(
                &mut hub,
                agent,
                &json!({
                    "type": "result", "subtype": "success", "is_error": refused, "num_turns": 1
                }),
            );
            until_got(&mut hub, &mut inputs, temp.path()).await;

            assert_eq!(got(temp.path()), ["[]"], "refused: {refused}, {delivery:?}");
        }
    }

    #[tokio::test]
    async fn a_message_sent_while_a_stopped_agent_starts_goes_with_the_login_chosen_meanwhile() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        hub.stop(agent).unwrap();
        while hub.agents[&agent].process.is_some() {
            step(&mut hub, &mut inputs).await;
        }
        let (reply, _answer) = oneshot::channel();
        hub.resume(agent, ResponseBody::Done, reply);

        drops_server(&mut hub);
        hub.prompt(agent, hello(), PromptDelivery::Queue).unwrap();
        until_got(&mut hub, &mut inputs, temp.path()).await;

        assert_eq!(got(temp.path()), ["[]"]);
        assert!(hub.agents[&agent].record.running);
    }

    /// The text of the message that the transcript shows as not sent at its end.
    fn unsent(hub: &Hub, agent: AgentId) -> Option<String> {
        let view = &hub.agents[&agent].view;
        assert!(view.details().waiting_prompts.is_empty());
        match view.items().last().map(|item| item.body.clone()) {
            Some(ItemBody::Notice { text, detail, .. }) if text == "Message not sent" => detail,
            other => panic!("expected a message not sent: {other:?}"),
        }
    }

    /// The process that ends reads nothing any more.
    #[tokio::test]
    async fn a_message_whose_agent_stops_during_the_check_or_the_restart_shows_as_not_sent() {
        for while_it_ends in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
            drops_server(&mut hub);
            let checked = check_ended(&mut hub, &mut inputs).await;

            if while_it_ends {
                hub.handle(checked);
                hub.stop(agent).unwrap();
            } else {
                hub.stop(agent).unwrap();
                hub.handle(checked);
            }
            while hub.agents[&agent].process.is_some() {
                step(&mut hub, &mut inputs).await;
            }

            assert_eq!(unsent(&hub, agent).as_deref(), Some("Hello"));
            assert!(hub.agents[&agent].queue.is_empty());
        }
    }

    #[tokio::test]
    async fn a_message_whose_new_process_does_not_start_shows_as_not_sent() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        drops_server(&mut hub);
        let checked = check_ended(&mut hub, &mut inputs).await;
        std::fs::remove_file(&hub.config.claude_program).unwrap();

        hub.handle(checked);
        while hub.agents[&agent].process.is_some() || hub.agents[&agent].starting {
            step(&mut hub, &mut inputs).await;
        }

        assert_eq!(unsent(&hub, agent).as_deref(), Some("Hello"));
        assert!(hub.agents[&agent].queue.is_empty());
    }

    /// The process has the environment that the profile chose again.
    #[tokio::test]
    async fn an_agent_whose_profile_takes_its_choice_back_keeps_its_process() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        picks_server(&mut hub);
        hub.prompt(agent, hello(), PromptDelivery::Queue).unwrap();
        let waited = hub.agents[&agent].queue.len();

        drops_server(&mut hub);
        let sent = hub.agents[&agent].queue.is_empty();
        let checked = check_ended(&mut hub, &mut inputs).await;
        hub.handle(checked);

        let kept = &hub.agents[&agent];
        assert_eq!((waited, sent), (1, true));
        assert!(kept.old_login.is_none() && kept.restarting.is_none());
    }

    /// `claude --version` can take longer than a stop and a resume.
    #[tokio::test]
    async fn a_check_of_the_process_before_says_nothing_of_the_one_that_runs() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        picks_server(&mut hub);
        let late = check_ended(&mut hub, &mut inputs).await;
        hub.stop(agent).unwrap();
        while hub.agents[&agent].process.is_some() {
            step(&mut hub, &mut inputs).await;
        }
        let resume = Request::AgentResume(AgentParams { agent });
        hub.ask(&mut inputs, resume).await.unwrap();
        drops_server(&mut hub);

        hub.handle(late);

        let old = hub.agents[&agent].old_login.unwrap();
        assert!(old.checking && old.told.is_none(), "{old:?}");
    }

    /// A move or a copy to another machine ends the process, and what waits with it.
    #[tokio::test]
    async fn an_agent_whose_message_waits_for_the_check_does_not_leave() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_waiting_message(temp.path()).await;

        drops_server(&mut hub);

        let waiting = &hub.agents[&agent];
        assert!(!model_servers::awaits_model(waiting));
        assert!(model_servers::holds_messages(waiting));
    }

    /// The server can end during the check.
    #[tokio::test]
    async fn the_model_is_asked_again_after_a_check() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, _inputs, agent) = hub_with_waiting_message(temp.path()).await;
        let waiting = hub.agents.get_mut(&agent).unwrap();
        waiting.model_gate = ModelGate::Open;
        waiting.old_login = Some(OldLogin::new(Instant::now()));

        hub.send_next_queued(agent);

        let waiting = &hub.agents[&agent];
        assert!(waiting.old_login.unwrap().checking);
        assert_eq!(waiting.model_gate, ModelGate::Ask);
    }

    /// The new process gets it.
    #[tokio::test]
    async fn a_name_that_waits_does_not_go_to_a_process_that_ends() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_waiting_message(temp.path()).await;
        let title = "Checkout".to_owned();
        hub.rename(RenameParams { agent, title }).unwrap();
        drops_server(&mut hub);
        while hub.agents[&agent].restarting.is_none() {
            step(&mut hub, &mut inputs).await;
        }

        let message = waiting_message(&hub, agent);
        hub.cancel_queued(message).unwrap();

        assert_eq!(hub.agents[&agent].queue.len(), 1);
    }

    /// `claude --version` fails for a moment, as while something else installs Claude Code.
    #[tokio::test]
    async fn an_agent_that_could_not_restart_for_its_login_tries_again() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let generation = hub.agents[&agent].generation;
        std::fs::remove_file(temp.path().join("version")).unwrap();
        picks_server(&mut hub);
        loop {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv()).await;
            let input = input.expect("an input in time").expect("open inputs");
            let checked = matches!(input, HubInput::RestartChecked { .. });
            hub.handle(input);
            if checked {
                break;
            }
        }
        let refused = hub.agents[&agent].restarting.is_none();

        installs(temp.path(), "9.9.9");
        hub.restart_with_old_login(Instant::now() + OLD_LOGIN_RETRY);
        while hub.agents[&agent].generation == generation {
            step(&mut hub, &mut inputs).await;
        }

        assert!(refused);
    }

    /// The hub looks every second, and `claude --version` can take longer.
    #[tokio::test]
    async fn one_check_at_a_time_looks_whether_an_agent_can_restart_for_its_login() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let generation = hub.agents[&agent].generation;
        let runs = temp.path().join("runs");
        test_script::write_script(
            &hub.config.claude_program,
            &format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && echo run >> '{}' && echo '9.9.8 (Claude Code)' && exit\nwhile read -r line; do :; done\n",
                runs.display()
            ),
        );

        picks_server(&mut hub);
        for _ in 0..3 {
            hub.restart_with_old_login(Instant::now());
        }
        while hub.agents[&agent].generation == generation {
            step(&mut hub, &mut inputs).await;
        }

        let checks = std::fs::read_to_string(&runs).unwrap();
        assert_eq!(checks.lines().count(), 1);
    }

    #[tokio::test]
    async fn a_restart_goes_on_when_its_client_leaves() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;

        drop(stopping(&mut hub, &mut inputs, agent).await);
        while hub.agents[&agent].restarting.is_some() || hub.agents[&agent].process.is_none() {
            let input = tokio::time::timeout(Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            hub.handle(input);
        }

        assert!(hub.agents[&agent].record.running);
    }

    /// What a restart would cut short refuses it, and the agent runs on.
    #[tokio::test]
    async fn an_agent_with_something_to_lose_does_not_restart() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        let restart = || Request::AgentRestart(AgentParams { agent });

        create_job(&hub, agent);
        let holds_job = hub.ask(&mut inputs, restart()).await.unwrap_err();
        hub.claude_code_is(Ok(HarnessVersion::new("9.9.8".to_owned())));
        let prompt = Prompt {
            text: "slow".to_owned(),
            images: Vec::new(),
        };
        hub.prompt(agent, prompt, PromptDelivery::Queue).unwrap();
        let works = hub.ask(&mut inputs, restart()).await.unwrap_err();

        assert_eq!(holds_job.code, ErrorCode::AgentRunning);
        assert_eq!(
            holds_job.message,
            "it may hold a scheduled job, which a restart would lose"
        );
        assert_eq!(works.code, ErrorCode::AgentRunning);
        let kept = &hub.agents[&agent];
        assert!(kept.process.is_some() && kept.restarting.is_none());
        assert_eq!(kept.generation, crate::hub::start::FIRST_GENERATION);
    }

    /// The agent would stop for nothing: its new process could not start.
    #[tokio::test]
    async fn an_agent_does_not_restart_while_claude_does_not_run() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;
        std::fs::remove_file(temp.path().join("version")).unwrap();

        let refused = hub
            .ask(&mut inputs, Request::AgentRestart(AgentParams { agent }))
            .await
            .unwrap_err();

        assert_eq!(refused.code, ErrorCode::HarnessFailed);
        assert!(hub.agents[&agent].restarting.is_none());
        assert_eq!(hub.agents[&agent].view.summary().status, AgentStatus::Idle);
    }

    #[tokio::test]
    async fn a_stop_or_a_close_during_a_restart_wins_and_a_prompt_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs, agent) = hub_with_agent(temp.path()).await;

        let answered = stopping(&mut hub, &mut inputs, agent).await;
        let prompt = Prompt {
            text: "hello".to_owned(),
            images: Vec::new(),
        };
        let refused = hub.prompt(agent, prompt, PromptDelivery::Queue);
        hub.stop(agent).unwrap();
        let stopped = hub.await_answer(&mut inputs, answered).await;
        let exited = hub.agents[&agent].view.summary().status;
        hub.ask(&mut inputs, Request::AgentResume(AgentParams { agent }))
            .await
            .unwrap();
        let answered = stopping(&mut hub, &mut inputs, agent).await;
        hub.close(agent).unwrap();
        let closed = hub.await_answer(&mut inputs, answered).await;

        assert_eq!(refused.unwrap_err().code, ErrorCode::AgentRunning);
        assert_eq!(stopped.unwrap_err().code, ErrorCode::AgentExited);
        assert_eq!(exited, AgentStatus::Exited);
        assert_eq!(closed.unwrap_err().code, ErrorCode::NotFound);
    }
}
