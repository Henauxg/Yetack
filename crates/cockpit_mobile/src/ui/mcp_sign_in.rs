//! The sign-in box on an MCP server's page: "Sign in" while the server needs it, then how the
//! sign-in goes. The words and the stages are both apps' (`state::mcp_sign_in_box`).

use std::time::Instant;

use cockpit_app::state::codex_mcp_login::TerminalSignIn;
use cockpit_app::state::mcp_reconnect;
use cockpit_app::state::mcp_sign_in::{self, Finish, SignIn, Waiting};
use cockpit_app::state::mcp_sign_in_box::{self, BoxTone, SignInStage};
use cockpit_app::state::mcp_sign_in_page::SignInPage;
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::parts::{self, Button, ButtonKind, CommandBox};
use super::presence::use_presence;
use crate::phone::Phone;
use crate::platform::Platform;

/// `stage` is `None` for a server that needs no sign-in: the box then folds away.
#[component]
pub fn SignInBox(
    agent: AgentId,
    server: String,
    stage: Option<SignInStage>,
    machine: String,
) -> Element {
    let drawn = use_hook(|| stage.is_some());
    let Some(shown) = use_presence(stage) else {
        return rsx! {};
    };
    let class = parts::fold_class(&shown, drawn);
    let tone = match shown.value.tone() {
        BoxTone::Waiting => "mcp-box waits",
        BoxTone::Done => "mcp-box done",
        BoxTone::Failed => "mcp-box failed",
    };
    rsx! {
        div { class, role: "status", inert: shown.leaving.then_some(true),
            div { class: "fold-clip",
                div { class: tone,
                    Stage { agent, server, stage: shown.value, machine }
                }
            }
        }
    }
}

#[component]
fn Stage(agent: AgentId, server: String, stage: SignInStage, machine: String) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let signs_in = server.clone();
    let start = move |()| {
        phone.change(|state, _| mcp_sign_in::start(state, agent, &signs_in));
        let platform = platform.clone();
        phone.drive_sign_ins(move |url| open_page(phone, &platform, &url));
    };
    if let Some(words) = stage.busy_words() {
        return rsx! {
            Busy { words }
        };
    }
    match stage {
        SignInStage::Offer => rsx! {
            p { "{mcp_sign_in_box::offer_text(&server)}" }
            Button { kind: ButtonKind::Primary, onclick: start, "{mcp_sign_in_box::SIGN_IN}" }
            p { class: "mcp-aside", "{mcp_sign_in_box::sign_in_title(&machine)}" }
        },
        SignInStage::Step(SignIn::ToOpen(waiting)) => rsx! {
            ToOpen { agent, server, page: waiting.page }
        },
        SignInStage::InTerminal(sign_in) => rsx! {
            p { "{mcp_sign_in_box::in_terminal_text(&server, &machine, &sign_in)}" }
            if let TerminalSignIn::Command(command) = sign_in {
                CommandBox { command }
            }
        },
        SignInStage::Step(SignIn::InBrowser(waiting)) => rsx! {
            InBrowser { agent, server, waiting }
        },
        SignInStage::Step(SignIn::SignedIn { .. }) => rsx! {
            p { "{mcp_sign_in_box::SIGNED_IN}" }
        },
        SignInStage::Step(SignIn::NotConnected { status, error }) => rsx! {
            p { "{mcp_sign_in_box::not_connected_text(status, error.as_deref())}" }
            Button {
                kind: ButtonKind::Plain,
                onclick: move |()| phone.change(|state, _| mcp_reconnect::start(state, agent, &server)),
                "{mcp_sign_in_box::RECONNECT}"
            }
        },
        SignInStage::Step(SignIn::Failed(reason)) => rsx! {
            p { "{mcp_sign_in_box::failed_text(&reason)}" }
            Button { kind: ButtonKind::Plain, onclick: start, "{mcp_sign_in_box::TRY_AGAIN}" }
            p { class: "mcp-aside", "{mcp_sign_in_box::terminal_note(&machine)}" }
        },
        // They have busy words.
        SignInStage::Checking
        | SignInStage::Step(SignIn::Starting | SignIn::Finishing(_) | SignIn::Connecting { .. }) => {
            rsx! {}
        }
    }
}

#[component]
fn Busy(words: String) -> Element {
    rsx! {
        p { class: "mcp-busy", aria_busy: true,
            span { class: "spinner", aria_hidden: true }
            span { "{words}" }
        }
    }
}

