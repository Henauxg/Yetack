//! The key of the Android app: ECDSA P-256, made in the Android Keystore, which signs with it and
//! never lets its private part out. Only its public half and its signatures reach this process.

use std::sync::Arc;

use cockpit_client::ssh_key::PublicKey;
use cockpit_client::{SignError, SignFuture, SshSigner};
use jni::objects::{JByteArray, JObject, JObjectArray, JString, JValue};
use jni::strings::JNIStr;
use jni::{Env, jni_sig, jni_str};

use super::der::{self, DerError};
use super::phone_key::{KeyPlace, KeyStore, PhoneKey};
use crate::platform::{Android, JavaError};

/// The Keystore's name for the key, which is the app's alone.
const ALIAS: &str = "yetack-ssh";
const PROVIDER: &str = "AndroidKeyStore";

const KEY_STORE_CLASS: &JNIStr = jni_str!("java/security/KeyStore");
const GENERATOR_CLASS: &JNIStr = jni_str!("java/security/KeyPairGenerator");
const BUILDER_CLASS: &JNIStr = jni_str!("android/security/keystore/KeyGenParameterSpec$Builder");
const CURVE_CLASS: &JNIStr = jni_str!("java/security/spec/ECGenParameterSpec");
const FACTORY_CLASS: &JNIStr = jni_str!("java/security/KeyFactory");
const KEY_INFO_CLASS: &JNIStr = jni_str!("android/security/keystore/KeyInfo");
const SIGNATURE_CLASS: &JNIStr = jni_str!("java/security/Signature");

const KEY_ALGORITHM: &str = "EC";
const CURVE: &str = "secp256r1";
const DIGEST: &str = "SHA-256";
const SIGNATURE_ALGORITHM: &str = "SHA256withECDSA";
const STRONGBOX_FEATURE: &str = "android.hardware.strongbox_keystore";

/// `KeyProperties.PURPOSE_SIGN`.
const PURPOSE_SIGN: i32 = 4;

/// The first Android whose `KeyInfo` says its security level.
const SECURITY_LEVEL_SDK: i32 = 31;

/// `KeyProperties.SECURITY_LEVEL_SOFTWARE`, `_TRUSTED_ENVIRONMENT` and `_STRONGBOX`.
const LEVEL_SOFTWARE: i32 = 0;
const LEVEL_TRUSTED_ENVIRONMENT: i32 = 1;
const LEVEL_STRONGBOX: i32 = 2;

pub struct AndroidKeyStore {
    android: Arc<Android>,
}

#[derive(Debug, thiserror::Error)]
pub enum KeystoreError {
    #[error("the Android Keystore failed")]
    Java(#[from] JavaError),
    #[error("the Android Keystore's answer is not one SSH can use")]
    Der(#[from] DerError),
}

impl AndroidKeyStore {
    pub fn new(android: Arc<Android>) -> Self {
        Self { android }
    }
}

impl KeyStore for AndroidKeyStore {
    type Error = KeystoreError;

    fn open(&self) -> Result<PhoneKey, KeystoreError> {
        let (encoded, place) = self.android.call(|env, context| {
            let store = key_store(env)?;
            if !contains_key(env, &store)? {
                make_key(env, context)?;
            }
            Ok((public_key(env, &store)?, key_place(env, &store)?))
        })?;
        let signer = KeystoreSigner {
            android: Arc::clone(&self.android),
            public: der::ssh_public_key(&encoded)?,
        };
        Ok(PhoneKey::new(signer, place))
    }
}

struct KeystoreSigner {
    android: Arc<Android>,
    public: PublicKey,
}

impl SshSigner for KeystoreSigner {
    fn public_key(&self) -> &PublicKey {
        &self.public
    }

    fn sign<'a>(&'a self, data: &'a [u8]) -> SignFuture<'a> {
        let android = Arc::clone(&self.android);
        let data = data.to_vec();
        Box::pin(async move {
            // A secure chip takes a while, and the caller must not block.
            let signing = tokio::task::spawn_blocking(move || {
                let signed = android.call(|env, _| sign(env, &data))?;
                Ok::<_, KeystoreError>(der::ssh_signature(&signed)?)
            });
            signing
                .await
                .map_err(SignError::new)?
                .map_err(SignError::new)
        })
    }
}

/// The Keystore, opened.
fn key_store<'local>(env: &mut Env<'local>) -> Result<JObject<'local>, JavaError> {
    let provider = env.new_string(PROVIDER)?;
    let store = env
        .call_static_method(
            KEY_STORE_CLASS,
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;)Ljava/security/KeyStore;"),
            &[JValue::Object(&provider)],
        )?
        .l()?;
    env.call_method(
        &store,
        jni_str!("load"),
        jni_sig!("(Ljava/security/KeyStore$LoadStoreParameter;)V"),
        &[JValue::Object(&JObject::null())],
    )?;
    Ok(store)
}

