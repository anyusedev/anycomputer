//! The whole loop on one computer: an agent over MCP, limits that allow some
//! apps, and a phone page to approve the rest.
//!
//!     cargo run -p anycomputer-approval --example demo -- --allow Notes
//!
//! The limits here are a small stand-in for the real ones, which are another
//! prototype. They see one agent and one job.

use std::collections::HashMap;
use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anycomputer_approval::push::Push;
use anycomputer_approval::web::{self, Web};
use anycomputer_approval::{Action as Asked, Approvals, Change, Config, Job, Limits, Picture, Refusal, Target};
use anycomputer_mcp::{ComputerUseServer, http};
use anycomputer_platform::{Controller, DisplaySelector, LocalComputer, ScreenshotBounds};
use anycomputer_protocol::Computer;
use anycomputer_protocol::v1::error::Code;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Outcome;
use anycomputer_protocol::v1::{Error, PerformRequest, PerformResponse, Point, Screenshot};
use tokio_util::sync::CancellationToken;

const ONCE_LASTS: Duration = Duration::from_secs(120);

#[derive(Default)]
struct StandInLimits {
    apps: Mutex<Vec<String>>,
    refused: Mutex<HashMap<String, (PerformRequest, Target)>>,
    once: Mutex<Vec<(PerformRequest, Target, Instant)>>,
}

impl StandInLimits {
    fn allows(&self, request: &PerformRequest, target: &Target) -> bool {
        if self.apps.lock().unwrap().contains(&target.app) {
            return true;
        }
        let mut once = self.once.lock().unwrap();
        once.retain(|(_, _, since)| since.elapsed() < ONCE_LASTS);
        let found = once.iter().position(|(r, t, _)| r == request && t == target);
        found.map(|i| once.remove(i)).is_some()
    }
}

impl Limits for StandInLimits {
    fn approve(&self, refusal_id: &str, change: Change) -> Result<(), String> {
        let (request, target) = self.refused.lock().unwrap().remove(refusal_id).ok_or("the refusal is too old")?;
        match change {
            Change::Once => self.once.lock().unwrap().push((request, target, Instant::now())),
            Change::AddApps => self.apps.lock().unwrap().push(target.app),
            Change::Extend { .. } => return Err("this demo's job has no end to move".into()),
        }
        Ok(())
    }
}

/// Refuses what the limits don't allow, and asks the person about it.
struct Limited {
    computer: LocalComputer,
    limits: Arc<StandInLimits>,
    approvals: OnceLock<Arc<Approvals>>,
    job_ends_at_ms: u64,
}

impl Limited {
    fn at(action: &Action) -> Option<Point> {
        match action {
            Action::Click(a) => a.at,
            Action::Scroll(a) => a.at,
            Action::LeftMouseDown(a) => a.at,
            Action::LeftDrag(a) => a.to,
            _ => None,
        }
    }

    /// What the action would reach, or None if it only looks or moves the pointer.
    fn target(action: &Action) -> Option<Target> {
        let keyboard = match action {
            Action::TypeText(_) | Action::PressKeys(_) | Action::HoldKeys(_) => true,
            Action::Click(_) | Action::Scroll(_) | Action::LeftMouseDown(_) | Action::LeftDrag(_) => false,
            _ => return None,
        };
        let mut windows = xcap::Window::all().unwrap_or_default();
        windows.sort_by_key(|w| -w.z().unwrap_or(0));
        let window = windows.into_iter().find(|w| match Self::at(action) {
            _ if keyboard => w.is_focused().unwrap_or(false),
            // The demo's screen is as large as its screenshots.
            Some(Point { x, y }) => {
                let inside = |p: i32, start: xcap::XCapResult<i32>, size: xcap::XCapResult<u32>| {
                    start.is_ok_and(|s| p >= s && p < s + size.unwrap_or(0) as i32)
                };
                inside(x, w.x(), w.width()) && inside(y, w.y(), w.height())
            }
            None => false,
        });
        let name = |text: xcap::XCapResult<String>| text.unwrap_or_default();
        Some(window.map_or(Target { app: "the desktop".into(), window: String::new() }, |w| Target {
            app: name(w.app_name()),
            window: name(w.title()),
        }))
    }

