//! What each app does around a machine's session.

use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::{Alert, AppState};
use cockpit_app::terminal_page::OutputPart;
use cockpit_client::{LiveOutput, SessionError};
use cockpit_protocol::{AgentId, TerminalChange, TerminalId, TerminalUpdate};
use tokio::sync::mpsc;

/// Output a terminal of the machine wrote, or a new size of it, in the order they came. It does not
/// go through the state: a busy shell writes many times a second, and each change of the state
/// renders the app again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOutput {
    /// The agent whose docks the terminal shows in, as the daemon says it.
    pub agent: Option<AgentId>,
    pub terminal: TerminalId,
    /// Where `part` starts in all the shell wrote.
    pub offset: u64,
    pub part: OutputPart,
}

/// Fails with the update itself when it carries no output and no size.
impl TryFrom<TerminalUpdate> for TerminalOutput {
    type Error = TerminalUpdate;

    fn try_from(update: TerminalUpdate) -> Result<Self, TerminalUpdate> {
        let TerminalUpdate {
            agent,
            terminal,
            change,
        } = update;
        let (offset, part) = match change {
            TerminalChange::Output { offset, data } => (offset, OutputPart::Data(data)),
            TerminalChange::Resized { offset, size } => (offset, OutputPart::Size(size)),
            change => {
                return Err(TerminalUpdate {
                    agent,
                    terminal,
                    change,
                });
            }
        };
        Ok(Self {
            agent,
            terminal,
            offset,
            part,
        })
    }
}

/// What an app does around a machine's session, beside what the link does for every app.
pub trait Shell {
    /// Why a session ended for the app, which its caller acts on.
    type End;

    /// The terminals whose output the machine's daemon sends. The link asks as it connects.
    fn live_output(&self) -> LiveOutput {
        LiveOutput::EveryTerminal
    }

    /// A `Disconnected` update with `error` came, before the state takes it. `Some` ends the
    /// session there, and the state never takes it. `None` lets the session try again by itself.
    fn ends(&mut self, error: &SessionError, connected_before: bool) -> Option<Self::End>;

    /// The session lost the daemon, or failed to reach it.
    fn disconnected(&mut self, _error: &SessionError) {}

    /// The state is about to take an update of the machine.
    fn applying(&mut self, _state: &AppState) {}

    /// The state took an update of the machine, the one of a new connection when
    /// `new_connection`. The app reacts to it while the state is still borrowed for writing.
    fn applied(&mut self, _state: &mut AppState, _new_connection: bool) {}

    /// The notifications follow the state: `alerts` are new, and none is new when only the
    /// levels changed.
    fn notify(&mut self, _alerts: Vec<Alert>, _state: &AppState) {}

    /// The agents whose notification the user opens. The link takes it once, as the session
    /// starts.
    fn take_opened(&mut self) -> Option<mpsc::UnboundedReceiver<AgentId>> {
        None
    }

    /// The user opened a notification: the app comes in front.
    fn bring_to_front(&self) {}

    /// Whether the app shows the machine's load: the link asks for it while it does.
    fn wants_load(&self, state: &AppState) -> bool;

    fn show_load(&mut self, view: LoadView);

    /// Output a terminal of the machine wrote.
    fn terminal_output(&mut self, _state: &AppState, _output: TerminalOutput) {}
}
