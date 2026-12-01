//! The Claude command: which program the daemon runs as `claude`, and the words before its
//! arguments. It lives in `settings.json`, outside the settings `settings.set` replaces.

use cockpit_protocol::{ClaudeCommandLine, ClaudeCommandParams, ErrorBody, Event, ResponseBody};

use crate::hub::errors;
use crate::hub::state::Hub;
use crate::process::program::ClaudeLauncher;
use crate::store::{DaemonSettings, LogName};

impl Hub {
    /// What the next `claude` runs with: the Claude command, else the configured program.
    pub(super) fn claude_launcher(&self) -> ClaudeLauncher {
        match &self.settings.claude_command {
            Some(command) => ClaudeLauncher::Command(command.clone()),
            None => ClaudeLauncher::Program(self.config.claude_program.clone()),
        }
    }

    /// The Claude command as the welcome gives it.
    pub(super) fn claude_command_text(&self) -> Option<String> {
        let command = self.settings.claude_command.as_ref();
        command.map(|command| command.text().to_owned())
    }

    /// Keeps the command in `settings.json`, and tells every client when it changed.
    pub(super) fn set_claude_command(
        &mut self,
        params: ClaudeCommandParams,
    ) -> Result<ResponseBody, ErrorBody> {
        let text = params.command.unwrap_or_default();
        let command = ClaudeCommandLine::parse(&text)
            .map_err(|error| errors::invalid(format!("{error}: {}", text.trim())))?;
        if command == self.settings.claude_command {
            return Ok(ResponseBody::Done);
        }
        let updated = DaemonSettings {
            claude_command: command,
            ..self.settings.clone()
        };
        updated
            .save(&self.state.settings_file())
            .map_err(|error| errors::internal(errors::chain(&error)))?;
        self.settings = updated;
        let command = self.claude_command_text();
        self.emit(LogName::Daemon, Event::ClaudeCommandChanged { command });
        Ok(ResponseBody::Done)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{AccountId, ErrorCode, Frame, Request, ServerMessage, Settings};
    use tokio::sync::mpsc;

    use super::*;

    /// The events the client got.
    fn received_events(frames: &mut mpsc::Receiver<Frame>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            if let Ok(ServerMessage::Event(record)) = serde_json::from_slice(frame.as_bytes()) {
                events.push(record.event);
            }
        }
        events
    }

    fn set(command: Option<&str>) -> Request {
        Request::DaemonSetClaudeCommand(ClaudeCommandParams {
            command: command.map(str::to_owned),
        })
    }

    #[tokio::test]
    async fn without_a_command_the_configured_program_runs() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());
        // As `YETACK_CLAUDE` names it.
        let configured = PathBuf::from("/opt/tools/claude-dev");
        hub.config.claude_program.clone_from(&configured);

        let unset = hub.claude_launcher();
        hub.ask(&mut inputs, set(Some("direnv exec . claude")))
            .await
            .unwrap();
        let set_one = hub.claude_launcher();
        hub.ask(&mut inputs, set(Some("  "))).await.unwrap();
        let blank = hub.claude_launcher();

        assert_eq!(unset, ClaudeLauncher::Program(configured.clone()));
        let command = ClaudeCommandLine::parse("direnv exec . claude").unwrap();
        assert_eq!(set_one, ClaudeLauncher::Command(command.unwrap()));
        assert_eq!(blank, ClaudeLauncher::Program(configured));
    }

    #[tokio::test]
    async fn the_sign_in_command_runs_through_the_claude_command() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());

        hub.ask(&mut inputs, set(Some("direnv exec . claude")))
            .await
            .unwrap();
        let notice = hub.sign_in_notice(AccountId::DEFAULT);

        assert!(
            notice.ends_with(": direnv exec . claude auth login"),
            "{notice}"
        );
    }

    #[tokio::test]
    async fn a_command_outlives_the_daemon_and_a_settings_set() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());

        hub.ask(&mut inputs, set(Some(r#"direnv exec "." claude"#)))
            .await
            .unwrap();
        hub.ask(&mut inputs, Request::SettingsSet(Settings::default()))
            .await
            .unwrap();
        drop(hub);
        let restarted = Hub::for_tests(temp.path());

        assert_eq!(
            restarted.claude_command_text().as_deref(),
            Some(r#"direnv exec "." claude"#)
        );
    }

    #[tokio::test]
    async fn a_change_tells_every_client_once() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);

        hub.ask(&mut inputs, set(Some("direnv exec . claude")))
            .await
            .unwrap();
        hub.ask(&mut inputs, set(Some(" direnv exec . claude ")))
            .await
            .unwrap();
        hub.ask(&mut inputs, set(None)).await.unwrap();

        assert_eq!(
            received_events(&mut frames),
            [
                Event::ClaudeCommandChanged {
                    command: Some("direnv exec . claude".to_owned()),
                },
                Event::ClaudeCommandChanged { command: None },
            ]
        );
    }

    #[tokio::test]
    async fn a_command_that_does_not_split_is_refused_and_the_last_one_stays() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(temp.path());
        hub.ask(&mut inputs, set(Some("direnv exec . claude")))
            .await
            .unwrap();

        let refused = hub
            .ask(&mut inputs, set(Some("direnv exec '. claude")))
            .await
            .unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(
            refused.message,
            "the Claude command has a quote that is not closed: direnv exec '. claude"
        );
        assert_eq!(
            hub.claude_command_text().as_deref(),
            Some("direnv exec . claude")
        );
    }

    #[test]
    fn a_command_that_cannot_be_saved_is_not_applied_nor_announced() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(temp.path());
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        // A folder in the file's place makes the save fail.
        std::fs::create_dir(hub.state.settings_file()).unwrap();

        let result = hub.set_claude_command(ClaudeCommandParams {
            command: Some("direnv exec . claude".to_owned()),
        });

        assert_eq!(result.unwrap_err().code, ErrorCode::Internal);
        assert_eq!(hub.claude_command_text(), None);
        assert_eq!(received_events(&mut frames), []);
    }
}
