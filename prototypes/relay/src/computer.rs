//! The controlled computer's side. The encryption ends here: the key is made
//! on this computer and stays on it. Decrypted requests go to the local
//! `anycomputer http`, which checks the agent's token.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use clap::Args;
use http_body_util::{Either, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HOST, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::LazyConfigAcceptor;

use crate::certificate::{self, Authority};
use crate::tunnel::{self, VisitorId};

#[derive(Args)]
pub struct Options {
    /// Where the relay lets computers connect.
    #[arg(long, default_value = "127.0.0.1:7000")]
    relay: String,
    /// The relay's domain.
    #[arg(long, default_value = "relay.test")]
    domain: String,
    /// The local `anycomputer http`.
    #[arg(long, default_value = "127.0.0.1:8765")]
    anycomputer: SocketAddr,
    /// Where to keep this computer's keys and certificate.
    #[arg(long)]
    state: PathBuf,
    #[command(flatten)]
    authority: Authority,
}

struct Computer {
    name: String,
    relay: String,
    anycomputer: SocketAddr,
    /// Answers the certificate authority, while it checks the name.
    challenge: RwLock<Option<Arc<ServerConfig>>>,
    /// Answers everyone else, once there is a certificate.
    agents: RwLock<Option<Arc<ServerConfig>>>,
}

pub async fn run(options: Options) -> anyhow::Result<()> {
    std::fs::create_dir_all(&options.state)?;
    let key = identity(&options.state.join("identity.key"))?;
    let (control, name) = connect(&options.relay, &key, &options.domain).await?;
    let computer = Arc::new(Computer {
        name: name.clone(),
        relay: options.relay.clone(),
        anycomputer: options.anycomputer,
        challenge: RwLock::default(),
        agents: RwLock::default(),
    });
    let serving = tokio::spawn(computer.clone().serve(control, key, options.domain));
    // The authority's check arrives through the relay like any other visitor.
    let config = certificate::obtain(&options.authority, &name, &options.state, |answer| {
        *computer.challenge.write().unwrap() = Some(answer);
    })
    .await?;
    *computer.challenge.write().unwrap() = None;
    *computer.agents.write().unwrap() = Some(Arc::new(config));
    println!("https://{name}/mcp");
    Ok(serving.await?)
}

fn identity(file: &Path) -> anyhow::Result<EcdsaKeyPair> {
    if !file.exists() {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING)?;
        certificate::save_private(file, key.to_pkcs8v1()?.as_ref())?;
    }
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &std::fs::read(file)?)
        .map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))
}

async fn connect(relay: &str, key: &EcdsaKeyPair, domain: &str) -> anyhow::Result<(TcpStream, String)> {
    let mut control = tunnel::connect(relay).await?;
    let name = tunnel::register(&mut control, key, domain).await?;
    Ok((control, name))
}

impl Computer {
    async fn serve(self: Arc<Self>, mut control: TcpStream, key: EcdsaKeyPair, domain: String) {
        loop {
            let mut id = VisitorId::default();
            while control.read_exact(&mut id).await.is_ok() {
                let this = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = this.visitor(id).await {
                        eprintln!("computer: refused a visitor: {e:#}");
                    }
                });
            }
            eprintln!("computer: lost the relay, trying again");
            control = loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Ok((control, _)) = connect(&self.relay, &key, &domain).await {
                    break control;
                }
            };
        }
    }

    async fn visitor(&self, id: VisitorId) -> anyhow::Result<()> {
        let mut stream = tunnel::connect(&self.relay).await?;
        stream.write_u8(tunnel::VISITOR).await?;
        stream.write_all(&id).await?;
        let handshake = LazyConfigAcceptor::new(Default::default(), stream).await?;
        let hello = handshake.client_hello();
        // The relay chose where to send this, so check it.
        anyhow::ensure!(hello.server_name() == Some(&self.name), "it is for {:?}", hello.server_name());
        let from_authority = hello.alpn().is_some_and(|mut p| p.any(|p| p == certificate::CHALLENGE_PROTOCOL));
        let config = if from_authority { &self.challenge } else { &self.agents }.read().unwrap().clone();
        let config = config.ok_or_else(|| anyhow::anyhow!("not ready for it"))?;
        let mut stream = handshake.into_stream(config).await?;
        if from_authority {
            return Ok(stream.shutdown().await?);
        }
        let service = hyper::service::service_fn(|request| self.forward(request));
        hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service).await?;
        Ok(())
    }

    async fn forward(&self, mut request: Request<Incoming>) -> anyhow::Result<Response<Either<Incoming, Full<Bytes>>>> {
        let refuse = |status| {
            let mut response = Response::new(Either::Right(Full::default()));
            *response.status_mut() = status;
            Ok(response)
        };
        let host = request.headers().get(HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
        if host.split(':').next() != Some(&self.name) {
            return refuse(StatusCode::MISDIRECTED_REQUEST);
        }
        if request.uri().path() != "/mcp" {
            return refuse(StatusCode::NOT_FOUND);
        }
        eprintln!("computer: {} {}", request.method(), request.uri().path());
        // anycomputer only answers to local names, which protects it from web pages.
        request.headers_mut().insert(HOST, HeaderValue::from_str(&self.anycomputer.to_string())?);
        let local = TokioIo::new(tunnel::connect(self.anycomputer).await?);
        let (mut sender, connection) = hyper::client::conn::http1::handshake(local).await?;
        tokio::spawn(connection);
        Ok(sender.send_request(request).await?.map(Either::Left))
    }
}
