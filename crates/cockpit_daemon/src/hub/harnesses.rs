//! `machine.harnesses` and `machine.update_harness`: the version of each harness on the machine,
//! and its update. A task runs `claude --version` and `claude update`, so the hub never waits on
//! them, and an update goes on when the client that asked for it leaves.

use cockpit_protocol::{
    ErrorBody, ErrorCode, HarnessInstall, HarnessKind, HarnessParams, HarnessUpdate,
    HarnessVersion, MachineHarness, ResponseBody, ServerMessage,
};

use crate::harness::HarnessKind as AgentHarness;
use crate::harness::claude::install::Installed;
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::Hub;
use crate::profiles::ClaudeEnv;
use crate::store::DaemonSettings;

/// What the daemon knows of the Claude Code on its machine.
#[derive(Debug, Default)]
pub(super) struct ClaudeCodeStatus {
    /// What the last `claude --version` gave.
    install: Option<HarnessInstall>,
    update: HarnessUpdate,
    /// The version the last update left. Another one means that something else installed it since,
    /// and the update's result says nothing of it.
    left: Option<HarnessVersion>,
}

impl ClaudeCodeStatus {
    /// Whether an update runs.
    pub(super) fn updates(&self) -> bool {
        self.update == HarnessUpdate::Running
    }

    #[cfg(all(test, unix))]
    pub(super) fn set_updates_for_tests(&mut self, updates: bool) {
        self.update = if updates {
            HarnessUpdate::Running
        } else {
            HarnessUpdate::NotRun
        };
    }

    pub(super) fn version(&self) -> Option<&HarnessVersion> {
        self.install.as_ref().and_then(HarnessInstall::version)
    }

    /// Takes the version `claude` gave. `kept` is the one an update of an earlier daemon left as
    /// it was.
    fn read(&mut self, version: Result<HarnessVersion, String>, kept: Option<&HarnessVersion>) {
        self.install = Some(match version {
            Ok(version) => HarnessInstall::Installed { version },
            Err(error) => HarnessInstall::Unknown { error },
        });
        if self.left.as_ref() != self.version() {
            self.update = HarnessUpdate::NotRun;
        }
        if self.update == HarnessUpdate::NotRun && kept.is_some() && kept == self.version() {
            self.update = HarnessUpdate::Unchanged {
                output: String::new(),
            };
            self.left = kept.cloned();
        }
    }

    /// Takes how `claude update` ended, and the version after it. An update that failed as it
    /// ended, once the new version was in place, installed it all the same.
    fn updated(&mut self, ran: Result<String, String>, version: Result<HarnessVersion, String>) {
        let before = self.version().cloned();
        let changed = version
            .as_ref()
            .is_ok_and(|now| before.as_ref() != Some(now));
        self.update = match (ran, &version) {
            _ if changed => HarnessUpdate::Updated,
            (Err(error), _) => HarnessUpdate::Failed { error },
            (Ok(_), Err(error)) => HarnessUpdate::Failed {
                error: error.clone(),
            },
            (Ok(output), Ok(_)) => HarnessUpdate::Unchanged { output },
        };
        self.left = version.as_ref().ok().cloned();
        self.install = Some(match version {
            Ok(version) => HarnessInstall::Installed { version },
            Err(error) => HarnessInstall::Unknown { error },
        });
    }
}

/// What waits for the version a task reads.
pub(crate) enum AfterVersion {
    /// `machine.harnesses`.
    List(Reply),
    /// `machine.update_harness`: the update starts from it.
    Update(Reply),
}

impl AfterVersion {
    fn stopping(self) {
        let (Self::List(reply) | Self::Update(reply)) = self;
        respond(reply, Err(errors::stopping()));
    }
}

impl Hub {
    /// The `claude` the next agent of the default profile would run.
    pub(super) fn installed_claude(&self) -> Installed {
        let default_profile = self
            .settings
            .profiles
            .default_profile(&self.config.claude_config_dir);
        Installed {
            launcher: self.claude_launcher(),
            env: ClaudeEnv::new(&default_profile),
            home: self.home.clone(),
        }
    }

