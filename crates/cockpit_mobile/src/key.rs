//! The phone's SSH key: one for every server, and where its private part stays.

#[cfg(any(target_os = "android", test))]
mod der;
#[cfg(not(target_os = "android"))]
mod file_key;
#[cfg(target_os = "android")]
mod keystore_key;
mod phone_key;

#[cfg(not(target_os = "android"))]
pub use file_key::FileKeyStore;
#[cfg(target_os = "android")]
pub use keystore_key::AndroidKeyStore;
pub use phone_key::{KeyPlace, KeyStore, PhoneKey};
