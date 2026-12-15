//! An agent's page, until the phone has a chat.

use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::app::agent_title;
use super::icons::IconKind;
use super::parts::{AppBar, Empty, Lead};
use crate::phone::Phone;

#[component]
pub fn AgentPage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let title = agent_title(&phone.state.read(), agent);
    rsx! {
        AppBar { title, lead: Lead::Back }
        main { class: "page-scroll",
            Empty {
                icon: IconKind::Info,
                title: "Not built yet",
                text: "The agent's chat comes to the phone later. Open it in Yetack on a computer.",
            }
        }
    }
}
