//! Credential public keys, decoded as COSE keys by `coset` and checked with
//! aws-lc-rs.
//!
//! The coordinator accepts the three algorithms it asks for at registration.
//! ES256 is ECDSA on P-256 with SHA-256, whose WebAuthn signatures are ASN.1
//! DER. EdDSA is Ed25519. RS256 is RSASSA-PKCS1-v1_5 with SHA-256 and a
//! modulus of 2048 to 8192 bits. `coset` refuses a key that repeats a label.

use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1, ED25519, ParsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
    RsaPublicKeyComponents, UnparsedPublicKey,
};
use coset::cbor::value::Value;
use coset::iana::{self, EnumI64 as _};
use coset::{CborSerializable as _, CoseKey, KeyType, Label, RegisteredLabelWithPrivate};

/// The COSE algorithm ES256.
pub const ES256: i64 = iana::Algorithm::ES256 as i64;
/// The COSE algorithm EdDSA, which WebAuthn uses only with Ed25519.
pub const EDDSA: i64 = iana::Algorithm::EdDSA as i64;
/// The COSE algorithm RS256.
pub const RS256: i64 = iana::Algorithm::RS256 as i64;

/// The algorithms the coordinator asks for, in its order of preference.
pub const ALGORITHMS: [i64; 3] = [ES256, EDDSA, RS256];

/// The shortest RSA modulus accepted, 2048 bits.
const MIN_RSA_MODULUS_BYTES: usize = 256;
/// The longest RSA modulus accepted, 8192 bits.
const MAX_RSA_MODULUS_BYTES: usize = 1024;

/// A credential public key the coordinator can check signatures with.
pub struct PublicKey {
    algorithm: i64,
    key: ParsedPublicKey,
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicKey")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

/// Why a COSE key is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("the public key is not a COSE key")]
    NotCose,
    #[error("the public key uses an algorithm the coordinator did not ask for")]
    UnsupportedAlgorithm,
    #[error("the public key is malformed")]
    Malformed,
}

/// The value under the integer `label` among the key's parameters.
fn param(key: &CoseKey, label: i64) -> Option<&Value> {
    key.params
        .iter()
        .find(|(found, _)| *found == Label::Int(label))
        .map(|(_, value)| value)
}

fn bytes(key: &CoseKey, label: i64) -> Option<&[u8]> {
    param(key, label)
        .and_then(Value::as_bytes)
        .map(Vec::as_slice)
}

fn integer(key: &CoseKey, label: i64) -> Option<i128> {
    param(key, label)
        .and_then(Value::as_integer)
        .map(i128::from)
}

impl PublicKey {
    /// Decodes the COSE key in `bytes`, which must be the whole input.
    pub fn from_cose(bytes: &[u8]) -> Result<Self, KeyError> {
        Self::from_key(&CoseKey::from_slice(bytes).map_err(|_| KeyError::NotCose)?)
    }

    /// Checks a decoded COSE key and parses it for aws-lc-rs.
    pub fn from_key(key: &CoseKey) -> Result<Self, KeyError> {
        let algorithm = match &key.alg {
            Some(RegisteredLabelWithPrivate::Assigned(alg)) => alg.to_i64(),
            Some(_) => return Err(KeyError::UnsupportedAlgorithm),
            None => return Err(KeyError::Malformed),
        };
        let kty = match key.kty {
            KeyType::Assigned(kty) => kty,
            KeyType::Text(_) => return Err(KeyError::Malformed),
        };
        let unparsed = match (algorithm, kty) {
            (ES256, iana::KeyType::EC2) => {
                let crv = integer(key, iana::Ec2KeyParameter::Crv.to_i64());
                if crv != Some(iana::EllipticCurve::P_256.to_i64().into()) {
                    return Err(KeyError::UnsupportedAlgorithm);
                }
                let x = bytes(key, iana::Ec2KeyParameter::X.to_i64());
                let y = bytes(key, iana::Ec2KeyParameter::Y.to_i64());
                let (Some(x), Some(y)) = (x, y) else {
                    return Err(KeyError::Malformed);
                };
                if x.len() != 32 || y.len() != 32 {
                    return Err(KeyError::Malformed);
                }
                let point = [&[0x04], x, y].concat();
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point).parse()
            }
            (EDDSA, iana::KeyType::OKP) => {
                let crv = integer(key, iana::OkpKeyParameter::Crv.to_i64());
                if crv != Some(iana::EllipticCurve::Ed25519.to_i64().into()) {
                    return Err(KeyError::UnsupportedAlgorithm);
                }
                let x = bytes(key, iana::OkpKeyParameter::X.to_i64())
                    .filter(|x| x.len() == 32)
                    .ok_or(KeyError::Malformed)?;
                UnparsedPublicKey::new(&ED25519, x.to_vec()).parse()
            }
            (RS256, iana::KeyType::RSA) => {
                let n = bytes(key, iana::RsaKeyParameter::N.to_i64());
                let e = bytes(key, iana::RsaKeyParameter::E.to_i64());
                let (Some(n), Some(e)) = (n, e) else {
                    return Err(KeyError::Malformed);
                };
                let n = strip_leading_zeros(n);
                if !(MIN_RSA_MODULUS_BYTES..=MAX_RSA_MODULUS_BYTES).contains(&n.len()) {
                    return Err(KeyError::Malformed);
                }
                RsaPublicKeyComponents {
                    n,
                    e: strip_leading_zeros(e),
                }
                .to_parsed_public_key(&RSA_PKCS1_2048_8192_SHA256)
            }
            (ES256 | EDDSA | RS256, _) => return Err(KeyError::Malformed),
            _ => return Err(KeyError::UnsupportedAlgorithm),
        };
        let key = unparsed.map_err(|_| KeyError::Malformed)?;
        Ok(Self { algorithm, key })
    }

    /// The COSE algorithm of the key.
    pub fn algorithm(&self) -> i64 {
        self.algorithm
    }

    /// Whether `signature` is the key's signature over `message`.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        self.key.verify_sig(message, signature).is_ok()
    }
}

