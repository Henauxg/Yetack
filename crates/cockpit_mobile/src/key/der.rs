//! The Android Keystore's DER, in the forms SSH takes.

use cockpit_client::ssh_key::public::{EcdsaPublicKey, KeyData};
use cockpit_client::ssh_key::{PublicKey, Signature};
use p256::ecdsa::VerifyingKey;

#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum DerError {
    #[error("the signature is not an ECDSA P-256 signature in DER")]
    Signature,
    #[error("the public key is not an ECDSA P-256 key in DER")]
    PublicKey,
}

/// An `ecdsa-sha2-nistp256` signature, from a `SHA256withECDSA` one: the integers `r` and `s` in
/// DER.
pub fn ssh_signature(der: &[u8]) -> Result<Signature, DerError> {
    let signature = p256::ecdsa::Signature::from_der(der).map_err(|_| DerError::Signature)?;
    Signature::try_from(signature).map_err(|_| DerError::Signature)
}

/// The public key, from its X.509 `SubjectPublicKeyInfo`, as Java's `PublicKey.getEncoded` gives
/// it.
pub fn ssh_public_key(der: &[u8]) -> Result<PublicKey, DerError> {
    use p256::pkcs8::DecodePublicKey;

    let key = VerifyingKey::from_public_key_der(der).map_err(|_| DerError::PublicKey)?;
    let data = KeyData::Ecdsa(EcdsaPublicKey::from(key));
    Ok(PublicKey::from(data))
}

#[cfg(test)]
mod tests {
    use cockpit_client::ssh_key::Algorithm;
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::{Signer, Verifier};
    use p256::pkcs8::EncodePublicKey;

    use super::*;

    const MESSAGE: &[u8] = b"the data a login signs";

    /// A throwaway key that OpenSSL made, and the line `ssh-keygen` writes for it.
    const PUBLIC_DER: &str = "3059301306072a8648ce3d020106082a8648ce3d03010703420004429609bde6479b2e59189d0aeaef99fd639e7e23b291bb3bacc86f6b010eb00c1f43cd5d96a038e26a8e6f04ada20b40099f8fe41c0039b9de3be33cc07f00a9";
    const PUBLIC_LINE: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEKWCb3mR5suWRidCurvmf1jnn4jspG7O6zIb2sBDrAMH0PNXZagOOJqjm8EraILQAmfj+QcADm53jvjPMB/AKk=";

    /// Its signatures of `MESSAGE`, by OpenSSL. `r` and `s` have 33 bytes when their high bit is
    /// set, for the zero that keeps them positive, and 31 when their first byte is zero.
    struct Vector {
        der: &'static str,
        r_bytes: usize,
        s_bytes: usize,
    }

    const VECTORS: [Vector; 6] = [
        Vector {
            der: "3044022058604c2a3eee19f084966519f951c4567c7e76f33b4ca044928653038962aec0022076343ea9f0d4a010e227ec7708c0f3c171beda7f6b4d9b48f60cdc38e61bbd73",
            r_bytes: 32,
            s_bytes: 32,
        },
        Vector {
            der: "3045022100df0466266e9e96a2bac621bdbf986be406793aeffd3984df003293af13cb627702201e73cd9e9fe62665e5bf8dbb94881155c41702993889344f59974644dd7d27dd",
            r_bytes: 33,
            s_bytes: 32,
        },
        Vector {
            der: "3045022070c363e7d919bc46f7348ffd18a93e82f2ad6a94417f167a5f79c00dd713a2db022100ee92d33eda272d2c5334fbe73b1810e4f62dce8146723cf9486e0bcdda1a571b",
            r_bytes: 32,
            s_bytes: 33,
        },
        Vector {
            der: "304602210081c89b118cfdb589155b1238c480cf74a1d5f0dde8fc537338d7148ca04763780221008f83f2c90ea974e5a81fdbdf22e1e80c64253e9dcea2f526c480bf8ded29b52b",
            r_bytes: 33,
            s_bytes: 33,
        },
        Vector {
            der: "3044021f112ba1580928fee55020af648328103276421d8ad7d85ba9ee87304dffff38022100e786090c37341e532db8adcf5ff66fd662e6c7dd95931286b7dfc41f6d975447",
            r_bytes: 31,
            s_bytes: 33,
        },
        Vector {
            der: "3044022100cf60a500da8fe65a7785cf51b2b3c71f5e6cef966ce32e761e3c729225722bcd021f40fe78155944170190996139c4a960aac57bfcfe81b4f04c64b41b39159247",
            r_bytes: 33,
            s_bytes: 31,
        },
    ];

