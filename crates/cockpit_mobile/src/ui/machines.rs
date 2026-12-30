//! The machines: a card per server, with its connection and its load.

use std::time::Instant;

use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::LoadLevel;
use cockpit_app::state::machine_status::StatusAction;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::parts::{AppBar, Button, ButtonKind, Callout, CalloutTone, Empty, Lead, TapButton};
use super::presence::{Shown, use_presence};
use crate::machines_view::{
    self, CardAction, CardButtons, CardLoad, CardNote, LoadLine, MachineCard,
};
use crate::phone::{Clock, Phone};
use crate::phone_state::{PhoneState, Screen};

#[component]
pub fn Machines() -> Element {
    let phone: Phone = use_context();
    let cards = machines_view::cards(&phone.state.read(), &phone.phone.read());
    rsx! {
        AppBar { title: "Machines", lead: Lead::Back,
            TapButton {
                icon: IconKind::Key,
                label: "This phone's SSH key",
                onclick: move |()| phone.open(Screen::SshKey),
            }
            TapButton {
                icon: IconKind::Plus,
                label: "Add a server",
                onclick: move |()| phone.change_phone(PhoneState::open_add_server),
            }
        }
        main { class: "page-scroll",
            DamagedBanner {}
            if cards.is_empty() {
                Empty {
                    icon: IconKind::Server,
                    title: "No server yet",
                    text: "Add the servers your agents run on.",
                    Button {
                        kind: ButtonKind::Primary,
                        onclick: move |()| phone.change_phone(PhoneState::open_add_server),
                        "Add a server"
                    }
                }
            }
            div { class: "machine-cards",
                for card in cards {
                    MachineCardView { key: "{card.machine.get()}", card }
                }
            }
        }
    }
}

/// The damaged list of host keys holds every server back, so one banner says it for all.
#[component]
fn DamagedBanner() -> Element {
    let phone: Phone = use_context();
    let waiting = phone.phone.read().host_keys_damaged().next();
    let shown = use_presence(waiting.map(|(machine, _)| machine));
    rsx! {
        Fold { open: is_open(shown.as_ref()),
            if let Some(shown) = shown {
                div { class: "banner",
                    Callout { icon: IconKind::Warning, tone: CalloutTone::Red,
                        b { "The list of host keys is damaged." }
                        " The app logs in to no server until it is fixed."
                    }
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.open(Screen::Stop(shown.value)),
                        "See what to do"
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                }
            }
        }
    }
}

#[component]
fn MachineCardView(card: MachineCard) -> Element {
    let phone: Phone = use_context();
    let machine: MachineId = card.machine;
    // What a card no longer says folds shut before it goes.
    let load = use_presence(card.load);
    let note = use_presence(card.note);
    rsx! {
        article { class: if card.down { "machine-card down" } else { "machine-card" },
            div { class: "mc-head",
                span { class: "mc-icon", Icon { kind: IconKind::Server, size: 18 } }
                div { class: "mc-text",
                    h2 { class: "mc-name",
                        span { class: "ellipsis", "{card.name}" }
                        span { class: "conn {card.tone.class()}", role: "status", "{card.chip}" }
                    }
                    if !card.detail.is_empty() {
                        span { class: "mc-sub", "{card.detail}" }
                    }
                }
            }
            Fold { open: is_open(load.as_ref()),
                if let Some(load) = load {
                    LoadLines { load: load.value }
                }
            }
            if card.profiles > 0 {
                button {
                    class: "choice card-row",
                    r#type: "button",
                    onclick: move |_| phone.update(|state, own| own.open_profiles(state, machine)),
                    span { class: "choice-mark", Icon { kind: IconKind::Person, size: 18 } }
                    span { class: "choice-name", "Profiles" }
                    span { class: "count", "{card.profiles}" }
                    Icon { kind: IconKind::ChevronRight, size: 16 }
                }
            }
            Fold { open: is_open(note.as_ref()),
                if let Some(note) = note {
                    NoteView { note: note.value }
                }
            }
            CardFoot { machine, buttons: card.buttons }
        }
    }
}

fn is_open<T>(shown: Option<&Shown<T>>) -> bool {
    shown.is_some_and(|shown| !shown.leaving)
}

#[component]
fn CardFoot(machine: MachineId, buttons: CardButtons) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "mc-foot",
            match buttons {
                CardButtons::Connect => rsx! {
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.connect(machine),
                        {StatusAction::Connect.label()}
                    }
                },
                CardButtons::Disconnect(action) => rsx! {
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.disconnect(machine),
                        {StatusAction::Disconnect.label()}
                    }
                    CardActionView { machine, action }
                },
            }
        }
    }
}

/// What the server needs, which fades out as it goes.
#[component]
fn CardActionView(machine: MachineId, action: Option<CardAction>) -> Element {
    let phone: Phone = use_context();
    let Some(shown) = use_presence(action) else {
        return rsx! {};
    };
    rsx! {
        div {
            class: if shown.leaving { "mc-action leaving" } else { "mc-action" },
            inert: shown.leaving.then_some(true),
            match shown.value {
                CardAction::Retry => rsx! {
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.retry(machine),
                        "Retry now"
                    }
                },
                CardAction::Settle => rsx! {
                    Button {
                        kind: ButtonKind::Quiet,
                        onclick: move |()| phone.open(Screen::Stop(machine)),
                        "See what to do"
                        Icon { kind: IconKind::ChevronRight, size: 16 }
                    }
                },
            }
        }
    }
}

/// A part of a card, which folds open and shut.
#[component]
fn Fold(open: bool, children: Element) -> Element {
    rsx! {
        div { class: if open { "fold open" } else { "fold" }, inert: (!open).then_some(true),
            div { class: "fold-clip", {children} }
        }
    }
}

/// The countdown's part of a card, which alone reads the clock.
#[component]
fn NoteView(note: CardNote) -> Element {
    let Clock(tick) = use_context();
    // The countdown runs on the monotonic clock, and the tick renders it.
    let _ = tick();
    let text = note.text(Instant::now());
    rsx! {
        p { class: "mc-note", "{text}" }
    }
}

#[component]
fn LoadLines(load: CardLoad) -> Element {
    rsx! {
        div { class: "mc-lines",
            LoadLineView { label: "CPU", line: load.cpu }
            LoadLineView { label: "Memory", line: load.memory }
        }
    }
}

#[component]
fn LoadLineView(label: String, line: LoadLine) -> Element {
    let level = match line.level {
        LoadLevel::Normal => "",
        LoadLevel::Busy => "busy",
        LoadLevel::Saturated => "saturated",
    };
    let scale = f32::from(line.percent) / 100.0;
    rsx! {
        div { class: "load-line {level}",
            span { class: "load-label", "{label}" }
            span { class: "bar",
                span { class: "bar-fill", style: "transform: scaleX({scale})" }
            }
            span { class: "load-figure", "{line.text}" }
        }
    }
}