fn contains_key(env: &mut Env<'_>, store: &JObject<'_>) -> Result<bool, JavaError> {
    let alias = env.new_string(ALIAS)?;
    let contains = env.call_method(
        store,
        jni_str!("containsAlias"),
        jni_sig!("(Ljava/lang/String;)Z"),
        &[JValue::Object(&alias)],
    )?;
    Ok(contains.z()?)
}

/// Makes the key in the phone's secure chip when it has one, else where Android keeps its keys.
fn make_key(env: &mut Env<'_>, context: &JObject<'_>) -> Result<(), JavaError> {
    if has_strongbox(env, context)? {
        // A chip may refuse, as when it is full.
        match generate(env, Chip::StrongBox) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let error = JavaError::take(env, error);
                tracing::warn!("no key in StrongBox: {error}");
            }
        }
    }
    generate(env, Chip::Default)
}

/// Where the Keystore makes a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chip {
    StrongBox,
    /// The trusted environment, or software on a phone without one.
    Default,
}

fn has_strongbox(env: &mut Env<'_>, context: &JObject<'_>) -> Result<bool, JavaError> {
    let packages = env
        .call_method(
            context,
            jni_str!("getPackageManager"),
            jni_sig!("()Landroid/content/pm/PackageManager;"),
            &[],
        )?
        .l()?;
    let feature = env.new_string(STRONGBOX_FEATURE)?;
    let has = env.call_method(
        &packages,
        jni_str!("hasSystemFeature"),
        jni_sig!("(Ljava/lang/String;)Z"),
        &[JValue::Object(&feature)],
    )?;
    Ok(has.z()?)
}

fn generate(env: &mut Env<'_>, chip: Chip) -> Result<(), JavaError> {
    let alias = env.new_string(ALIAS)?;
    let builder = env.new_object(
        BUILDER_CLASS,
        jni_sig!("(Ljava/lang/String;I)V"),
        &[JValue::Object(&alias), JValue::Int(PURPOSE_SIGN)],
    )?;
    let curve_name = env.new_string(CURVE)?;
    let curve = env.new_object(
        CURVE_CLASS,
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&curve_name)],
    )?;
    env.call_method(
        &builder,
        jni_str!("setAlgorithmParameterSpec"),
        jni_sig!("(Ljava/security/spec/AlgorithmParameterSpec;)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
        &[JValue::Object(&curve)],
    )?;
    let digest = env.new_string(DIGEST)?;
    let digests = JObjectArray::<JString>::new(env, /* length */ 1, &digest)?;
    env.call_method(
        &builder,
        jni_str!("setDigests"),
        jni_sig!("([Ljava/lang/String;)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
        &[JValue::Object(&digests)],
    )?;
    env.call_method(
        &builder,
        jni_str!("setIsStrongBoxBacked"),
        jni_sig!("(Z)Landroid/security/keystore/KeyGenParameterSpec$Builder;"),
        &[JValue::Bool(chip == Chip::StrongBox)],
    )?;
    let spec = env
        .call_method(
            &builder,
            jni_str!("build"),
            jni_sig!("()Landroid/security/keystore/KeyGenParameterSpec;"),
            &[],
        )?
        .l()?;
    let algorithm = env.new_string(KEY_ALGORITHM)?;
    let provider = env.new_string(PROVIDER)?;
    let generator = env
        .call_static_method(
            GENERATOR_CLASS,
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/security/KeyPairGenerator;"),
            &[JValue::Object(&algorithm), JValue::Object(&provider)],
        )?
        .l()?;
    env.call_method(
        &generator,
        jni_str!("initialize"),
        jni_sig!("(Ljava/security/spec/AlgorithmParameterSpec;)V"),
        &[JValue::Object(&spec)],
    )?;
    env.call_method(
        &generator,
        jni_str!("generateKeyPair"),
        jni_sig!("()Ljava/security/KeyPair;"),
        &[],
    )?;
    Ok(())
}

/// The public key, in DER.
fn public_key(env: &mut Env<'_>, store: &JObject<'_>) -> Result<Vec<u8>, JavaError> {
    let alias = env.new_string(ALIAS)?;
    let certificate = env
        .call_method(
            store,
            jni_str!("getCertificate"),
            jni_sig!("(Ljava/lang/String;)Ljava/security/cert/Certificate;"),
            &[JValue::Object(&alias)],
        )?
        .l()?;
    let key = env
        .call_method(
            &certificate,
            jni_str!("getPublicKey"),
            jni_sig!("()Ljava/security/PublicKey;"),
            &[],
        )?
        .l()?;
    let encoded = env
        .call_method(&key, jni_str!("getEncoded"), jni_sig!("()[B"), &[])?
        .l()?;
    Ok(env.convert_byte_array(env.cast_local::<JByteArray>(encoded)?)?)
}

/// The private key's handle, whose bytes stay in the Keystore.
fn private_key<'local>(
    env: &mut Env<'local>,
    store: &JObject<'_>,
) -> Result<JObject<'local>, JavaError> {
    let alias = env.new_string(ALIAS)?;
    let key = env.call_method(
        store,
        jni_str!("getKey"),
        jni_sig!("(Ljava/lang/String;[C)Ljava/security/Key;"),
        &[JValue::Object(&alias), JValue::Object(&JObject::null())],
    )?;
    Ok(key.l()?)
}

