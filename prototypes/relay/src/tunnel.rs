//! How a computer and the relay talk. The computer always dials out, so it
//! needs no open port.
//!
//! * Control connection: the relay sends a challenge and the computer signs
//!   it. The computer's name is the hash of its key, so nobody can take
//!   another computer's name, and the relay needs no list of accounts. Then the
//!   relay sends the id of each visitor.
//! * One more connection for each visitor, which starts with that id. After
//!   it come the visitor's bytes, exactly as they arrived.
//!
//! This stands in for real pairing, which is built elsewhere.

use anyhow::Context;
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};

/// The first byte of a connection from a computer.
pub const CONTROL: u8 = 0;
pub const VISITOR: u8 = 1;

pub type VisitorId = [u8; 16];

const PUBLIC_KEY_LEN: usize = 65;
const SIGNATURE_LEN: usize = 64;

/// Connect, and send small messages at once. Without this each call takes 40 ms longer.
pub async fn connect(address: impl ToSocketAddrs) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(address).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    aws_lc_rs::rand::fill(&mut bytes).expect("the system's random generator works");
    bytes
}

/// 128 bits of the key's hash, in letters and digits that are valid in a DNS name.
fn label(public_key: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let hash = digest(&SHA256, public_key);
    let bits = u128::from_be_bytes(hash.as_ref()[..16].try_into().unwrap());
    (0..26).map(|i| ALPHABET[(bits >> (5 * i) & 31) as usize] as char).collect()
}

/// Includes the relay's domain, so that one relay can't use the signature to
/// pose as the computer at another relay.
fn signed_message(domain: &str, challenge: &[u8]) -> Vec<u8> {
    [b"anycomputer relay prototype\0", domain.as_bytes(), b"\0", challenge].concat()
}

/// The computer's side. Returns the computer's full name.
pub async fn register(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    key: &EcdsaKeyPair,
    domain: &str,
) -> anyhow::Result<String> {
    stream.write_u8(CONTROL).await?;
    let mut challenge = [0; 32];
    stream.read_exact(&mut challenge).await?;
    let signature = key.sign(&SystemRandom::new(), &signed_message(domain, &challenge))?;
    stream.write_all(key.public_key().as_ref()).await?;
    stream.write_all(signature.as_ref()).await?;
    anyhow::ensure!(stream.read_u8().await.context("the relay refused this computer")? == 1, "unexpected answer");
    Ok(format!("{}.{domain}", label(key.public_key().as_ref())))
}

/// The relay's side, after the first byte. Returns the computer's full name.
pub async fn admit(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), domain: &str) -> anyhow::Result<String> {
    let challenge = random::<32>();
    stream.write_all(&challenge).await?;
    let mut public_key = [0; PUBLIC_KEY_LEN];
    stream.read_exact(&mut public_key).await?;
    let mut signature = [0; SIGNATURE_LEN];
    stream.read_exact(&mut signature).await?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public_key)
        .verify(&signed_message(domain, &challenge), &signature)
        .map_err(|_| anyhow::anyhow!("wrong signature"))?;
    stream.write_u8(1).await?;
    Ok(format!("{}.{domain}", label(&public_key)))
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::ECDSA_P256_SHA256_FIXED_SIGNING;

    use super::*;

    async fn handshake(computer_dials: &str, relay_is: &str) -> (anyhow::Result<String>, anyhow::Result<String>) {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let (mut computer, mut relay) = tokio::io::duplex(1024);
        let admitted = async move {
            relay.read_u8().await.unwrap();
            admit(&mut relay, relay_is).await
        };
        tokio::join!(register(&mut computer, &key, computer_dials), admitted)
    }

    #[tokio::test]
    async fn both_sides_agree_on_the_name() {
        let (computer, relay) = handshake("relay.test", "relay.test").await;
        let name = computer.unwrap();
        assert_eq!(name, relay.unwrap());
        assert_eq!(name.len(), 26 + ".relay.test".len());
    }

    #[tokio::test]
    async fn a_signature_for_another_relay_is_refused() {
        let (computer, relay) = handshake("evil.test", "relay.test").await;
        assert!(computer.is_err() && relay.is_err());
    }
}
