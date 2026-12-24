//! The sign-in box on an MCP server's page: "Sign in" while the server needs it, then how the
//! sign-in goes (see `state/mcp_sign_in.rs`).

use std::time::Instant;

use cockpit_app::state::codex_mcp_login::TerminalSignIn;
use cockpit_app::state::mcp_reconnect;
use cockpit_app::state::mcp_sign_in::{self, Finish, SignIn};
use cockpit_app::state::mcp_sign_in_box::{self, BoxTone, SignInStage};
use cockpit_app::state::mcp_sign_in_page::SignInPage;
use cockpit_protocol::{AgentId, McpServer};
use dioxus::dioxus_core::spawn_forever;
use dioxus::prelude::*;

use crate::browser;
use crate::connection::{Clock, Cockpit};
use crate::ui::presence::use_presence;
use crate::ui::profiles::CommandBox;

/// What a listener's failure calls the device the app runs on.
const THIS_DEVICE: &str = "this computer";

fn box_class(tone: BoxTone) -> &'static str {
    match tone {
        BoxTone::Done => "mcp-sign-in-box done-box",
        BoxTone::Failed => "mcp-sign-in-box error-box",
        BoxTone::Waiting => "mcp-sign-in-box warning-box",
    }
}

#[component]
pub fn SignInBox(agent: AgentId, server: McpServer, machine: String) -> Element {
    let cockpit: Cockpit = use_context();
    let clock: Clock = use_context();
    let current = SignInStage::of(&cockpit.state.read(), agent, &server, Instant::now());
    // "Signed in" leaves after a few seconds: the clock's tick renders the box again.
    if matches!(current, Some(SignInStage::Step(SignIn::SignedIn { .. }))) {
        let _ = (clock.0)();
    }
    // The box folds shut as it leaves, once the server connected.
    let Some(shown) = use_presence(current) else {
        return rsx! {};
    };
    let class = box_class(shown.value.tone());
    rsx! {
        div {
            key: "{shown.opening}",
            class: if shown.leaving { "mcp-sign-in leaving" } else { "mcp-sign-in" },
            role: "status",
            inert: shown.leaving.then_some(true),
            div { class: "mcp-sign-in-body",
                div { class: "{class}",
                    SignInBody { agent, server: server.name, stage: shown.value, machine }
                }
            }
        }
    }
}

#[component]
fn SignInBody(agent: AgentId, server: String, stage: SignInStage, machine: String) -> Element {
    let cockpit: Cockpit = use_context();
    let start_server = server.clone();
    let start = move |_| {
        let server = start_server.clone();
        cockpit.change(|state| mcp_sign_in::start(state, agent, &server));
        cockpit_link::drive_sign_ins(cockpit.state, cockpit.sender(), THIS_DEVICE, move |url| {
            open_page(cockpit, url);
        });
    };
    if let Some(text) = stage.busy_words() {
        return rsx! {
            p { class: "mcp-sign-in-text busy", aria_busy: true,
                span { class: "spinner", aria_hidden: true }
                "{text}"
            }
        };
    }
    match stage {
        SignInStage::Offer => rsx! {
            div { class: "mcp-sign-in-offer",
                p { class: "mcp-sign-in-text", "{mcp_sign_in_box::offer_text(&server)}" }
                button {
                    class: "button primary small",
                    title: mcp_sign_in_box::sign_in_title(&machine),
                    onclick: start,
                    "{mcp_sign_in_box::SIGN_IN}"
                }
            }
        },
        SignInStage::Step(SignIn::ToOpen(waiting)) => rsx! {
            ToOpen { agent, server, page: waiting.page }
        },
        SignInStage::InTerminal(sign_in) => rsx! {
            p { class: "mcp-sign-in-text",
                "{mcp_sign_in_box::in_terminal_text(&server, &machine, &sign_in)}"
            }
            if let TerminalSignIn::Command(command) = sign_in {
                CommandBox { command }
            }
        },
        SignInStage::Step(SignIn::InBrowser(waiting)) => rsx! {
            Waiting { agent, server, page: waiting.page, finish: waiting.finish }
        },
        SignInStage::Step(SignIn::SignedIn { .. }) => rsx! {
            p { class: "mcp-sign-in-text", "{mcp_sign_in_box::SIGNED_IN}" }
        },
        SignInStage::Step(SignIn::NotConnected { status, error }) => {
            let text = mcp_sign_in_box::not_connected_text(status, error.as_deref());
            rsx! {
                p { class: "mcp-sign-in-text", "{text}" }
                div { class: "card-actions",
                    button {
                        class: "button small",
                        onclick: move |_| cockpit.change(|state| mcp_reconnect::start(state, agent, &server)),
                        "{mcp_sign_in_box::RECONNECT}"
                    }
                }
            }
        }
        SignInStage::Step(SignIn::Failed(reason)) => rsx! {
            p { class: "mcp-sign-in-text", "{mcp_sign_in_box::failed_text(&reason)}" }
            div { class: "card-actions",
                button { class: "button small", onclick: start, "{mcp_sign_in_box::TRY_AGAIN}" }
            }
            p { class: "mcp-sign-in-note", "{mcp_sign_in_box::terminal_note(&machine)}" }
        },
        // They have busy words.
        SignInStage::Checking
        | SignInStage::Step(SignIn::Starting | SignIn::Finishing(_) | SignIn::Connecting { .. }) => {
            rsx! {}
        }
    }
}

