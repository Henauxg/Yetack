//! What the phone does around a server's session: it stops where the user must act, keeps when it
//! last saw the server, shows the server's load on the Machines screen and in an agent's usage, and
//! raises a banner for an agent that needs the user.

use std::time::SystemTime;

use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::LoadView;
use cockpit_app::state::terminals::DockedTerminal;
use cockpit_app::state::{Alert, AppState, MachineState};
use cockpit_client::{LiveOutput, SessionError};
use cockpit_link::{Shell, TerminalOutput};
use dioxus::prelude::*;

use crate::needs_user::{self, Stop};
use crate::phone_state::PhoneState;
use crate::server_feed::{self, FailedAttempt};
use crate::terminal_feed::{Output, TerminalFeed};

pub struct ServerShell {
    machine: MachineId,
    state: Signal<AppState>,
    phone: Signal<PhoneState>,
    feed: TerminalFeed,
    /// What the last failed attempt says of the daemon's protocol, for the state once it took the
    /// failure.
    failed_attempt: Option<FailedAttempt>,
}

impl ServerShell {
    pub fn new(
        machine: MachineId,
        state: Signal<AppState>,
        phone: Signal<PhoneState>,
        feed: TerminalFeed,
    ) -> Self {
        Self {
            machine,
            state,
            phone,
            feed,
            failed_attempt: None,
        }
    }
}

impl Shell for ServerShell {
    type End = Stop;

    /// The other terminals' output would use the phone's network for nothing.
    fn live_output(&self) -> LiveOutput {
        LiveOutput::AttachedTerminals
    }

    /// An error that needs the user ends the session: nothing tries again until they act.
    fn ends(&mut self, error: &SessionError, _connected_before: bool) -> Option<Stop> {
        let stop = needs_user::needs_user(error)?;
        self.failed_attempt = None;
        server_feed::stopped(&mut self.state.write(), self.machine, error);
        Some(stop)
    }

    fn disconnected(&mut self, error: &SessionError) {
        let was_connected = self
            .state
            .peek()
            .machines
            .get(self.machine)
            .is_some_and(MachineState::is_connected);
        if was_connected {
            self.phone
                .write()
                .last_seen
                .insert(self.machine, SystemTime::now());
        }
        self.failed_attempt = server_feed::failed_attempt(error);
    }

    fn applied(&mut self, state: &mut AppState, new_connection: bool) {
        if new_connection {
            self.phone.write().connected(self.machine);
            self.feed.forget(self.machine);
        }
        let failed = self.failed_attempt.take();
        server_feed::after_update(state, self.machine, failed);
        // A menu about an agent that left closes, so that Back does not close an unseen menu.
        let gone = {
            let phone = self.phone.peek();
            phone.picker.is_some() && phone.shown_picker(state).is_none()
        };
        if gone {
            self.phone.write().picker = None;
        }
    }

    fn notify(&mut self, alerts: Vec<Alert>, state: &AppState) {
        if !alerts.is_empty() {
            self.phone.write().raise_banner(state, alerts);
        }
    }

    /// The Machines screen shows each server's load, and an agent's usage its own server's.
    fn wants_load(&self, _state: &AppState) -> bool {
        self.phone.peek().loads_shown().includes(self.machine)
    }

    /// A load the screen already shows renders nothing again.
    fn show_load(&mut self, view: LoadView) {
        if self.phone.peek().loads.get(&self.machine) != Some(&view) {
            self.phone.write().loads.insert(self.machine, view);
        }
    }

    /// Only the open screen's output goes on: an older daemon sends every terminal's, and some is
    /// still on its way as a screen closes. A terminal of the machine, which no agent has, shows
    /// nowhere.
    fn terminal_output(&mut self, _state: &AppState, output: TerminalOutput) {
        let TerminalOutput {
            agent,
            terminal,
            offset,
            data,
        } = output;
        if let Some(agent) = agent {
            self.feed
                .send(DockedTerminal { agent, terminal }, Output { offset, data });
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::{AlertKind, Block};
    use cockpit_link::Shell;
    use dioxus::dioxus_core::NoOpMutations;

    use super::*;
    use crate::phone_state::{Picker, Screen};

    #[test]
    fn an_update_closes_a_menu_about_an_agent_that_left() {
        fn root() -> Element {
            rsx! {}
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        let (mut state, mut phone) = crate::demo::agents();
        let agent = state.agents.keys().copied().next().unwrap();
        phone.picker = Some(Picker::Mode(agent));

        let picker = dom.in_scope(ScopeId::ROOT, || {
            let phone = Signal::new_in_scope(phone, ScopeId::ROOT);
            let signal = Signal::new_in_scope(AppState::new(), ScopeId::ROOT);
            let mut shell =
                ServerShell::new(MachineId::of(agent), signal, phone, TerminalFeed::default());
            shell.applied(&mut state, false);
            let kept = phone.peek().picker;
            state.agents.remove(&agent);
            shell.applied(&mut state, false);
            (kept, phone.peek().picker)
        });
        dom.render_immediate(&mut NoOpMutations);

        assert_eq!(picker, (Some(Picker::Mode(agent)), None));
    }

    #[test]
    fn an_alert_of_another_agent_raises_a_banner_and_none_changes_nothing() {
        fn root() -> Element {
            rsx! {}
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        let (state, own, _) = crate::demo::opened();
        let waiting = crate::demo::waiting_agent();
        let alert = Alert {
            agent: waiting,
            kind: AlertKind::NeedsYou,
            title: String::new(),
            body: "Waits for approval: git push".to_owned(),
        };

        let raised = dom.in_scope(ScopeId::ROOT, || {
            let phone = Signal::new_in_scope(own, ScopeId::ROOT);
            let signal = Signal::new_in_scope(AppState::new(), ScopeId::ROOT);
            let machine = MachineId::of(waiting);
            let mut shell = ServerShell::new(machine, signal, phone, TerminalFeed::default());
            [vec![alert], Vec::new()].map(|alerts| {
                shell.notify(alerts, &state);
                phone.peek().banner.as_ref().map(|banner| banner.agent)
            })
        });

        assert_eq!(raised, [Some(waiting), Some(waiting)]);
    }

    #[test]
    fn the_load_is_wanted_on_the_machines_screen_and_in_the_usage_of_a_servers_agent() {
        fn root() -> Element {
            rsx! {}
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        let (mut state, own, agent) = crate::demo::opened();
        let (its_machine, other) = (MachineId::of(agent), MachineId::new(2));
        assert_ne!(its_machine, other);

        let wants = |own: PhoneState| {
            dom.in_scope(ScopeId::ROOT, || {
                let phone = Signal::new_in_scope(own, ScopeId::ROOT);
                let signal = Signal::new_in_scope(AppState::new(), ScopeId::ROOT);
                [its_machine, other].map(|machine| {
                    ServerShell::new(
                        machine,
                        signal,
                        phone,
                        crate::terminal_feed::TerminalFeed::default(),
                    )
                    .wants_load(&AppState::new())
                })
            })
        };
        let mut menu = own.clone();
        menu.picker = Some(Picker::Agent(agent));
        let mut blocks = own.clone();
        blocks.open_block(&mut state, agent, Block::Tasks);
        let mut servers = own.clone();
        servers.open_mcp_servers(&mut state, agent);
        let mut machines = PhoneState::default();
        machines.open(Screen::Machines);

        assert_eq!(wants(own), [false, false], "the chat shows no load");
        assert_eq!(wants(menu), [true, false]);
        assert_eq!(wants(blocks), [true, false]);
        assert_eq!(wants(servers), [false, false]);
        assert_eq!(wants(machines), [true, true]);
    }
}
