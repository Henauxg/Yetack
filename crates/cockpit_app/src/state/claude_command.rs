//! Each machine's Claude command: how its daemon runs `claude`, such as `direnv exec . claude`.
//! The daemon keeps it, the welcome and `ClaudeCommandChanged` tell the app, and the Machines
//! dialog sends the user's changes.

use cockpit_protocol::{ClaudeCommandLine, ClaudeCommandParams, Request};

use super::app_state::AppState;
use super::machines::MachineName;
use super::requests::{Outgoing, Purpose};
use crate::machine::MachineId;

/// What the field shows as its placeholder: the program the daemon runs without a command.
pub const PLACEHOLDER: &str = "claude";

/// A Claude command the app sends a machine's daemon once it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeCommandToSend {
    /// `None` unsets it.
    pub command: Option<String>,
    /// The first connection, counted as `MachineState::connections` counts them, that takes it.
    /// A server whose address changed gets it once it connects again, not from the connection
    /// that is closing.
    pub from_connection: u32,
}

/// How the daemon answered a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Done,
    /// The connection was missing or dropped: the next connection sends it again.
    Lost,
    /// The daemon is older than `daemon.set_claude_command`.
    OlderDaemon,
    Refused(String),
}

/// The command a form's field names: `None` when it is blank, else its trimmed text. A text that
/// does not split into words says why.
pub fn from_field(text: &str) -> Result<Option<String>, String> {
    match ClaudeCommandLine::parse(text) {
        Ok(command) => Ok(command.map(|command| command.text().to_owned())),
        Err(error) => Err(sentence(&error.to_string())),
    }
}

/// `text` with a capital first letter and a final period.
fn sentence(text: &str) -> String {
    let mut characters = text.chars();
    let first = characters
        .next()
        .map(|first| first.to_uppercase().collect::<String>());
    format!("{}{}.", first.unwrap_or_default(), characters.as_str())
}

/// The command the machine's daemon runs, or the one on its way to it, which the edit form shows.
pub fn current(state: &AppState, machine: MachineId) -> Option<String> {
    let known = state.machines.get(machine)?;
    match &known.claude_command_to_send {
        Some(to_send) => to_send.command.clone(),
        None => known.claude_command.clone(),
    }
}

/// Sends `command` to the machine's daemon, from its connection numbered `from_connection` on.
pub fn send(
    state: &mut AppState,
    machine: MachineId,
    command: Option<String>,
    from_connection: u32,
) {
    if let Some(known) = state.machines.get_mut(machine) {
        known.claude_command_change = known.claude_command_change.wrapping_add(1);
        known.claude_command_to_send = Some(ClaudeCommandToSend {
            command,
            from_connection,
        });
    }
}

/// The changes due on the machines whose daemon answers.
pub(super) fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    let mut requests = Vec::new();
    for (machine, known) in state.machines.all_mut() {
        if !known.is_connected() {
            continue;
        }
        let connections = known.connections;
        let Some(to_send) = known
            .claude_command_to_send
            .take_if(|to_send| connections >= to_send.from_connection)
        else {
            continue;
        };
        requests.push(Outgoing {
            request: Request::DaemonSetClaudeCommand(ClaudeCommandParams {
                command: to_send.command.clone(),
            }),
            purpose: Purpose::ClaudeCommand {
                command: to_send.command,
                change: known.claude_command_change,
            },
            to: machine,
        });
    }
    requests
}

/// The daemon's answer to `command`, the machine's change numbered `change`. The new command
/// comes in its event, to every app.
pub(super) fn answered(
    state: &mut AppState,
    machine: MachineId,
    command: Option<String>,
    change: u32,
    answer: Answer,
) {
    let name = MachineName::of(state, machine).name;
    match answer {
        Answer::Done => {}
        Answer::Lost => {
            // A later change wins, even one that was lost too.
            if let Some(known) = state
                .machines
                .get_mut(machine)
                .filter(|known| known.claude_command_change == change)
            {
                known
                    .claude_command_to_send
                    .get_or_insert(ClaudeCommandToSend {
                        command,
                        from_connection: 0,
                    });
            }
        }
        Answer::OlderDaemon => state.ui.report(format!(
            "The daemon on {name} needs an update to set its Claude command."
        )),
        Answer::Refused(message) => state.ui.report(format!(
            "The Claude command was not set on {name}: {message}"
        )),
    }
}

