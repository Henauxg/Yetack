//! The key that logs the client in, behind a trait that only ever asks for a signature.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use russh::keys::agent::AgentIdentity;
use russh::keys::ssh_key::Signature;
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PrivateKey, PublicKey, ssh_encoding};

use tokio::sync::{mpsc, oneshot};

use super::connect::InProcessSshError;

/// What `SshSigner::sign` returns.
pub type SignFuture<'data> =
    Pin<Box<dyn Future<Output = Result<Signature, SignError>> + Send + 'data>>;

/// A key that logs in to the server with the `publickey` method.
///
/// Only `sign` uses the private key, so a key that never leaves a hardware store, such as an
/// Android Keystore key, fits: `sign` hands the data to the store and turns its answer into an
/// SSH signature. A Keystore ECDSA P-256 key signs `SHA256withECDSA` in DER, which becomes an
/// `ecdsa-sha2-nistp256` signature of the integers `r` and `s`.
pub trait SshSigner: Send + Sync {
    /// The key the server's `authorized_keys` holds.
    fn public_key(&self) -> &PublicKey;

    /// Signs `data` whole, as the `publickey` method needs (RFC 4252, section 7), with the
    /// algorithm of `public_key`.
    ///
    /// It may wait for the user, for 75 seconds at most: the connection then fails with
    /// `InProcessSshError::SignTimeout`. The future is dropped then, and when the connection is
    /// given up or the server hangs up. Polling it must not block: the time limit would not run.
    fn sign<'a>(&'a self, data: &'a [u8]) -> SignFuture<'a>;
}

/// Why a key did not sign.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SignError(Box<dyn std::error::Error + Send + Sync>);

impl SignError {
    pub fn new(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(source))
    }
}

/// The key a `Transport::InProcessSsh` logs in with, shared by each of its connections.
#[derive(Clone)]
pub struct ClientKey(Arc<dyn SshSigner>);

impl ClientKey {
    pub fn new(signer: impl SshSigner + 'static) -> Self {
        Self(Arc::new(signer))
    }

    pub(crate) fn signer(&self) -> &dyn SshSigner {
        self.0.as_ref()
    }
}

/// Two keys are equal when they are the same signer.
impl PartialEq for ClientKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ClientKey {}

impl fmt::Debug for ClientKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let public_key = self.0.public_key();
        formatter
            .debug_tuple("ClientKey")
            .field(&public_key.algorithm().as_str())
            .field(&public_key.fingerprint(HashAlg::Sha256).to_string())
            .finish()
    }
}

/// A private key read from an OpenSSH key file, without a passphrase.
pub struct KeyFile {
    key: PrivateKey,
}

/// Why a key file cannot log in.
#[derive(Debug, thiserror::Error)]
pub enum KeyFileError {
    #[error("cannot read the key file {}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: russh::keys::Error,
    },
    #[error("the key file {} is a {algorithm} key: only Ed25519 and ECDSA P-256 keys log in", path.display())]
    Unsupported { path: PathBuf, algorithm: Algorithm },
}

impl KeyFile {
    /// Reads an Ed25519 or ECDSA P-256 key. Either signs without choosing a hash, as an RSA key
    /// would need to.
    pub fn load(path: &Path) -> Result<Self, KeyFileError> {
        let key =
            russh::keys::load_secret_key(path, None).map_err(|source| KeyFileError::Read {
                path: path.to_owned(),
                source,
            })?;
        match key.algorithm() {
            Algorithm::Ed25519
            | Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            } => Ok(Self { key }),
            other => Err(KeyFileError::Unsupported {
                path: path.to_owned(),
                algorithm: other,
            }),
        }
    }
}

impl SshSigner for KeyFile {
    fn public_key(&self) -> &PublicKey {
        self.key.public_key()
    }

    fn sign<'a>(&'a self, data: &'a [u8]) -> SignFuture<'a> {
        use russh::keys::signature::Signer;

        Box::pin(async move { self.key.try_sign(data).map_err(SignError::new) })
    }
}

/// Stands in for the key in russh's `publickey` login, and passes its request on to whoever keeps
/// the time of the signature.
pub(super) struct LoginSigner {
    /// `None` once it asked: a login needs one signature, and a server that asks for another would
    /// have the user confirm it.
    requests: Option<mpsc::Sender<SignRequest>>,
}

/// The data to sign for a login that waits.
pub(super) struct SignRequest {
    data: Vec<u8>,
    answer: oneshot::Sender<Signature>,
}

impl LoginSigner {
    /// The signer, and the receiver of its request.
    pub(super) fn new() -> (Self, mpsc::Receiver<SignRequest>) {
        let (requests, received) = mpsc::channel(1);
        let signer = Self {
            requests: Some(requests),
        };
        (signer, received)
    }
}

impl SignRequest {
    pub(super) fn data(&self) -> &[u8] {
        &self.data
    }

    pub(super) fn answer(self, signature: Signature) {
        // The login may have been given up.
        let _ = self.answer.send(signature);
    }
}

impl russh::Signer for LoginSigner {
    type Error = InProcessSshError;

    /// Returns the data followed by its signature.
    async fn auth_sign(
        &mut self,
        _key: &AgentIdentity,
        _hash_alg: Option<HashAlg>,
        to_sign: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        use ssh_encoding::Encode;

        let Some(requests) = self.requests.take() else {
            return Err(InProcessSshError::Protocol(russh::Error::Inconsistent));
        };
        let (answer, signature) = oneshot::channel();
        let request = SignRequest {
            data: to_sign.clone(),
            answer,
        };
        // Either fails only once the login is given up.
        requests
            .send(request)
            .await
            .map_err(|_| russh::SendError {})?;
        let signature: Signature = signature.await.map_err(|_| russh::SendError {})?;
        let mut signed = to_sign;
        signature
            .encode_prefixed(&mut signed)
            .map_err(|source| InProcessSshError::Sign(SignError::new(source)))?;
        Ok(signed)
    }
}

#[cfg(test)]
mod tests {
    use russh::Signer;

    use super::*;
    use crate::in_process_ssh::test_host::{FIRST, in_time};

    #[tokio::test]
    async fn a_login_asks_for_one_signature_only() {
        let key: AgentIdentity = PublicKey::from_openssh(FIRST).unwrap().into();
        let (mut signer, mut requests) = LoginSigner::new();

        let first = in_time(async {
            tokio::join!(signer.auth_sign(&key, None, vec![1, 2, 3]), async {
                let request = requests.recv().await.unwrap();
                assert_eq!(request.data(), [1, 2, 3]);
            })
        })
        .await
        .0;
        let second = in_time(signer.auth_sign(&key, None, vec![4])).await;

        assert!(matches!(
            first,
            Err(InProcessSshError::Protocol(russh::Error::SendError))
        ));
        assert!(matches!(
            second,
            Err(InProcessSshError::Protocol(russh::Error::Inconsistent))
        ));
        assert!(requests.recv().await.is_none());
    }
}
