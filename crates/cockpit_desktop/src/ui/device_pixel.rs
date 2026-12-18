//! The length of a device pixel in CSS pixels, as the page's `--device-px`: the spinner's squares
//! fall on whole device pixels with it. WebKitGTK scales a page for the screen's DPI by zooming
//! it, so no media query tells the scale, and only the page's `devicePixelRatio` does.

use dioxus::prelude::*;

/// Installs the script once per window. Its listener outlives the hook.
pub fn use_device_pixel() {
    use_hook(|| {
        // Nothing comes back: the script answers no message.
        let _ = document::eval(SCRIPT);
    });
}

/// Sets the property, and again when the ratio changes: at a resize, or a move to another screen.
const SCRIPT: &str = include_str!("device_pixel.js");
