//! The speech hints of each agent's project: the names dictation favors, from the hints file
//! nearest to the agent's folder (`agent.speech_hints`). The app asks once the agent is selected,
//! and again at each dictation start and when the desktop's mic menu opens, and keeps the last
//! answer meanwhile.
//!
//! The file comes from the project, which anyone who pushed to it wrote. [`parse`] keeps only a
//! few short lines of plain characters, and the app keeps nothing else of the file's text.

use std::path::PathBuf;

use cockpit_protocol::{AgentId, Request, SpeechHintsFile, SpeechHintsParams};

use super::app_state::AppState;
use super::requests::{Outgoing, Purpose};
use crate::machine::MachineId;

/// The most terms the app keeps of a hints file.
pub const MAX_HINTS: usize = 40;
/// The longest term the app keeps, in characters.
pub const MAX_HINT_CHARS: usize = 40;
/// What a term may hold besides letters and digits.
const HINT_SYMBOLS: &str = " ._-/+:";
/// What starts a line that is a comment.
const COMMENT_START: char = '#';
/// What some editors write at the start of a UTF-8 file.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// What the daemon found for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechHints {
    /// `None` when no hints file is near the agent's folder.
    pub file: Option<HintsFile>,
    /// Where the daemon's search stops: the top folder of the agent's git checkout, or the
    /// agent's folder without one. A new hints file goes in its `.yetack` folder.
    pub folder: PathBuf,
}

/// The nearest hints file, by what [`parse`] keeps of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintsFile {
    /// Absolute, on the agent's machine.
    pub path: PathBuf,
    pub terms: Vec<String>,
}

/// What the app holds of an agent's speech hints.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentSpeechHints {
    /// The last answer, which stays while the app asks again.
    last: Option<SpeechHints>,
    asking: Asking,
}

/// Where the app is in asking an agent's hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Asking {
    /// Never asked: asked once the agent is selected.
    #[default]
    Never,
    /// Asked at the next chance.
    Wanted,
    /// A request is on its way.
    Sent,
    /// Answered, or failed: asked again on [`ask_again`].
    Asked,
    /// The agent's daemon predates `agent.speech_hints`.
    Unsupported,
}

/// The terms of a hints file's `text`, one per line, trimmed. Empty lines and lines that start
/// with `#` are skipped. So is any line over [`MAX_HINT_CHARS`] characters or that holds other
/// characters than letters, digits, spaces and `._-/+:`. A term already kept is skipped, and the
/// terms stop at [`MAX_HINTS`].
#[must_use]
pub fn parse(text: &str) -> Vec<String> {
    let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
    let mut terms: Vec<String> = Vec::new();
    for line in text.lines() {
        if terms.len() == MAX_HINTS {
            break;
        }
        let term = line.trim();
        let skipped = term.is_empty()
            || term.starts_with(COMMENT_START)
            || !is_plain(term)
            || terms.iter().any(|kept| kept == term);
        if !skipped {
            terms.push(term.to_owned());
        }
    }
    terms
}

fn is_plain(term: &str) -> bool {
    term.chars().count() <= MAX_HINT_CHARS
        && term
            .chars()
            .all(|character| character.is_alphanumeric() || HINT_SYMBOLS.contains(character))
}

/// The last hints the daemon sent for `agent`. `None` before its first answer.
#[must_use]
pub fn hints(state: &AppState, agent: AgentId) -> Option<&SpeechHints> {
    state.agents.get(&agent)?.speech_hints.last.as_ref()
}

/// Asks `agent`'s hints again at the next chance, as at each dictation start: the file may have
/// changed. The last answer stays meanwhile. A request already on its way is enough.
pub fn ask_again(state: &mut AppState, agent: AgentId) {
    if let Some(entry) = state.agents.get_mut(&agent)
        && matches!(entry.speech_hints.asking, Asking::Never | Asking::Asked)
    {
        entry.speech_hints.asking = Asking::Wanted;
    }
}

