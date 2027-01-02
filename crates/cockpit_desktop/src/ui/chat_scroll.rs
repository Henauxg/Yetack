//! The chat's scrolling, kept by a page script. At the bottom, the chat follows new entries.
//! Scrolled up, the entry in view stays where it is, whatever changes above or below it.
//!
//! The chat's box lays its column out from the bottom (`column-reverse`), so it keeps its
//! distance from the bottom: an entry added below would push the view up by its height.
//! Browsers that implement CSS scroll anchoring (`overflow-anchor`) correct that; WebKitGTK does
//! not, so the script does it. It tells the app only when the chat reaches or leaves its bottom,
//! and when another entry comes to the top of the view.
//!
//! Within [`NEAR_TOP_SCREENS`] of where older messages arrive, while the chat has
//! [`LOADS_OLDER_ATTRIBUTE`], it asks for them, once per first item and first item past the
//! subagent calls held before the loaded messages ([`DRAWN_FROM_ATTRIBUTE`]). The chat then draws
//! more of the rows it holds, which changes the first item, or loads the page before them, which
//! arrives below those calls ([`EARLY_ATTRIBUTE`]) and changes the second. The next ask follows if
//! the view is still near.
//!
//! Older messages arrive at the top of the column, or below those calls when it has some. At the
//! top, the view holds the first entry past them while it shows, so it moves down as a page comes.
//! A view that holds one of those calls, as after a reveal of one or while one opened fills it,
//! asks for nothing until the first entry past them shows: a page would arrive below the view and
//! leave it where it is. A click on such a call's fold keeps the call where it is as it opens.

use cockpit_app::state::{ChatReveal, RevealPlace, actions};
use cockpit_protocol::{AgentId, ItemId};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bridge::{PAGE_ATTRIBUTE, RECORDS_KEYS_ATTRIBUTE};
use crate::connection::Cockpit;
use crate::ui::find::REVEAL_EVENT;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::splitter::FILE_VIEW_ATTRIBUTE;

/// The chat's scroll box.
pub const CHAT_SCROLL_ID: &str = "chat-scroll";

/// The button that jumps to the latest entry. The script handles its clicks.
pub const JUMP_BUTTON_ID: &str = "jump-to-latest";

/// The wrapper of each entry, which the script anchors on. Its padding reaches past the entry.
pub const ENTRY_CLASS: &str = "transcript-entry";

/// A row's fold button. The script keeps one the user clicks to fold its row where it is, so the
/// row stays in view.
pub const FOLD_BUTTON_CLASS: &str = "fold-lines";

/// The class that highlights an entry the chat scrolled to, for as long as its animation runs.
pub const REVEALED_CLASS: &str = "chat-revealed";

/// Marks the chat while it can show older messages: rows it holds but has not drawn, or older
/// messages the daemon has, with none on its way. Only then does the script ask for them. The
/// chat's view writes it out, since an attribute name in `rsx!` takes no constant.
pub const LOADS_OLDER_ATTRIBUTE: &str = "data-loads-older";

/// Names the first items the chat draws, which change as older rows come. The entries' ids do not
/// tell: a run that an older page extends keeps its id. The chat's view writes it out.
pub const DRAWN_FROM_ATTRIBUTE: &str = "data-drawn-from";

/// Marks the box of the rows a run of work or of reads shows once open. An older page can add rows
/// at its start. The views write it out.
pub const GROUP_ROWS_ATTRIBUTE: &str = "data-group-rows";

/// Marks the subagent calls the chat holds before its first loaded message, which older messages
/// arrive below. The chat's view writes it out.
pub const EARLY_ATTRIBUTE: &str = "data-early";

/// How close to the bottom, in pixels, the chat still follows new entries.
const BOTTOM_THRESHOLD_PX: u16 = 40;

/// How near the place older messages arrive, in heights of the view, the chat asks for them, so
/// that they usually come before the user reaches it.
const NEAR_TOP_SCREENS: u8 = 2;

/// How many frames after older rows came the script still undoes a shift of the view by their
/// height. Chromium can make one when they come while a scroll is under way, and it shows a frame
/// or two later.
const SHIFT_FRAMES: u8 = 4;

/// The room, in pixels, above an entry the chat scrolls to.
const REVEAL_TOP_PX: u16 = 12;