fn strip_leading_zeros(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len());
    &bytes[start..]
}

#[cfg(test)]
pub(crate) mod tests {
    //! Keys for tests, generated at run time so no private key sits in the repository.

    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{
        ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair as _,
        RSA_PKCS1_SHA256, RsaKeyPair,
    };
    use coset::CoseKeyBuilder;

    use super::*;

    /// CBOR bytes of `value`, as an authenticator would write them.
    pub(crate) fn cbor(value: &Value) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(value, &mut out).unwrap();
        out
    }

    /// A private key of one of the three algorithms, with its COSE public key.
    pub(crate) enum TestKey {
        Es256(EcdsaKeyPair),
        Ed25519(Ed25519KeyPair),
        Rs256(RsaKeyPair),
    }

    impl TestKey {
        pub(crate) fn es256() -> Self {
            Self::Es256(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap())
        }

        pub(crate) fn ed25519() -> Self {
            Self::Ed25519(Ed25519KeyPair::generate().unwrap())
        }

        pub(crate) fn rs256() -> Self {
            Self::Rs256(RsaKeyPair::generate(KeySize::Rsa2048).unwrap())
        }

        pub(crate) fn cose(&self) -> Vec<u8> {
            self.cose_key().to_vec().unwrap()
        }

        fn cose_key(&self) -> CoseKey {
            match self {
                Self::Es256(pair) => {
                    let point = pair.public_key().as_ref();
                    CoseKeyBuilder::new_ec2_pub_key(
                        iana::EllipticCurve::P_256,
                        point[1..33].to_vec(),
                        point[33..65].to_vec(),
                    )
                    .algorithm(iana::Algorithm::ES256)
                    .build()
                }
                Self::Ed25519(pair) => CoseKeyBuilder::new_okp_key()
                    .algorithm(iana::Algorithm::EdDSA)
                    .param(
                        iana::OkpKeyParameter::Crv.to_i64(),
                        Value::from(iana::EllipticCurve::Ed25519.to_i64()),
                    )
                    .param(
                        iana::OkpKeyParameter::X.to_i64(),
                        Value::Bytes(pair.public_key().as_ref().to_vec()),
                    )
                    .build(),
                Self::Rs256(pair) => {
                    let (n, e) = rsa_components(pair.public_key().as_ref());
                    CoseKeyBuilder::new()
                        .key_type(iana::KeyType::RSA)
                        .algorithm(iana::Algorithm::RS256)
                        .param(iana::RsaKeyParameter::N.to_i64(), Value::Bytes(n))
                        .param(iana::RsaKeyParameter::E.to_i64(), Value::Bytes(e))
                        .build()
                }
            }
        }

        pub(crate) fn sign(&self, message: &[u8]) -> Vec<u8> {
            let rng = SystemRandom::new();
            match self {
                Self::Es256(pair) => pair.sign(&rng, message).unwrap().as_ref().to_vec(),
                Self::Ed25519(pair) => pair.sign(message).as_ref().to_vec(),
                Self::Rs256(pair) => {
                    let mut signature = vec![0; pair.public_modulus_len()];
                    pair.sign(&RSA_PKCS1_SHA256, &rng, message, &mut signature)
                        .unwrap();
                    signature
                }
            }
        }
    }

    /// The modulus and exponent of a DER `RSAPublicKey` of RFC 8017, which is
    /// a sequence of two integers.
    fn rsa_components(der: &[u8]) -> (Vec<u8>, Vec<u8>) {
        fn element(input: &[u8], tag: u8) -> (&[u8], &[u8]) {
            assert_eq!(input[0], tag);
            let (length, start) = match input[1] {
                short @ 0..=0x7f => (usize::from(short), 2),
                long => {
                    let width = usize::from(long & 0x7f);
                    let length = input[2..2 + width]
                        .iter()
                        .fold(0, |value, byte| (value << 8) | usize::from(*byte));
                    (length, 2 + width)
                }
            };
            (&input[start..start + length], &input[start + length..])
        }
        let (sequence, _) = element(der, 0x30);
        let (n, rest) = element(sequence, 0x02);
        let (e, _) = element(rest, 0x02);
        (n.to_vec(), e.to_vec())
    }

    /// A COSE key map from integer labels, written without `coset`, so a
    /// test can build keys that `coset` would refuse to write.
    fn raw_key(entries: &[(i64, Value)]) -> Vec<u8> {
        cbor(&Value::Map(
            entries
                .iter()
                .map(|(label, value)| (Value::from(*label), value.clone()))
                .collect(),
        ))
    }

    fn ec2(alg: i64, crv: i64, x: Vec<u8>) -> Vec<u8> {
        raw_key(&[
            (1, Value::from(2)),
            (3, Value::from(alg)),
            (-1, Value::from(crv)),
            (-2, Value::Bytes(x)),
            (-3, Value::Bytes(vec![0; 32])),
        ])
    }

    #[test]
    fn each_algorithm_verifies_its_own_signature_only() {
        for key in [TestKey::es256(), TestKey::ed25519(), TestKey::rs256()] {
            let public = PublicKey::from_cose(&key.cose()).unwrap();
            let signature = key.sign(b"message");
            assert!(public.verify(b"message", &signature));
            assert!(!public.verify(b"another message", &signature));
            assert!(!public.verify(b"message", &signature[1..]));
        }
        let es256 = PublicKey::from_cose(&TestKey::es256().cose()).unwrap();
        assert_eq!(es256.algorithm(), ES256);
        let other = TestKey::es256();
        assert!(!es256.verify(b"message", &other.sign(b"message")));
    }

    #[test]
    fn keys_of_other_algorithms_or_shapes_are_refused() {
        // ES384 on P-384 was not asked for.
        assert_eq!(
            PublicKey::from_cose(&ec2(-35, 2, vec![0; 48])).unwrap_err(),
            KeyError::UnsupportedAlgorithm
        );
        assert_eq!(
            PublicKey::from_cose(&ec2(ES256, 2, vec![0; 32])).unwrap_err(),
            KeyError::UnsupportedAlgorithm
        );
        // A point of the wrong length, and the all-zero point, which is not on the curve.
        assert_eq!(
            PublicKey::from_cose(&ec2(ES256, 1, vec![0; 31])).unwrap_err(),
            KeyError::Malformed
        );
        assert_eq!(
            PublicKey::from_cose(&ec2(ES256, 1, vec![0; 32])).unwrap_err(),
            KeyError::Malformed
        );
        // ES256 named on an OKP key type, and a key with no algorithm.
        let mismatched = raw_key(&[(1, Value::from(1)), (3, Value::from(ES256))]);
        assert_eq!(
            PublicKey::from_cose(&mismatched).unwrap_err(),
            KeyError::Malformed
        );
        let no_alg = raw_key(&[(1, Value::from(2))]);
        assert_eq!(
            PublicKey::from_cose(&no_alg).unwrap_err(),
            KeyError::Malformed
        );
    }

    #[test]
    fn rsa_moduli_under_2048_bits_are_refused() {
        let short = raw_key(&[
            (1, Value::from(3)),
            (3, Value::from(RS256)),
            (-1, Value::Bytes(vec![0xff; 255])),
            (-2, Value::Bytes(vec![1, 0, 1])),
        ]);
        assert_eq!(
            PublicKey::from_cose(&short).unwrap_err(),
            KeyError::Malformed
        );
    }

    #[test]
    fn malformed_cbor_is_not_a_cose_key() {
        let valid = TestKey::es256().cose();
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("truncated", valid[..valid.len() - 1].to_vec()),
            ("trailing bytes", {
                let mut longer = valid.clone();
                longer.push(0);
                longer
            }),
            // A map that names `kty` twice.
            ("repeated label", vec![0xa2, 0x01, 0x02, 0x01, 0x02]),
            // A map of 2^32 entries in five bytes.
            ("huge length", vec![0xba, 0xff, 0xff, 0xff, 0xff]),
            ("reserved length", vec![0x1c]),
            ("not a map", vec![0x82, 0x01, 0x02]),
            ("no key type", raw_key(&[(3, Value::from(ES256))])),
            ("invalid text", vec![0xa1, 0x62, 0xc3, 0x28, 0x01]),
        ];
        for (name, input) in cases {
            assert_eq!(
                PublicKey::from_cose(&input).unwrap_err(),
                KeyError::NotCose,
                "{name}"
            );
        }
        assert!(PublicKey::from_cose(&valid).is_ok());
    }
}
