//! The phone's SSH key: one for every server, and where its private part stays.

#[cfg(target_os = "android")]
mod android_key_store;
#[cfg(any(target_os = "android", test))]
mod der;
#[cfg(not(target_os = "android"))]
mod file_key_store;
mod phone_key;

#[cfg(target_os = "android")]
pub use android_key_store::AndroidKeyStore;
#[cfg(not(target_os = "android"))]
pub use file_key_store::FileKeyStore;
pub use phone_key::{KeyPlace, KeyStore, PhoneKey};
