use dioxus::prelude::*;

use super::add_server::AddServer;
use super::agent_page::AgentPage;
use super::agents::Agents;
use super::images::ImageViewer;
use super::machines::Machines;
use super::notes::Notes;
use super::pickers::PickerSheet;
use super::presence::use_presence;
use super::ssh_key::SshKey;
use super::stopped::Stopped;
use crate::phone::{Phone, use_clock, use_phone};
use crate::phone_state::{MAX_SCREENS, Screen};
use crate::startup::Startup;

/// Names the page, says when the app comes back in front, and gives the system's back gesture
/// something to press: the top screen's own way back, or that of the menu or the image over it.
/// `yetackBack` returns false when nothing is left to close, which `MainActivity` reads. The
/// renderer's page has a title of its own, which a second `<title>` would not replace. It also
/// measures the device pixel that the spinner's squares fall on, as the page's `--device-px`.
const PAGE_SCRIPT: &str = include_str!("app.js");

#[component]
pub fn App() -> Element {
    let startup: Startup = use_context();
    let phone = use_phone(startup);
    use_clock();
    use_future(move || async move {
        let mut page = document::eval(PAGE_SCRIPT);
        while page.recv::<bool>().await.is_ok() {
            phone.in_front();
        }
    });
    let covered = {
        let phone = phone.phone.read();
        !phone.screens.is_empty() || phone.is_covered()
    };
    rsx! {
        div { class: "app",
            div { class: "screen", inert: covered.then_some(true), Agents {} }
            for depth in 0..MAX_SCREENS {
                Layer { key: "{depth}", depth }
            }
            ImageViewer {}
            Notes {}
            PickerSheet {}
        }
    }
}

/// The screen at `depth` over the agents list.
#[component]
fn Layer(depth: usize) -> Element {
    let phone: Phone = use_context();
    let (screen, top) = {
        let phone = phone.phone.read();
        (
            phone.screens.get(depth).copied(),
            phone.screens.len() == depth + 1 && !phone.is_covered(),
        )
    };
    let Some(shown) = use_presence(screen) else {
        return rsx! {};
    };
    let under = shown.leaving || !top;
    rsx! {
        div {
            // A screen that takes another's place mounts afresh.
            key: "{shown.opening}-{shown.value:?}",
            class: if shown.leaving { "screen layer leaving" } else { "screen layer" },
            inert: under.then_some(true),
            match shown.value {
                Screen::Machines => rsx! { Machines {} },
                Screen::AddServer => rsx! { AddServer {} },
                Screen::SshKey => rsx! { SshKey {} },
                Screen::Stop(machine) => rsx! { Stopped { machine } },
                Screen::Agent(agent) => rsx! { AgentPage { agent } },
            }
        }
    }
}
