//! The output of the terminal on the screen, on its way from its server's connection to the page,
//! apart from the state: a busy shell writes many times a second, and each change of the state
//! draws the app again. The output of every other terminal stops here, and the feed says when a
//! terminal has no screen left, for the daemon to stop its output.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use cockpit_app::machine::MachineId;
use cockpit_app::state::terminals::DockedTerminal;
use cockpit_app::terminal_page::OutputPart;
use cockpit_protocol::TerminalId;
use dioxus::prelude::ScopeId;
use tokio::sync::mpsc;

/// The most output, in base64, that waits for the page to take it: what the daemon keeps of a
/// terminal. Past it, the page asks for the kept output rather than read a long backlog.
const MOST_WAITING: usize = 512 * 1024 / 3 * 4;

/// Output a shell wrote, or a new size of it: `part` starts at byte `offset` of all it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub offset: u64,
    pub part: OutputPart,
}

#[derive(Debug, Clone, Default)]
pub struct TerminalFeed(Rc<RefCell<Feed>>);

#[derive(Debug, Default)]
struct Feed {
    open: Option<OpenScreen>,
    /// The last lines each terminal showed while its screen was open, for its card.
    lines: HashMap<TerminalId, Vec<String>>,
}

/// The terminal whose screen is open, and the screen's end.
#[derive(Debug)]
struct OpenScreen {
    /// The component that draws the screen: a terminal's next screen can open before its last one
    /// is gone.
    scope: ScopeId,
    terminal: DockedTerminal,
    sender: mpsc::UnboundedSender<Output>,
    /// The output sent that the page has not taken, in base64.
    waiting: usize,
    /// Where the output dropped since ends, until the page is told: a shell that then says nothing
    /// would leave the page no gap to find.
    dropped_to: Option<u64>,
}

impl Output {
    /// The base64 it carries.
    fn data(&self) -> &str {
        match &self.part {
            OutputPart::Data(data) => data,
            OutputPart::Size(_) => "",
        }
    }

    /// The byte after its last one.
    fn end(&self) -> u64 {
        let data = self.data();
        let padding = data.bytes().rev().take_while(|&byte| byte == b'=');
        let length = (data.len() / 4 * 3).saturating_sub(padding.count());
        self.offset
            .saturating_add(u64::try_from(length).unwrap_or(u64::MAX))
    }
}

