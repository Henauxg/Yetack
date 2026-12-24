//! The clients that show a terminal, and which of them leads it.
//!
//! A shell lays its output out for one size, and reads each answer to its queries, so one client
//! at a time gives the size and the answers: the one the user typed on last, or before any typing,
//! the one that opened the terminal. Once it leaves, the one that led before it leads again.

use cockpit_protocol::TerminalSize;

use crate::hub::clients::ClientId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Viewer {
    client: ClientId,
    /// The size of the client's screen.
    size: TerminalSize,
}

/// Each client once: those that never led, the last one to come first, then those that did, the
/// one that leads last.
#[derive(Debug, Default)]
pub(super) struct Viewers(Vec<Viewer>);

impl Viewers {
    pub(super) fn opened_by(client: ClientId, size: TerminalSize) -> Self {
        Self(vec![Viewer { client, size }])
    }

    /// Notes that `client` shows the terminal, on a screen of `size` when it gave none. It leads
    /// only when no other client shows the terminal.
    pub(super) fn show(&mut self, client: ClientId, size: TerminalSize) {
        if !self.0.iter().any(|viewer| viewer.client == client) {
            self.0.insert(0, Viewer { client, size });
        }
    }

    /// Notes that `client` shows the terminal on a screen of `size`.
    pub(super) fn resize(&mut self, client: ClientId, size: TerminalSize) {
        match self.0.iter_mut().find(|viewer| viewer.client == client) {
            Some(viewer) => viewer.size = size,
            None => self.show(client, size),
        }
    }

    /// Notes that the user typed on `client`, which leads from now on. `size` is its screen's when
    /// it gave none.
    pub(super) fn typed(&mut self, client: ClientId, size: TerminalSize) {
        let known = self.0.iter().position(|viewer| viewer.client == client);
        let viewer = known.map_or(Viewer { client, size }, |index| self.0.remove(index));
        self.0.push(viewer);
    }

    pub(super) fn leave(&mut self, client: ClientId) {
        self.0.retain(|viewer| viewer.client != client);
    }

    /// Whether the shell gets the answers of `client`'s terminal to its queries.
    pub(super) fn takes_answers_of(&self, client: ClientId) -> bool {
        self.0.last().is_none_or(|lead| lead.client == client)
    }

    /// The size of the screen of the client that leads. `None` when no client shows the terminal.
    pub(super) fn size(&self) -> Option<TerminalSize> {
        self.0.last().map(|lead| lead.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: ClientId = ClientId::for_test(1);
    const PHONE: ClientId = ClientId::for_test(2);
    const OTHER: ClientId = ClientId::for_test(3);

    fn size(cols: u16) -> TerminalSize {
        TerminalSize { cols, rows: 24 }
    }

    fn lead_cols(viewers: &Viewers) -> Option<u16> {
        viewers.size().map(|size| size.cols)
    }

    #[test]
    fn the_client_that_opened_it_leads_until_the_user_types_on_another() {
        let mut viewers = Viewers::opened_by(DESKTOP, size(80));

        viewers.resize(DESKTOP, size(120));
        viewers.resize(PHONE, size(50));
        let shown = (lead_cols(&viewers), viewers.takes_answers_of(PHONE));
        viewers.typed(PHONE, size(120));
        let typed = (lead_cols(&viewers), viewers.takes_answers_of(PHONE));

        assert_eq!(shown, (Some(120), false));
        assert_eq!(typed, (Some(50), true), "its own size, which it gave");
        assert!(!viewers.takes_answers_of(DESKTOP));
    }

    #[test]
    fn a_client_that_leaves_gives_the_lead_back_to_the_one_before_it() {
        let mut viewers = Viewers::opened_by(DESKTOP, size(120));
        viewers.show(PHONE, size(50));
        viewers.show(OTHER, size(90));
        viewers.typed(PHONE, size(120));
        viewers.typed(OTHER, size(120));

        let mut led = vec![lead_cols(&viewers)];
        for client in [OTHER, PHONE, DESKTOP] {
            viewers.leave(client);
            led.push(lead_cols(&viewers));
        }

        assert_eq!(led, [Some(90), Some(50), Some(120), None]);
    }

    #[test]
    fn a_client_that_leaves_without_the_lead_changes_nothing() {
        let mut viewers = Viewers::opened_by(DESKTOP, size(120));
        viewers.show(PHONE, size(50));

        viewers.leave(PHONE);

        assert_eq!(lead_cols(&viewers), Some(120));
        assert!(viewers.takes_answers_of(DESKTOP));
    }

    /// A terminal that no client shows any more, as after every client lost its connection.
    #[test]
    fn the_first_client_to_come_leads_a_terminal_that_none_shows() {
        let mut viewers = Viewers::default();
        let answers_at_first = viewers.takes_answers_of(PHONE);

        viewers.show(PHONE, size(50));
        viewers.show(DESKTOP, size(120));

        assert!(answers_at_first);
        assert_eq!(lead_cols(&viewers), Some(50));
    }

    /// A phone says its size, then attaches, before it knows the terminal's size.
    #[test]
    fn a_client_that_shows_it_again_keeps_the_size_it_gave() {
        let mut viewers = Viewers::opened_by(DESKTOP, size(120));

        viewers.resize(PHONE, size(50));
        viewers.show(PHONE, size(120));
        viewers.typed(PHONE, size(120));

        assert_eq!(lead_cols(&viewers), Some(50));
    }

    #[test]
    fn a_client_that_types_without_a_size_takes_the_one_given() {
        let mut viewers = Viewers::opened_by(DESKTOP, size(120));

        viewers.typed(PHONE, size(120));
        viewers.leave(DESKTOP);

        assert_eq!(lead_cols(&viewers), Some(120));
        assert!(viewers.takes_answers_of(PHONE));
    }
}
