//! An idle agent's process ends and starts again on the same session: at `agent.restart`, as after
//! an update of Claude Code, and once a Codex agent's profile signed in. The daemon does both, so
//! that no agent stays stopped when the client leaves in between.

use std::time::SystemTime;

use cockpit_protocol::{AgentId, ErrorBody, ErrorCode, HarnessVersion, ResponseBody};

use crate::harness::HarnessKind;
use crate::harness::claude::InterruptedTurn;
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::{HubInput, Reply};
use crate::hub::start::AfterStart;
use crate::hub::state::{self, Hub};
use crate::scheduled_jobs;

/// A restart under way, by what asked for it.
pub(crate) enum Restart {
    /// `agent.restart`.
    Asked(Reply),
    /// The agent's profile signed in, and its process may have read the login before.
    SignedIn,
}

impl Restart {
    /// Answers the request that waits, if any.
    pub(super) fn answer(self, result: Result<ResponseBody, ErrorBody>) {
        match self {
            Self::Asked(reply) => respond(reply, result),
            Self::SignedIn => {}
        }
    }

    fn notice(&self, harness: HarnessKind) -> String {
        let name = harness.name();
        match self {
            Self::Asked(_) => format!("{name} restarted"),
            Self::SignedIn => format!("Signed in: {name} restarted with the new login"),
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
    pub(super) fn restart(&self, id: AgentId, reply: Reply) {
        let (generation, since) = match self.can_restart(id) {
            Ok(process) => process,
            Err(error) => return respond(reply, Err(error)),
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
            let input = HubInput::RestartChecked { checked, reply };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::RestartChecked { reply, .. } = unsent.0
            {
                respond(reply, Err(errors::stopping()));
            }
        });
    }

    /// The generation of the agent's process and when it started, when a restart would cut
    /// nothing short.
    fn can_restart(&self, id: AgentId) -> Result<(u32, SystemTime), ErrorBody> {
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
        let rests = agent.view.summary().can_restart()
            && !agent.view.is_busy()
            && agent.queue.is_empty()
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
    pub(super) fn restart_checked(&mut self, checked: RestartChecked, reply: Reply) {
        let RestartChecked {
            agent: id,
            generation,
            holds_job,
            version,
        } = checked;
        let ready = self.can_restart(id).and_then(|(current, _)| {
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
            return respond(reply, Err(error));
        }
        if let Some(version) = version {
            self.claude_code_is(version);
        }
        self.begin_restart(id, Restart::Asked(reply));
    }

    fn begin_restart(&mut self, id: AgentId, restart: Restart) {
        if let Some(agent) = self.agents.get_mut(&id)
            && let Some(process) = &agent.process
        {
            process.stop();
            agent.restarting = Some(restart);
        }
    }

    /// Restarts the Codex agents among `agents`, whose profile signed in: a Codex that started
    /// without a login may not look for one again. One that works stays as it is.
    pub(super) fn restart_signed_in(&mut self, agents: &[AgentId]) {
        for &id in agents {
            let is_codex = self
                .agent(id)
                .is_ok_and(|agent| agent.harness.kind() == HarnessKind::Codex);
            if is_codex && self.can_restart(id).is_ok() {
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
        AgentParams, AgentStatus, ProfileId, Prompt, PromptDelivery, Request, ResponseBody,
        ResponseResult, StartParams,
    };
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::store::Direction;
    use crate::test_script;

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
        hub.restart(agent, reply);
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

        let mut log =
            crate::store::RawLog::open(&crate::store::raw_log_path(&hub.config.state_dir, agent))
                .unwrap();
        log.append(
            state::now(),
            Direction::FromClaude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_made_up","name":"CronCreate","input":{}}]}}"#,
        );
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