/// Where the sign-in page is, before anything opens.
#[component]
fn ToOpen(agent: AgentId, server: String, page: SignInPage) -> Element {
    let phone: Phone = use_context();
    let cancels = server.clone();
    let start = mcp_sign_in_box::page_start(&server);
    rsx! {
        p {
            "{start}"
            span { class: "mcp-site", "{page.site}" }
            "."
        }
        if page.in_the_clear {
            p { class: "mcp-aside", "{mcp_sign_in_box::IN_THE_CLEAR}" }
        }
        Button {
            kind: ButtonKind::Primary,
            onclick: move |()| phone.update(|state, _| {
                mcp_sign_in::go_on(state, agent, &server, Instant::now());
            }),
            span { class: "site-label", "{mcp_sign_in_box::go_on_label(&page.site)}" }
        }
        div { class: "mcp-links",
            button {
                class: "link-button",
                r#type: "button",
                onclick: move |_| phone.update(|state, _| mcp_sign_in::cancel(state, agent, &cancels)),
                "Cancel"
            }
        }
    }
}

/// The browser shows the sign-in page: how the sign-in comes back, and the field that takes the
/// page's address when nothing listens for it.
#[component]
fn InBrowser(agent: AgentId, server: String, waiting: Waiting) -> Element {
    let phone: Phone = use_context();
    let platform: Platform = use_context();
    let mut pasted = use_signal(String::new);
    let mut paste_error = use_signal(|| None::<&'static str>);
    let Waiting { page, finish, .. } = waiting;
    let SignInPage { url, site, .. } = page;
    let start = mcp_sign_in_box::in_browser_start(&server);
    let (finishes, cancels) = (server.clone(), server.clone());
    let submit = move |event: FormEvent| {
        event.prevent_default();
        match mcp_sign_in::check_pasted(&pasted.peek()) {
            Ok(address) => {
                paste_error.set(None);
                phone.change(|state, _| mcp_sign_in::pasted(state, agent, &finishes, address));
            }
            Err(error) => paste_error.set(Some(error)),
        }
    };
    rsx! {
        p { class: "mcp-busy", aria_busy: true,
            span { class: "spinner", aria_hidden: true }
            span {
                "{start}"
                span { class: "mcp-site", "{site}" }
                "{mcp_sign_in_box::IN_BROWSER_END}"
            }
        }
        if let Some(note) = mcp_sign_in_box::finish_note(&finish) {
            p { class: "mcp-aside", "{note}" }
        }
        // Android may pause the app, and its listener, behind the browser.
        if matches!(finish, Finish::AppListens { .. }) {
            p { class: "mcp-aside", "Come back to this app once you have approved." }
        }
        if let Some(label) = mcp_sign_in_box::paste_label(&finish) {
            form { class: "mcp-paste", novalidate: true, onsubmit: submit,
                label { class: "mcp-aside",
                    "{label}:"
                    input {
                        class: if paste_error().is_some() { "text-field wrong" } else { "text-field" },
                        r#type: "url",
                        placeholder: mcp_sign_in_box::PASTE_PLACEHOLDER,
                        aria_invalid: paste_error().is_some(),
                        // Follows the keyboard alone: a render that lags behind typing would put an
                        // older text back.
                        initial_value: "",
                        oninput: move |event: FormEvent| {
                            pasted.set(event.value());
                            paste_error.set(None);
                        },
                    }
                }
                Button { kind: ButtonKind::Plain, submits: true, "Finish" }
            }
            if let Some(error) = paste_error() {
                p { class: "form-error", role: "alert", "{error}" }
            }
        }
        div { class: "mcp-links",
            button {
                class: "link-button",
                r#type: "button",
                onclick: move |_| open_page(phone, &platform, &url),
                "{mcp_sign_in_box::OPEN_AGAIN}"
            }
            button {
                class: "link-button",
                r#type: "button",
                onclick: move |_| phone.update(|state, _| mcp_sign_in::cancel(state, agent, &cancels)),
                "Cancel"
            }
        }
    }
}

/// Opens a sign-in page in the browser, and reports a failure.
fn open_page(phone: Phone, platform: &Platform, url: &str) {
    if let Err(error) = platform.open_url(url) {
        tracing::warn!("cannot open the sign-in page: {error}");
        phone.update(|state, _| {
            state
                .ui
                .report(format!("Cannot open the sign-in page: {error}"));
        });
    }
}

#[cfg(test)]
mod tests {
    use dioxus::dioxus_core::Mutation;

    use super::super::mcp::McpServerPage;
    use super::*;
    use crate::demo::{self, Scene};
    use crate::phone::testing;

    #[expect(non_snake_case, reason = "a component")]
    fn FirstAgentsServer() -> Element {
        rsx! {
            McpServerPage { agent: demo::first_agent() }
        }
    }

    /// Setting its value again would put an older text over what the user typed since.
    #[test]
    fn the_page_never_writes_the_pasted_address() {
        let (state, own) = demo::scene(Scene::McpSignIn);
        let server = own.screens.last().copied();
        let mut dom = testing::dom(demo::settled(state), own, FirstAgentsServer);

        let edits = dom.rebuild_to_vec().edits;

        let written: Vec<&str> = edits
            .iter()
            .filter_map(|edit| match edit {
                Mutation::SetAttribute { name, .. } if name.contains("value") => Some(*name),
                _ => None,
            })
            .collect();
        assert!(server.is_some());
        assert!(!written.contains(&"value"), "{written:?}");
    }
}
