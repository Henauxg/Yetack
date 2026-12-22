//! Rewrites the terminal ids a message carries. An app that reaches several daemons gives each
//! daemon's terminals ids of their own, as it does their agents, and translates them as messages
//! come and go.

use crate::request::Request;
use crate::response::ResponseBody;
use crate::terminal::{TerminalId, TerminalUpdate};

impl Request {
    /// The terminal the request is about, if any.
    pub fn terminal_mut(&mut self) -> Option<&mut TerminalId> {
        let terminal = match self {
            Self::TerminalAttach(params)
            | Self::TerminalDetach(params)
            | Self::TerminalClose(params) => &mut params.terminal,
            Self::TerminalInput(params) => &mut params.terminal,
            Self::TerminalResize(params) => &mut params.terminal,
            Self::TerminalShare(params) => &mut params.terminal,
            Self::TerminalRename(params) => &mut params.terminal,
            Self::TerminalReadText(params) => &mut params.terminal,
            _ => return None,
        };
        Some(terminal)
    }

    /// Replaces the terminal id the request carries with `map` of it.
    pub fn map_terminals(&mut self, map: impl Fn(TerminalId) -> TerminalId) {
        if let Some(terminal) = self.terminal_mut() {
            *terminal = map(*terminal);
        }
    }
}

impl ResponseBody {
    /// Replaces each terminal id the answer carries with `map` of it.
    pub fn map_terminals(&mut self, map: impl Fn(TerminalId) -> TerminalId) {
        match self {
            Self::TerminalOpened { terminal } => *terminal = map(*terminal),
            Self::Terminals { terminals, .. } | Self::SharedTerminals { terminals } => {
                for info in terminals {
                    info.terminal = map(info.terminal);
                }
            }
            Self::MachineTerminals { terminals, .. } => {
                for terminal in terminals {
                    terminal.info.terminal = map(terminal.info.terminal);
                }
            }
            _ => {}
        }
    }
}

impl TerminalUpdate {
    /// Replaces the terminal id the update carries with `map` of it.
    pub fn map_terminals(&mut self, map: impl Fn(TerminalId) -> TerminalId) {
        self.terminal = map(self.terminal);
    }
}
