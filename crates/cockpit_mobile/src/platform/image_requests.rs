//! Answers the page's requests for its images.

use std::borrow::Cow;

use cockpit_app::render;
#[cfg(not(target_os = "android"))]
use dioxus::desktop::Config;
#[cfg(not(target_os = "android"))]
use dioxus::desktop::wry::http;
#[cfg(target_os = "android")]
use dioxus::mobile::Config;
#[cfg(target_os = "android")]
use dioxus::mobile::wry::http;

use crate::page_images::{self, PageImages};

/// Has the renderer answer the page's requests for `images`.
pub fn serve(config: Config, images: PageImages) -> Config {
    config.with_custom_protocol(page_images::SCHEME, move |_, request| {
        image_response(&images, request.uri().path())
    })
}

/// What a request for `path` gets.
fn image_response(images: &PageImages, path: &str) -> http::Response<Cow<'static, [u8]>> {
    let found = images.at(path).and_then(|image| {
        let bytes = image.data.decode().ok()?;
        let response = http::Response::builder()
            .header(
                http::header::CONTENT_TYPE,
                render::image_mime_type(image.media_type),
            )
            .body(Cow::Owned(bytes));
        response.ok()
    });
    found.unwrap_or_else(|| {
        let mut missing = http::Response::new(Cow::Borrowed(&[][..]));
        *missing.status_mut() = http::StatusCode::NOT_FOUND;
        missing
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cockpit_protocol::{Base64, Image, ImageMediaType};

    use super::*;

    fn image(data: Base64) -> Arc<Image> {
        Arc::new(Image {
            media_type: ImageMediaType::Webp,
            data,
        })
    }

    #[test]
    fn the_page_gets_an_images_bytes_and_type() {
        let images = PageImages::default();
        let shown = image(Base64::encode(b"RIFF"));
        images.address(&shown);

        let response = image_response(&images, "/1");

        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/webp");
        assert_eq!(response.body().as_ref(), b"RIFF");
    }

    #[test]
    fn a_missing_image_and_one_that_is_no_base64_are_not_found() {
        let images = PageImages::default();
        let damaged = image(Base64::new("not base64!".to_owned()));
        images.address(&damaged);

        for path in ["/1", "/2"] {
            let response = image_response(&images, path);
            assert_eq!(response.status(), http::StatusCode::NOT_FOUND, "{path}");
        }
    }
}
