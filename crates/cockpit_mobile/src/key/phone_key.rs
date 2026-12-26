use std::error::Error;

use cockpit_client::ssh_key::{HashAlg, PublicKey};
use cockpit_client::{ClientKey, SshSigner};

/// The comment of the key's line, which tells it apart in a server's `authorized_keys`.
const COMMENT: &str = "yetack-phone";

/// Where the app's key is made and kept.
pub trait KeyStore: Send + 'static {
    type Error: Error + Send + Sync + 'static;

    /// The key, made on first use. It may take seconds, and blocks meanwhile.
    fn open(&self) -> Result<PhoneKey, Self::Error>;
}

/// Where the private part of the key is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "android"),
    expect(dead_code, reason = "Android's places, which the demo shows one of")
)]
pub enum KeyPlace {
    /// A file of the app's own folder.
    #[cfg_attr(target_os = "android", expect(dead_code, reason = "the window's key"))]
    File,
    /// A chip of its own in the phone.
    StrongBox,
    /// The phone's processor, apart from Android.
    TrustedEnvironment,
    /// Android itself, on a phone without secure hardware.
    Software,
    /// The Keystore, which did not say where in it.
    Keystore,
}

/// The key the app logs in with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneKey {
    client_key: ClientKey,
    public: PublicKey,
    place: KeyPlace,
}

impl PhoneKey {
    pub fn new(signer: impl SshSigner + 'static, place: KeyPlace) -> Self {
        let public = PublicKey::new(signer.public_key().key_data().clone(), COMMENT);
        Self {
            client_key: ClientKey::new(signer),
            public,
            place,
        }
    }

    pub fn client_key(&self) -> &ClientKey {
        &self.client_key
    }

    pub fn place(&self) -> KeyPlace {
        self.place
    }

    /// The line a server's `authorized_keys` takes.
    pub fn line(&self) -> String {
        // Only an algorithm name that is not ASCII fails, and these keys' names are ASCII.
        self.public.to_openssh().unwrap_or_default()
    }

    /// As `ssh-keygen -l` prints it.
    pub fn fingerprint(&self) -> String {
        self.public.fingerprint(HashAlg::Sha256).to_string()
    }
}
