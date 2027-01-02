//! The relay. It reads the name that a visitor asks for, which TLS sends
//! unencrypted, and passes the bytes to the computer with that name. It has no
//! private key or certificate, so it can't take part in the encryption.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use clap::Args;
use rustls::server::Acceptor;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::tunnel::{self, VisitorId};

const PATIENCE: Duration = Duration::from_secs(10);
const MAX_CLIENT_HELLO: usize = 64 * 1024;

#[derive(Args)]
pub struct Options {
    /// Where agents connect. 443 on a real server.
    #[arg(long, default_value = "127.0.0.1:8443")]
    public: SocketAddr,
    /// Where computers connect.
    #[arg(long, default_value = "127.0.0.1:7000")]
    computers: SocketAddr,
    /// Computers get names under this domain.
    #[arg(long, default_value = "relay.test")]
    domain: String,
    /// For tests: save every byte the relay passes on to this folder.
    #[arg(long)]
    capture: Option<PathBuf>,
    /// For tests: flip one bit of what visitors send after their first message.
    #[arg(long)]
    tamper: bool,
}

struct Relay {
    options: Options,
    computers: Mutex<HashMap<String, mpsc::Sender<VisitorId>>>,
    waiting: Mutex<HashMap<VisitorId, oneshot::Sender<TcpStream>>>,
}

pub async fn run(options: Options) -> anyhow::Result<()> {
    let public = TcpListener::bind(options.public).await?;
    let computers = TcpListener::bind(options.computers).await?;
    eprintln!("relay: agents on {}, computers on {}", options.public, options.computers);
    let relay = Arc::new(Relay { options, computers: Mutex::default(), waiting: Mutex::default() });
    loop {
        let relay = relay.clone();
        tokio::select! {
            accepted = public.accept() => {
                let (stream, from) = accepted?;
                stream.set_nodelay(true)?;
                tokio::spawn(async move {
                    if let Err(e) = relay.visitor(stream, from).await {
                        eprintln!("relay: visitor {from}: {e:#}");
                    }
                });
            }
            accepted = computers.accept() => {
                let (stream, from) = accepted?;
                stream.set_nodelay(true)?;
                tokio::spawn(async move {
                    if let Err(e) = relay.computer(stream).await {
                        eprintln!("relay: computer {from}: {e:#}");
                    }
                });
            }
        }
    }
}

impl Relay {
    async fn computer(&self, mut stream: TcpStream) -> anyhow::Result<()> {
        match timeout(PATIENCE, stream.read_u8()).await?? {
            tunnel::CONTROL => {
                let name = timeout(PATIENCE, tunnel::admit(&mut stream, &self.options.domain)).await??;
                eprintln!("relay: {name} is online");
                let (sender, mut visitors) = mpsc::channel(64);
                // The same key proved itself again, so this replaces a lost connection.
                self.computers.lock().unwrap().insert(name.clone(), sender.clone());
                let result = async {
                    loop {
                        tokio::select! {
                            id = visitors.recv() => match id {
                                Some(id) => stream.write_all(&id).await?,
                                None => return anyhow::Ok(()),
                            },
                            // Computers send nothing more, so this is the connection closing.
                            _ = stream.read_u8() => return Ok(()),
                        }
                    }
                }
                .await;
                let mut computers = self.computers.lock().unwrap();
                if computers.get(&name).is_some_and(|current| current.same_channel(&sender)) {
                    computers.remove(&name);
                }
                result
            }
            tunnel::VISITOR => {
                let mut id = VisitorId::default();
                timeout(PATIENCE, stream.read_exact(&mut id)).await??;
                let waiting = self.waiting.lock().unwrap().remove(&id).context("nobody is waiting for this")?;
                let _ = waiting.send(stream);
                Ok(())
            }
            other => anyhow::bail!("unknown kind of connection {other}"),
        }
    }

    async fn visitor(&self, mut visitor: TcpStream, from: SocketAddr) -> anyhow::Result<()> {
        let (name, hello) = timeout(PATIENCE, read_client_hello(&mut visitor)).await??;
        let computer = self.computers.lock().unwrap().get(&name).cloned();
        let computer = computer.with_context(|| format!("no computer named {name}"))?;
        let id = tunnel::random();
        let (sender, receiver) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, sender);
        let stream = async {
            computer.send(id).await?;
            anyhow::Ok(timeout(PATIENCE, receiver).await??)
        }
        .await;
        self.waiting.lock().unwrap().remove(&id);
        let mut computer = stream.context("the computer didn't answer")?;

        computer.write_all(&hello).await?;
        let (mut from_visitor, mut to_visitor) = visitor.split();
        let (mut from_computer, mut to_computer) = computer.split();
        let mut sent = self.capture(&id, "to-computer").await?;
        if let Some(file) = &mut sent {
            file.write_all(&hello).await?;
        }
        let received = self.capture(&id, "to-visitor").await?;
        let (up, down) = tokio::join!(
            pass_on(&mut from_visitor, &mut to_computer, sent, self.options.tamper),
            pass_on(&mut from_computer, &mut to_visitor, received, false),
        );
        // All that the relay learns about a visit.
        eprintln!("relay: {from} visited {name}: {} bytes in, {} bytes out", up + hello.len() as u64, down);
        Ok(())
    }

    async fn capture(&self, id: &VisitorId, direction: &str) -> anyhow::Result<Option<tokio::fs::File>> {
        let Some(folder) = &self.options.capture else { return Ok(None) };
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Some(tokio::fs::File::create(folder.join(format!("{id}-{direction}"))).await?))
    }
}

/// Read a visitor's first message. Returns the name it asks for, and the
/// message's bytes, which the computer needs too.
async fn read_client_hello(visitor: &mut TcpStream) -> anyhow::Result<(String, Vec<u8>)> {
    let mut acceptor = Acceptor::default();
    let mut bytes = Vec::new();
    loop {
        let start = bytes.len();
        anyhow::ensure!(start < MAX_CLIENT_HELLO, "the first message is too long");
        anyhow::ensure!(visitor.read_buf(&mut bytes).await? > 0, "left before asking for a name");
        let mut new = &bytes[start..];
        while !new.is_empty() {
            acceptor.read_tls(&mut new)?;
        }
        if let Some(accepted) = acceptor.accept().map_err(|(e, _)| e)? {
            let name = accepted.client_hello().server_name().context("asked for no name")?.to_ascii_lowercase();
            return Ok((name, bytes));
        }
    }
}

/// Copy until either side closes. Returns how much was copied.
pub async fn pass_on(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    mut copy: Option<tokio::fs::File>,
    tamper: bool,
) -> u64 {
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    while let Ok(n @ 1..) = from.read(&mut buffer).await {
        if tamper {
            buffer[n - 1] ^= 1;
        }
        if let Some(copy) = &mut copy {
            let _ = copy.write_all(&buffer[..n]).await;
            let _ = copy.flush().await;
        }
        if to.write_all(&buffer[..n]).await.is_err() {
            break;
        }
        let _ = to.flush().await;
        total += n as u64;
    }
    let _ = to.shutdown().await;
    total
}