/// Where the sign-in page is, before anything opens.
#[component]
fn ToOpen(agent: AgentId, server: String, page: SignInPage) -> Element {
    let cockpit: Cockpit = use_context();
    let cancel_server = server.clone();
    let start = mcp_sign_in_box::page_start(&server);
    rsx! {
        p { class: "mcp-sign-in-text",
            "{start}"
            span { class: "mcp-site", "{page.site}" }
            "."
        }
        if page.in_the_clear {
            p { class: "mcp-sign-in-note", "{mcp_sign_in_box::IN_THE_CLEAR}" }
        }
        div { class: "card-actions",
            button {
                class: "button primary small site-button",
                onclick: move |_| cockpit.update(|state| {
                    mcp_sign_in::go_on(state, agent, &server, Instant::now());
                }),
                "{mcp_sign_in_box::go_on_label(&page.site)}"
            }
            button {
                class: "link-button",
                onclick: move |_| cockpit.update(|state| mcp_sign_in::cancel(state, agent, &cancel_server)),
                "Cancel"
            }
        }
    }
}

#[component]
fn Waiting(agent: AgentId, server: String, page: SignInPage, finish: Finish) -> Element {
    let cockpit: Cockpit = use_context();
    let SignInPage { url, site, .. } = page;
    let start = mcp_sign_in_box::in_browser_start(&server);
    let mut pasted = use_signal(String::new);
    let mut paste_error = use_signal(|| None::<&'static str>);
    let note = mcp_sign_in_box::finish_note(&finish);
    let paste_label = mcp_sign_in_box::paste_label(&finish);
    let paste_server = server.clone();
    let mut finish_with_paste = move || match mcp_sign_in::check_pasted(&pasted.read()) {
        Ok(callback_url) => {
            paste_error.set(None);
            let server = paste_server.clone();
            cockpit.change(|state| mcp_sign_in::pasted(state, agent, &server, callback_url));
        }
        Err(error) => paste_error.set(Some(error)),
    };
    let open_again = move |_| open_page(cockpit, url.clone());
    let cancel_server = server.clone();
    let mut finish_on_enter = finish_with_paste.clone();
    rsx! {
        p { class: "mcp-sign-in-text busy", aria_busy: true,
            span { class: "spinner", aria_hidden: true }
            span {
                "{start}"
                span { class: "mcp-site", "{site}" }
                "{mcp_sign_in_box::IN_BROWSER_END}"
            }
        }
        if let Some(note) = note {
            p { class: "mcp-sign-in-note", "{note}" }
        }
        if let Some(label) = paste_label {
            span { class: "mcp-sign-in-note", "{label}:" }
            div { class: "mcp-sign-in-paste",
                input {
                    class: "text-field",
                    r#type: "url",
                    placeholder: mcp_sign_in_box::PASTE_PLACEHOLDER,
                    aria_label: "{label}",
                    aria_invalid: paste_error().is_some(),
                    value: "{pasted}",
                    oninput: move |event| {
                        pasted.set(event.value());
                        paste_error.set(None);
                    },
                    onkeydown: move |event: KeyboardEvent| {
                        if event.key() == Key::Enter {
                            finish_on_enter();
                        }
                    },
                }
                button {
                    class: "button small",
                    onclick: move |_| finish_with_paste(),
                    "Finish"
                }
            }
            if let Some(error) = paste_error() {
                span { class: "mcp-sign-in-error", role: "alert", "{error}" }
            }
        }
        div { class: "card-actions",
            button { class: "link-button", onclick: open_again, "{mcp_sign_in_box::OPEN_AGAIN}" }
            button {
                class: "link-button",
                onclick: move |_| cockpit.update(|state| mcp_sign_in::cancel(state, agent, &cancel_server)),
                "Cancel"
            }
        }
    }
}

/// Opens a sign-in page in the browser, and reports a failure. The opening outlives the box.
fn open_page(cockpit: Cockpit, url: String) {
    spawn_forever(async move {
        if let Err(error) = browser::open(&url).await {
            tracing::warn!("cannot open the sign-in page: {error}");
            cockpit.update(|state| {
                state
                    .ui
                    .report(format!("Cannot open the sign-in page: {error}"));
            });
        }
    });
}