    fn bytes(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    /// The integers of an SSH signature: each is its length on 4 bytes, then its bytes.
    fn mpints(signature: &Signature) -> (Vec<u8>, Vec<u8>) {
        let take = |rest: &mut &[u8]| {
            let (length, after) = rest.split_first_chunk::<4>().unwrap();
            let length = usize::try_from(u32::from_be_bytes(*length)).unwrap();
            let (value, after) = after.split_at(length);
            *rest = after;
            value.to_vec()
        };
        let mut rest = signature.as_bytes();
        let integers = (take(&mut rest), take(&mut rest));
        assert!(rest.is_empty(), "nothing follows s");
        integers
    }

    #[test]
    fn a_public_key_has_the_line_ssh_keygen_writes() {
        let key = ssh_public_key(&bytes(PUBLIC_DER)).unwrap();

        assert_eq!(key.to_openssh().unwrap(), PUBLIC_LINE);
    }

    #[test]
    fn real_signatures_keep_r_and_s_and_verify() {
        let key = ssh_public_key(&bytes(PUBLIC_DER)).unwrap();

        for vector in &VECTORS {
            let der = bytes(vector.der);
            let signature = ssh_signature(&der).unwrap();

            // DER and SSH write a positive integer the same way, so the bytes match.
            let (r, s) = mpints(&signature);
            assert_eq!((r.len(), s.len()), (vector.r_bytes, vector.s_bytes));
            assert_eq!(r, der[4..4 + r.len()], "{}", vector.der);
            assert_eq!(s, der[6 + r.len()..], "{}", vector.der);
            assert!(matches!(signature.algorithm(), Algorithm::Ecdsa { .. }));
            key.key_data().verify(MESSAGE, &signature).unwrap();
            assert!(
                key.key_data().verify(b"other data", &signature).is_err(),
                "{}",
                vector.der
            );
        }
    }

    #[test]
    fn signatures_of_many_messages_verify() {
        let signing = SigningKey::from_slice(&[7; 32]).unwrap();
        let der = signing.verifying_key().to_public_key_der().unwrap();
        let key = ssh_public_key(der.as_bytes()).unwrap();

        // Enough for a short `r` and a short `s`, one in 256 each.
        for number in 0..1_000_u32 {
            let message = number.to_be_bytes();
            let signature: p256::ecdsa::Signature = signing.sign(&message);

            let ssh = ssh_signature(signature.to_der().as_bytes()).unwrap();

            key.key_data().verify(&message, &ssh).unwrap();
        }
    }

    #[test]
    fn anything_but_two_positive_integers_is_refused() {
        let good = bytes(VECTORS[0].der);
        let mut longer = good.clone();
        longer.push(0);
        let cases: [(&str, Vec<u8>); 10] = [
            ("empty", Vec::new()),
            ("not a sequence", bytes("020101")),
            ("one integer", bytes("3003020101")),
            ("three integers", bytes("3009020101020101020101")),
            ("r is zero", bytes("3006020100020101")),
            ("s is negative", bytes("30060201010201ff")),
            ("r has a needless zero", bytes("300702020001020101")),
            ("a length in two bytes", bytes("308106020101020101")),
            ("cut short", good[..good.len() - 1].to_vec()),
            ("more follows", longer),
        ];

        for (what, der) in cases {
            assert!(ssh_signature(&der).is_err(), "{what}");
        }
    }

    #[test]
    fn r_past_the_curves_order_is_refused() {
        let order = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551";

        let der = bytes(&format!("3026022100{order}020101"));

        assert!(ssh_signature(&der).is_err());
    }

    #[test]
    fn another_kind_of_public_key_is_refused() {
        let cut = &PUBLIC_DER[..PUBLIC_DER.len() - 2];
        // The same key, with the OID of the curve P-384.
        let other_curve = PUBLIC_DER.replace("06082a8648ce3d030107", "06082b8104002200ff07");

        for der in ["", cut, other_curve.as_str()] {
            assert!(ssh_public_key(&bytes(der)).is_err(), "{der}");
        }
    }
}
