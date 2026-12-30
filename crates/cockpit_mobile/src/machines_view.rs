//! The machines as their screen draws them: a card per server, with its connection and its load.

use std::time::{Instant, SystemTime};

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::{self, LoadLevel, LoadView};
use cockpit_app::state::machine_status::{self, StatusAction, Tone};
use cockpit_app::state::machines::{self, MachineRow, RowNote};
use cockpit_app::state::update_offer::GapKind;
use cockpit_app::state::{AppState, ConnectionState, MachineState};
use cockpit_protocol::{ServerLoad, Timestamp};

use crate::needs_user::NeedsUser;
use crate::phone_state::PhoneState;

#[derive(Debug, Clone, PartialEq)]
pub struct MachineCard {
    pub machine: MachineId,
    pub name: String,
    pub tone: CardTone,
    pub chip: &'static str,
    /// "2 agents · 0.5.0".
    pub detail: String,
    pub note: Option<CardNote>,
    pub buttons: CardButtons,
    /// The server answers no request when it should. The card's edge is red.
    pub down: bool,
    pub load: Option<CardLoad>,
    /// Its profiles, as many as it last listed.
    pub profiles: usize,
}

/// The color of a card's chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardTone {
    Connected,
    Waiting,
    Stopped,
    /// The user disconnected it: grey.
    Off,
}

