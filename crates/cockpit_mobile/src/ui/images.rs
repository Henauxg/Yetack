//! An image's thumbnail, and the image over the whole screen that a tap on one opens.

use std::sync::Arc;

use cockpit_app::render::ImageSize;
use cockpit_protocol::Image;
use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::presence::use_presence;
use crate::page_images::PageImages;
use crate::phone::Phone;

/// Zooms the image of the frame whose id it receives: a pinch, a double tap, and a drag once
/// zoomed. Its geometry comes first, in a file of its own that `deno test` can load.
const ZOOM_SCRIPT: &str = concat!(include_str!("zoom.js"), include_str!("image_zoom.js"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailSize {
    /// The image whole, up to a width and a height.
    Message,
    /// A small box the image fills, beside a name.
    Small,
}

/// The most pixels of an image the phone draws, four bytes each: a small file can hold far more,
/// and the web view would end the app for want of memory. Claude takes none larger either.
const MOST_PIXELS: u64 = 64_000_000;

/// The images of a message, one under the other.
#[component]
pub fn Thumbnails(images: Vec<Arc<Image>>) -> Element {
    rsx! {
        for (index , image) in images.into_iter().enumerate() {
            Thumbnail { key: "{index}", image, size: ThumbnailSize::Message }
        }
    }
}

/// An image that a tap opens over the whole screen.
#[component]
pub fn Thumbnail(
    image: Arc<Image>,
    size: ThumbnailSize,
    /// Its place among others, which a screen reader says.
    number: Option<usize>,
) -> Element {
    let phone: Phone = use_context();
    let images: PageImages = use_context();
    let pixels = ImageSize::of(&image);
    let (class, room) = match size {
        ThumbnailSize::Message => ("thumbnail message", pixels.map(ImageSize::room_style)),
        ThumbnailSize::Small => ("thumbnail small", None),
    };
    if pixels.is_some_and(|size| size.pixels() > MOST_PIXELS) {
        return rsx! {
            span { class: "{class} too-large", "Too large to show" }
        };
    }
    let address = images.address(&image);
    let label = match number {
        Some(number) => format!("Show image {number}"),
        None => "Show the image".to_owned(),
    };
    rsx! {
        button {
            class,
            r#type: "button",
            aria_label: label,
            onclick: move |_| phone.view_image(Arc::clone(&image)),
            img { src: address, alt: "", style: room, decoding: "async", draggable: false }
        }
    }
}

/// The image the user opened, on black, over every screen.
#[component]
pub fn ImageViewer() -> Element {
    let phone: Phone = use_context();
    let images: PageImages = use_context();
    let image = phone.phone.read().viewed_image.clone();
    let Some(shown) = use_presence(image) else {
        return rsx! {};
    };
    rsx! {
        // A key counts on the root of a loop alone: another image mounts afresh, with no zoom.
        for shown in [shown] {
            div {
                key: "{shown.opening}",
                class: if shown.leaving { "image-viewer leaving" } else { "image-viewer" },
                inert: shown.leaving.then_some(true),
                role: "dialog",
                aria_label: "Image",
                div {
                    id: "image-frame-{shown.opening}",
                    class: "image-frame",
                    onmounted: move |_| {
                        let frame_id = format!("image-frame-{}", shown.opening);
                        if let Err(error) = document::eval(ZOOM_SCRIPT).send(frame_id) {
                            tracing::warn!("cannot zoom the image: {error}");
                        }
                    },
                    img { src: images.address(&shown.value), alt: "Attached image", draggable: false }
                }
                button {
                    class: "tap image-close",
                    r#type: "button",
                    "data-back": true,
                    aria_label: "Close the image",
                    onclick: move |_| phone.back(),
                    Icon { kind: IconKind::Close, size: 22 }
                }
            }
        }
    }
}