    /// While an update runs, `claude` may be missing for a moment: the answer keeps the version
    /// from before it.
    pub(super) fn list_harnesses(&self, reply: Reply) {
        if self.claude_code.updates() {
            let harnesses = self.harnesses();
            return respond(reply, Ok(ResponseBody::Harnesses { harnesses }));
        }
        self.read_version(AfterVersion::List(reply));
    }

    pub(super) fn update_harness(&self, params: HarnessParams, reply: Reply) {
        match params.harness {
            HarnessKind::ClaudeCode if self.claude_code.updates() => {
                respond(reply, Ok(ResponseBody::Done));
            }
            HarnessKind::ClaudeCode => self.read_version(AfterVersion::Update(reply)),
            HarnessKind::Codex => respond(
                reply,
                Err(ErrorBody::new(
                    ErrorCode::Unsupported,
                    "the daemon does not update Codex yet".to_owned(),
                )),
            ),
            HarnessKind::Acp => respond(
                reply,
                Err(ErrorBody::new(
                    ErrorCode::Unsupported,
                    "the daemon does not update the programs of ACP profiles".to_owned(),
                )),
            ),
        }
    }

    fn read_version(&self, then: AfterVersion) {
        let claude = self.installed_claude();
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let version = claude.version().await;
            let input = HubInput::VersionRead { version, then };
            if let Err(unsent) = inputs.send(input).await
                && let HubInput::VersionRead { then, .. } = unsent.0
            {
                then.stopping();
            }
        });
    }

    pub(super) fn version_read(
        &mut self,
        version: Result<HarnessVersion, String>,
        then: AfterVersion,
    ) {
        // An update that started meanwhile compares with the version it started from.
        if !self.claude_code.updates() {
            self.claude_code_is(version);
        }
        match then {
            AfterVersion::List(reply) => {
                let harnesses = self.harnesses();
                respond(reply, Ok(ResponseBody::Harnesses { harnesses }));
            }
            AfterVersion::Update(reply) => self.start_update(reply),
        }
    }

    /// Takes the version `claude` gives now. The agents whose process has not said its own yet run
    /// it.
    pub(super) fn claude_code_is(&mut self, version: Result<HarnessVersion, String>) {
        let kept = self.settings.claude_code_kept.as_ref();
        self.claude_code.read(version, kept);
        let Some(version) = self.claude_code.version().cloned() else {
            return;
        };
        let running: Vec<_> = self
            .agents
            .iter()
            .filter(|(_, agent)| {
                agent.process.is_some() && agent.harness.kind() == AgentHarness::Claude
            })
            .map(|(id, _)| *id)
            .collect();
        for id in running {
            if let Some(agent) = self.agents.get_mut(&id) {
                agent.view.assume_harness_version(&version);
            }
            self.publish(id);
        }
    }

    fn start_update(&mut self, reply: Reply) {
        if self.claude_code.updates() {
            return respond(reply, Ok(ResponseBody::Done));
        }
        if let Some(HarnessInstall::Unknown { error }) = &self.claude_code.install {
            let error = ErrorBody::new(ErrorCode::HarnessFailed, error.clone());
            return respond(reply, Err(error));
        }
        self.claude_code.update = HarnessUpdate::Running;
        let claude = self.installed_claude();
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let ran = claude.update().await;
            let version = claude.version().await;
            // The hub may have stopped meanwhile.
            let _ = inputs.send(HubInput::HarnessUpdated { ran, version }).await;
        });
        self.tell_harnesses();
        respond(reply, Ok(ResponseBody::Done));
    }

    pub(super) fn harness_updated(
        &mut self,
        ran: Result<String, String>,
        version: Result<HarnessVersion, String>,
    ) {
        self.claude_code.updated(ran, version);
        let status = &self.claude_code;
        match &status.update {
            HarnessUpdate::Failed { error } => {
                tracing::warn!(error, "the update of Claude Code failed");
            }
            HarnessUpdate::Unchanged { output } => {
                tracing::info!(output, "the update left Claude Code as it was");
            }
            HarnessUpdate::Updated | HarnessUpdate::NotRun | HarnessUpdate::Running => {
                tracing::info!(version = ?status.version(), "Claude Code was updated");
            }
        }
        let kept = match status.update {
            HarnessUpdate::Unchanged { .. } => status.version().cloned(),
            HarnessUpdate::Failed { .. } => self.settings.claude_code_kept.clone(),
            HarnessUpdate::Updated | HarnessUpdate::NotRun | HarnessUpdate::Running => None,
        };
        self.keep_version(kept);
        self.tell_harnesses();
    }

    /// Remembers the version an update left as it was, so that a restarted daemon still says so.
    fn keep_version(&mut self, kept: Option<HarnessVersion>) {
        if self.settings.claude_code_kept == kept {
            return;
        }
        let updated = DaemonSettings {
            claude_code_kept: kept,
            ..self.settings.clone()
        };
        if let Err(error) = updated.save(&self.state.settings_file()) {
            tracing::error!(error = %errors::chain(&error), "cannot save the settings");
        }
        self.settings = updated;
    }

    fn harnesses(&self) -> Vec<MachineHarness> {
        let install = self
            .claude_code
            .install
            .clone()
            .unwrap_or_else(|| HarnessInstall::Unknown {
                error: "its version is not read yet".to_owned(),
            });
        vec![MachineHarness {
            kind: HarnessKind::ClaudeCode,
            install,
            update: self.claude_code.update.clone(),
        }]
    }

    fn tell_harnesses(&mut self) {
        let harnesses = self.harnesses();
        self.clients
            .send_unnumbered(&ServerMessage::HarnessesChanged { harnesses }, 0);
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Frame, Request};
    use tokio::sync::mpsc;
    #[cfg(unix)]
    use tokio::sync::oneshot;

    use super::*;

    fn version(text: &str) -> HarnessVersion {
        HarnessVersion::new(text.to_owned())
    }

    fn installed(text: &str) -> Result<HarnessVersion, String> {
        Ok(version(text))
    }

    /// The status of a machine with Claude Code `text`, whose update runs.
    fn updating(text: &str) -> ClaudeCodeStatus {
        let mut status = ClaudeCodeStatus::default();
        status.read(installed(text), None);
        status.update = HarnessUpdate::Running;
        status
    }

    #[test]
    fn an_update_is_known_by_the_version_it_leaves() {
        let mut newer = updating("9.9.8");
        newer.updated(Ok("Updated".to_owned()), installed("9.9.9"));
        let mut same = updating("9.9.8");
        same.updated(Ok("Up to date".to_owned()), installed("9.9.8"));
        let mut failed = updating("9.9.8");
        failed.updated(Err("no network".to_owned()), installed("9.9.8"));
        // It installed the new version, then failed on something else.
        let mut late = updating("9.9.8");
        late.updated(Err("no PATH entry".to_owned()), installed("9.9.9"));
        let mut gone = updating("9.9.8");
        gone.updated(Ok(String::new()), Err("cannot run it".to_owned()));

        assert_eq!(newer.update, HarnessUpdate::Updated);
        assert_eq!(newer.version(), Some(&version("9.9.9")));
        assert_eq!(
            same.update,
            HarnessUpdate::Unchanged {
                output: "Up to date".to_owned()
            }
        );
        let failure = |error: &str| HarnessUpdate::Failed {
            error: error.to_owned(),
        };
        assert_eq!(failed.update, failure("no network"));
        assert_eq!(late.update, HarnessUpdate::Updated);
        assert_eq!(gone.update, failure("cannot run it"));
    }

    #[test]
    fn a_result_goes_once_something_else_installs_another_version() {
        let mut status = updating("9.9.8");
        status.updated(Err("no network".to_owned()), installed("9.9.8"));

        status.read(installed("9.9.8"), None);
        let same = status.update.clone();
        status.read(installed("9.9.9"), None);

        assert!(matches!(same, HarnessUpdate::Failed { .. }));
        assert_eq!(status.update, HarnessUpdate::NotRun);
    }

    fn update_ends(hub: &mut Hub, from: &str, to: &str) {
        hub.claude_code_is(installed(from));
        hub.claude_code.update = HarnessUpdate::Running;
        hub.harness_updated(Ok(String::new()), installed(to));
    }

    #[test]
    fn a_restarted_daemon_still_knows_the_version_an_update_left_as_it_was() {
        let temp = tempfile::tempdir().unwrap();
        let after_restart = |text: &str| {
            let mut hub = Hub::for_tests(temp.path());
            hub.claude_code_is(installed(text));
            hub.claude_code.update
        };
        let mut hub = Hub::for_tests(temp.path());
        update_ends(&mut hub, "9.9.8", "9.9.8");
        drop(hub);
        let kept = after_restart("9.9.8");
        let other = after_restart("9.9.9");
        let mut hub = Hub::for_tests(temp.path());
        update_ends(&mut hub, "9.9.8", "9.9.9");
        drop(hub);
        let forgotten = after_restart("9.9.8");

        assert_eq!(
            kept,
            HarnessUpdate::Unchanged {
                output: String::new()
            }
        );
        assert_eq!(other, HarnessUpdate::NotRun);
        assert_eq!(forgotten, HarnessUpdate::NotRun);
    }

    #[tokio::test]
    async fn a_claude_that_does_not_run_says_why_and_is_not_updated() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());
        let update = Request::MachineUpdateHarness(HarnessParams {
            harness: HarnessKind::ClaudeCode,
        });

        let listed = hub.ask(&mut inputs, Request::MachineHarnesses).await;
        let refused = hub.ask(&mut inputs, update).await;

        let Ok(ResponseBody::Harnesses { harnesses }) = listed else {
            panic!("expected the harnesses, got {listed:?}");
        };
        assert!(
            matches!(
                harnesses.as_slice(),
                [MachineHarness {
                    install: HarnessInstall::Unknown { error },
                    update: HarnessUpdate::NotRun,
                    ..
                }] if error.starts_with("claude --version failed: ")
            ),
            "{harnesses:?}"
        );
        assert_eq!(refused.unwrap_err().code, ErrorCode::HarnessFailed);
        assert!(!hub.claude_code.updates());
    }

    /// The updates the client was told of.
    fn told(frames: &mut mpsc::Receiver<Frame>) -> Vec<HarnessUpdate> {
        let mut told = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            if let Ok(ServerMessage::HarnessesChanged { harnesses }) =
                serde_json::from_slice(frame.as_bytes())
            {
                told.extend(harnesses.into_iter().map(|harness| harness.update));
            }
        }
        told
    }

    /// The `claude` of the test counts its updates, and has another version after the first one.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_runs_once_goes_on_without_its_client_and_tells_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let claude = temp.path().join("claude");
        let updates = temp.path().join("updates");
        crate::test_script::write_script(
            &claude,
            &format!(
                "#!/bin/sh\ncase $1 in\n--version) if [ -s '{0}' ]; then echo '9.9.9 (Claude Code)'; else echo '9.9.8 (Claude Code)'; fi ;;\nupdate) echo once >> '{0}' ;;\nesac\n",
                updates.display()
            ),
        );
        hub.config.claude_program = claude;
        let params = HarnessParams {
            harness: HarnessKind::ClaudeCode,
        };
        // Two clients ask at once, and leave before any answer.
        for _ in 0..2 {
            let (reply, answered) = oneshot::channel();
            hub.update_harness(params, reply);
            drop(answered);
        }

        while hub.claude_code.left.is_none() {
            let input = tokio::time::timeout(std::time::Duration::from_secs(10), inputs.recv())
                .await
                .expect("an input came in time")
                .expect("the hub's inputs are open");
            hub.handle(input);
        }

        assert_eq!(hub.claude_code.version(), Some(&version("9.9.9")));
        assert_eq!(std::fs::read_to_string(&updates).unwrap(), "once\n");
        assert_eq!(
            told(&mut frames),
            [HarnessUpdate::Running, HarnessUpdate::Updated]
        );
    }

    #[test]
    fn a_client_hears_of_the_end_of_an_update() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(temp.path());
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);

        update_ends(&mut hub, "9.9.8", "9.9.9");

        assert_eq!(told(&mut frames), [HarnessUpdate::Updated]);
    }
}
