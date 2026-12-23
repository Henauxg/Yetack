//! An image's page, a tab of the docks (`ui/pages.rs`): an image attached to a message, or an
//! image of a task's prompt.

use cockpit_app::state::ImageView;
use cockpit_app::state::pages::PageKey;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::zoom::ZoomImage;

/// An image page's frame, before its page's key: it takes the focus when the user opens the
/// image, so that Ctrl+0 and Ctrl+= reach it.
const IMAGE_VIEW_FRAME_ID: &str = "image-view-frame";

/// What the page calls its image, which has no file.
const ATTACHED_IMAGE: &str = "Attached image";

/// An image's page, at its own size until Ctrl+wheel zooms it.
#[component]
pub(super) fn ImagePage(page: PageKey, view: ImageView) -> Element {
    let cockpit: Cockpit = use_context();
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
    rsx! {
        div { class: "page-form image-view", aria_label: ATTACHED_IMAGE,
            div { class: "page-head",
                h2 { class: "image-view-name", {ATTACHED_IMAGE} }
                span { class: "key-hint", "Ctrl+wheel zooms" }
            }
            ZoomImage { image: view.image, alt: ATTACHED_IMAGE, id: frame_id }
        }
    }
}
