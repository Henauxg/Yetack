//! The notification levels in the window: the sidebar's bell for the whole app, the header's tag
//! for the selected agent, and the choices both open, which the row menu shows too.

use cockpit_app::format;
use cockpit_app::prefs::NotificationLevel;
use cockpit_app::state::{Popover, notification_levels};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;
use strum::VariantArray;

use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::{Presence, use_presence};

/// A choice, as the menus list it.
pub fn choice_label(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::All => "All",
        NotificationLevel::NeedsYou => "Only when it needs you",
        NotificationLevel::Off => "Off",
    }
}

/// A choice in a few words, as the row menu's "Notifications" row shows the current one.
pub fn short_label(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::NeedsYou => "Needs you",
        NotificationLevel::All | NotificationLevel::Off => choice_label(level),
    }
}

fn app_label(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::All => "Notifications: all",
        NotificationLevel::NeedsYou => "Notifications: only when an agent needs you",
        NotificationLevel::Off => "Notifications are off",
    }
}

/// The level's bell: crossed out when off, with a grey "?" for "needs you" only. Neither has a
/// color, so that a quieter level does not look like a notification that waits.
#[component]
pub fn LevelIcon(level: NotificationLevel, size: u16) -> Element {
    match level {
        NotificationLevel::Off => rsx! {
            Icon { kind: IconKind::BellOff, size }
        },
        NotificationLevel::All | NotificationLevel::NeedsYou => rsx! {
            span { class: "level-bell", style: "font-size: {size}px",
                Icon { kind: IconKind::Bell, size }
                if level == NotificationLevel::NeedsYou {
                    span { class: "bell-mark", aria_hidden: true, "?" }
                }
            }
        },
    }
}

/// The app's three levels, the current one checked.
#[component]
fn AppChoices(level: NotificationLevel) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        for &choice in NotificationLevel::VARIANTS {
            ChoiceRow {
                key: "{choice_label(choice)}",
                label: choice_label(choice),
                chosen: choice == level,
                onpick: move |()| cockpit.set_app_notifications(choice),
            }
        }
    }
}

/// An agent's choices: "Like the app", with the level that gives now, then the three overrides.
#[component]
pub fn AgentChoices(
    agent: AgentId,
    own: Option<NotificationLevel>,
    app: NotificationLevel,
) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        button {
            class: if own.is_none() { "menu-item notification-choice chosen" } else { "menu-item notification-choice" },
            role: "menuitemradio",
            aria_checked: own.is_none(),
            onclick: move |_| cockpit.set_agent_notifications(agent, None),
            span { class: "menu-label",
                "{FOLLOW_LABEL}"
                span { class: "menu-follow", " \u{b7} {override_word(app)}" }
            }
            if own.is_none() {
                Icon { kind: IconKind::Check, size: 14 }
            }
        }
        div { class: "menu-divider" }
        span { class: "menu-title menu-section", "{OVERRIDE_TITLE}" }
        for &choice in NotificationLevel::VARIANTS {
            ChoiceRow {
                key: "{choice_label(choice)}",
                label: choice_label(choice),
                chosen: own == Some(choice),
                onpick: move |()| cockpit.set_agent_notifications(agent, Some(choice)),
            }
        }
    }
}

#[component]
fn ChoiceRow(label: &'static str, chosen: bool, onpick: EventHandler<()>) -> Element {
    rsx! {
        button {
            class: if chosen { "menu-item notification-choice chosen" } else { "menu-item notification-choice" },
            role: "menuitemradio",
            aria_checked: chosen,
            onclick: move |_| onpick.call(()),
            span { class: "menu-label", "{label}" }
            if chosen {
                Icon { kind: IconKind::Check, size: 14 }
            }
        }
    }
}

/// The choice that makes an agent follow the app's level.
pub const FOLLOW_LABEL: &str = "Like the app";

/// The heading above an agent's own levels.
pub const OVERRIDE_TITLE: &str = "Override";

/// An agent's override, as its header tag and its row's bell say it.
pub fn override_label(level: NotificationLevel) -> String {
    format!("{OVERRIDE_TITLE}: {}", override_word(level))
}

/// A level in lower case, after "Override:" or "Like the app ·".
pub fn override_word(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::All => "all",
        NotificationLevel::NeedsYou => "only when it needs you",
        NotificationLevel::Off => "off",
    }
}

/// The offer's button, which puts the agents on the app's new level.
fn accept_label(level: NotificationLevel, count: usize) -> &'static str {
    match (level, count) {
        (NotificationLevel::All, 1) => "Set it to all",
        (NotificationLevel::All, _) => "Set them to all",
        (NotificationLevel::NeedsYou, 1) => "Set it to needs you",
        (NotificationLevel::NeedsYou, _) => "Set them to needs you",
        (NotificationLevel::Off, 1) => "Turn it off",
        (NotificationLevel::Off, _) => "Turn them off",
    }
}

