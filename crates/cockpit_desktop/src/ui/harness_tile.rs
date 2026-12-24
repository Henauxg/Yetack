//! The logo of a program agents run in, alone, on a tile, or on an agent's badge.

use cockpit_app::state::agent_badge::AgentBadge;
use cockpit_app::state::product::Product;
use dioxus::prelude::*;

use crate::ui::profiles::color_style;

/// What the tile of a program without a logo shows.
const TILE_LETTERS: &str = "AC";

/// As high as the text around it. Nothing for a program without a logo. A screen reader skips it:
/// the program's name goes beside it, or in the label of its place.
#[component]
pub fn HarnessLogo(program: Product) -> Element {
    let Some(path) = program.logo_path() else {
        return rsx! {};
    };
    rsx! {
        svg {
            class: "harness-logo",
            view_box: "0 0 24 24",
            fill: "currentColor",
            fill_rule: "evenodd",
            clip_rule: "evenodd",
            "aria-hidden": "true",
            path { d: path }
        }
    }
}

#[component]
pub fn HarnessTile(program: Product) -> Element {
    rsx! {
        span { class: "harness-tile", aria_hidden: true,
            if program.logo_path().is_some() {
                HarnessLogo { program }
            } else {
                span { class: "tile-letters", "{TILE_LETTERS}" }
            }
        }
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
            if let Some(program) = logo {
                HarnessLogo { program }
            }
            if let Some(letters) = letters {
                span { aria_hidden: true, "{letters}" }
            }
            span { class: "visually-hidden", "{title}" }
        }
    }
}