impl CardTone {
    pub fn class(self) -> &'static str {
        match self {
            Self::Connected => "ok",
            Self::Waiting => "wait",
            Self::Stopped => "down",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardNote {
    pub text: String,
    /// When the app tries again.
    pub retry: Option<RowNote>,
}

impl CardNote {
    /// Its text at `now`, which a countdown needs.
    pub fn text(&self, now: Instant) -> String {
        match self.retry {
            Some(retry) => format!("{} {}", self.text, retry.text(now)),
            None => self.text.clone(),
        }
    }
}

/// The buttons at a card's foot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardButtons {
    /// The user disconnected the server.
    Connect,
    /// Disconnect, and what the server needs.
    Disconnect(Option<CardAction>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    Retry,
    /// Opens the question the server waits with.
    Settle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CardLoad {
    pub cpu: LoadLine,
    pub memory: LoadLine,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadLine {
    pub percent: u8,
    pub text: String,
    pub level: LoadLevel,
}

impl CardLoad {
    fn new(server: &ServerLoad) -> Self {
        let line = |percent, text| LoadLine {
            percent,
            text,
            level: LoadLevel::from_percent(percent),
        };
        Self {
            cpu: line(
                machine_load::cpu_percent(server),
                format!("{} / {} cores", format::cores(server.cpu), server.cores),
            ),
            memory: line(
                machine_load::memory_percent(server),
                format::memory_of(server.memory_used_bytes, server.memory_total_bytes),
            ),
        }
    }
}

/// What the app says of a server that waits for the user: the card's chip and its note.
pub struct StopWords {
    pub chip: &'static str,
    pub note: String,
}

pub fn stop_words(needs: &NeedsUser) -> StopWords {
    let (chip, note) = match needs {
        NeedsUser::UnknownHostKey(_) => (
            "Not confirmed",
            "Check its host key before the first connection.".to_owned(),
        ),
        NeedsUser::HostKeyChanged(_) => (
            "Host key changed",
            "The app stopped before logging in.".to_owned(),
        ),
        NeedsUser::KeyRefused { user } => (
            "Key refused",
            format!("It does not let this phone in as {user}."),
        ),
        NeedsUser::SignTimeout => (
            "Not signed",
            "This phone's key did not sign in time.".to_owned(),
        ),
        NeedsUser::SignFailed(_) => (
            "Not signed",
            "This phone's key did not sign the login.".to_owned(),
        ),
        NeedsUser::NoKey(_) => ("No key", "The app cannot open this phone's key.".to_owned()),
        NeedsUser::KnownHostsDamaged { .. } => (
            "Not connected",
            "It waits for the list of host keys.".to_owned(),
        ),
    };
    StopWords { chip, note }
}

/// Whether a machine needs a look: the agents list then marks its button. A first attempt does
/// not, nor does a server the user disconnected.
pub fn needs_a_look(state: &AppState, phone: &PhoneState) -> bool {
    !phone.stops.is_empty()
        || state
            .machines
            .all()
            .any(|(_, known)| match &known.connection {
                ConnectionState::Connecting { attempt } => {
                    *attempt > 1 || known.retries_by_itself()
                }
                ConnectionState::Off => false,
                ConnectionState::Connected | ConnectionState::Disconnected { .. } => {
                    let tone = machine_status::status(known).tone;
                    matches!(tone, Tone::Down | Tone::Notice)
                }
            })
}

pub fn cards(state: &AppState, phone: &PhoneState) -> Vec<MachineCard> {
    machines::rows(state, |_, known| machine_status::status(known))
        .into_iter()
        .filter_map(|row| {
            let known = state.machines.get(row.machine)?;
            Some(card(phone, known, row))
        })
        .collect()
}

fn card(phone: &PhoneState, known: &MachineState, row: MachineRow) -> MachineCard {
    let mut parts = Vec::new();
    if row.agents > 0 || known.is_connected() {
        parts.push(format::count(row.agents, "agent", "agents"));
    }
    if let Some(version) = version(known) {
        parts.push(version);
    }
    if !known.is_connected()
        && let Some(time) = phone.last_seen.get(&row.machine)
        && let Some(time) = hour_and_minute(*time)
    {
        parts.push(format!("last seen {time}"));
    }
    let load = match phone.loads.get(&row.machine) {
        Some(LoadView::Known(load)) if known.is_connected() => Some(CardLoad::new(&load.server)),
        _ => None,
    };
    let mut card = MachineCard {
        machine: row.machine,
        name: row.name.name,
        tone: CardTone::Waiting,
        chip: row.chip,
        detail: parts.join(" · "),
        note: None,
        buttons: CardButtons::Disconnect(None),
        down: false,
        load,
        profiles: known.profiles.len(),
    };
    if known.is_off() {
        card.tone = CardTone::Off;
        card.buttons = CardButtons::Connect;
        return card;
    }
    if let Some(needs) = phone.stops.get(&row.machine) {
        let words = stop_words(needs);
        card.chip = words.chip;
        card.tone = match needs {
            NeedsUser::HostKeyChanged(_) => CardTone::Stopped,
            _ => CardTone::Waiting,
        };
        card.down = card.tone == CardTone::Stopped;
        card.note = Some(CardNote {
            text: words.note,
            retry: None,
        });
        // The banner over the cards settles a damaged list for every server at once.
        card.buttons = CardButtons::Disconnect(
            (!matches!(needs, NeedsUser::KnownHostsDamaged { .. })).then_some(CardAction::Settle),
        );
        return card;
    }
    if row.tone == Tone::Fine {
        card.tone = CardTone::Connected;
    }
    // The shared state's links for updates and starts run over the ssh program, which a phone
    // lacks: the notes say what to do on a computer.
    let gap = known.version_gap.as_ref().map(|gap| gap.kind);
    card.note = match gap {
        Some(GapKind::OlderProtocol) => Some(
            "Its daemon is older than this app. Update it from Yetack on a computer.".to_owned(),
        ),
        Some(GapKind::NewerProtocol) => {
            Some("Its daemon is newer than this app. Update this app.".to_owned())
        }
        Some(GapKind::OtherBuild | GapKind::NewerRelease) | None => {
            row.error.as_deref().map(format::sentence)
        }
    }
    .map(|text| CardNote {
        text,
        retry: row.note.filter(|note| {
            matches!(note, RowNote::RetryAt(_) | RowNote::Retrying) && gap.is_none()
        }),
    });
    card.down = row.tone == Tone::Down && gap.is_none();
    card.buttons = CardButtons::Disconnect(retries(known).then_some(CardAction::Retry));
    card
}

/// Whether the app waits before it tries the machine again.
fn retries(known: &MachineState) -> bool {
    let offered = machine_status::status(known)
        .line
        .is_some_and(|line| line.actions.contains(&StatusAction::Retry));
    let refused = known
        .version_gap
        .as_ref()
        .is_some_and(|gap| matches!(gap.kind, GapKind::OlderProtocol | GapKind::NewerProtocol));
    offered || refused
}

/// The release its daemon runs, or the one the daemon named when it refused the app.
fn version(known: &MachineState) -> Option<String> {
    let refused = known
        .version_gap
        .as_ref()
        .and_then(|gap| gap.daemon.as_ref());
    let version = refused.map(|daemon| &daemon.version).or(known
        .daemon_version
        .as_ref()
        .filter(|_| known.is_connected()))?;
    Some(version.to_string())
}

fn hour_and_minute(time: SystemTime) -> Option<String> {
    let moment = Timestamp::from_system_time(time)?;
    // "14:02:11".
    let text = format::time_of_day(moment)?;
    Some(text.rsplit_once(':')?.0.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::state::{LastError, disconnect};
    use cockpit_client::ssh_key::PublicKey;

    use super::*;
    use crate::demo;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID0o7o/Tsk9iPIMFMw13k/npUcF3TBbplGrfVSYSgQyW";
    const ATLAS: MachineId = MachineId::new(2);

    fn named<'cards>(cards: &'cards [MachineCard], name: &str) -> &'cards MachineCard {
        cards.iter().find(|card| card.name == name).unwrap()
    }

    #[test]
    fn each_connection_has_its_words() {
        let (state, phone) = demo::agents();

        let cards = cards(&state, &phone);

        let chips: Vec<(&str, &str)> = cards
            .iter()
            .map(|card| (card.name.as_str(), card.chip))
            .collect();
        assert_eq!(
            chips,
            [
                ("kestrel", "Connected"),
                ("atlas", "Connected"),
                ("moth", "Not connected"),
                ("heron", "Older version"),
            ]
        );
        let kestrel = named(&cards, "kestrel");
        assert_eq!(kestrel.tone, CardTone::Connected);
        assert_eq!(kestrel.detail, "2 agents · 0.5.0");
        assert_eq!(kestrel.note, None);
        assert_eq!(kestrel.buttons, CardButtons::Disconnect(None));
        assert_eq!(kestrel.profiles, 5);
        let load = kestrel.load.as_ref().unwrap();
        assert_eq!(
            (load.cpu.percent, load.cpu.text.as_str()),
            (41, "6.6 / 16 cores")
        );
        let moth = named(&cards, "moth");
        assert!(moth.down && moth.load.is_none());
        assert_eq!(
            moth.buttons,
            CardButtons::Disconnect(Some(CardAction::Retry))
        );
        assert_eq!(moth.profiles, 0);
        let heron = named(&cards, "heron");
        assert_eq!(heron.detail, "0.4.2");
        assert!(!heron.down);
        assert!(heron.note.as_ref().unwrap().text.contains("on a computer"));
    }

    #[test]
    fn a_lost_link_counts_down_to_its_next_try() {
        let (mut state, phone) = demo::agents();
        let now = Instant::now();
        state.machines.get_mut(ATLAS).unwrap().connection = ConnectionState::Disconnected {
            error: "the daemon closed the connection".to_owned(),
            retry_at: Some(now + Duration::from_secs(6)),
        };

        let cards = cards(&state, &phone);

        let atlas = named(&cards, "atlas");
        assert_eq!(
            atlas.note.as_ref().unwrap().text(now),
            "The daemon closed the connection. Retrying in 6 s."
        );
        assert_eq!(atlas.load, None);

        let known = state.machines.get_mut(ATLAS).unwrap();
        known.connecting(2, LastError::Keep);
        let trying = super::cards(&state, &phone);
        let trying = named(&trying, "atlas");
        assert_eq!(
            trying.note.as_ref().unwrap().text(now),
            "The daemon closed the connection. Retrying now."
        );
        assert_eq!((trying.chip, trying.buttons), (atlas.chip, atlas.buttons));
    }

    #[test]
    fn a_stop_hides_the_retries() {
        let (mut state, mut phone) = demo::agents();
        state.machines.get_mut(ATLAS).unwrap().connection = ConnectionState::Disconnected {
            error: "the key is not the one".to_owned(),
            retry_at: Some(Instant::now() + Duration::from_secs(6)),
        };
        let key = PublicKey::from_openssh(KEY).unwrap();
        phone.stopped(ATLAS, NeedsUser::HostKeyChanged(key));

        let cards = cards(&state, &phone);

        let atlas = named(&cards, "atlas");
        assert_eq!(atlas.chip, "Host key changed");
        assert_eq!(atlas.tone, CardTone::Stopped);
        assert!(atlas.down);
        assert_eq!(
            atlas.buttons,
            CardButtons::Disconnect(Some(CardAction::Settle))
        );
        assert_eq!(atlas.note.as_ref().unwrap().retry, None);
    }

    #[test]
    fn a_disconnected_server_is_grey_and_only_offers_to_connect() {
        let (mut state, mut phone) = demo::agents();
        let atlas = |state: &AppState, phone: &PhoneState| {
            let cards = cards(state, phone);
            named(&cards, "atlas").clone()
        };
        assert_ne!(atlas(&state, &phone).buttons, CardButtons::Connect);
        phone.stopped(ATLAS, NeedsUser::SignTimeout);

        assert!(disconnect::disconnect(&mut state, ATLAS));
        phone.disconnected(ATLAS, /* was_connected */ true);

        let shown = atlas(&state, &phone);
        assert_eq!(shown.buttons, CardButtons::Connect);
        assert!(!shown.down);
        assert_eq!((shown.chip, shown.tone), ("Disconnected", CardTone::Off));
        assert_eq!(shown.note, None);
        assert_eq!(shown.load, None);
        assert!(shown.detail.contains("last seen"), "{}", shown.detail);
    }

    #[test]
    fn a_retry_keeps_the_mark_and_a_disconnected_server_has_none() {
        let (mut state, phone) = demo::agents();
        let others: Vec<MachineId> = state
            .machines
            .all()
            .map(|(machine, _)| machine)
            .filter(|&machine| machine != ATLAS)
            .collect();
        for machine in others {
            state.machines.remove(machine);
        }
        let known = state.machines.get_mut(ATLAS).unwrap();
        known.lost("unreachable".to_owned(), Some(Instant::now()));
        known.connecting(1, LastError::Keep);
        let retrying = needs_a_look(&state, &phone);

        assert!(disconnect::disconnect(&mut state, ATLAS));

        assert!(retrying);
        assert!(!needs_a_look(&state, &phone));
    }

    #[test]
    fn a_damaged_list_of_host_keys_leaves_the_cards_no_button() {
        let (state, mut phone) = demo::agents();
        phone.stopped(ATLAS, NeedsUser::KnownHostsDamaged { line: 3 });

        let cards = cards(&state, &phone);

        let atlas = named(&cards, "atlas");
        assert_eq!(atlas.chip, "Not connected");
        assert_eq!(atlas.tone, CardTone::Waiting);
        assert_eq!(atlas.buttons, CardButtons::Disconnect(None));
        assert_eq!(
            atlas.note.as_ref().unwrap().text(Instant::now()),
            "It waits for the list of host keys."
        );
    }

    #[test]
    fn a_machine_that_connects_for_the_first_time_needs_no_look() {
        let mut state = AppState::new();
        let mut phone = PhoneState::default();
        assert!(!needs_a_look(&state, &phone));

        let (demo, _) = demo::agents();
        let connecting = MachineState::new(demo.machines.get(ATLAS).unwrap().daemon.clone());
        state.machines.insert(ATLAS, connecting);
        assert!(!needs_a_look(&state, &phone));

        phone.stopped(ATLAS, NeedsUser::SignTimeout);
        assert!(needs_a_look(&state, &phone));

        phone.resumed(ATLAS);
        state.machines.get_mut(ATLAS).unwrap().connection = ConnectionState::Disconnected {
            error: "unreachable".to_owned(),
            retry_at: Some(Instant::now()),
        };
        assert!(needs_a_look(&state, &phone));
    }
}
