//! What differs between the phone and the phone-sized window of a computer: the app's folder, the
//! key's store, the clipboard, opening a link and the launch.

#[cfg(target_os = "android")]
mod android;
mod image_requests;
#[cfg(not(target_os = "android"))]
mod window;

#[cfg(target_os = "android")]
pub use android::{Android, JavaError, Platform, has_pin, launch, reopens_page};
#[cfg(not(target_os = "android"))]
pub use window::{Platform, has_pin, launch, reopens_page};
