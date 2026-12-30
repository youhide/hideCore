//! What a computer is known by: a key of the kind P-256. It is the one kind that
//! the security chips of Windows' and Apple's computers keep inside, so the private half
//! is only ever asked to sign.

use std::fmt;
use std::io;
use std::str::FromStr;

use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};

/// What stands before each public key of this kind (RFC 5480): its kind, and that the
/// two numbers of the point follow whole.
const HEAD: [u8; 27] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
];
const POINT: usize = 64;
const LENGTH: usize = HEAD.len() + POINT;

/// The half of a key that others know. Any other kind, and any other way of
/// writing the same one, is none.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey([u8; POINT]);

impl PublicKey {
    /// From a key as TLS has it.
    pub fn from_der(der: &[u8]) -> Option<Self> {
        let point = der.strip_prefix(&HEAD)?;
        Some(Self(point.try_into().ok()?))
    }

    /// From the two numbers of the point, one after the other, as a security chip
    /// gives them.
    pub fn from_point(point: &[u8]) -> Option<Self> {
        Some(Self(point.try_into().ok()?))
    }

    /// As TLS has it.
    pub fn to_der(self) -> [u8; LENGTH] {
        let mut der = [0; LENGTH];
        der[..HEAD.len()].copy_from_slice(&HEAD);
        der[HEAD.len()..].copy_from_slice(&self.0);
        der
    }

    /// Whether this key signed it.
    pub fn signed(&self, message: &[u8], signature: &[u8]) -> bool {
        // The point, with the byte that says that it is whole.
        let point = &self.to_der()[HEAD.len() - 1..];
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
            .verify(message, signature)
            .is_ok()
    }
}

/// Enough to tell two apart in a log, and no more.
impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}…", &self.to_string()[..8])
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&BASE64_STANDARD_NO_PAD.encode(self.0))
    }
}

impl FromStr for PublicKey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let point = BASE64_STANDARD_NO_PAD.decode(text).ok();
        point
            .and_then(|point| point.try_into().ok())
            .map(Self)
            .ok_or_else(|| "this is no computer's key".into())
    }
}

impl Serialize for PublicKey {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        String::deserialize(from)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// This computer's own key, wherever it is kept.
pub trait Key: fmt::Debug + Send + Sync {
    fn public(&self) -> PublicKey;
    /// Signs with ECDSA over SHA-256, as ASN.1.
    fn sign(&self, message: &[u8]) -> io::Result<Vec<u8>>;
}

/// A key that is in this program's memory, for systems whose keeper gives it out.
pub struct InMemory(EcdsaKeyPair);

impl InMemory {
    /// A new key, and what the keeper is to keep of it (PKCS #8).
    pub fn new() -> io::Result<(Self, Vec<u8>)> {
        let kept =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
                .map_err(|_| io::Error::other("the system gave no random numbers for a key"))?;
        let kept = kept.as_ref().to_vec();
        Ok((Self::from_kept(&kept)?, kept))
    }

    pub fn from_kept(kept: &[u8]) -> io::Result<Self> {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, kept, &SystemRandom::new())
            .map(Self)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "what was kept as this computer's key is none",
                )
            })
    }
}

impl fmt::Debug for InMemory {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "the key of {:?}", self.public())
    }
}

impl Key for InMemory {
    fn public(&self) -> PublicKey {
        let point = &self.0.public_key().as_ref()[1..];
        PublicKey(point.try_into().expect("a point of P-256 has two numbers"))
    }

    fn sign(&self, message: &[u8]) -> io::Result<Vec<u8>> {
        self.0
            .sign(&SystemRandom::new(), message)
            .map(|signature| signature.as_ref().to_vec())
            .map_err(|_| io::Error::other("the key did not sign"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_the_same_after_it_was_kept() {
        let (key, kept) = InMemory::new().unwrap();
        let again = InMemory::from_kept(&kept).unwrap();
        assert_eq!(key.public(), again.public());
        assert_eq!(key.public().to_string().parse(), Ok(key.public()));
        let der = key.public().to_der();
        assert_eq!(PublicKey::from_der(&der), Some(key.public()));
        let signature = again.sign(b"what").unwrap();
        assert!(key.public().signed(b"what", &signature));
        assert!(!key.public().signed(b"that", &signature));
        assert!(
            !InMemory::new()
                .unwrap()
                .0
                .public()
                .signed(b"what", &signature)
        );
    }

    #[test]
    fn there_is_one_way_to_write_a_key() {
        let der = InMemory::new().unwrap().0.public().to_der();
        assert_eq!(PublicKey::from_der(&der[..LENGTH - 1]), None);
        assert_eq!(PublicKey::from_der(&[&der[..], &[0]].concat()), None);
        for at in 0..HEAD.len() {
            let mut other = der;
            other[at] ^= 1;
            assert_eq!(PublicKey::from_der(&other), None, "byte {at}");
        }
    }

    #[test]
    fn a_log_has_no_whole_key() {
        let (key, _) = InMemory::new().unwrap();
        let said = format!("{key:?}");
        assert!(!said.contains(&key.public().to_string()), "{said}");
    }
}