    async fn picture(&self, at: Option<Point>) -> Option<Picture> {
        let shot = self.computer.perform(Action::Screenshot(Screenshot {}).into()).await;
        let Some(Outcome::Image(shot)) = shot.result else { return None };
        let Some(Point { x, y }) = at else { return Some(Picture { png: shot.data, mark: None }) };
        let screen = image::load_from_memory(&shot.data).ok()?;
        let (width, height) = (640.min(screen.width()), 420.min(screen.height()));
        let left = (x as u32).saturating_sub(width / 2).min(screen.width() - width);
        let top = (y as u32).saturating_sub(height / 2).min(screen.height() - height);
        let mut png = Cursor::new(Vec::new());
        screen.crop_imm(left, top, width, height).write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(Picture { png: png.into_inner(), mark: Some((x as u32 - left, y as u32 - top)) })
    }
}

fn describe(action: &Action) -> Asked {
    let (name, text) = match action {
        Action::Click(c) if c.count == 1 => ("click", None),
        Action::Click(_) => ("double-click", None),
        Action::TypeText(t) => ("type", Some(t.text.clone())),
        Action::PressKeys(k) => ("press keys", Some(k.keys.clone())),
        Action::HoldKeys(k) => ("hold keys", Some(k.keys.clone())),
        Action::Scroll(_) => ("scroll", None),
        _ => ("drag", None),
    };
    // The whole action, so that two different ones never count as the same.
    Asked { name: name.into(), detail: format!("{action:?}"), text }
}

#[async_trait::async_trait]
impl Computer for Limited {
    async fn perform(&self, request: PerformRequest) -> PerformResponse {
        let Some(action) = request.action.clone() else { return self.computer.perform(request).await };
        let Some(target) = Self::target(&action) else { return self.computer.perform(request).await };
        if self.limits.allows(&request, &target) {
            return self.computer.perform(request).await;
        }
        let id = format!("{:x}", now_ms());
        let breach = format!("{} is outside this job’s limits.", target.app);
        let message = format!("refused: {} is outside this job's limits.", target.app);
        self.limits.refused.lock().unwrap().insert(id.clone(), (request, target.clone()));
        let refusal = Refusal {
            id,
            job: Job { name: "Tidy up my notes".into(), agent: "Claude Code".into(), ends_at_ms: self.job_ends_at_ms },
            agent: "Claude Code".into(),
            action: describe(&action),
            breach,
            outside: vec![target],
            can_ask: vec![Change::Once, Change::AddApps],
        };
        let picture = self.picture(Self::at(&action)).await;
        let told = self.approvals.get().expect("set at the start").ask(refusal, || picture);
        Outcome::Error(Error { code: Code::Refused.into(), message: format!("{message} {told}") }).into()
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn option(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").with_writer(std::io::stderr).init();
    #[allow(deprecated)] // The same as in the CLI.
    rustls::crypto::ring::default_provider().install_default().expect("no provider is set yet");

    let limits = Arc::new(StandInLimits::default());
    limits.apps.lock().unwrap().extend(option("--allow").unwrap_or_default().split(',').map(Into::into));
    let controller = Arc::new(Controller::new(false));
    let computer = LocalComputer::new(DisplaySelector::Primary, ScreenshotBounds::default(), controller, None);
    let job_ends_at_ms = now_ms() + 2 * 60 * 60 * 1000;
    let limited = Arc::new(Limited { computer, limits: limits.clone(), approvals: OnceLock::new(), job_ends_at_ms });

    let mut config = Config::default();
    if let Some(seconds) = option("--answer-within") {
        config.answer_within = Duration::from_secs(seconds.parse()?);
    }
    let approvals = Approvals::new("Studio Mac", config, limits);
    let _ = limited.approvals.set(approvals.clone());

    let origin = option("--origin").unwrap_or("http://localhost:8770".into());
    let push = Push::new(option("--contact").unwrap_or("https://github.com/anyusedev/anycomputer".into()));
    tokio::spawn(push.clone().run(approvals.clone()));
    let (phone, address) = Web::new(approvals, push, &origin);
    println!("Open this on the phone: {address}");
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 8770)).await?;
    tokio::spawn(async move { axum::serve(listener, web::router(phone)).await });

    let token = option("--token").unwrap_or_else(http::generate_token);
    println!("The agent connects to http://127.0.0.1:8771/mcp with the token {token}");
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 8771));
    http::serve(addr, ComputerUseServer::new(limited), token, CancellationToken::new()).await
}