impl TerminalFeed {
    /// The screen of `terminal` opened in `scope`: its output goes there from now on, and no
    /// other's. `None` when that screen asks again. The next screen of the same terminal can open
    /// before the last one is gone, and takes its place.
    pub fn open(
        &self,
        scope: ScopeId,
        terminal: DockedTerminal,
    ) -> Option<mpsc::UnboundedReceiver<Output>> {
        let mut feed = self.0.borrow_mut();
        let open = feed.open.as_ref();
        if open.is_some_and(|open| {
            (open.scope, open.terminal) == (scope, terminal) && !open.sender.is_closed()
        }) {
            return None;
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        feed.open = Some(OpenScreen {
            scope,
            terminal,
            sender,
            waiting: 0,
            dropped_to: None,
        });
        Some(receiver)
    }

    /// The screen of `terminal` in `scope` closed. Returns whether no other screen shows the
    /// terminal.
    #[must_use]
    pub fn close(&self, scope: ScopeId, terminal: DockedTerminal) -> bool {
        let mut feed = self.0.borrow_mut();
        feed.open.take_if(|open| open.scope == scope);
        feed.open
            .as_ref()
            .is_none_or(|open| open.terminal != terminal)
    }

    pub fn send(&self, terminal: DockedTerminal, output: Output) {
        let mut feed = self.0.borrow_mut();
        let Some(open) = feed.open.as_mut().filter(|open| open.terminal == terminal) else {
            return;
        };
        let waiting = open.waiting.saturating_add(output.data().len());
        if waiting > MOST_WAITING {
            open.dropped_to = Some(output.end());
            return;
        }
        open.waiting = waiting;
        // A closed screen drops its end.
        if open.sender.send(output).is_err() {
            feed.open = None;
        }
    }

    /// The page of the screen in `scope` took `length` of its output, in base64.
    pub fn taken(&self, scope: ScopeId, length: usize) {
        let mut feed = self.0.borrow_mut();
        if let Some(open) = feed.open.as_mut().filter(|open| open.scope == scope) {
            open.waiting = open.waiting.saturating_sub(length);
            // Past the end of what the page has: it asks for the kept output.
            if let Some(offset) = open.dropped_to.take() {
                let marker = Output {
                    offset,
                    part: OutputPart::Data(String::new()),
                };
                // A closed screen needs none.
                let _ = open.sender.send(marker);
            }
        }
    }

    pub fn keep_lines(&self, terminal: TerminalId, lines: Vec<String>) {
        self.0.borrow_mut().lines.insert(terminal, lines);
    }

    pub fn lines(&self, terminal: TerminalId) -> Vec<String> {
        let feed = self.0.borrow();
        feed.lines.get(&terminal).cloned().unwrap_or_default()
    }

    /// A new connection to `machine` came: its daemon may be a new one, whose terminals take the
    /// old ids.
    pub fn forget(&self, machine: MachineId) {
        let mut feed = self.0.borrow_mut();
        feed.lines
            .retain(|terminal, _| MachineId::of_terminal(*terminal) != machine);
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::AgentId;

    use super::*;

    const SCREEN: ScopeId = ScopeId(5);

    fn terminal(machine: u16, terminal: u32) -> DockedTerminal {
        let machine = MachineId::new(machine);
        DockedTerminal {
            agent: machine.app_agent(AgentId::new(1)),
            terminal: machine.app_terminal(TerminalId::new(terminal)),
        }
    }

    fn output(offset: u64) -> Output {
        Output {
            offset,
            part: OutputPart::Data("bHMK".to_owned()),
        }
    }

    #[test]
    fn only_the_open_terminals_output_goes_to_the_page() {
        let feed = TerminalFeed::default();
        feed.send(terminal(1, 1), output(0));

        let mut first = feed.open(ScopeId(5), terminal(1, 1)).unwrap();
        feed.send(terminal(1, 1), output(4));
        feed.send(terminal(1, 2), output(8));
        let mut second = feed.open(ScopeId(6), terminal(1, 2)).unwrap();
        feed.send(terminal(1, 1), output(12));
        feed.send(terminal(1, 2), output(16));

        assert_eq!(first.try_recv(), Ok(output(4)));
        assert!(first.try_recv().is_err());
        assert_eq!(second.try_recv(), Ok(output(16)));
        assert!(second.try_recv().is_err());
    }

    /// A second end would give the page the output out of order.
    #[test]
    fn a_screen_that_asks_again_keeps_its_end_and_one_that_closed_does_not() {
        let feed = TerminalFeed::default();
        let first = feed.open(SCREEN, terminal(1, 1));

        let again = feed.open(SCREEN, terminal(1, 1)).is_some();
        drop(first);
        let after_it_closed = feed.open(SCREEN, terminal(1, 1)).is_some();

        assert!(!again);
        assert!(after_it_closed);
    }

    /// A page that Android keeps behind takes nothing for minutes.
    #[test]
    fn output_the_page_does_not_take_stops_at_a_limit() {
        let feed = TerminalFeed::default();
        let mut screen = feed.open(SCREEN, terminal(1, 1)).unwrap();
        let chunk = |offset| Output {
            offset,
            part: OutputPart::Data("a".repeat(MOST_WAITING / 4)),
        };

        for offset in 0..100 {
            feed.send(terminal(1, 1), chunk(offset));
        }
        let mut waiting = 0;
        while let Ok(output) = screen.try_recv() {
            waiting += output.data().len();
        }
        feed.taken(SCREEN, waiting);
        feed.send(terminal(1, 1), chunk(100));

        assert_eq!(waiting, MOST_WAITING);
        let marker = Output {
            offset: chunk(99).end(),
            part: OutputPart::Data(String::new()),
        };
        assert_eq!(screen.try_recv(), Ok(marker), "the page finds the gap");
        assert_eq!(
            screen.try_recv(),
            Ok(chunk(100)),
            "it goes on once the page did"
        );
    }

    /// The next screen of a terminal can open before the last one is gone, and needs the output.
    #[test]
    fn a_screen_that_closes_ends_its_terminals_output_unless_the_next_one_shows_it() {
        let feed = TerminalFeed::default();
        let (last, next) = (ScopeId(5), ScopeId(6));
        let [first, second] = [1, 2].map(|number| terminal(1, number));

        let _last = feed.open(last, first);
        let mut output_of_next = feed.open(next, first).unwrap();
        let replaced = feed.close(last, first);
        feed.send(first, output(4));
        let alone = feed.close(next, first);
        let _last = feed.open(last, first);
        let _next = feed.open(next, second);
        let beside_another = feed.close(last, first);
        let never_opened = feed.close(last, second);

        assert!(!replaced, "the next screen shows the terminal");
        assert_eq!(output_of_next.try_recv(), Ok(output(4)));
        assert!(alone);
        assert!(beside_another, "the next screen shows another terminal");
        assert!(!never_opened, "the open screen shows the terminal");
    }

    #[test]
    fn an_output_ends_after_its_last_byte() {
        let end = |data: &str| {
            let output = Output {
                offset: 10,
                part: OutputPart::Data(data.to_owned()),
            };
            output.end()
        };

        assert_eq!(
            [end(""), end("YQ=="), end("YWI="), end("YWJj")],
            [10, 11, 12, 13]
        );
    }

    #[test]
    fn a_new_connection_forgets_the_lines_of_its_machine() {
        let feed = TerminalFeed::default();
        let lines = vec!["test result: ok".to_owned()];
        let [first, second] = [1, 2].map(|machine| terminal(machine, 1).terminal);
        feed.keep_lines(first, lines.clone());
        feed.keep_lines(second, lines.clone());

        feed.forget(MachineId::new(1));

        assert!(feed.lines(first).is_empty());
        assert_eq!(feed.lines(second), lines);
    }
}
