//! The logo of a program agents run in, alone, on a tile, or on an agent's badge.

use cockpit_app::state::agent_badge::AgentBadge;
use cockpit_app::state::harnesses;
use cockpit_protocol::HarnessKind;
use dioxus::prelude::*;

use crate::ui::profiles::color_style;

/// As high as the text around it. A screen reader skips it: the program's name goes beside it, or
/// in the label of its place.
#[component]
pub fn HarnessLogo(harness: HarnessKind) -> Element {
    rsx! {
        svg {
            class: "harness-logo",
            view_box: "0 0 24 24",
            fill: "currentColor",
            fill_rule: "evenodd",
            clip_rule: "evenodd",
            "aria-hidden": "true",
            path { d: harnesses::logo_path(harness) }
        }
    }
}

#[component]
pub fn HarnessTile(harness: HarnessKind) -> Element {
    rsx! {
        span { class: "harness-tile", aria_hidden: true, HarnessLogo { harness } }
    }
}

/// What stands for an agent's program and profile, where a line has no room for their names.
#[component]
pub fn AgentBadgeView(badge: AgentBadge) -> Element {
    let class = badge.class();
    let AgentBadge {
        logo,
        letters,
        color,
        title,
    } = badge;
    rsx! {
        span {
            class,
            style: color.map(color_style),
            title: "{title}",
            if let Some(harness) = logo {
                HarnessLogo { harness }
            }
            if let Some(letters) = letters {
                span { aria_hidden: true, "{letters}" }
            }
            span { class: "visually-hidden", "{title}" }
        }
    }
}
