//! The images of a prompt, the composer's and the task page's: the attach button and its file
//! input, the row of thumbnails, and where an attached or pasted image goes.

use cockpit_app::state::actions::{self, ImageTooLarge};
use cockpit_app::state::tasks::{self, TaskTab};
use cockpit_protocol::{AgentId, Base64, Image, ImageMediaType};
use dioxus::html::FileData;
use dioxus::prelude::*;

use crate::bridge;
use crate::connection::Cockpit;
use crate::ui::icons::{Icon, IconKind};

/// The prompt an image goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageTarget {
    /// The agent's draft, in the composer.
    Composer(AgentId),
    /// The prompt of the task page of that tab.
    Task(TaskTab),
}

/// Adds `image` to the prompt of `target`, unless it is over a prompt's limit.
pub fn add_image(cockpit: Cockpit, target: ImageTarget, image: Image) -> Result<(), ImageTooLarge> {
    match target {
        ImageTarget::Composer(agent) => {
            cockpit.with_drafts(|_, drafts| actions::add_image(drafts, agent, image))
        }
        ImageTarget::Task(tab) => {
            let mut added = Ok(());
            cockpit.update_with_drafts(|state, drafts| {
                added = tasks::add_image(state, drafts, tab, image);
            });
            added
        }
    }
}

fn remove_image(cockpit: Cockpit, target: ImageTarget, index: usize) {
    match target {
        ImageTarget::Composer(agent) => {
            cockpit.with_drafts(|_, drafts| actions::remove_image(drafts, agent, index));
        }
        ImageTarget::Task(tab) => {
            cockpit.update_with_drafts(|state, drafts| {
                tasks::remove_image(state, drafts, tab, index);
            });
        }
    }
}

/// The "+" that attaches images, with its hidden file input `input_id`. It takes no click while
/// `busy`.
#[component]
pub fn AttachButton(
    #[props(into)] input_id: String,
    target: ImageTarget,
    #[props(default)] busy: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    rsx! {
        label {
            class: "icon-button small",
            r#for: "{input_id}",
            title: "Attach an image, or paste a screenshot",
            aria_busy: busy,
            Icon { kind: IconKind::Plus, size: 16 }
        }
        input {
            id: "{input_id}",
            class: "hidden-input",
            r#type: "file",
            accept: accepted_images(),
            multiple: true,
            disabled: busy,
            onchange: move |event: FormEvent| async move {
                attach(cockpit, target, event.files()).await;
            },
        }
    }
}

/// The thumbnails of `images`, each with its remove button. `on_open` shows an image whole, where
/// the window can. The labels count from `numbered_after + 1`.
#[component]
pub fn Attachments(
    images: Vec<Image>,
    target: ImageTarget,
    on_open: Option<EventHandler<usize>>,
    #[props(default)] numbered_after: usize,
) -> Element {
    let cockpit: Cockpit = use_context();
    if images.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "attachments",
            for (index, image) in images.iter().enumerate() {
                span { key: "{index}", class: "attachment",
                    if let Some(on_open) = on_open {
                        button {
                            class: "attachment-open",
                            title: "Show the image",
                            aria_label: "Show image {numbered_after + index + 1}",
                            onclick: move |_| on_open.call(index),
                            img { class: "attachment-thumb", src: bridge::image_url(image), alt: "" }
                        }
                    } else {
                        img { class: "attachment-thumb", src: bridge::image_url(image), alt: "" }
                    }
                    span { class: "mono", "Image {numbered_after + index + 1}" }
                    button {
                        class: "icon-button tiny",
                        aria_label: "Remove the image",
                        onclick: move |_| remove_image(cockpit, target, index),
                        Icon { kind: IconKind::Close, size: 12 }
                    }
                }
            }
        }
    }
}

/// The `accept` list of the file input: the image types Claude reads.
fn accepted_images() -> String {
    use strum::VariantArray;

    let types: Vec<String> = ImageMediaType::VARIANTS
        .iter()
        .map(|media_type| bridge::mime_type(*media_type))
        .collect();
    types.join(",")
}

async fn attach(cockpit: Cockpit, target: ImageTarget, files: Vec<FileData>) {
    for file in files {
        let name = file.name();
        let media_type = file
            .content_type()
            .as_deref()
            .and_then(bridge::image_media_type)
            .or_else(|| ImageMediaType::from_file_name(&name));
        let Some(media_type) = media_type else {
            cockpit.update(|state| {
                state.ui.report(format!(
                    "{name} is not an image Claude reads: PNG, JPEG, GIF or WebP."
                ));
            });
            continue;
        };
        // Refused before it is read: a file far over the limit would only fill memory.
        let size = usize::try_from(file.size()).unwrap_or(usize::MAX);
        if let Err(too_large) = ImageTooLarge::check(size) {
            cockpit.update(|state| state.ui.report(too_large.note(&name)));
            continue;
        }
        match file.read_bytes().await {
            Ok(bytes) => {
                let image = Image {
                    media_type,
                    data: Base64::encode(&bytes),
                };
                if let Err(too_large) = add_image(cockpit, target, image) {
                    cockpit.update(|state| state.ui.report(too_large.note(&name)));
                }
            }
            Err(error) => {
                cockpit.update(|state| state.ui.report(format!("Cannot read {name}: {error}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_input_accepts_the_protocol_image_types() {
        assert_eq!(
            accepted_images(),
            "image/png,image/jpeg,image/gif,image/webp"
        );
    }
}