/// How long after a wheel turned up the chat does not follow new entries, even at its bottom.
/// A smooth scroll spreads a notch over a few frames, and the first ones can leave the view within
/// a pixel of the bottom. A change of the content there would scroll back down and stop the notch.
/// Linux turns smooth scrolling off, but WebView2 on Windows keeps it.
const WHEEL_UP_MS: u16 = 600;

/// The largest change of the distance to the bottom, in pixels, that the browser makes alone and
/// the script does not count as a scroll. WebKitGTK scales the page by the screen's DPI, and at
/// 100 or 106 DPI a row that grows at the bottom moves the scroll by 1 px.
const ROUNDING_PX: f32 = 1.5;

/// The most new entries the jump button's badge counts; past it, it shows "99+".
const MAX_BADGE_COUNT: usize = 99;

/// Waits for its settings, then keeps the chat's place. Message and field names are serde's names
/// for `Settings`, `ScrollCommand` and `ScrollMessage`. Its logic that needs no page comes first,
/// in a file of its own that `deno test` can load.
const SCRIPT: &str = concat!(
    include_str!("chat_scroll_shift.js"),
    include_str!("chat_scroll.js")
);

#[derive(Debug, Serialize)]
struct Settings {
    chat_scroll_id: &'static str,
    entry_class: &'static str,
    fold_button_class: &'static str,
    jump_button_id: &'static str,
    /// End there is the file view's.
    file_view_attribute: &'static str,
    /// On a page of a dock, whose End is its own.
    page_attribute: &'static str,
    /// Marks the element that records a shortcut, whose keys the script leaves alone.
    records_keys_attribute: &'static str,
    revealed_class: &'static str,
    loads_older_attribute: &'static str,
    drawn_from_attribute: &'static str,
    group_rows_attribute: &'static str,
    early_attribute: &'static str,
    /// The event by which the find scrolls the chat to a match.
    find_reveal_event: &'static str,
    bottom_threshold_px: u16,
    /// The room an entry the chat scrolls to keeps above it.
    reveal_top_px: u16,
    near_top_screens: u8,
    shift_frames: u8,
    wheel_up_ms: u16,
    rounding_px: f32,
}

/// What the app tells the script once it runs.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ScrollCommand {
    /// Go to the bottom and follow new entries, as after a send.
    Jump,
    /// Scroll to an entry and highlight it.
    Reveal {
        entry_id: String,
        place: RevealPlace,
    },
    KeysBlocked {
        blocked: bool,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ScrollMessage {
    AtBottom {
        agent: u32,
        at_bottom: bool,
    },
    /// The first and the last entry in view, `None` when no entry is.
    InView {
        agent: u32,
        at_bottom: bool,
        top: Option<u32>,
        bottom: Option<u32>,
    },
    /// The view came near the top: older messages are wanted.
    NearTop {
        agent: u32,
    },
}

/// The first and the last entry in the chat's view, as the script last said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InView {
    pub agent: AgentId,
    /// As `ScrollMessage::AtBottom` says, but in the same message as the entries, so the two never
    /// disagree for a frame.
    pub at_bottom: bool,
    pub top: ItemId,
    pub bottom: ItemId,
}

/// The id of an entry's wrapper. The script reads the item back from its end.
pub fn entry_id(agent: AgentId, item: ItemId) -> String {
    format!("entry-{}-{}", agent.get(), item.get())
}

/// The id of the line of the run of work that `item` names. It ends with the item too.
pub fn run_entry_id(agent: AgentId, item: ItemId) -> String {
    format!("entry-{}-run-{}", agent.get(), item.get())
}

/// The jump to the latest entry, while the chat is scrolled up: an arrow, with the count of the
/// entries that arrived meanwhile. A click, or End, goes down; the script handles both.
#[component]
pub fn JumpToLatest(shown: bool, count: usize) -> Element {
    let badge = match count {
        0 => None,
        1..=MAX_BADGE_COUNT => Some(count.to_string()),
        _ => Some(format!("{MAX_BADGE_COUNT}+")),
    };
    let label = match count {
        0 => "Jump to the latest message".to_owned(),
        1 => "Jump to the latest message: 1 new entry".to_owned(),
        _ => format!("Jump to the latest message: {count} new entries"),
    };
    rsx! {
        button {
            id: JUMP_BUTTON_ID,
            class: if shown { "jump-latest shown" } else { "jump-latest" },
            title: "Jump to the latest message (End)",
            aria_label: label,
            aria_hidden: !shown,
            tabindex: if shown { "0" } else { "-1" },
            Icon { kind: IconKind::ArrowDown, size: 16 }
            if let Some(badge) = badge {
                span { class: "jump-badge", "{badge}" }
            }
        }
    }
}

