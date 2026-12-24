//! The sample's terminals: the output both apps' demos show, and a daemon's terminals with a
//! made-up shell in each, which runs nothing and shows what is typed.

use cockpit_client::RequestError;
use cockpit_protocol::{
    AgentId, Base64, ErrorBody, ErrorCode, Request, ResponseBody, TerminalChange, TerminalId,
    TerminalInfo, TerminalUpdate,
};

use crate::machine::MachineId;

/// A shell that runs a web server.
pub const SERVER_OUTPUT: &str = concat!(
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/shop\x1b[0m $ npm run dev\r\n",
    "\r\n",
    "  VITE v5.4.2  ready in 412 ms\r\n",
    "\r\n",
    "  \x1b[32m->\x1b[0m  Local:   http://localhost:5173/\r\n",
);

/// A shell that ran the parser agent's tests. It fits the desktop's default height.
pub const TESTS_OUTPUT: &str = concat!(
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/calc-parser\x1b[0m \x1b[33m(columns)\x1b[0m $ cargo test -p calc-lexer columns\r\n",
    "\x1b[1;32m   Compiling\x1b[0m calc-lexer v0.4.0 (/home/dev/projects/calc-parser/crates/calc-lexer)\r\n",
    "\x1b[1;32m    Finished\x1b[0m `test` profile [unoptimized + debuginfo] target(s) in 2.41s\r\n",
    "\x1b[1;32m     Running\x1b[0m unittests src/lib.rs (target/debug/deps/calc_lexer-3f9c2e17ab54c90d)\r\n",
    "\r\n",
    "running 4 tests\r\n",
    "test position::tests::columns_count_from_one ... \x1b[32mok\x1b[0m\r\n",
    "test position::tests::a_tab_counts_as_one_column ... \x1b[32mok\x1b[0m\r\n",
    "test tests::columns::an_unexpected_token_reports_its_column ... \x1b[32mok\x1b[0m\r\n",
    "test tests::columns::the_end_of_the_input_has_a_column ... \x1b[32mok\x1b[0m\r\n",
    "\r\n",
    "test result: \x1b[32mok\x1b[0m. 4 passed; 0 failed; 0 ignored; 0 measured; 27 filtered out; finished in 0.00s\r\n",
    "\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/calc-parser\x1b[0m \x1b[33m(columns)\x1b[0m $ ",
);

/// The prompt, which turns the bracketed paste on, as a shell's does.
const PROMPT: &str =
    "\x1b[?2004h\x1b[1;32mdev@laptop\x1b[0m \x1b[1;34m~/projects/calc-parser\x1b[0m $ ";
/// The end of a line, which turns it off for the command.
const LINE_ENDS: &str = "\x1b[?2004l\r\n";
/// What each command answers.
const NOTHING_RUNS: &str = "The demo runs no command.\r\n";

/// What the made-up shells keep and write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleTerminals {
    open: Vec<SampleTerminal>,
    /// The daemon's number of the terminal that opens next.
    next: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SampleTerminal {
    agent: AgentId,
    info: TerminalInfo,
    output: String,
    /// What is typed at the prompt.
    line: String,
}

/// What a request gets, and what every client then hears.
#[derive(Debug)]
pub struct Answered {
    pub answer: Result<ResponseBody, RequestError>,
    pub updates: Vec<TerminalUpdate>,
}

impl SampleTerminals {
    /// `agent` has two terminals: its tests, which it may read, and a server.
    pub fn of(agent: AgentId) -> Self {
        let mut terminals = Self {
            open: Vec::new(),
            next: 1,
        };
        for (name, shared, output) in [
            ("cargo test", true, TESTS_OUTPUT),
            ("dev server", false, SERVER_OUTPUT),
        ] {
            let mut terminal = terminals.start(agent);
            terminal.info.name = Some(name.to_owned());
            terminal.info.shared = shared;
            terminal.output = output.to_owned();
            terminals.open.push(terminal);
        }
        terminals
    }

    /// A new shell at its prompt.
    fn start(&mut self, agent: AgentId) -> SampleTerminal {
        let terminal = MachineId::of(agent).app_terminal(TerminalId::new(self.next));
        self.next += 1;
        SampleTerminal {
            agent,
            info: TerminalInfo {
                terminal,
                title: "zsh".to_owned(),
                exited: None,
                shared: false,
                name: None,
            },
            output: PROMPT.to_owned(),
            line: String::new(),
        }
    }

    /// `None` for a request about no agent's terminal.
    pub fn answer(&mut self, request: &Request) -> Option<Answered> {
        let (agent, terminal, change) = match request {
            Request::AgentTerminals(params) => {
                let own = self.open.iter().filter(|open| open.agent == params.agent);
                return Some(Answered {
                    answer: Ok(ResponseBody::Terminals {
                        terminals: own.map(|open| open.info.clone()).collect(),
                        shells: Vec::new(),
                    }),
                    updates: Vec::new(),
                });
            }
            Request::AgentTerminalOpen(params) => {
                let started = self.start(params.agent);
                let info = started.info.clone();
                self.open.push(started);
                return Some(Answered {
                    answer: Ok(ResponseBody::TerminalOpened {
                        terminal: info.terminal,
                    }),
                    updates: vec![TerminalUpdate {
                        agent: Some(params.agent),
                        terminal: info.terminal,
                        change: TerminalChange::Opened { title: info.title },
                    }],
                });
            }
            Request::TerminalAttach(params) => (params.agent?, params.terminal, None),
            Request::TerminalDetach(_) => {
                return Some(Answered {
                    answer: Ok(ResponseBody::Done),
                    updates: Vec::new(),
                });
            }
            Request::TerminalInput(params) => (
                params.agent?,
                params.terminal,
                Some(Change::Typed(&params.data)),
            ),
            Request::TerminalResize(params) => {
                (params.agent?, params.terminal, Some(Change::Resized))
            }
            Request::TerminalShare(params) => (
                params.agent,
                params.terminal,
                Some(Change::Shared(params.shared)),
            ),
            Request::TerminalRename(params) => (
                params.agent?,
                params.terminal,
                Some(Change::Renamed(params.name.as_deref())),
            ),
            Request::TerminalClose(params) => {
                (params.agent?, params.terminal, Some(Change::Closed))
            }
            _ => return None,
        };
        let Some(open) = self
            .open
            .iter_mut()
            .find(|open| open.agent == agent && open.info.terminal == terminal)
        else {
            return Some(Answered {
                answer: Err(RequestError::Failed(ErrorBody::new(
                    ErrorCode::NotFound,
                    "The terminal is closed.".to_owned(),
                ))),
                updates: Vec::new(),
            });
        };
        let Some(change) = change else {
            return Some(Answered {
                answer: Ok(open.screen()),
                updates: Vec::new(),
            });
        };
        let closes = matches!(change, Change::Closed);
        let change = open.take(change);
        if closes {
            self.open.retain(|open| open.info.terminal != terminal);
        }
        let update = change.map(|change| TerminalUpdate {
            agent: Some(agent),
            terminal,
            change,
        });
        Some(Answered {
            answer: Ok(ResponseBody::Done),
            updates: update.into_iter().collect(),
        })
    }
}

/// What a request does to a terminal.
enum Change<'request> {
    Typed(&'request str),
    Resized,
    Shared(bool),
    Renamed(Option<&'request str>),
    Closed,
}

impl SampleTerminal {
    fn screen(&self) -> ResponseBody {
        ResponseBody::TerminalScreen {
            offset: 0,
            data: Base64::encode(self.output.as_bytes()).as_str().to_owned(),
            // The demo runs no PTY, so its terminals never took a size.
            sizes: Vec::new(),
        }
    }

    /// Makes `change`, and returns what the clients hear of it.
    fn take(&mut self, change: Change<'_>) -> Option<TerminalChange> {
        match change {
            Change::Typed(data) => {
                let written = self.type_in(data);
                let offset = u64::try_from(self.output.len()).unwrap_or(u64::MAX);
                self.output.push_str(&written);
                (!written.is_empty()).then(|| TerminalChange::Output {
                    offset,
                    data: Base64::encode(written.as_bytes()).as_str().to_owned(),
                })
            }
            Change::Resized => None,
            Change::Shared(shared) => {
                self.info.shared = shared;
                Some(TerminalChange::Shared { shared })
            }
            Change::Renamed(name) => {
                let name = name.map(str::trim).filter(|name| !name.is_empty());
                self.info.name = name.map(str::to_owned);
                Some(TerminalChange::Renamed {
                    name: self.info.name.clone(),
                })
            }
            Change::Closed => Some(TerminalChange::Closed),
        }
    }

    /// What the shell writes back for the keys in `data`: the text itself, the end of a line and
    /// what a command answers, or the erased character. Ctrl+C drops the line. It ignores the
    /// other keys.
    fn type_in(&mut self, data: &str) -> String {
        let mut written = String::new();
        let mut keys = data.chars();
        while let Some(key) = keys.next() {
            match key {
                '\r' => {
                    written.push_str(LINE_ENDS);
                    if !self.line.trim().is_empty() {
                        written.push_str(NOTHING_RUNS);
                    }
                    self.line.clear();
                    written.push_str(PROMPT);
                }
                '\x7f' => {
                    if self.line.pop().is_some() {
                        written.push_str("\x08 \x08");
                    }
                }
                '\x03' => {
                    self.line.clear();
                    written.push_str("^C\r\n");
                    written.push_str(PROMPT);
                }
                // A line of a bracketed paste.
                '\n' => {
                    self.line.push(key);
                    written.push_str("\r\n");
                }
                // The rest of an arrow's sequence, or of a paste's bracket, up to its last
                // character.
                '\x1b' => {
                    let sequence = keys.clone().next().is_some_and(|next| "[O".contains(next));
                    if sequence {
                        keys.next();
                        keys.find(|key| key.is_ascii_alphabetic() || *key == '~');
                    }
                }
                key if key.is_control() => {}
                key => {
                    self.line.push(key);
                    written.push(key);
                }
            }
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{
        AgentParams, TerminalInputParams, TerminalOpenParams, TerminalParams, TerminalSize,
    };

    use super::*;

    fn agent() -> AgentId {
        MachineId::new(1).app_agent(AgentId::new(1))
    }

    /// Types `data` in `terminal`, and returns what its shell writes.
    fn typed(terminals: &mut SampleTerminals, terminal: TerminalId, data: &str) -> String {
        let request = Request::TerminalInput(TerminalInputParams {
            agent: Some(agent()),
            terminal,
            data: data.to_owned(),
            answer: false,
        });
        let answered = terminals.answer(&request).unwrap();
        assert!(matches!(answered.answer, Ok(ResponseBody::Done)));
        match answered.updates.as_slice() {
            [] => String::new(),
            [
                TerminalUpdate {
                    change: TerminalChange::Output { data, .. },
                    ..
                },
            ] => String::from_utf8(Base64::new(data.clone()).decode().unwrap()).unwrap(),
            updates => panic!("expected output alone: {updates:?}"),
        }
    }

    #[test]
    fn a_made_up_shell_shows_what_is_typed_and_keeps_it() {
        let mut terminals = SampleTerminals::of(agent());
        let open = Request::AgentTerminalOpen(TerminalOpenParams {
            agent: agent(),
            size: TerminalSize { cols: 80, rows: 24 },
            shell: None,
        });
        let Ok(ResponseBody::TerminalOpened { terminal }) = terminals.answer(&open).unwrap().answer
        else {
            panic!("the demo opens a terminal");
        };

        let word = typed(&mut terminals, terminal, "lz\x7fs");
        let arrow = typed(&mut terminals, terminal, "\x1b[1;5D\x1bOA");
        let line = typed(&mut terminals, terminal, "\r");
        let pasted = typed(&mut terminals, terminal, "\x1b[200~ls\nls\x1b[201~\x03");
        let stopped = typed(&mut terminals, terminal, "a\x03");
        let attach = Request::TerminalAttach(TerminalParams {
            agent: Some(agent()),
            terminal,
        });
        let kept = terminals.answer(&attach).unwrap().answer;

        assert_eq!(word, "lz\x08 \x08s");
        assert_eq!(arrow, "");
        assert_eq!(line, format!("{LINE_ENDS}{NOTHING_RUNS}{PROMPT}"));
        assert_eq!(pasted, format!("ls\r\nls^C\r\n{PROMPT}"));
        assert_eq!(stopped, format!("a^C\r\n{PROMPT}"));
        let Ok(ResponseBody::TerminalScreen { data, .. }) = kept else {
            panic!("the terminal keeps its output");
        };
        let kept = Base64::new(data).decode().unwrap();
        assert_eq!(
            kept,
            format!("{PROMPT}{word}{line}{pasted}{stopped}").as_bytes()
        );
    }

    #[test]
    fn a_closed_terminal_leaves_the_list_and_takes_no_key() {
        let mut terminals = SampleTerminals::of(agent());
        let list = Request::AgentTerminals(AgentParams { agent: agent() });
        let listed = |terminals: &mut SampleTerminals| {
            let Ok(ResponseBody::Terminals { terminals, .. }) =
                terminals.answer(&list).unwrap().answer
            else {
                panic!("the demo lists its terminals");
            };
            let ids = terminals.iter().map(|info| info.terminal);
            ids.collect::<Vec<TerminalId>>()
        };
        let before = listed(&mut terminals);
        let first = TerminalParams {
            agent: Some(agent()),
            terminal: before[0],
        };

        let closed = terminals.answer(&Request::TerminalClose(first)).unwrap();
        let attached = terminals.answer(&Request::TerminalAttach(first)).unwrap();

        assert!(matches!(closed.answer, Ok(ResponseBody::Done)));
        assert_eq!(listed(&mut terminals), before[1..]);
        assert!(attached.answer.is_err());
    }
}