/// The daemon's command, from its event. Another command may run another Claude Code, whose
/// defaults differ.
pub(super) fn changed(state: &mut AppState, machine: MachineId, command: Option<String>) {
    if let Some(known) = state.machines.get_mut(machine) {
        if known.claude_command != command {
            known.claude_defaults.forget();
        }
        known.claude_command = command;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_client::{RequestError, SessionUpdate, Welcome};
    use cockpit_protocol::{
        Catchup, ErrorBody, ErrorCode, Event, EventRecord, Method, ResponseBody, Seq,
    };

    use super::*;
    use crate::state::fixtures::{connected_update, state_with, the_machine, the_machine_mut};
    use crate::state::{Drafts, apply_response, apply_update, needed_requests as all_needed};

    const MACHINE: MachineId = MachineId::new(0);

    fn connected_with(state: &mut AppState, command: Option<&str>) {
        let SessionUpdate::Connected(welcome) = connected_update(Catchup::Replay) else {
            panic!("expected a welcome");
        };
        let update = SessionUpdate::Connected(Welcome {
            claude_command: command.map(str::to_owned),
            ..welcome
        });
        apply_update(
            state,
            &mut Drafts::default(),
            update,
            Instant::now(),
            MACHINE,
        );
    }

    fn sent(requests: &[Outgoing]) -> Vec<Option<String>> {
        requests
            .iter()
            .filter_map(|outgoing| match &outgoing.request {
                Request::DaemonSetClaudeCommand(params) => Some(params.command.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_welcome_and_the_event_give_the_command() {
        let mut state = state_with(Vec::new());

        connected_with(&mut state, Some("direnv exec . claude"));
        let from_welcome = the_machine(&state).claude_command.clone();
        let event = EventRecord {
            seq: Seq::new(1),
            event: Event::ClaudeCommandChanged { command: None },
        };
        let update = SessionUpdate::Event(event);
        apply_update(
            &mut state,
            &mut Drafts::default(),
            update,
            Instant::now(),
            MACHINE,
        );
        let after_event = the_machine(&state).claude_command.clone();
        connected_with(&mut state, None);

        assert_eq!(from_welcome.as_deref(), Some("direnv exec . claude"));
        assert_eq!(after_event, None);
        assert_eq!(the_machine(&state).claude_command, None);
    }

    #[test]
    fn a_command_waits_for_its_connection_then_goes_once() {
        let mut state = state_with(Vec::new());
        let connections = the_machine(&state).connections;
        send(
            &mut state,
            MACHINE,
            Some("direnv exec . claude".to_owned()),
            connections + 1,
        );

        let before = sent(&all_needed(&mut state));
        connected_with(&mut state, None);
        let after = sent(&all_needed(&mut state));
        let again = sent(&all_needed(&mut state));

        assert!(before.is_empty(), "the old connection takes nothing");
        assert_eq!(after, [Some("direnv exec . claude".to_owned())]);
        assert!(again.is_empty());
    }

    #[test]
    fn a_lost_change_goes_again_and_an_older_daemon_asks_for_an_update() {
        let mut state = state_with(Vec::new());
        connected_with(&mut state, None);
        send(&mut state, MACHINE, None, 0);
        let first = sent(&all_needed(&mut state));

        let change = the_machine(&state).claude_command_change;
        answered(&mut state, MACHINE, None, change, Answer::Lost);
        let again = sent(&all_needed(&mut state));
        answered(&mut state, MACHINE, None, change, Answer::OlderDaemon);

        assert_eq!(first, [None]);
        assert_eq!(again, [None]);
        let note = state.ui.errors.last().map(|note| note.text.clone());
        assert_eq!(
            note.as_deref(),
            Some("The daemon on build-box needs an update to set its Claude command.")
        );
        assert!(the_machine_mut(&mut state).claude_command_to_send.is_none());
    }

    #[test]
    fn of_two_changes_lost_together_the_last_one_goes_again() {
        let mut state = state_with(Vec::new());
        connected_with(&mut state, None);
        send(&mut state, MACHINE, Some("wrap-a claude".to_owned()), 0);
        let mut in_flight = all_needed(&mut state);
        send(&mut state, MACHINE, Some("wrap-b claude".to_owned()), 0);
        in_flight.extend(all_needed(&mut state));

        for outgoing in in_flight {
            apply_response(
                &mut state,
                &mut Drafts::default(),
                outgoing.request.method(),
                outgoing.purpose,
                Err(RequestError::Disconnected),
                MACHINE,
            );
        }
        connected_with(&mut state, None);

        assert_eq!(
            sent(&all_needed(&mut state)),
            [Some("wrap-b claude".to_owned())]
        );
    }

    #[test]
    fn the_daemons_errors_tell_an_older_daemon_a_lost_request_and_a_refusal_apart() {
        let mut state = state_with(Vec::new());
        connected_with(&mut state, None);
        let answer = |state: &mut AppState, result: Result<ResponseBody, RequestError>| {
            apply_response(
                state,
                &mut Drafts::default(),
                Method::DaemonSetClaudeCommand,
                Purpose::ClaudeCommand {
                    command: Some("wrap claude".to_owned()),
                    change: 0,
                },
                result,
                MACHINE,
            );
        };
        let unknown = Method::unknown_message(Method::DaemonSetClaudeCommand.as_str());
        let last_note = |state: &AppState| state.ui.errors.last().map(|note| note.text.clone());

        answer(&mut state, Ok(ResponseBody::Done));
        let after_done = (last_note(&state), sent(&all_needed(&mut state)));
        answer(&mut state, Err(RequestError::Disconnected));
        let after_lost = (last_note(&state), sent(&all_needed(&mut state)));
        answer(
            &mut state,
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::InvalidRequest,
                unknown,
            ))),
        );
        let after_older = last_note(&state);
        answer(
            &mut state,
            Err(RequestError::Failed(ErrorBody::new(
                ErrorCode::InvalidRequest,
                "the Claude command names no program".to_owned(),
            ))),
        );
        let after_refusal = last_note(&state);

        assert_eq!(after_done, (None, Vec::new()));
        assert_eq!(
            after_lost,
            (None, [Some("wrap claude".to_owned())].to_vec())
        );
        assert_eq!(
            after_older.as_deref(),
            Some("The daemon on build-box needs an update to set its Claude command.")
        );
        assert!(after_refusal.is_some_and(|note| {
            note.starts_with("The Claude command was not set on build-box: ")
                && note.contains("names no program")
        }));
    }

    #[test]
    fn a_field_names_a_command_or_says_why_not() {
        assert_eq!(from_field("  "), Ok(None));
        assert_eq!(
            from_field(" direnv exec . claude "),
            Ok(Some("direnv exec . claude".to_owned()))
        );
        assert_eq!(
            from_field("direnv exec '. claude"),
            Err("The Claude command has a quote that is not closed.".to_owned())
        );
    }
}
