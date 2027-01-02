//! Connects the real job limits: their refusals become requests on the phone,
//! and the answers become exceptions.

use std::sync::Arc;

use anycomputer_platform as platform;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::{Point, perform_request};
use platform::{Ask, Breach};

use crate::{Approvals, Change, Limits, Picture, Refusal};

/// How much longer a job may get, as offered on the phone.
const EXTEND_MINUTES: [u32; 2] = [15, 60];

/// Takes the picture for the person, with the pointer's target marked. It shows
/// the apps that are hidden from the agent, so it must never reach the agent.
pub type TakePicture = Arc<dyn Fn(Option<Point>) -> BoxedPicture + Send + Sync>;
pub type BoxedPicture = std::pin::Pin<Box<dyn Future<Output = Option<Picture>> + Send>>;

impl Limits for platform::Limits {
    fn approve(&self, refusal_id: &str, change: Change) -> Result<(), String> {
        let id = refusal_id.parse().map_err(|_| "that isn't a refusal")?;
        let change = match change {
            Change::Once => platform::Change::Once,
            Change::AddApps => platform::Change::AddApps,
            Change::Extend { minutes } => platform::Change::Extend { minutes },
        };
        platform::Limits::approve(self, id, change)
    }
}

/// Ask on the phone about everything that these limits refuse.
pub fn connect(limits: &platform::Limits, approvals: Arc<Approvals>, take_picture: TakePicture) {
    limits.on_refusal(Arc::new(move |refusal, action| {
        let (told, new) = approvals.begin(describe(refusal, action));
        if let Some(id) = new {
            let (approvals, picture) = (approvals.clone(), take_picture(target(action)));
            tokio::spawn(async move { approvals.publish(&id, picture.await) });
        }
        Some(told)
    }));
}

/// Where the action would press. A drag does harm where it ends.
fn target(action: &Action) -> Option<Point> {
    match action {
        Action::Click(a) => a.at,
        Action::Scroll(a) => a.at,
        Action::LeftMouseDown(a) => a.at,
        Action::LeftMouseUp(a) => a.at,
        Action::MouseMove(a) => a.to,
        Action::LeftDrag(a) => a.to,
        _ => None,
    }
}

fn describe(refusal: &platform::Refusal, action: &perform_request::Action) -> Refusal {
    let apps = refusal.outside.iter().map(|t| t.app.name.as_str()).collect::<Vec<_>>().join(" and ");
    let (name, text) = match action {
        Action::TypeText(a) => ("type", Some(a.text.clone())),
        Action::PressKeys(a) => ("press keys", Some(a.keys.clone())),
        Action::HoldKeys(a) => ("hold keys", Some(a.keys.clone())),
        Action::Click(a) if a.count > 1 => ("double-click", None),
        Action::Click(_) => ("click", None),
        Action::MouseMove(_) => ("point", None),
        Action::LeftDrag(_) => ("drag", None),
        Action::LeftMouseDown(_) => ("press the mouse button", None),
        Action::LeftMouseUp(_) => ("let go of the mouse button", None),
        Action::Scroll(_) => ("scroll", None),
        Action::Screenshot(_) | Action::Zoom(_) => ("look at the screen", None),
        Action::GetCursorPosition(_) | Action::GetInfo(_) => ("ask about the computer", None),
    };
    let breach = match refusal.breach {
        Breach::App => format!("{apps} is outside this job’s limits. The agent can’t see it, so it may be guessing."),
        Breach::Ended => "The job’s time is over.".into(),
        Breach::SystemShortcut => "These keys go to the system, not to an app.".into(),
        Breach::OtherAgent => "This job belongs to another agent.".into(),
        Breach::UnknownApp => "It isn’t clear which app this would reach.".into(),
    };
    let can_ask = refusal.can_ask.iter().flat_map(|ask| match ask {
        Ask::Once => vec![Change::Once],
        Ask::App => vec![Change::AddApps],
        Ask::Extend => EXTEND_MINUTES.map(|minutes| Change::Extend { minutes }).to_vec(),
    });
    let agent = |agent: &Option<platform::Agent>| agent.as_ref().map_or("An agent", |a| &a.name).to_string();
    Refusal {
        id: refusal.id.to_string(),
        job: crate::Job {
            id: refusal.job.id,
            name: refusal.job.name.clone(),
            agent: agent(&refusal.job.agent),
            ends_at_ms: refusal.job.ends_at_ms,
        },
        agent: agent(&refusal.agent),
        action: crate::Action { name: name.into(), detail: refusal.detail.clone(), text },
        breach,
        can_ask: can_ask.collect(),
        outside: refusal
            .outside
            .iter()
            .map(|t| crate::Target { app: t.app.name.clone(), window: t.title.clone() })
            .collect(),
    }
}
