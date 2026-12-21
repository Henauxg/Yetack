//! The images of the message being written: choosing them, and their lines in the composer.

use std::sync::Arc;

use cockpit_app::render;
use cockpit_app::state::actions;
use cockpit_protocol::{AgentId, Base64, Image, ImageMediaType, MAX_PROMPT_IMAGE_BYTES};
use dioxus::dioxus_core::spawn_forever;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::composer::keep_focus;
use super::icons::{Icon, IconKind};
use super::images::{Thumbnail, ThumbnailSize};
use super::parts::Fold;
use super::presence::EXIT;
use crate::message_images::{Attachment, Attachments};
use crate::phone::Phone;

/// Opens the system's file chooser, then reads the images picked. What Claude does not read as it
/// is becomes a JPEG. Field names are serde's names for `PickSettings` and `PickReport`. Its logic
/// that needs no page comes first, in a file of its own that `deno test` can load.
const PICK_SCRIPT: &str = concat!(include_str!("image_fit.js"), include_str!("pick_images.js"));

/// The id of the script's file input.
const INPUT_ID: &str = "image-input";

/// The longest side of the JPEG the page makes, in pixels: a screenshot's text stays readable.
const LONGEST_SIDE: u32 = 2000;

/// The most pixels of an image that goes as it is. A phone's screenshot has fewer, and a photo
/// more: at its own size, two or three would fill a message.
const MOST_PIXELS: u32 = 5_000_000;

/// The most pixels of an image the page decodes, four bytes each.
const MOST_DECODED_PIXELS: u32 = 210_000_000;

#[derive(Debug, Serialize)]
struct PickSettings {
    input_id: &'static str,
    types: Vec<String>,
    max_bytes: usize,
    max_pixels: u32,
    max_decoded_pixels: u32,
    longest_side: u32,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PickReport {
    /// The user picked images, which the page now reads.
    Reading,
    Image {
        name: String,
        media_type: ImageMediaType,
        data: Base64,
    },
    /// The web view cannot read or decode the file.
    Unreadable {
        name: String,
        reason: String,
    },
    Done,
}

/// Lets the user choose images, and attaches them to `agent`'s message.
pub fn choose_images(phone: Phone, agent: AgentId) {
    // The menu that asks for it closes, which would end a task of its own.
    spawn_forever(async move {
        let mut script = document::eval(PICK_SCRIPT);
        let settings = PickSettings {
            input_id: INPUT_ID,
            types: render::accepted_image_types(),
            max_bytes: MAX_PROMPT_IMAGE_BYTES,
            max_pixels: MOST_PIXELS,
            max_decoded_pixels: MOST_DECODED_PIXELS,
            longest_side: LONGEST_SIDE,
        };
        if let Err(error) = script.send(settings) {
            tracing::warn!("cannot open the file chooser: {error}");
            return;
        }
        let mut reading = false;
        loop {
            match script.recv::<PickReport>().await {
                Ok(PickReport::Reading) => {
                    reading = true;
                    phone.change_phone(|own| own.attaching_started(agent));
                }
                Ok(PickReport::Image {
                    name,
                    media_type,
                    data,
                }) => attach(phone, agent, &name, Image { media_type, data }),
                Ok(PickReport::Unreadable { name, reason }) => {
                    tracing::warn!("cannot read an image: {reason}");
                    report(
                        phone,
                        format!("{name} was not attached: the phone cannot read it as an image."),
                    );
                }
                Ok(PickReport::Done) => break,
                Err(error) => {
                    tracing::warn!("the images chosen do not arrive: {error}");
                    break;
                }
            }
        }
        if reading {
            phone.change_phone(|own| own.attaching_ended(agent));
        }
    });
}

fn attach(phone: Phone, agent: AgentId, name: &str, image: Image) {
    // The agent can close while the user chooses.
    if !phone.state.peek().agents.contains_key(&agent) {
        return;
    }
    let mut drafts = phone.drafts;
    let added = actions::add_image(&mut drafts.write(), agent, image);
    if let Err(too_large) = added {
        report(phone, too_large.note(name));
    }
}

fn report(phone: Phone, note: String) {
    phone.update(|state, _| state.ui.report(note));
}

/// The + that attaches images. It spins while the page reads them.
#[component]
pub fn AttachButton(agent: AgentId, disabled: bool) -> Element {
    let phone: Phone = use_context();
    let reading = phone.phone.read().is_attaching(agent);
    rsx! {
        button {
            class: "tap",
            r#type: "button",
            aria_label: actions::MenuAction::AttachImage.label(),
            aria_busy: reading,
            disabled: disabled || reading,
            onclick: move |_| choose_images(phone, agent),
            if reading {
                span { class: "spinner", aria_hidden: true }
            } else {
                Icon { kind: IconKind::Plus, size: 20 }
            }
        }
    }
}

/// The images attached to `agent`'s message, one line each, above its text.
#[component]
pub fn AttachmentList(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let mut attachments = use_hook(|| CopyValue::new(Attachments::default()));
    let mut exits = use_signal(|| 0_u32);
    // Read on every render, so that the end of an exit renders the list again.
    exits();
    let left = {
        let drafts = phone.drafts.read();
        let images = drafts
            .draft(agent)
            .map_or(&[][..], |draft| draft.images.as_slice());
        attachments.write().follow(images)
    };
    if !left.is_empty() {
        spawn(async move {
            tokio::time::sleep(EXIT).await;
            attachments.write().forget(&left);
            exits += 1;
        });
    }
    let lines = attachments.read().lines().to_vec();
    if lines.is_empty() {
        return rsx! {};
    }
    rsx! {
        // The scroll runs in reverse, so that the image attached last shows.
        div { class: "attachments",
            div { class: "attachment-lines",
                for line in lines {
                    AttachmentLine { key: "{line.id}", agent, line }
                }
            }
        }
    }
}

#[component]
fn AttachmentLine(agent: AgentId, line: Attachment) -> Element {
    let phone: Phone = use_context();
    let Attachment {
        image,
        number,
        leaving,
        opened_with,
        ..
    } = line;
    rsx! {
        Fold { open: !leaving, instant: opened_with,
            div { class: "attachment",
                Thumbnail { image: Arc::clone(&image), size: ThumbnailSize::Small, number }
                span { class: "attachment-name", "Image {number}" }
                button {
                    class: "tap",
                    r#type: "button",
                    aria_label: "Remove image {number}",
                    onmousedown: keep_focus,
                    onclick: move |_| {
                        let mut drafts = phone.drafts;
                        let index = number.saturating_sub(1);
                        // A second tap that comes before the line goes would take the next image.
                        let holds = drafts.peek().draft(agent).is_some_and(|draft| {
                            draft.images.get(index) == Some(&*image)
                        });
                        if holds {
                            actions::remove_image(&mut drafts.write(), agent, index);
                        }
                    },
                    Icon { kind: IconKind::Close, size: 17 }
                }
            }
        }
    }
}