/// The line above the first entry that arrived while the chat was scrolled up.
#[component]
pub fn NewDivider() -> Element {
    rsx! {
        div { class: "new-divider", role: "separator", "New" }
    }
}

/// Runs the script for the window's life, and keeps `in_view` on the entries in view. `in_view` is
/// a signal of its own: it changes while the user scrolls, and only the views that read it render
/// again. `near_top` takes the script's asks for older messages. `reveal` is the last reveal asked,
/// once the chat draws its entry: the script scrolls to it once.
pub fn use_chat_scroll(
    cockpit: Cockpit,
    mut in_view: Signal<Option<InView>>,
    near_top: Callback<AgentId>,
    reveal: Memo<Option<ChatReveal>>,
) {
    let script = use_hook(|| {
        let mut script = document::eval(SCRIPT);
        let settings = Settings {
            chat_scroll_id: CHAT_SCROLL_ID,
            entry_class: ENTRY_CLASS,
            fold_button_class: FOLD_BUTTON_CLASS,
            jump_button_id: JUMP_BUTTON_ID,
            file_view_attribute: FILE_VIEW_ATTRIBUTE,
            page_attribute: PAGE_ATTRIBUTE,
            records_keys_attribute: RECORDS_KEYS_ATTRIBUTE,
            revealed_class: REVEALED_CLASS,
            loads_older_attribute: LOADS_OLDER_ATTRIBUTE,
            drawn_from_attribute: DRAWN_FROM_ATTRIBUTE,
            group_rows_attribute: GROUP_ROWS_ATTRIBUTE,
            early_attribute: EARLY_ATTRIBUTE,
            find_reveal_event: REVEAL_EVENT,
            bottom_threshold_px: BOTTOM_THRESHOLD_PX,
            reveal_top_px: REVEAL_TOP_PX,
            near_top_screens: NEAR_TOP_SCREENS,
            shift_frames: SHIFT_FRAMES,
            wheel_up_ms: WHEEL_UP_MS,
            rounding_px: ROUNDING_PX,
        };
        if let Err(error) = script.send(settings) {
            tracing::warn!("cannot start the chat's scroll script: {error}");
        }
        spawn(async move {
            loop {
                match script.recv::<ScrollMessage>().await {
                    Ok(ScrollMessage::AtBottom { agent, at_bottom }) => {
                        let agent = AgentId::new(agent);
                        cockpit.update(|state| actions::chat_at_bottom(state, agent, at_bottom));
                    }
                    Ok(ScrollMessage::InView {
                        agent,
                        at_bottom,
                        top,
                        bottom,
                    }) => {
                        in_view.set(top.zip(bottom).map(|(top, bottom)| InView {
                            agent: AgentId::new(agent),
                            at_bottom,
                            top: ItemId::new(top),
                            bottom: ItemId::new(bottom),
                        }));
                    }
                    Ok(ScrollMessage::NearTop { agent }) => {
                        near_top.call(AgentId::new(agent));
                    }
                    Err(error) => {
                        tracing::warn!("the chat's scroll script stopped: {error}");
                        return;
                    }
                }
            }
        });
        script
    });
    let blocked = use_memo(move || {
        let state = cockpit.state.read();
        state.ui.dialog.is_some()
            || state.ui.popover.is_some()
            || cockpit.desktop.read().dialog.is_some()
    });
    use_effect(move || {
        let command = ScrollCommand::KeysBlocked { blocked: blocked() };
        if let Err(error) = script.send(command) {
            tracing::warn!("cannot update the chat's scroll script: {error}");
        }
    });
    let jumps = use_memo(move || cockpit.state.read().ui.chat_jumps);
    use_effect(move || {
        if jumps() == 0 {
            return;
        }
        if let Err(error) = script.send(ScrollCommand::Jump) {
            tracing::warn!("cannot take the chat to its bottom: {error}");
        }
    });
    // A reveal goes to the script once: its entry is drawn again each time its agent opens.
    let mut sent = use_hook(|| CopyValue::new(None::<ChatReveal>));
    use_effect(move || {
        let Some(reveal) = reveal() else {
            return;
        };
        if *sent.peek() == Some(reveal) {
            return;
        }
        sent.set(Some(reveal));
        let command = ScrollCommand::Reveal {
            entry_id: entry_id(reveal.agent, reveal.item),
            place: reveal.place,
        };
        if let Err(error) = script.send(command) {
            tracing::warn!("cannot scroll the chat to an entry: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// The script reads and writes these fields by name: a rename in Rust would make it read
    /// `undefined`, with no error.
    #[test]
    fn the_fields_the_script_reads_and_sends_are_pinned() {
        let settings = Settings {
            chat_scroll_id: CHAT_SCROLL_ID,
            entry_class: ENTRY_CLASS,
            fold_button_class: FOLD_BUTTON_CLASS,
            jump_button_id: JUMP_BUTTON_ID,
            file_view_attribute: FILE_VIEW_ATTRIBUTE,
            page_attribute: PAGE_ATTRIBUTE,
            records_keys_attribute: RECORDS_KEYS_ATTRIBUTE,
            revealed_class: REVEALED_CLASS,
            loads_older_attribute: LOADS_OLDER_ATTRIBUTE,
            drawn_from_attribute: DRAWN_FROM_ATTRIBUTE,
            group_rows_attribute: GROUP_ROWS_ATTRIBUTE,
            early_attribute: EARLY_ATTRIBUTE,
            find_reveal_event: REVEAL_EVENT,
            bottom_threshold_px: BOTTOM_THRESHOLD_PX,
            reveal_top_px: REVEAL_TOP_PX,
            near_top_screens: NEAR_TOP_SCREENS,
            shift_frames: SHIFT_FRAMES,
            wheel_up_ms: WHEEL_UP_MS,
            rounding_px: ROUNDING_PX,
        };
        let message: ScrollMessage =
            serde_json::from_value(json!({ "type": "at_bottom", "agent": 7, "at_bottom": false }))
                .unwrap();

        assert_eq!(
            serde_json::to_value(settings).unwrap(),
            json!({
                "chat_scroll_id": "chat-scroll",
                "entry_class": "transcript-entry",
                "fold_button_class": "fold-lines",
                "jump_button_id": "jump-to-latest",
                "file_view_attribute": "data-file-view",
                "page_attribute": "data-page",
                "records_keys_attribute": "data-records-keys",
                "revealed_class": "chat-revealed",
                "loads_older_attribute": "data-loads-older",
                "drawn_from_attribute": "data-drawn-from",
                "group_rows_attribute": "data-group-rows",
                "early_attribute": "data-early",
                "find_reveal_event": "yetack-find-reveal",
                "bottom_threshold_px": 40,
                "reveal_top_px": 12,
                "near_top_screens": 2,
                "shift_frames": 4,
                "wheel_up_ms": 600,
                "rounding_px": 1.5,
            })
        );
        assert!(matches!(
            message,
            ScrollMessage::AtBottom {
                agent: 7,
                at_bottom: false
            }
        ));
        let near_top: ScrollMessage =
            serde_json::from_value(json!({ "type": "near_top", "agent": 7 })).unwrap();
        assert!(matches!(near_top, ScrollMessage::NearTop { agent: 7 }));
        assert_eq!(entry_id(AgentId::new(3), ItemId::new(12)), "entry-3-12");
        let in_view = |top: Value, bottom: Value| -> ScrollMessage {
            serde_json::from_value(json!({
                "type": "in_view",
                "agent": 7,
                "at_bottom": false,
                "top": top,
                "bottom": bottom,
            }))
            .unwrap()
        };
        assert!(matches!(
            in_view(json!(12), json!(15)),
            ScrollMessage::InView {
                agent: 7,
                at_bottom: false,
                top: Some(12),
                bottom: Some(15)
            }
        ));
        assert!(matches!(
            in_view(Value::Null, Value::Null),
            ScrollMessage::InView {
                agent: 7,
                at_bottom: false,
                top: None,
                bottom: None
            }
        ));
        assert_eq!(
            serde_json::to_value(ScrollCommand::Jump).unwrap(),
            json!({ "type": "jump" })
        );
        assert_eq!(
            serde_json::to_value(ScrollCommand::Reveal {
                entry_id: "entry-1-2".to_owned(),
                place: RevealPlace::Top,
            })
            .unwrap(),
            json!({ "type": "reveal", "entry_id": "entry-1-2", "place": "top" })
        );
        assert_eq!(
            serde_json::to_value(ScrollCommand::KeysBlocked { blocked: true }).unwrap(),
            json!({ "type": "keys_blocked", "blocked": true })
        );
    }
}