/// Whether `agent`'s daemon predates `agent.speech_hints`: the app then has no hints for it.
#[must_use]
pub fn unsupported(state: &AppState, agent: AgentId) -> bool {
    state
        .agents
        .get(&agent)
        .is_some_and(|entry| entry.speech_hints.asking == Asking::Unsupported)
}

/// `agent.speech_hints` for the selected agent when never asked, and for each agent to ask
/// again, on a connected machine.
pub(super) fn needed_requests(state: &mut AppState) -> Vec<Outgoing> {
    if !state.ui.shown.dictation {
        return Vec::new();
    }
    let selected = state.ui.selected;
    let reached: Vec<AgentId> = state
        .agents
        .keys()
        .copied()
        .filter(|&agent| state.reaches_agent(agent))
        .collect();
    let mut requests = Vec::new();
    for agent in reached {
        let Some(entry) = state.agents.get_mut(&agent) else {
            continue;
        };
        let asking = &mut entry.speech_hints.asking;
        let due =
            *asking == Asking::Wanted || (*asking == Asking::Never && selected == Some(agent));
        if due {
            *asking = Asking::Sent;
            requests.push(Outgoing {
                request: Request::AgentSpeechHints(SpeechHintsParams { agent }),
                purpose: Purpose::SpeechHints { agent },
                to: MachineId::of(agent),
            });
        }
    }
    requests
}

/// The answer to `agent.speech_hints`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Found {
        file: Option<SpeechHintsFile>,
        folder: PathBuf,
    },
    OlderDaemon,
    /// The connection dropped before the answer: the app asks again once it is back.
    Lost,
    /// Any other failure, which keeps the last answer.
    Failed(String),
}

pub(super) fn answered(state: &mut AppState, agent: AgentId, answer: Answer) {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    let hints = &mut entry.speech_hints;
    match answer {
        Answer::Found { file, folder } => {
            let file = file.map(|file| HintsFile {
                terms: parse(&file.text),
                path: file.path,
            });
            hints.last = Some(SpeechHints { file, folder });
            hints.asking = Asking::Asked;
        }
        Answer::OlderDaemon => {
            hints.last = None;
            hints.asking = Asking::Unsupported;
        }
        Answer::Lost => hints.asking = Asking::Wanted,
        Answer::Failed(message) => {
            tracing::debug!(
                "the speech hints of agent {} failed: {message}",
                agent.get()
            );
            hints.asking = Asking::Asked;
        }
    }
}

