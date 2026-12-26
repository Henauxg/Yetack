use cockpit_app::state::folder_field::FieldOwner;
use dioxus::prelude::*;

use super::add_profile::AddProfile;
use super::add_server::AddServer;
use super::agent_map::AgentMapPage;
use super::agent_page::AgentPage;
use super::agents::Agents;
use super::banner::AgentBanner;
use super::blocks::BlocksPage;
use super::copy_profiles::CopyProfiles;
use super::file::FilePage;
use super::files::FilesPage;
use super::folder_page::FolderPage;
use super::images::ImageViewer;
use super::lock::{self, Finger, LockPage};
use super::machines::Machines;
use super::mcp::{McpServerPage, McpServersPage};
use super::model_servers::{AddModelServer, ModelServerPage};
use super::new_agent::NewAgent;
use super::notes::Notes;
use super::pickers::PickerSheet;
use super::presence::use_presence;
use super::profile_order::ProfileOrder;
use super::profiles::{ProfileList, ProfilePage};
use super::projects::{ProjectPage, ProjectsPage};
use super::relocate::RelocatePage;
use super::settings::SettingsPage;
use super::ssh_key::SshKey;
use super::stopped::Stopped;
use super::subagent_page::SubagentPage;
use super::tabs::TabsPage;
use super::terminal::TerminalPage;
use crate::dictate::{self, Voice};
use crate::phone::{Phone, use_clock, use_phone};
use crate::phone_state::{MAX_SCREENS, Screen};
use crate::startup::{Run, Startup};

/// Names the page, says when the app goes behind and comes back in front, and gives the system's back gesture
/// something to press: the top screen's own way back, or that of the menu or the image over it.
/// `yetackBack` returns false when nothing is left to close, which `MainActivity` reads. The
/// renderer's page has a title of its own, which a second `<title>` would not replace. It also
/// measures the device pixel that the spinner's squares fall on, as the page's `--device-px`.
const PAGE_SCRIPT: &str = include_str!("app.js");

#[component]
pub fn App() -> Element {
    let startup: Startup = use_context();
    let (voice, finger) = match &startup.run {
        Run::Demo(_) => (Voice::MadeUp, Finger::MadeUp),
        Run::Live(_) | Run::Still => (Voice::Users, Finger::Users),
    };
    let phone = use_phone(startup);
    dictate::use_speech(phone, voice);
    lock::use_lock(phone, finger);
    use_clock();
    use_future(move || async move {
        let mut page = document::eval(PAGE_SCRIPT);
        while let Ok(in_front) = page.recv::<bool>().await {
            if in_front {
                phone.in_front();
            } else {
                phone.behind();
            }
        }
    });
    let covered = {
        let phone = phone.phone.read();
        !phone.screens.is_empty() || phone.is_covered()
    };
    let locked = use_memo(move || phone.lock.read().is_locked());
    rsx! {
        div { class: "app", inert: locked().then_some(true),
            div { class: "screen", inert: covered.then_some(true), Agents {} }
            for depth in 0..MAX_SCREENS {
                Layer { key: "{depth}", depth }
            }
            ImageViewer {}
            AgentBanner {}
            Notes {}
            PickerSheet {}
        }
        LockPage {}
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
    rsx! {
        // A key counts on the root of a loop alone: a screen that takes another's place mounts
        // afresh.
        for shown in [shown] {
            LayerScreen {
                key: "{shown.opening}-{shown.value:?}",
                screen: shown.value,
                leaving: shown.leaving,
                top,
            }
        }
    }
}

#[component]
fn LayerScreen(screen: Screen, leaving: bool, top: bool) -> Element {
    // A screen drawn under another shows at once: it shows as the other one comes in.
    let instant = use_hook(|| !top);
    let class = if leaving {
        "screen layer leaving"
    } else if instant {
        "screen layer instant"
    } else {
        "screen layer"
    };
    rsx! {
        div { class, inert: (leaving || !top).then_some(true),
            match screen {
                Screen::NewAgent => rsx! { NewAgent {} },
                Screen::NewAgentFolder => rsx! { FolderPage { owner: FieldOwner::NewAgent } },
                Screen::Machines => rsx! { Machines {} },
                Screen::AddServer => rsx! { AddServer {} },
                Screen::SshKey => rsx! { SshKey {} },
                Screen::Settings => rsx! { SettingsPage {} },
                Screen::Stop(machine) => rsx! { Stopped { machine } },
                Screen::Projects => rsx! { ProjectsPage {} },
                Screen::Project => rsx! { ProjectPage {} },
                Screen::Profiles => rsx! { ProfileList {} },
                Screen::Profile(machine, profile) => rsx! { ProfilePage { machine, profile } },
                Screen::AddProfile => rsx! { AddProfile {} },
                Screen::ProfileOrder => rsx! { ProfileOrder {} },
                Screen::CopyProfiles => rsx! { CopyProfiles {} },
                Screen::ModelServer(machine, server) => rsx! { ModelServerPage { machine, server } },
                Screen::AddModelServer => rsx! { AddModelServer {} },
                Screen::Agent(agent) => rsx! { AgentPage { agent, leaving } },
                Screen::Tabs(agent) => rsx! { TabsPage { agent } },
                Screen::Files(agent) => rsx! { FilesPage { agent } },
                Screen::File(agent) => rsx! { FilePage { agent } },
                Screen::Terminal(agent) => rsx! { TerminalPage { agent } },
                Screen::Blocks(agent) => rsx! { BlocksPage { agent } },
                Screen::McpServers(agent) => rsx! { McpServersPage { agent } },
                Screen::McpServer(agent) => rsx! { McpServerPage { agent } },
                Screen::AgentMap(agent) => rsx! { AgentMapPage { agent } },
                Screen::Subagent(agent, item) => rsx! { SubagentPage { agent, item } },
                Screen::Relocate(agent) => rsx! { RelocatePage { agent } },
                Screen::RelocateFolder(agent) => rsx! {
                    FolderPage { owner: FieldOwner::Relocate(agent) }
                },
            }
        }
    }
}
