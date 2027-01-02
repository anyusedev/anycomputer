//! Is this answer from the person's phone?
//!
//! An answer has one or two signatures over the same bytes:
//!
//! - The phone's own key, which never leaves that browser. It stands in for the
//!   paired channel. Every answer needs it.
//! - A passkey, which the phone uses only after Face ID, a fingerprint or the
//!   phone's passcode. Every "allow" needs it too. Saying no doesn't.
//!
//! Neither is enough alone. On Apple devices passkeys are copied to the
//! person's Mac, which the agent controls, but the phone's own key isn't. And
//! an agent could tap this page through iPhone Mirroring, which uses the
//! phone's own key, but Face ID doesn't work there.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub struct Phone {
    device_key: VerifyingKey,
    passkey: VerifyingKey,
    /// Such as `https://approve.example`: the only page that may use it.
    origin: String,
    /// The same, without the scheme and port.
    domain: String,
}

/// All fields are base64url without padding.
#[derive(Debug, Clone, Deserialize)]
pub struct Enrolment {
    /// Public keys, as SPKI.
    pub device_key: String,
    pub passkey: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Proof {
    /// r and s, as WebCrypto makes it.
    pub device_signature: String,
    pub passkey: Option<Assertion>,
}

/// What `navigator.credentials.get` returns.
#[derive(Debug, Clone, Deserialize)]
pub struct Assertion {
    pub authenticator_data: String,
    pub client_data: String,
    /// DER.
    pub signature: String,
}

const USER_PRESENT: u8 = 1;
const USER_VERIFIED: u8 = 4;

impl Phone {
    pub fn new(enrolment: &Enrolment, origin: &str) -> anyhow::Result<Self> {
        let key = |text: &str| anyhow::Ok(VerifyingKey::from_public_key_der(&URL_SAFE_NO_PAD.decode(text)?)?);
        let host = origin.split_once("://").map_or(origin, |(_, rest)| rest);
        let domain = host.split(':').next().unwrap_or(host).to_string();
        Ok(Self {
            device_key: key(&enrolment.device_key)?,
            passkey: key(&enrolment.passkey)?,
            origin: origin.to_string(),
            domain,
        })
    }

    pub(crate) fn check(&self, message: &[u8], needs_person: bool, proof: &Proof) -> Result<(), &'static str> {
        let signature = decode(&proof.device_signature)?;
        let signature = Signature::from_slice(&signature).map_err(|_| "the phone's signature is malformed")?;
        self.device_key.verify(message, &signature).map_err(|_| "the phone's signature is wrong")?;
        match &proof.passkey {
            Some(assertion) => self.check_passkey(message, assertion),
            None if needs_person => Err("Face ID, a fingerprint or the passcode is missing"),
            None => Ok(()),
        }
    }

    /// The parts of WebAuthn's "verifying an authentication assertion" that
    /// apply here. Shipping code should use a reviewed library.
    fn check_passkey(&self, message: &[u8], assertion: &Assertion) -> Result<(), &'static str> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ClientData {
            r#type: String,
            challenge: String,
            origin: String,
            #[serde(default)]
            cross_origin: bool,
        }
        let client_data = decode(&assertion.client_data)?;
        let authenticator = decode(&assertion.authenticator_data)?;
        let signature = Signature::from_der(&decode(&assertion.signature)?).map_err(|_| "the passkey is malformed")?;

        let data: ClientData = serde_json::from_slice(&client_data).map_err(|_| "the passkey is malformed")?;
        if data.r#type != "webauthn.get" || data.cross_origin || data.origin != self.origin {
            return Err("the passkey was used on another page");
        }
        if data.challenge != URL_SAFE_NO_PAD.encode(Sha256::digest(message)) {
            return Err("the passkey was used for something else");
        }
        if authenticator.len() < 37 || authenticator[..32] != Sha256::digest(self.domain.as_bytes())[..] {
            return Err("the passkey belongs to another site");
        }
        if authenticator[32] & (USER_PRESENT | USER_VERIFIED) != USER_PRESENT | USER_VERIFIED {
            return Err("the phone didn't check that it is you");
        }
        let signed = [&authenticator[..], &Sha256::digest(&client_data)[..]].concat();
        self.passkey.verify(&signed, &signature).map_err(|_| "the passkey's signature is wrong")
    }
}

fn decode(text: &str) -> Result<Vec<u8>, &'static str> {
    URL_SAFE_NO_PAD.decode(text).map_err(|_| "the answer is malformed")
}
