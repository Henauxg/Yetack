//! What a page needs to show an image: its address, its type, and its size before it is decoded.

use std::io::Cursor;

use cockpit_protocol::{Image, ImageMediaType};
use image::metadata::Orientation;
use image::{ImageFormat, ImageReader};

/// The type a MIME type names, `None` for one Claude does not read. The protocol's serde names are
/// the MIME types, so its parsing decides.
pub fn image_media_type(mime: &str) -> Option<ImageMediaType> {
    serde_json::from_value(serde_json::Value::String(mime.to_owned())).ok()
}

/// The MIME types of the images Claude reads, as a file input's `accept` names them.
pub fn accepted_image_types() -> Vec<String> {
    use strum::VariantArray;

    ImageMediaType::VARIANTS
        .iter()
        .copied()
        .map(image_mime_type)
        .collect()
}

/// A `data:` URL that shows an image in the page.
pub fn image_url(image: &Image) -> String {
    format!(
        "data:{};base64,{}",
        image_mime_type(image.media_type),
        image.data.as_str()
    )
}

/// The MIME type of an image, as a page or a response names it.
pub fn image_mime_type(media_type: ImageMediaType) -> String {
    match serde_json::to_value(media_type) {
        Ok(serde_json::Value::String(mime)) => mime,
        Ok(_) | Err(_) => String::new(),
    }
}

/// An image's size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

impl ImageSize {
    /// The size the web view draws the image at, from the file's header, without decoding its
    /// pixels. The web view turns an image as its Exif data says, as a phone's photo needs. `None`
    /// when the header does not read.
    pub fn of(image: &Image) -> Option<Self> {
        use image::ImageDecoder as _;

        let bytes = image.data.decode().ok()?;
        let format = match image.media_type {
            ImageMediaType::Png => ImageFormat::Png,
            ImageMediaType::Jpeg => ImageFormat::Jpeg,
            ImageMediaType::Gif => ImageFormat::Gif,
            ImageMediaType::Webp => ImageFormat::WebP,
        };
        let mut decoder = ImageReader::with_format(Cursor::new(bytes), format)
            .into_decoder()
            .ok()?;
        let (width, height) = decoder.dimensions();
        let turned = matches!(
            decoder.orientation().ok()?,
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        );
        let (width, height) = if turned {
            (height, width)
        } else {
            (width, height)
        };
        (width > 0 && height > 0).then_some(Self { width, height })
    }

    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The style that gives the image its room before the web view decodes it: its own width,
    /// narrower when it is taller than the page's `--chat-image-height`, with its shape. The style
    /// sheet narrows it to its column.
    pub fn room_style(self) -> String {
        let Self { width, height } = self;
        let width_style =
            format!("width: min({width}px, calc(var(--chat-image-height) * {width} / {height}));");
        format!("{width_style} aspect-ratio: {width} / {height};")
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Base64;

    use super::*;

    #[test]
    fn media_types_follow_the_protocol() {
        assert_eq!(image_media_type("image/png"), Some(ImageMediaType::Png));
        assert_eq!(image_media_type("image/tiff"), None);
        assert_eq!(
            accepted_image_types(),
            ["image/png", "image/jpeg", "image/gif", "image/webp"]
        );
    }

    #[test]
    fn an_images_address_holds_its_type_and_its_bytes() {
        let image = Image {
            media_type: ImageMediaType::Webp,
            data: Base64::new("UklGRg==".to_owned()),
        };

        assert_eq!(image_url(&image), "data:image/webp;base64,UklGRg==");
    }

    /// The size comes from the header, and a header that does not read gives none.
    #[test]
    fn an_image_reads_its_size_from_its_header() {
        let mut file = Cursor::new(Vec::new());
        image::RgbaImage::new(900, 60)
            .write_to(&mut file, ImageFormat::Png)
            .unwrap();
        let wide = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(&file.into_inner()),
        };
        let mislabelled = Image {
            media_type: ImageMediaType::Jpeg,
            data: wide.data.clone(),
        };
        let cut_short = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        };

        assert_eq!(
            ImageSize::of(&wide),
            Some(ImageSize {
                width: 900,
                height: 60
            })
        );
        assert_eq!(ImageSize::of(&mislabelled), None);
        assert_eq!(ImageSize::of(&cut_short), None);
    }

    /// A photo stored on its side, with Exif data that turns it, as a phone writes it: the web
    /// view draws it turned, so its size is the turned one.
    #[test]
    fn a_photo_turned_by_its_exif_data_reads_turned() {
        use image::codecs::jpeg::JpegEncoder;
        use image::{ExtendedColorType, ImageEncoder as _, RgbImage};

        // A TIFF header, big endian, then one entry: the orientation (0x0112), a short, 6 for a
        // quarter turn clockwise.
        let exif = vec![
            0x4d, 0x4d, 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0,
            0,
        ];
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new(&mut file);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(
                RgbImage::new(40, 30).as_raw(),
                40,
                30,
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        let photo = Image {
            media_type: ImageMediaType::Jpeg,
            data: Base64::encode(&file),
        };

        assert_eq!(
            ImageSize::of(&photo),
            Some(ImageSize {
                width: 30,
                height: 40
            })
        );
    }

    /// A wide, short picture keeps its own height: its width is its own, and its shape holds as
    /// the column narrows it.
    #[test]
    fn an_image_takes_its_own_size_up_to_the_chat_height() {
        let strip = ImageSize {
            width: 900,
            height: 60,
        };

        assert_eq!(
            strip.room_style(),
            "width: min(900px, calc(var(--chat-image-height) * 900 / 60)); aspect-ratio: 900 / 60;"
        );
    }
}
