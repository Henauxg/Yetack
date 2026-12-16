//! The requests to one machine's daemon, and how their answers change the state.

use std::time::Instant;

use cockpit_app::machine::MachineId;
use cockpit_app::perf;
use cockpit_app::state::{self, AppState, Drafts, Outgoing, Purpose};
use cockpit_client::{RequestError, Requester};
use dioxus::prelude::*;
use tokio::sync::mpsc;

use crate::message::{LinkMessage, ToLink};

/// Takes the requests a machine's task finds for another machine, to the app's router.
pub type Router = mpsc::UnboundedSender<Outgoing>;

/// What a machine's task changes, and where it sends what is not for its machine.
#[derive(Clone)]
pub struct Link {
    pub machine: MachineId,
    pub state: Signal<AppState>,
    /// A signal of their own: typing changes them alone, so the views that read the state do not
    /// render again.
    pub drafts: Signal<Drafts>,
    pub router: Router,
}

impl Link {
    /// Sends each request to its machine: this one's at once, another's through the router.
    pub fn send_all(&self, requester: &Requester, requests: Vec<Outgoing>) {
        let (own, others) = split_by_machine(self.machine, requests);
        for outgoing in own {
            self.send(requester.clone(), outgoing);
        }
        for outgoing in others {
            // The router ends with the app.
            let _ = self.router.send(outgoing);
        }
    }

    /// Sends a request to the machine and applies its answer, without holding up the other
    /// requests.
    pub fn send(&self, requester: Requester, outgoing: Outgoing) {
        let link = self.clone();
        spawn(async move {
            let Outgoing {
                mut request,
                purpose,
                ..
            } = outgoing;
            let method = request.method();
            MachineId::request_to_daemon(&mut request);
            let sent = Instant::now();
            let result = requester.request(request).await.map(|mut body| {
                link.machine.answer_to_app(&mut body);
                body
            });
            if purpose == Purpose::TerminalKeys {
                if let Err(error) = result {
                    tracing::debug!(%error, "a terminal did not take a key");
                }
                return;
            }
            perf::answered(method, sent.elapsed(), &result);
            let applying = Instant::now();
            let follow_up = {
                let (mut state, mut drafts) = (link.state, link.drafts);
                let mut state = state.write();
                state::apply_response(
                    &mut state,
                    &mut drafts.write(),
                    method,
                    purpose,
                    result,
                    link.machine,
                );
                state::follow_up(&mut state, Vec::new())
            };
            perf::applied(method, applying.elapsed());
            link.send_all(&requester, follow_up);
        });
    }

    /// Answers a request with a failure, since no daemon takes it.
    pub fn refuse(&self, outgoing: Outgoing) {
        refuse(self.state, self.drafts, self.machine, outgoing);
    }

    /// Answers the requests that come until `wait` ends with a failure, since no daemon answers
    /// them. Returns at "Retry now" too, and false when the requests end, with the app.
    pub async fn refuse_until<M: LinkMessage>(
        &self,
        requests: &mut mpsc::UnboundedReceiver<M>,
        wait: impl Future<Output = ()>,
    ) -> bool {
        tokio::pin!(wait);
        loop {
            tokio::select! {
                () = &mut wait => return true,
                message = requests.recv() => match message.map(LinkMessage::into_link) {
                    Some(Some(ToLink::Retry)) => return true,
                    Some(Some(ToLink::Send(outgoing))) => self.refuse(*outgoing),
                    Some(Some(ToLink::Notifications) | None) => {}
                    None => return false,
                },
            }
        }
    }
}

/// Changes the state, then hands `send` the requests the change returns and the ones that follow
/// it. Each app's `send` takes a request to its machine.
pub fn change(
    mut state: Signal<AppState>,
    change: impl FnOnce(&mut AppState) -> Vec<Outgoing>,
    send: impl FnMut(Outgoing),
) {
    let requests = {
        let mut state = state.write();
        let requests = change(&mut state);
        state::follow_up(&mut state, requests)
    };
    requests.into_iter().for_each(send);
}

/// Answers a request for `machine` with a failure, since no daemon takes it.
pub fn refuse(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    machine: MachineId,
    outgoing: Outgoing,
) {
    let Outgoing {
        request, purpose, ..
    } = outgoing;
    // A key needs no note while the machine is away: the app shows that.
    if purpose == Purpose::TerminalKeys {
        return;
    }
    state::apply_response(
        &mut state.write(),
        &mut drafts.write(),
        request.method(),
        purpose,
        Err(RequestError::NotConnected),
        machine,
    );
}

/// The requests for `machine`, then those for the other machines.
fn split_by_machine(machine: MachineId, requests: Vec<Outgoing>) -> (Vec<Outgoing>, Vec<Outgoing>) {
    let mut own = Vec::new();
    let mut others = Vec::new();
    for mut outgoing in requests {
        if outgoing.machine() == machine {
            own.push(outgoing);
        } else {
            others.push(outgoing);
        }
    }
    (own, others)
}

#[cfg(test)]
mod tests {
    use cockpit_app::daemon_label::DaemonLabel;
    use cockpit_app::state::fixtures::{MACHINE, state_with, summary, the_machine_mut};
    use cockpit_app::state::{AgentEntry, ConnectionState, MachineState, actions};
    use cockpit_protocol::{AgentId, AgentStatus, ApprovalDecision, Method, PendingId};

    use super::*;

    #[test]
    fn a_change_sends_what_it_returns_and_what_follows_it_with_each_answer_once() {
        fn root() -> Element {
            rsx! {}
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        let agent = AgentId::new(1);
        let pending = PendingId::new("request-7".to_owned());
        let allow = || actions::answer_approval(agent, pending.clone(), ApprovalDecision::Allow);

        let sent = dom.in_scope(ScopeId::ROOT, || {
            let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
            the_machine_mut(&mut state).connection = ConnectionState::Connected;
            let state = Signal::new_in_scope(state, ScopeId::ROOT);
            let mut sent = Vec::new();
            let opened = |state: &mut AppState| {
                actions::select_agent(state, agent);
                allow()
            };
            change(state, opened, |outgoing| {
                sent.push(outgoing.request.method())
            });
            change(
                state,
                |_| allow(),
                |outgoing| sent.push(outgoing.request.method()),
            );
            sent
        });

        let answers = sent.iter().filter(|method| **method == Method::AgentAnswer);
        assert_eq!(answers.count(), 1, "{sent:?}");
        assert!(sent.contains(&Method::AgentDetails), "{sent:?}");
    }

    #[test]
    fn a_task_hands_the_requests_for_another_machine_to_the_router() {
        let devbox = MachineId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).connection = ConnectionState::Connected;
        let mut known = MachineState::new(DaemonLabel::ssh("devbox".to_owned()));
        known.connection = ConnectionState::Connected;
        state.machines.insert(devbox, known);
        let mut remote = summary(1, AgentStatus::Idle);
        remote.id = devbox.app_agent(AgentId::new(1));
        state
            .agents
            .insert(remote.id, AgentEntry::new(remote.clone()));
        state.ui.selected = Some(remote.id);

        // The first machine's task finds them after one of its own events.
        let found = state::needed_requests(&mut state);
        let (own, others) = split_by_machine(MACHINE, found);

        let about_devbox = |outgoing: &Outgoing| outgoing.request.method() == Method::AgentDetails;
        assert!(!own.iter().any(about_devbox), "{own:?}");
        assert!(others.iter().any(about_devbox), "{others:?}");
        assert!(
            others
                .into_iter()
                .all(|mut outgoing| outgoing.machine() == devbox),
            "only devbox's requests leave the first machine's task"
        );
    }
}
