//! A list that a search field filters, as the new agent page's "Resume a session" list and the
//! task page's existing agent menu: typing filters, Up and Down move the highlight, Enter picks
//! the highlighted row, and the matched text is marked. The state keeps the query and the
//! highlight (`state::list_search`).

use cockpit_app::state::actions::Direction;
use cockpit_app::state::list_search;
use dioxus::prelude::*;

use crate::bridge::{self, HighlightedList};
use crate::ui::icons::{Icon, IconKind};

/// The search field, with its icon and the key that picks. It takes the focus as it mounts, then
/// follows the keyboard alone: a render that lags behind typing would put an older text back.
#[component]
pub fn SearchField(
    #[props(into)] id: String,
    #[props(into)] placeholder: String,
    #[props(into)] aria_label: String,
    /// The text it starts from.
    seed: String,
    /// The class of the box that holds the icon and the field.
    #[props(into)]
    class: String,
    /// The class of the field.
    #[props(into)]
    field_class: String,
    /// The key that picks, shown after the field.
    #[props(default)]
    hint: Option<&'static str>,
    on_input: EventHandler<String>,
    on_step: EventHandler<Direction>,
    on_enter: EventHandler<()>,
    /// Esc, besides what the page's own Esc closes.
    #[props(default)]
    on_escape: Option<EventHandler<()>>,
) -> Element {
    let focus = id.clone();
    let step = move |event: &KeyboardEvent, direction: Direction| {
        // The caret stays where it is: a text field's Up and Down would take it to an end.
        event.prevent_default();
        on_step.call(direction);
        bridge::scroll_to_highlighted(HighlightedList::DialogOrPage);
    };
    rsx! {
        div { class,
            Icon { kind: IconKind::Search, size: 16 }
            input {
                id: "{id}",
                class: field_class,
                r#type: "text",
                spellcheck: false,
                aria_label,
                placeholder,
                initial_value: "{seed}",
                onmounted: move |_| bridge::focus_field_at_end(&focus),
                oninput: move |event: FormEvent| on_input.call(event.value()),
                onkeydown: move |event: KeyboardEvent| {
                    if event.is_composing() {
                        return;
                    }
                    match event.key() {
                        Key::ArrowDown => step(&event, Direction::Down),
                        Key::ArrowUp => step(&event, Direction::Up),
                        Key::Enter => on_enter.call(()),
                        Key::Escape => {
                            if let Some(on_escape) = on_escape {
                                on_escape.call(());
                            }
                        }
                        _ => {}
                    }
                },
            }
            if let Some(hint) = hint {
                span { class: "key-hint", "{hint}" }
            }
        }
    }
}

/// The rows of a searched list. They keep the height they had as the list opened, so that the
/// list does not shrink under the pointer as the search narrows it.
#[component]
pub fn KeptRows(
    #[props(into)] id: String,
    #[props(into)] class: String,
    #[props(into)] aria_label: String,
    children: Element,
) -> Element {
    let mut kept: Signal<Option<f64>> = use_signal(|| None);
    let measured = id.clone();
    rsx! {
        div {
            id: "{id}",
            class,
            role: "listbox",
            aria_label,
            style: kept().map(|height| format!("min-height: {height}px")),
            onmounted: move |_| {
                let id = measured.clone();
                spawn(async move {
                    let script = document::eval(ROWS_HEIGHT_SCRIPT);
                    if script.send(id).is_err() {
                        return;
                    }
                    if let Ok(height) = script.join::<f64>().await {
                        kept.set(Some(height));
                    }
                });
            },
            {children}
        }
    }
}

/// The height of the element whose id it receives, without the transform of its opening.
const ROWS_HEIGHT_SCRIPT: &str = r#"
const id = await dioxus.recv();
return document.getElementById(id)?.offsetHeight ?? 0;
"#;

/// `text`, with what `query` matched marked.
#[component]
pub fn Marked(text: String, query: String) -> Element {
    let pieces = list_search::marked(&text, &query);
    rsx! {
        for (index, piece) in pieces.into_iter().enumerate() {
            if piece.matched {
                mark { key: "{index}", class: "search-hit", "{piece.text}" }
            } else {
                span { key: "{index}", "{piece.text}" }
            }
        }
    }
}
