//! The connected clients, and what each one gets of what the hub sends.
//!
//! A client whose hello says `attached_output_only` gets a terminal's output only once it attached
//! to the terminal. The other output never enters the client's queue, where the events and the
//! output of the terminal it shows would wait behind it on a slow link.

use std::collections::BTreeSet;

use cockpit_protocol::{Frame, ServerMessage, TerminalChange, TerminalId, TerminalUpdate};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

/// Names a client to the hub, for the requests that change what it gets. Never used twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientId(u64);

#[cfg(test)]
impl ClientId {
    pub(super) const fn for_test(raw: u64) -> Self {
        Self(raw)
    }
}

/// The terminals whose output a client gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OutputOf {
    EveryTerminal,
    /// The terminals it attached to and did not detach from since.
    Attached(BTreeSet<TerminalId>),
}

impl OutputOf {
    fn includes(&self, terminal: TerminalId) -> bool {
        match self {
            Self::EveryTerminal => true,
            Self::Attached(attached) => attached.contains(&terminal),
        }
    }
}

struct Client {
    id: ClientId,
    frames: mpsc::Sender<Frame>,
    output_of: OutputOf,
}

#[derive(Default)]
pub(super) struct Clients {
    connected: Vec<Client>,
    /// How many clients connected in all.
    count: u64,
}

impl Clients {
    /// Adds a client, whose connection reads the other end of `frames`.
    pub(super) fn add(&mut self, frames: mpsc::Sender<Frame>, output_of: OutputOf) -> ClientId {
        self.count += 1;
        let id = ClientId(self.count);
        self.connected.push(Client {
            id,
            frames,
            output_of,
        });
        id
    }

    pub(super) fn is_connected(&self, client: ClientId) -> bool {
        self.connected.iter().any(|known| known.id == client)
    }

    /// Forgets a client whose connection ended.
    pub(super) fn remove(&mut self, client: ClientId) {
        self.connected.retain(|known| known.id != client);
    }

    /// Sends `terminal`'s output to the client from the next one on.
    pub(super) fn attach(&mut self, client: ClientId, terminal: TerminalId) {
        if let Some(attached) = self.attached_mut(client) {
            attached.insert(terminal);
        }
    }

    pub(super) fn detach(&mut self, client: ClientId, terminal: TerminalId) {
        if let Some(attached) = self.attached_mut(client) {
            attached.remove(&terminal);
        }
    }

    /// `None` for a client that gets every terminal's output, and for one that left.
    fn attached_mut(&mut self, client: ClientId) -> Option<&mut BTreeSet<TerminalId>> {
        let found = self.connected.iter_mut().find(|known| known.id == client)?;
        match &mut found.output_of {
            OutputOf::EveryTerminal => None,
            OutputOf::Attached(attached) => Some(attached),
        }
    }

    /// Sends an event to every client. One whose queue is full is dropped.
    pub(super) fn send_event(&mut self, frame: &Frame) {
        self.connected.retain(|client| {
            let sent = client.frames.try_send(frame.clone());
            if sent.is_err() {
                tracing::info!("dropped a client that reads too slowly or left");
            }
            sent.is_ok()
        });
    }

    /// Sends a message that has no number and no log to every client, but for a terminal's
    /// output and sizes, which go to the clients that get that terminal's output. A client whose
    /// queue is full misses it rather than being dropped, and so does one with no more than
    /// `spare` places left, since an event that finds the queue full drops the client.
    pub(super) fn send_unnumbered(&mut self, message: &ServerMessage, spare: usize) {
        let frame = match Frame::encode(message) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::error!(%error, "cannot encode a message: it is lost");
                return;
            }
        };
        let writer = output_writer(message);
        self.connected.retain(|client| {
            let unwanted = writer.is_some_and(|terminal| !client.output_of.includes(terminal));
            if unwanted || client.frames.capacity() <= spare {
                return !client.frames.is_closed();
            }
            match client.frames.try_send(frame.clone()) {
                Ok(()) | Err(TrySendError::Full(_)) => true,
                Err(TrySendError::Closed(_)) => false,
            }
        });
    }
}

#[cfg(test)]
impl Clients {
    /// Adds a client that gets every terminal's output.
    pub(super) fn push(&mut self, frames: mpsc::Sender<Frame>) -> ClientId {
        self.add(frames, OutputOf::EveryTerminal)
    }

    pub(super) fn len(&self) -> usize {
        self.connected.len()
    }
}

/// The terminal whose output, or whose size over it, `message` carries, if it carries one.
fn output_writer(message: &ServerMessage) -> Option<TerminalId> {
    match message {
        ServerMessage::Terminal(TerminalUpdate {
            terminal,
            change: TerminalChange::Output { .. } | TerminalChange::Resized { .. },
            ..
        }) => Some(*terminal),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(terminal: u32) -> ServerMessage {
        ServerMessage::Terminal(TerminalUpdate {
            agent: None,
            terminal: TerminalId::new(terminal),
            change: TerminalChange::Output {
                offset: 0,
                data: "bHMK".to_owned(),
            },
        })
    }

    /// Output a client does not get must not fill its queue, which would drop the client at the
    /// next event and hold back the output of the terminal it shows.
    #[test]
    fn the_output_of_other_terminals_takes_no_place_in_a_clients_queue() {
        let mut clients = Clients::default();
        let (sender, mut frames) = mpsc::channel(4);
        let client = clients.add(sender, OutputOf::Attached(BTreeSet::new()));
        clients.attach(client, TerminalId::new(1));

        for _ in 0..8 {
            clients.send_unnumbered(&output(2), 2);
        }
        clients.send_unnumbered(&output(1), 2);
        for _ in 0..3 {
            clients.send_event(&Frame::encode(&ServerMessage::Ping).unwrap());
        }

        let first = frames.try_recv().unwrap();
        assert_eq!(first, Frame::encode(&output(1)).unwrap());
        assert_eq!(clients.len(), 1, "the events found room");
    }

    #[test]
    fn a_client_that_left_goes_with_an_output_it_would_not_get() {
        let mut clients = Clients::default();
        let (sender, frames) = mpsc::channel(4);
        clients.add(sender, OutputOf::Attached(BTreeSet::new()));
        drop(frames);

        clients.send_unnumbered(&output(1), 2);

        assert_eq!(clients.len(), 0);
    }
}