/// What the offer's box lists, which it keeps while it folds away.
#[derive(Clone)]
struct OfferShown {
    level: NotificationLevel,
    agents: Vec<OfferedAgent>,
}

#[derive(Clone)]
struct OfferedAgent {
    agent: AgentId,
    title: String,
    own: NotificationLevel,
}

/// After a change of the app's level, the agents that override it, and the offer to put them on
/// it too. The bell's menu and Settings show it.
#[component]
pub fn OverrideOfferBox() -> Element {
    let cockpit: Cockpit = use_context();
    let offer = {
        let state = cockpit.state.read();
        state.ui.notification_offer.as_ref().and_then(|offer| {
            let agents: Vec<OfferedAgent> = offer
                .agents
                .iter()
                .filter_map(|&agent| {
                    let title = state.agents.get(&agent)?.summary.title.clone();
                    let own = notification_levels::agent_override(&state, agent)?;
                    Some(OfferedAgent { agent, title, own })
                })
                .collect();
            (!agents.is_empty()).then_some(OfferShown {
                level: offer.level,
                agents,
            })
        })
    };
    let Some(shown) = use_presence(offer) else {
        return rsx! {};
    };
    let OfferShown { level, agents } = shown.value;
    let count = agents.len();
    rsx! {
        div {
            class: if shown.leaving { "override-offer-fold leaving" } else { "override-offer-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "override-offer-clip",
                div { class: "override-offer", role: "group", aria_label: "Agents that override the app",
                    span { {format::count(count, "agent overrides it.", "agents override it.")} }
                    span { class: "override-offer-agents",
                        for OfferedAgent { agent, title, own } in agents {
                            span {
                                key: "{agent.get()}",
                                class: "override-offer-agent",
                                title: "{title}: {override_word(own)}",
                                "{title}: {override_word(own)}"
                            }
                        }
                    }
                    div { class: "override-offer-buttons",
                        button {
                            class: "button small",
                            title: if count == 1 { "It keeps its override" } else { "They keep their overrides" },
                            onclick: move |_| cockpit.change_notifications(notification_levels::decline_offer),
                            "Keep"
                        }
                        button {
                            class: "button small primary",
                            title: if count == 1 { "It follows the app again" } else { "They follow the app again" },
                            onclick: move |_| cockpit.change_notifications(notification_levels::accept_offer),
                            "{accept_label(level, count)}"
                        }
                    }
                }
            }
        }
    }
}

/// The sidebar's bell, which sets the app's level.
#[component]
pub fn AppBell() -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let level = notification_levels::app_level(&state);
    let open = state.ui.popover == Some(Popover::AppNotifications);
    let label = app_label(level);
    let class = match (level, open) {
        (NotificationLevel::Off, true) => "icon-button app-bell off active",
        (NotificationLevel::Off, false) => "icon-button app-bell off",
        (_, true) => "icon-button app-bell active",
        (_, false) => "icon-button app-bell",
    };
    rsx! {
        div { class: "bell-anchor",
            button {
                class,
                title: if open { String::new() } else { label.to_owned() },
                aria_label: "{label}",
                aria_expanded: open,
                onclick: move |_| cockpit.update(notification_levels::toggle_app_menu),
                LevelIcon { level, size: 16 }
            }
            Presence { open,
                div { class: "popover menu compact-menu notification-menu app-notifications", role: "menu",
                    span { class: "menu-title", "Notifications for the app" }
                    AppChoices { level }
                    OverrideOfferBox {}
                    p { class: "menu-note", "Agents without an override follow it, new ones too." }
                }
            }
        }
    }
}

/// The header's tag for an agent that overrides the app's level, which opens its choices.
#[component]
pub fn AgentNotificationTag(agent: AgentId) -> Element {
    let cockpit: Cockpit = use_context();
    let state = cockpit.state.read();
    let own = notification_levels::agent_override(&state, agent);
    let app = notification_levels::app_level(&state);
    let open = state.ui.popover == Some(Popover::AgentNotifications);
    // While it leaves, the tag keeps the level it showed.
    let Some(shown) = use_presence(own) else {
        return rsx! {};
    };
    let shown_level = shown.value;
    rsx! {
        div {
            class: if shown.leaving { "presence leaving" } else { "presence" },
            inert: shown.leaving.then_some(true),
            span { class: "tag-anchor",
                button {
                    class: if open { "notification-tag open" } else { "notification-tag" },
                    title: if open { String::new() } else { format!("{}. Click to change it.", override_label(shown_level)) },
                    aria_expanded: open,
                    onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::AgentNotifications)),
                    LevelIcon { level: shown_level, size: 12 }
                    span { class: "notification-tag-text", "{override_label(shown_level)}" }
                }
                Presence { open,
                    div { class: "popover menu compact-menu notification-menu agent-notifications", role: "menu",
                        span { class: "menu-title", "This agent's notifications" }
                        AgentChoices { agent, own, app }
                    }
                }
            }
        }
    }
}
