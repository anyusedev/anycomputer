//! The whole loop on one computer: an agent over MCP, a job that allows some
//! apps, and a phone page to approve the rest.
//!
//!     cargo run -p anycomputer-approval --example demo -- --allow /usr/bin/gedit
//!
//! Options: `--minutes`, `--origin` (the address of the phone's page), `--token`.

use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use anycomputer_approval::limits::{self, TakePicture};
use anycomputer_approval::push::Push;
use anycomputer_approval::web::{self, Web};
use anycomputer_approval::{Approvals, Config, Picture};
use anycomputer_mcp::{ComputerUseServer, http};
use anycomputer_platform::{Agent, App, Controller, DisplaySelector, LocalComputer, NewJob, ScreenshotBounds};
use anycomputer_protocol::Computer;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Outcome;
use anycomputer_protocol::v1::{Point, Screenshot};
use tokio_util::sync::CancellationToken;

fn option(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

fn computer(controller: &Arc<Controller>) -> Arc<LocalComputer> {
    Arc::new(LocalComputer::new(DisplaySelector::Primary, ScreenshotBounds::default(), controller.clone(), None))
}

/// The screen around a point, or all of it.
async fn picture(eyes: Arc<LocalComputer>, at: Option<Point>) -> Option<Picture> {
    let Some(Outcome::Image(shot)) = eyes.perform(Action::Screenshot(Screenshot {}).into()).await.result else {
        return None;
    };
    let Some(Point { x, y }) = at else { return Some(Picture { png: shot.data, mark: None }) };
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    let screen = image::load_from_memory(&shot.data).ok()?;
    let (width, height) = (640.min(screen.width()), 420.min(screen.height()));
    let left = x.saturating_sub(width / 2).min(screen.width() - width);
    let top = y.saturating_sub(height / 2).min(screen.height() - height);
    let mut png = Cursor::new(Vec::new());
    screen.crop_imm(left, top, width, height).write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Picture { png: png.into_inner(), mark: Some((x - left, y - top)) })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").with_writer(std::io::stderr).init();
    #[allow(deprecated)] // The same as in the CLI.
    rustls::crypto::ring::default_provider().install_default().expect("no provider is set yet");

    let agent = Agent { id: "demo".into(), name: "Claude Code".into() };
    let allow = option("--allow").unwrap_or_default();
    let apps = allow.split(',').filter(|id| !id.is_empty());
    let apps = apps.map(|id| App { id: id.into(), name: id.rsplit('/').next().unwrap_or(id).into() }).collect();
    let minutes = option("--minutes").map_or(Ok(120), |m| m.parse())?;
    let controller = Arc::new(Controller::new(false));
    let job = NewJob { name: "Tidy up my notes".into(), agent: Some(agent.clone()), apps, minutes };
    controller.limits().start(job).map_err(anyhow::Error::msg)?;

    let approvals = Approvals::new("Studio Mac", Config::default(), controller.limits().clone());
    // Has no job, so nothing is hidden. Only for the pictures for the person.
    let eyes = computer(&Arc::new(Controller::new(false)));
    let take_picture: TakePicture = Arc::new(move |at| Box::pin(picture(eyes.clone(), at)));
    limits::connect(controller.limits(), approvals.clone(), take_picture);

    let origin = option("--origin").unwrap_or("http://localhost:8770".into());
    let push = Push::new("https://github.com/anyusedev/anycomputer");
    tokio::spawn(push.clone().run(approvals.clone()));
    let (phone, address) = Web::new(approvals, push, &origin);
    println!("Open this on the phone: {address}");
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 8770)).await?;
    tokio::spawn(async move { axum::serve(listener, web::router(phone)).await });

    let token = option("--token").unwrap_or_else(http::generate_token);
    println!("The agent connects to http://127.0.0.1:8771/mcp with the token {token}");
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 8771));
    let server = ComputerUseServer::new(Arc::new(computer(&controller).for_agent(agent)));
    http::serve(addr, vec![(token, server)], CancellationToken::new()).await
}