/// A connection to `machine`'s daemon came. The daemon may have been updated, so an agent whose
/// daemon predated the request is asked again.
pub(super) fn connected(state: &mut AppState, machine: MachineId) {
    for (agent, entry) in &mut state.agents {
        if MachineId::of(*agent) == machine && entry.speech_hints.asking == Asking::Unsupported {
            entry.speech_hints.asking = Asking::Never;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cockpit_client::RequestError;
    use cockpit_protocol::{AgentStatus, Catchup, ErrorBody, ErrorCode, Method, ResponseBody};

    use super::*;
    use crate::state::app_state::ConnectionState;
    use crate::state::drafts::Drafts;
    use crate::state::fixtures::{MACHINE, connected_update, state_with, summary, the_machine_mut};
    use crate::state::{apply_response, apply_update};

    #[test]
    fn a_term_is_a_trimmed_line_and_blanks_and_comments_are_skipped() {
        let text = "# The shop's names\n  checkout_cart  \n\n   \nInvoiceMaker\r\n  # indented\n";

        assert_eq!(parse(text), ["checkout_cart", "InvoiceMaker"]);
    }

    /// Some Windows editors and PowerShell's `Out-File -Encoding utf8` start a file with one.
    #[test]
    fn a_byte_order_mark_does_not_cost_the_first_term() {
        let text = "\u{feff}checkout_cart\r\nInvoiceMaker\r\n";

        assert_eq!(parse(text), ["checkout_cart", "InvoiceMaker"]);
    }

    #[test]
    fn letters_digits_spaces_and_a_few_symbols_make_a_term() {
        let text = "std::fs\nC++\nv1.2-rc/3\nread file\ncafé\nGröße\n日本語\n";

        assert_eq!(
            parse(text),
            [
                "std::fs",
                "C++",
                "v1.2-rc/3",
                "read file",
                "café",
                "Größe",
                "日本語"
            ]
        );
    }

    /// A line is kept whole or skipped whole: none is cut or cleaned.
    #[test]
    fn a_line_with_any_other_character_is_skipped_whole() {
        let hostile = [
            "rm -rf $HOME",
            "a;b",
            "<script>",
            "name=value",
            "bell\u{7}name",
            "tab\tname",
            "\u{1b}[31mred",
            "right\u{202e}left",
            "zero\u{200b}width",
            "e\u{301}",
            "null\0byte",
            "lone\rreturn",
        ];
        let text = format!("{}\nkept\n", hostile.join("\n"));

        assert_eq!(parse(&text), ["kept"]);
    }

    #[test]
    fn a_term_has_at_most_forty_characters() {
        let longest = "é".repeat(MAX_HINT_CHARS);
        let too_long = "a".repeat(MAX_HINT_CHARS + 1);
        let text = format!("{too_long}\n{longest}\n");

        assert_eq!(parse(&text), [longest]);
    }

    #[test]
    fn the_terms_stop_at_forty_and_a_repeated_one_counts_once() {
        let names: Vec<String> = (0..50).map(|index| format!("name_{index}")).collect();
        let text = format!("name_0\nname_0\n{}\nname_1\n", names.join("\n"));

        let terms = parse(&text);

        assert_eq!(terms, names.get(..MAX_HINTS).unwrap());
    }

    fn connected_with_agents() -> AppState {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        state.ui.selected = Some(AgentId::new(1));
        state
    }

    /// The agents `needed_requests` asks the hints of.
    fn asked(state: &mut AppState) -> Vec<u32> {
        let requests = crate::state::needed_requests(state);
        let hint_requests = requests
            .iter()
            .filter_map(|outgoing| match &outgoing.request {
                Request::AgentSpeechHints(params) => Some(params.agent.get()),
                _ => None,
            });
        hint_requests.collect()
    }

    fn answer(state: &mut AppState, agent: u32, result: Result<ResponseBody, RequestError>) {
        apply_response(
            state,
            &mut Drafts::default(),
            Method::AgentSpeechHints,
            Purpose::SpeechHints {
                agent: AgentId::new(agent),
            },
            result,
            MACHINE,
        );
    }

    fn found(text: &str) -> Result<ResponseBody, RequestError> {
        Ok(ResponseBody::SpeechHints {
            file: Some(SpeechHintsFile {
                path: PathBuf::from("/work/shop/.yetack/speech-hints.txt"),
                text: text.to_owned(),
            }),
            folder: PathBuf::from("/work/shop"),
        })
    }

    fn terms(state: &AppState, agent: u32) -> Option<Vec<String>> {
        let hints = hints(state, AgentId::new(agent))?;
        Some(hints.file.as_ref()?.terms.clone())
    }

    #[test]
    fn the_selected_agent_is_asked_once() {
        let mut state = connected_with_agents();

        let first = asked(&mut state);
        answer(&mut state, 1, found("checkout_cart\n"));
        let second = asked(&mut state);

        assert_eq!(first, [1]);
        assert!(second.is_empty(), "{second:?}");
        assert_eq!(
            hints(&state, AgentId::new(1)),
            Some(&SpeechHints {
                file: Some(HintsFile {
                    path: PathBuf::from("/work/shop/.yetack/speech-hints.txt"),
                    terms: vec!["checkout_cart".to_owned()],
                }),
                folder: PathBuf::from("/work/shop"),
            })
        );
        assert_eq!(hints(&state, AgentId::new(2)), None);
    }

    #[test]
    fn a_project_without_a_file_answers_its_folder() {
        let mut state = connected_with_agents();
        asked(&mut state);

        let none = Ok(ResponseBody::SpeechHints {
            file: None,
            folder: PathBuf::from("/work/notes"),
        });
        answer(&mut state, 1, none);

        assert_eq!(
            hints(&state, AgentId::new(1)),
            Some(&SpeechHints {
                file: None,
                folder: PathBuf::from("/work/notes"),
            })
        );
    }

    #[test]
    fn asking_again_keeps_the_last_answer_until_the_new_one_and_sends_one_request_at_a_time() {
        let mut state = connected_with_agents();
        asked(&mut state);
        answer(&mut state, 1, found("checkout_cart\n"));

        ask_again(&mut state, AgentId::new(1));
        let again = asked(&mut state);
        ask_again(&mut state, AgentId::new(1));
        let while_asking = asked(&mut state);
        let kept = terms(&state, 1);
        answer(&mut state, 1, found("checkout_cart\nInvoiceMaker\n"));

        assert_eq!(again, [1]);
        assert!(while_asking.is_empty(), "{while_asking:?}");
        assert_eq!(kept, Some(vec!["checkout_cart".to_owned()]));
        assert_eq!(
            terms(&state, 1),
            Some(vec!["checkout_cart".to_owned(), "InvoiceMaker".to_owned()])
        );
    }

    #[test]
    fn an_agent_that_is_not_selected_is_asked_when_asked_again() {
        let mut state = connected_with_agents();
        asked(&mut state);

        ask_again(&mut state, AgentId::new(2));

        assert_eq!(asked(&mut state), [2]);
    }

    #[test]
    fn a_failure_keeps_the_last_answer_and_the_next_ask_again_asks() {
        let mut state = connected_with_agents();
        asked(&mut state);
        answer(&mut state, 1, found("checkout_cart\n"));
        ask_again(&mut state, AgentId::new(1));
        asked(&mut state);

        let timeout = ErrorBody::new(ErrorCode::Timeout, "too slow".to_owned());
        answer(&mut state, 1, Err(RequestError::Failed(timeout)));
        let after_failure = asked(&mut state);
        ask_again(&mut state, AgentId::new(1));

        assert!(after_failure.is_empty(), "{after_failure:?}");
        assert_eq!(terms(&state, 1), Some(vec!["checkout_cart".to_owned()]));
        assert!(!unsupported(&state, AgentId::new(1)));
        assert_eq!(asked(&mut state), [1]);
    }

    #[test]
    fn a_request_the_connection_lost_goes_again_once_connected() {
        let mut state = connected_with_agents();
        asked(&mut state);

        answer(&mut state, 1, Err(RequestError::Disconnected));
        the_machine_mut(&mut state).connection = ConnectionState::Connecting { attempt: 1 };
        let while_away = asked(&mut state);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;

        assert!(while_away.is_empty(), "{while_away:?}");
        assert_eq!(asked(&mut state), [1]);
    }

    #[test]
    fn an_older_daemon_is_asked_no_more_until_the_app_connects_again() {
        let mut state = connected_with_agents();
        asked(&mut state);

        let unknown = ErrorBody::new(
            ErrorCode::InvalidRequest,
            Method::unknown_message(Method::AgentSpeechHints.as_str()),
        );
        answer(&mut state, 1, Err(RequestError::Failed(unknown)));
        ask_again(&mut state, AgentId::new(1));
        let after_ask_again = asked(&mut state);
        let older = unsupported(&state, AgentId::new(1));
        apply_update(
            &mut state,
            &mut Drafts::default(),
            connected_update(Catchup::Replay),
            Instant::now(),
            MACHINE,
        );

        assert!(older);
        assert!(after_ask_again.is_empty(), "{after_ask_again:?}");
        assert_eq!(hints(&state, AgentId::new(1)), None);
        assert!(!unsupported(&state, AgentId::new(1)));
        assert_eq!(asked(&mut state), [1]);
    }

    #[test]
    fn the_answer_for_a_removed_agent_is_dropped() {
        let mut state = connected_with_agents();
        asked(&mut state);
        state.agents.remove(&AgentId::new(1));

        answer(&mut state, 1, found("checkout_cart\n"));

        assert_eq!(hints(&state, AgentId::new(1)), None);
        assert!(asked(&mut state).is_empty());
    }
}