fn key_place(env: &mut Env<'_>, store: &JObject<'_>) -> Result<KeyPlace, JavaError> {
    let key = private_key(env, store)?;
    let algorithm = env.new_string(KEY_ALGORITHM)?;
    let provider = env.new_string(PROVIDER)?;
    let factory = env
        .call_static_method(
            FACTORY_CLASS,
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/security/KeyFactory;"),
            &[JValue::Object(&algorithm), JValue::Object(&provider)],
        )?
        .l()?;
    let info_class = env.find_class(KEY_INFO_CLASS)?;
    let info = env
        .call_method(
            &factory,
            jni_str!("getKeySpec"),
            jni_sig!("(Ljava/security/Key;Ljava/lang/Class;)Ljava/security/spec/KeySpec;"),
            &[JValue::Object(&key), JValue::Object(&info_class)],
        )?
        .l()?;
    let sdk = env
        .get_static_field(
            jni_str!("android/os/Build$VERSION"),
            jni_str!("SDK_INT"),
            jni_sig!("I"),
        )?
        .i()?;
    if sdk >= SECURITY_LEVEL_SDK {
        let level = env
            .call_method(&info, jni_str!("getSecurityLevel"), jni_sig!("()I"), &[])?
            .i()?;
        return Ok(match level {
            LEVEL_STRONGBOX => KeyPlace::StrongBox,
            LEVEL_TRUSTED_ENVIRONMENT => KeyPlace::TrustedEnvironment,
            LEVEL_SOFTWARE => KeyPlace::Software,
            _ => KeyPlace::Keystore,
        });
    }
    let secure = env
        .call_method(
            &info,
            jni_str!("isInsideSecureHardware"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()?;
    Ok(if secure {
        KeyPlace::Keystore
    } else {
        KeyPlace::Software
    })
}

/// Signs `data` whole. The answer is in DER.
fn sign(env: &mut Env<'_>, data: &[u8]) -> Result<Vec<u8>, JavaError> {
    let store = key_store(env)?;
    let key = private_key(env, &store)?;
    let algorithm = env.new_string(SIGNATURE_ALGORITHM)?;
    let signature = env
        .call_static_method(
            SIGNATURE_CLASS,
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;)Ljava/security/Signature;"),
            &[JValue::Object(&algorithm)],
        )?
        .l()?;
    env.call_method(
        &signature,
        jni_str!("initSign"),
        jni_sig!("(Ljava/security/PrivateKey;)V"),
        &[JValue::Object(&key)],
    )?;
    let bytes = env.byte_array_from_slice(data)?;
    env.call_method(
        &signature,
        jni_str!("update"),
        jni_sig!("([B)V"),
        &[JValue::Object(&bytes)],
    )?;
    let signed = env
        .call_method(&signature, jni_str!("sign"), jni_sig!("()[B"), &[])?
        .l()?;
    Ok(env.convert_byte_array(env.cast_local::<JByteArray>(signed)?)?)
}
