//! Getting a certificate for a name from a public authority such as Let's
//! Encrypt. The authority connects to the name and expects a special answer
//! during the TLS handshake (the TLS-ALPN-01 challenge, RFC 8737). Whoever
//! ends the encryption for the name can give it, so a computer behind the
//! relay can do all of this itself. But so can a hostile relay.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use clap::Args;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, NewAccount, NewOrder, OrderStatus,
    RetryPolicy,
};
use rcgen::{CertificateParams, CustomExtension, KeyPair};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SingleCertAndKey};

pub const CHALLENGE_PROTOCOL: &[u8] = b"acme-tls/1";

#[derive(Args)]
pub struct Authority {
    /// The certificate authority's ACME directory.
    #[arg(long, default_value = "https://localhost:14000/dir")]
    authority: String,
    /// Trust this root when talking to the authority, instead of the system's.
    #[arg(long)]
    authority_root: Option<PathBuf>,
}

/// Get a certificate for `name`, or the one saved in `folder` by an earlier
/// run. `answer` gets what to answer the authority with.
pub async fn obtain(
    authority: &Authority,
    name: &str,
    folder: &Path,
    answer: impl Fn(Arc<ServerConfig>),
) -> anyhow::Result<ServerConfig> {
    let (chain_file, key_file) = (folder.join("certificate.pem"), folder.join("certificate.key"));
    if !chain_file.exists() {
        // The key is made here and never leaves; the authority only sees its public half.
        let key = KeyPair::generate()?;
        let chain = order(authority, name, folder, &key, answer).await?;
        save_private(&key_file, key.serialize_pem().as_bytes())?;
        std::fs::write(&chain_file, chain)?;
    }
    let chain = CertificateDer::pem_file_iter(&chain_file)?.collect::<Result<Vec<_>, _>>()?;
    server_config(chain, PrivateKeyDer::from_pem_file(&key_file)?, b"http/1.1")
}

async fn order(
    authority: &Authority,
    name: &str,
    folder: &Path,
    key: &KeyPair,
    answer: impl Fn(Arc<ServerConfig>),
) -> anyhow::Result<String> {
    let account = account(authority, folder).await?;
    // Put this in a CAA record, and the authority refuses everyone else.
    eprintln!("certificate: asking as account {}", account.id());
    let names = [Identifier::Dns(name.to_owned())];
    let mut order = account.new_order(&NewOrder::new(&names)).await?;
    let mut authorizations = order.authorizations();
    while let Some(authorization) = authorizations.next().await {
        let mut authorization = authorization?;
        if authorization.status == AuthorizationStatus::Valid {
            continue;
        }
        let mut challenge =
            authorization.challenge(ChallengeType::TlsAlpn01).context("the authority doesn't offer TLS-ALPN-01")?;
        let digest = challenge.key_authorization().digest().as_ref().to_vec();
        answer(Arc::new(challenge_config(name, &digest)?));
        challenge.set_ready().await?;
    }
    let status = order.poll_ready(&RetryPolicy::default()).await?;
    anyhow::ensure!(status == OrderStatus::Ready, "the authority refused {name}: {status:?}");
    let request = CertificateParams::new([name.to_owned()])?.serialize_request(key)?;
    order.finalize_csr(request.der()).await?;
    Ok(order.poll_certificate(&RetryPolicy::default()).await?)
}

async fn account(authority: &Authority, folder: &Path) -> anyhow::Result<Account> {
    let builder = || match &authority.authority_root {
        Some(root) => Account::builder_with_root(root),
        None => Account::builder(),
    };
    let file = folder.join("account.json");
    if file.exists() {
        let credentials: AccountCredentials = serde_json::from_slice(&std::fs::read(&file)?)?;
        return Ok(builder()?.from_credentials(credentials).await?);
    }
    let new = NewAccount { contact: &[], terms_of_service_agreed: true, only_return_existing: false };
    let (account, credentials) = builder()?.create(&new, authority.authority.clone(), None).await?;
    save_private(&file, &serde_json::to_vec(&credentials)?)?;
    Ok(account)
}

fn challenge_config(name: &str, digest: &[u8]) -> anyhow::Result<ServerConfig> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new([name.to_owned()])?;
    params.custom_extensions = vec![CustomExtension::new_acme_identifier(digest)];
    let certificate = params.self_signed(&key)?;
    server_config(vec![certificate.der().clone()], key.into(), CHALLENGE_PROTOCOL)
}

pub fn self_signed(name: &str) -> anyhow::Result<ServerConfig> {
    let key = KeyPair::generate()?;
    let certificate = CertificateParams::new([name.to_owned()])?.self_signed(&key)?;
    server_config(vec![certificate.der().clone()], key.into(), b"http/1.1")
}

/// TLS 1.3 only, so a key stolen later doesn't open recorded traffic. The
/// key exchange is also safe from quantum computers if the agent supports it.
fn server_config(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    protocol: &[u8],
) -> anyhow::Result<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    // Not `with_single_cert`, which refuses the answer's certificate for its special extension.
    let certified = CertifiedKey::new(chain, provider.key_provider.load_private_key(key)?);
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SingleCertAndKey::from(certified)));
    config.alpn_protocols = vec![protocol.to_vec()];
    Ok(config)
}

/// Write a file that only this user can read.
pub fn save_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(content)
}
