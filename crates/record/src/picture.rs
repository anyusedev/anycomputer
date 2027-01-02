//! Pictures are encrypted with HPKE (RFC 9180) to a key that only the person's
//! viewer has. The suite is one that Apple's CryptoKit can open with a key in
//! the Secure Enclave, behind Touch ID.

use std::str::FromStr;

use hpke::aead::AesGcm256;
use hpke::kdf::HkdfSha256;
use hpke::kem::DhP256HkdfSha256;
use hpke::{Deserializable, Kem, OpModeR, OpModeS, Serializable};

use crate::entry::{decode, encode};

const INFO: &[u8] = b"anycomputer record picture v1";
/// An uncompressed P-256 point, in front of the encrypted picture.
const ENCAPPED_KEY: usize = 65;

/// Opens the pictures. Not for the process that keeps the record.
pub struct ViewingKey(<DhP256HkdfSha256 as Kem>::PrivateKey);

/// What the process that keeps the record has.
#[derive(Clone)]
pub struct ViewingPublicKey(<DhP256HkdfSha256 as Kem>::PublicKey);

impl ViewingKey {
    pub fn generate() -> Self {
        Self(DhP256HkdfSha256::gen_keypair().0)
    }

    pub fn public(&self) -> ViewingPublicKey {
        ViewingPublicKey(DhP256HkdfSha256::sk_to_pk(&self.0))
    }

    /// For saving it. Keep this secret.
    pub fn to_text(&self) -> String {
        encode(&self.0.to_bytes())
    }

    /// Decrypt the file of a picture.
    pub fn open(&self, record: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
        let (encapped, ciphertext) = sealed.split_at_checked(ENCAPPED_KEY)?;
        let encapped = <DhP256HkdfSha256 as Kem>::EncappedKey::from_bytes(encapped).ok()?;
        hpke::single_shot_open::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
            &OpModeR::Base,
            &self.0,
            &encapped,
            INFO,
            ciphertext,
            record,
        )
        .ok()
    }
}

impl FromStr for ViewingKey {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let key = decode::<32>(text.trim()).and_then(|k| Deserializable::from_bytes(&k).ok());
        key.map(Self).ok_or("this is not a viewing key")
    }
}

impl ViewingPublicKey {
    pub(crate) fn to_text(&self) -> String {
        encode(&self.0.to_bytes())
    }

    pub(crate) fn from_text(text: &str) -> Option<Self> {
        decode::<ENCAPPED_KEY>(text).and_then(|k| Deserializable::from_bytes(&k).ok()).map(Self)
    }

    /// Encrypt a picture of this record.
    pub(crate) fn seal(&self, record: &[u8; 32], picture: &[u8]) -> Option<Vec<u8>> {
        let (encapped, ciphertext) = hpke::single_shot_seal::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
            &OpModeS::Base,
            &self.0,
            INFO,
            picture,
            record,
        )
        .ok()?;
        Some([encapped.to_bytes().as_slice(), &ciphertext].concat())
    }
}
