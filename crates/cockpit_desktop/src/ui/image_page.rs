//! An image's page, a tab of the docks (`ui/pages.rs`): an image attached to a message, or an
//! image of a task's prompt.

use cockpit_app::path_style::PathStyle;
use cockpit_app::state::pages::PageKey;
use cockpit_app::state::{ImageView, actions};
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::zoom::ZoomImage;

/// An image page's frame, before its page's key: it takes the focus when the user opens the
/// image, so that Ctrl+0 and Ctrl+= reach it.
const IMAGE_VIEW_FRAME_ID: &str = "image-view-frame";

/// What the full view calls an image attached to a message, which has no file.
const ATTACHED_IMAGE: &str = "Attached image";

/// An image's page, at its own size until Ctrl+wheel zooms it. An agent's image file also opens
/// in the file view from there.
#[component]
pub(super) fn ImagePage(page: PageKey, view: ImageView) -> Element {
    let cockpit: Cockpit = use_context();
    let ImageView { agent, path, image } = view;
    let frame_id = bridge::page_element_id(IMAGE_VIEW_FRAME_ID, page);
    let wants_focus = use_memo(move || cockpit.state.read().ui.pages.wants_focus(page));
    let focus_id = frame_id.clone();
    use_effect(move || {
        if wants_focus() {
            cockpit.update(|state| {
                state.ui.pages.take_focus(page);
            });
            bridge::focus_field(&focus_id);
        }
    });
    let (full, name) = match &path {
        Some(path) => {
            let full = path.to_string_lossy().into_owned();
            let name = PathStyle::of(path)
                .file_name(&full)
                .unwrap_or(&full)
                .to_owned();
            (Some(full), name)
        }
        None => (None, ATTACHED_IMAGE.to_owned()),
    };
    rsx! {
        div { class: "page-form image-view", aria_label: "{name}",
            div { class: "page-head",
                h2 { class: "image-view-name", title: full, "{name}" }
                span { class: "key-hint", "Ctrl+wheel zooms" }
                if let (Some(path), Some(agent)) = (path, agent) {
                    button {
                        class: "button",
                        onclick: move |_| {
                            let path = path.clone();
                            cockpit.update(|state| actions::open_file(state, agent, path, None));
                        },
                        "Open in the file view"
                    }
                }
            }
            ZoomImage { image, alt: name.clone(), id: frame_id }
        }
    }
}
