//! Limits for a job: which agent may act, in which apps, and until when. While
//! there is a job, this computer refuses everything else.
//!
//! Like pausing, this is checked on the computer being controlled, for every
//! action, whoever sends it. Nothing in the protocol changes it: only the person
//! at the computer sets a job (or what they use to approve an exception, through
//! [`Limits::approve`]).
//!
//! A refusal is data, a [`Refusal`]: other code can react to it
//! ([`Limits::on_refusal`]), and turn it into an exception.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anycomputer_protocol::v1::perform_request::Action;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::controller::{Event, now_ms};
use crate::windows::Window;
use crate::{Error, audit, windows};

/// How many refusals can still be approved.
const KEPT_REFUSALS: usize = 100;
/// How long an approval for one action can be used. The agent may be busy with
/// something else when it comes.
const ONCE: Duration = Duration::from_secs(600);
/// How often to look at the clock again, as it may be set, or stand still while
/// the computer sleeps.
const CLOCK_CHECK: Duration = Duration::from_secs(1);

/// Who sends actions. It comes from how they are connected, such as the key that
/// they used, never from what they say about themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
}

/// An app on this computer, as the system knows it: its bundle identifier on
/// macOS, the path of its executable on Linux.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub name: String,
}

/// What the person chooses for a job.
#[derive(Debug, Clone, Deserialize)]
pub struct NewJob {
    pub name: String,
    /// Missing: any agent.
    pub agent: Option<Agent>,
    pub apps: Vec<App>,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub agent: Option<Agent>,
    pub apps: Vec<App>,
    pub ends_at_ms: u64,
    /// Set once it is over. Agents stay locked out after that, until the person
    /// starts another job or removes the limits.
    pub over: Option<Over>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Over {
    Time,
    /// The person ended it early.
    Ended,
}

/// An action that was not carried out, because it is outside the job's limits.
#[derive(Debug, Clone, Serialize)]
pub struct Refusal {
    pub id: u64,
    pub at_ms: u64,
    pub job: Job,
    /// Who asked. Missing if they have no key of their own.
    pub agent: Option<Agent>,
    pub action: &'static str,
    /// As in the audit log, so without typed text.
    pub detail: String,
    pub breach: Breach,
    /// What the action would have reached that isn't in the job.
    pub outside: Vec<Target>,
    /// Which changes would allow it. Empty: never ask for it.
    pub can_ask: Vec<Ask>,
}

/// The first limit that an action broke. The ones after it weren't checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Breach {
    OtherAgent,
    Ended,
    App,
    /// The system can't tell which app it would reach, or there is none.
    UnknownApp,
    /// Keys that the system handles itself, whichever app has the focus.
    SystemShortcut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    pub app: App,
    pub title: String,
    pub window: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Once,
    App,
    Extend,
}

/// An exception that the person allows, for one refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// The same action by the same agent on the same windows, one time, soon.
    Once,
    /// Everything in the app, until the job ends.
    AddApps,
    /// This much longer, from now if the job is over.
    Extend { minutes: u32 },
}

/// Called with every refusal, before the agent hears of it. Must not block.
/// Returns what to add to the agent's error, such as that the person was asked.
///
/// The action is there because nobody can approve typing "24 chars". Its text may
/// be private, so it isn't in the refusal, which goes to logs.
pub type OnRefusal = Arc<dyn Fn(&Refusal, &Action) -> Option<String> + Send + Sync>;

pub struct Limits {
    state: Mutex<State>,
    /// Tells running actions to look at the state again.
    changed: watch::Sender<()>,
    events: broadcast::Sender<Event>,
    on_refusal: Mutex<Option<OnRefusal>>,
}

#[derive(Default)]
struct State {
    /// Missing: no limits.
    job: Option<Job>,
    /// When the job ends by the clock that nobody can set.
    deadline: Option<Instant>,
    last_id: u64,
    refused: VecDeque<(Refusal, Action)>,
    allowed_once: Vec<Once>,
}

struct Once {
    agent: Option<Agent>,
    action: Action,
    /// Empty for a shortcut.
    outside: Vec<Target>,
    expires: Instant,
}

impl State {
    /// An id that is new even after a restart.
    fn new_id(&mut self) -> u64 {
        self.last_id = now_ms().max(self.last_id + 1);
        self.last_id
    }

    /// The time the job has left, by the clock with the least. Zero if it is over.
    fn left(&self) -> Duration {
        let (Some(job @ Job { over: None, .. }), Some(deadline)) = (&self.job, self.deadline) else {
            return Duration::ZERO;
        };
        Duration::from_millis(job.ends_at_ms.saturating_sub(now_ms()))
            .min(deadline.saturating_duration_since(Instant::now()))
    }

    /// Note it if the job's time is up. Returns whether that is new.
    fn tick(&mut self) -> bool {
        let up = self.job.as_ref().is_some_and(|job| job.over.is_none()) && self.left().is_zero();
        if up && let Some(job) = &mut self.job {
            job.over = Some(Over::Time);
        }
        up
    }

    fn set_end(&mut self, from_now: Duration) {
        if let Some(job) = &mut self.job {
            job.ends_at_ms = now_ms() + from_now.as_millis() as u64;
            job.over = None;
            self.deadline = Some(Instant::now() + from_now);
        }
    }
}

impl Limits {
    pub(crate) fn new(events: broadcast::Sender<Event>) -> Self {
        Self { state: Mutex::default(), changed: watch::Sender::new(()), events, on_refusal: Mutex::default() }
    }

    pub fn on_refusal(&self, f: OnRefusal) {
        *self.on_refusal.lock().unwrap() = Some(f);
    }

    /// The current job, also when it is over. Missing: agents have no limits.
    pub fn job(&self) -> Option<Job> {
        let (job, ended) = {
            let mut state = self.state.lock().unwrap();
            let ended = state.tick();
            (state.job.clone(), ended)
        };
        if ended {
            self.announce();
        }
        job
    }

    /// Start a job, in place of the current one.
    pub fn start(&self, new: NewJob) -> Result<Job, String> {
        if new.apps.is_empty() {
            return Err("choose at least one app".into());
        }
        if new.minutes == 0 {
            return Err("choose how long the job may take".into());
        }
        let job = {
            let mut state = self.state.lock().unwrap();
            let NewJob { name, agent, apps, minutes } = new;
            let id = state.new_id();
            state.job = Some(Job { id, name, agent, apps, ends_at_ms: 0, over: None });
            state.set_end(Duration::from_secs(60 * u64::from(minutes)));
            state.refused.clear();
            state.allowed_once.clear();
            state.job.clone().expect("just set")
        };
        self.announce();
        Ok(job)
    }

    /// End the job. This cuts a running action short, and refuses any others.
    pub fn end(&self) {
        if let Some(job) = &mut self.state.lock().unwrap().job
            && job.over.is_none()
        {
            job.over = Some(Over::Ended);
        }
        self.announce();
    }

    /// Let agents do everything again.
    pub fn remove(&self) {
        {
            let mut state = self.state.lock().unwrap();
            *state = State { last_id: state.last_id, ..State::default() };
        }
        self.announce();
    }

    /// Go on with a job after a restart. Setting the clock back in between can at
    /// worst give the job its whole time again.
    pub fn restore(&self, job: Job) {
        {
            let mut state = self.state.lock().unwrap();
            state.last_id = job.id;
            state.deadline =
                Some(Instant::now() + Duration::from_millis(job.ends_at_ms.saturating_sub(job.id.max(now_ms()))));
            state.job = Some(job);
        }
        self.announce();
    }

    /// Allow an exception for something that was refused.
    pub fn approve(&self, refusal: u64, change: Change) -> Result<(), String> {
        {
            let mut state = self.state.lock().unwrap();
            state.tick();
            let found = state.refused.iter().find(|(r, _)| r.id == refusal).cloned();
            let (refusal, action) = found.ok_or("that request is too old, or its job was replaced")?;
            let ask = match change {
                Change::Once => Ask::Once,
                Change::AddApps => Ask::App,
                Change::Extend { .. } => Ask::Extend,
            };
            if !refusal.can_ask.contains(&ask) {
                return Err("that doesn't allow what was refused".into());
            }
            let Some(job) = &mut state.job else { return Err("there is no job any more".into()) };
            if job.over == Some(Over::Ended) {
                return Err("the job was ended".into());
            }
            match change {
                Change::Once => state.allowed_once.push(Once {
                    agent: refusal.agent,
                    action,
                    outside: refusal.outside,
                    expires: Instant::now() + ONCE,
                }),
                Change::AddApps => {
                    for target in refusal.outside {
                        if !job.apps.iter().any(|app| app.id == target.app.id) {
                            job.apps.push(target.app);
                        }
                    }
                }
                Change::Extend { minutes } => {
                    let left = state.left();
                    state.set_end(left + Duration::from_secs(60 * u64::from(minutes)));
                }
            }
        }
        self.announce();
        Ok(())
    }

    fn announce(&self) {
        self.changed.send_replace(());
        let job = self.state.lock().unwrap().job.clone();
        let _ = self.events.send(Event::Job { at_ms: now_ms(), job });
    }

    /// Check who wants to act, and when. Where is checked as the action goes, with
    /// the permit.
    pub(crate) fn admit<'a>(
        self: &'a Arc<Self>,
        agent: Option<&'a Agent>,
        action: &'a Action,
    ) -> Result<Permit<'a>, Error> {
        let Some(job) = self.job() else {
            return Ok(Permit { limits: self, job: None, agent, action, once: None });
        };
        if job.agent.is_some() && job.agent.as_ref().map(|a| &a.id) != agent.map(|a| &a.id) {
            return Err(self.refuse(agent, action, Breach::OtherAgent, vec![]));
        }
        if job.over.is_some() {
            return Err(self.refuse(agent, action, Breach::Ended, vec![]));
        }
        let mut state = self.state.lock().unwrap();
        state.allowed_once.retain(|once| once.expires > Instant::now());
        let once = state.allowed_once.iter().position(|o| o.agent.as_ref() == agent && o.action == *action);
        let once = once.map(|i| state.allowed_once.remove(i).outside);
        Ok(Permit { limits: self, job: Some(job.id), agent, action, once })
    }

    fn refuse(&self, agent: Option<&Agent>, action: &Action, breach: Breach, outside: Vec<Target>) -> Error {
        let refusal = {
            let mut state = self.state.lock().unwrap();
            let Some(job) = state.job.clone() else {
                // The person removed the limits in the meantime.
                return Error::Refused("the limits for this job have just changed; try again".into());
            };
            let can_ask = match breach {
                Breach::OtherAgent | Breach::UnknownApp => vec![],
                Breach::Ended if job.over == Some(Over::Ended) => vec![],
                Breach::Ended => vec![Ask::Extend],
                Breach::App => vec![Ask::Once, Ask::App],
                Breach::SystemShortcut => vec![Ask::Once],
            };
            let refusal = Refusal {
                id: state.new_id(),
                at_ms: now_ms(),
                job,
                agent: agent.cloned(),
                action: audit::name(action),
                detail: audit::detail(action),
                breach,
                outside,
                can_ask,
            };
            // An agent that tries again must not push out what it asked before.
            state.refused.retain(|(old, old_action)| {
                (&old.agent, old.breach, &old.outside) != (&refusal.agent, refusal.breach, &refusal.outside)
                    || old_action != action
            });
            if state.refused.len() == KEPT_REFUSALS {
                state.refused.pop_front();
            }
            state.refused.push_back((refusal.clone(), action.clone()));
            refusal
        };
        let on_refusal = self.on_refusal.lock().unwrap().clone();
        let more = on_refusal.and_then(|f| f(&refusal, action));
        let mut message = refusal.explain();
        message.push(' ');
        message.push_str(more.as_deref().unwrap_or("If you need this, stop and ask the user to change the job."));
        let _ = self.events.send(Event::Refused(refusal));
        Error::OutsideLimits(message)
    }

    /// Wait until an action that was admitted for this job must stop.
    pub(crate) async fn revoked(&self, admitted: Option<u64>) {
        let mut changed = self.changed.subscribe();
        loop {
            let job = self.job();
            if job.is_some_and(|job| Some(job.id) != admitted || job.over.is_some()) {
                return;
            }
            let left = self.state.lock().unwrap().left();
            // Without a job, only a change matters.
            let wait = if left.is_zero() { CLOCK_CHECK } else { left.min(CLOCK_CHECK) };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = changed.changed() => {}
            }
        }
    }
}

impl Refusal {
    /// For the agent.
    fn explain(&self) -> String {
        let quote = |names: Vec<&str>| names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
        let allowed = quote(self.job.apps.iter().map(|a| a.name.as_str()).collect());
        match self.breach {
            Breach::OtherAgent => "the user has given control of this computer to another agent for now.".into(),
            Breach::Ended => "the job that the user allowed is over.".into(),
            Breach::App => {
                let outside = quote(self.outside.iter().map(|t| t.app.name.as_str()).collect());
                format!("that is in {outside}, but the user limited this job to {allowed}.")
            }
            Breach::UnknownApp => {
                format!("that is not in an app that this job is limited to ({allowed}); click into one of them first.")
            }
            Breach::SystemShortcut => {
                format!("those keys go to the system, but the user limited this job to {allowed}.")
            }
        }
    }
}

/// An action that was admitted. It says where the action may go.
pub(crate) struct Permit<'a> {
    limits: &'a Arc<Limits>,
    /// Missing: there were no limits.
    job: Option<u64>,
    agent: Option<&'a Agent>,
    action: &'a Action,
    /// What the person allowed for this one action.
    once: Option<Vec<Target>>,
}

impl Permit<'_> {
    pub fn limits(&self) -> &Arc<Limits> {
        self.limits
    }

    pub fn job(&self) -> Option<u64> {
        self.job
    }

    /// Resolves when the action must stop.
    pub async fn revoked(&self) {
        self.limits.revoked(self.job).await;
    }

    /// Why the action stopped.
    pub fn ended(&self) -> Error {
        match self.limits.refuse(self.agent, self.action, Breach::Ended, vec![]) {
            Error::OutsideLimits(why) => Error::OutsideLimits(format!("the action was cut short: {why}")),
            other => other,
        }
    }

    /// Check what is at these logical points.
    pub fn check_points(&self, points: &[(i32, i32)]) -> Result<(), Error> {
        if self.job.is_none() {
            return Ok(());
        }
        let windows = windows::list()?;
        self.check(points.iter().map(|point| windows::at(&windows, *point)).collect())
    }

    /// Check where keys go.
    pub fn check_focus(&self) -> Result<(), Error> {
        if self.job.is_none() {
            return Ok(());
        }
        self.check(vec![windows::focused()?.as_ref()])
    }

    /// Check keys that the system would act on itself.
    pub fn check_shortcut(&self, is_system: bool) -> Result<(), Error> {
        if self.job.is_none() || !is_system || self.once.is_some() {
            return Ok(());
        }
        Err(self.limits.refuse(self.agent, self.action, Breach::SystemShortcut, vec![]))
    }

    fn check(&self, reached: Vec<Option<&Window>>) -> Result<(), Error> {
        let mut outside: Vec<Target> = Vec::new();
        for window in reached {
            let Some((window, app)) = window.and_then(|w| Some((w, w.app.as_ref()?))) else {
                return Err(self.limits.refuse(self.agent, self.action, Breach::UnknownApp, vec![]));
            };
            let target = Target { app: app.clone(), title: window.title.clone(), window: window.id };
            if !self.allows(app) && !outside.contains(&target) {
                outside.push(target);
            }
        }
        let once = self.once.as_deref().unwrap_or_default();
        // The title may change, the window may not.
        if outside.iter().all(|t| once.iter().any(|o| (&o.app.id, o.window) == (&t.app.id, t.window))) {
            return Ok(());
        }
        Err(self.limits.refuse(self.agent, self.action, Breach::App, outside))
    }

    fn allows(&self, app: &App) -> bool {
        let state = self.limits.state.lock().unwrap();
        state.job.as_ref().is_none_or(|job| job.apps.iter().any(|allowed| allowed.id == app.id))
    }

    /// What is on the screen now, if some of it has to be hidden from the agent.
    pub fn view(&self) -> Result<Option<View>, Error> {
        if self.job.is_none() {
            return Ok(None);
        }
        let windows = windows::list()?;
        Ok(Some(View(
            windows
                .into_iter()
                .filter(|w| !w.see_through)
                .map(|w| {
                    let allowed = w.app.as_ref().is_some_and(|app| self.allows(app));
                    (w.visible, allowed)
                })
                .collect(),
        )))
    }
}

/// Which parts of the screen an agent may see: rectangles in logical
/// coordinates, front first.
pub(crate) struct View(pub Vec<(Vec<windows::Rect>, bool)>);

#[cfg(test)]
mod tests {
    use anycomputer_protocol::v1::{Screenshot, TypeText};

    use super::*;

    fn app(name: &str) -> App {
        App { id: format!("/bin/{name}"), name: name.into() }
    }

    fn agent(name: &str) -> Agent {
        Agent { id: name.into(), name: name.into() }
    }

    fn limits() -> (Arc<Limits>, broadcast::Receiver<Event>) {
        let (sender, events) = broadcast::channel(64);
        (Arc::new(Limits::new(sender)), events)
    }

    fn start(limits: &Limits) -> Job {
        let (agent, apps) = (Some(agent("claude")), vec![app("notes")]);
        limits.start(NewJob { name: "Tidy up".into(), agent, apps, minutes: 30 }).unwrap()
    }

    fn window(name: &str, id: u64) -> Window {
        Window { id, app: Some(app(name)), ..Window::default() }
    }

    fn type_text(text: &str) -> Action {
        Action::TypeText(TypeText { text: text.into() })
    }

    /// Try to act in these windows, as an agent.
    fn act(limits: &Arc<Limits>, who: &str, action: &Action, windows: &[&Window]) -> Result<(), Error> {
        let who = agent(who);
        limits.admit(Some(&who), action)?.check(windows.iter().map(|w| Some(*w)).collect())
    }

    fn last_refusal(events: &mut broadcast::Receiver<Event>) -> Refusal {
        let events = std::iter::from_fn(|| events.try_recv().ok());
        let refusals = events.filter_map(|e| if let Event::Refused(r) = e { Some(r) } else { None });
        refusals.last().expect("a refusal")
    }

    /// Let the job's time pass, by one of the two clocks.
    fn run_out(limits: &Limits, wall: bool) {
        let mut state = limits.state.lock().unwrap();
        if wall {
            state.job.as_mut().unwrap().ends_at_ms = now_ms() - 1;
        } else {
            state.deadline = Some(Instant::now());
        }
    }

    #[test]
    fn without_a_job_everything_is_allowed() {
        let (limits, _events) = limits();
        act(&limits, "anyone", &type_text("hi"), &[&window("mail", 1)]).unwrap();
        limits.admit(None, &type_text("hi")).unwrap().check_shortcut(true).unwrap();
    }

    #[test]
    fn a_job_refuses_everything_else() {
        let (limits, mut events) = limits();
        start(&limits);
        let (action, notes, mail) = (type_text("secret"), window("notes", 1), window("mail", 2));
        act(&limits, "claude", &action, &[&notes]).unwrap();

        let error = act(&limits, "claude", &action, &[&notes, &mail]).unwrap_err().to_string();
        assert!(error.contains("\"mail\"") && error.contains("limited this job to \"notes\""), "{error}");
        let refusal = last_refusal(&mut events);
        assert_eq!((refusal.breach, refusal.outside[0].app.clone()), (Breach::App, app("mail")));
        assert!(!serde_json::to_string(&refusal).unwrap().contains("secret"), "{refusal:?}");

        act(&limits, "codex", &action, &[&notes]).unwrap_err();
        assert_eq!(last_refusal(&mut events).breach, Breach::OtherAgent);
        limits.admit(None, &action).err().expect("an agent without a key is refused");

        let claude = agent("claude");
        let permit = limits.admit(Some(&claude), &action).unwrap();
        permit.check(vec![None]).unwrap_err();
        assert_eq!(last_refusal(&mut events).breach, Breach::UnknownApp);
        permit.check_shortcut(false).unwrap();
        permit.check_shortcut(true).unwrap_err();
        assert_eq!(last_refusal(&mut events).breach, Breach::SystemShortcut);
    }

    #[test]
    fn nothing_works_after_the_end_by_either_clock() {
        for wall in [true, false] {
            let (limits, mut events) = limits();
            start(&limits);
            run_out(&limits, wall);
            let screenshot = Action::Screenshot(Screenshot {});
            limits.admit(Some(&agent("claude")), &screenshot).err().expect("refused");
            assert_eq!(last_refusal(&mut events).can_ask, [Ask::Extend]);
            // Not even if the clock goes back.
            limits.state.lock().unwrap().job.as_mut().unwrap().ends_at_ms = now_ms() + 60_000;
            limits.admit(Some(&agent("claude")), &screenshot).err().expect("still refused");
            limits.remove();
            limits.admit(None, &screenshot).unwrap();
        }
    }

    #[test]
    fn allows_once_only_the_same_thing() {
        let (limits, mut events) = limits();
        start(&limits);
        let (action, mail) = (type_text("hi"), window("mail", 2));
        let ask = |events: &mut _| {
            act(&limits, "claude", &action, &[&mail]).unwrap_err();
            limits.approve(last_refusal(events).id, Change::Once).unwrap();
        };
        ask(&mut events);
        act(&limits, "claude", &type_text("other"), &[&mail]).unwrap_err();
        act(&limits, "claude", &action, &[&mail]).unwrap();
        act(&limits, "claude", &action, &[&mail]).expect_err("used up");
        ask(&mut events);
        act(&limits, "claude", &action, &[&window("mail", 3)]).expect_err("another window");
        act(&limits, "claude", &action, &[&mail]).expect_err("that used it up too");
    }

    #[test]
    fn approvals_change_the_job() {
        let (limits, mut events) = limits();
        start(&limits);
        let (action, mail) = (type_text("hi"), window("mail", 2));
        act(&limits, "claude", &action, &[&mail]).unwrap_err();
        let refused = last_refusal(&mut events).id;
        limits.approve(refused, Change::Extend { minutes: 5 }).unwrap_err();
        limits.approve(refused, Change::AddApps).unwrap();
        act(&limits, "claude", &action, &[&mail]).unwrap();

        run_out(&limits, true);
        act(&limits, "claude", &action, &[&mail]).unwrap_err();
        limits.approve(last_refusal(&mut events).id, Change::Extend { minutes: 5 }).unwrap();
        act(&limits, "claude", &action, &[&mail]).unwrap();

        // Once the person ends it, nobody else can go on with it.
        act(&limits, "claude", &action, &[&window("chat", 4)]).unwrap_err();
        let refused = last_refusal(&mut events).id;
        limits.end();
        limits.approve(refused, Change::AddApps).unwrap_err();
        act(&limits, "claude", &action, &[&mail]).unwrap_err();
        assert!(last_refusal(&mut events).can_ask.is_empty());
        start(&limits);
        limits.approve(refused, Change::AddApps).expect_err("from another job");
    }

    #[test]
    fn says_what_happens_about_a_refusal() {
        let (limits, _events) = limits();
        start(&limits);
        limits.on_refusal(Arc::new(|r, action| {
            let Action::TypeText(typing) = action else { return None };
            Some(format!("Asked about {:?} in {}.", typing.text, r.outside[0].app.name))
        }));
        let error = act(&limits, "claude", &type_text("hi"), &[&window("mail", 2)]).unwrap_err();
        assert!(error.to_string().ends_with("Asked about \"hi\" in mail."), "{error}");
    }

    #[test]
    fn a_restart_keeps_the_job() {
        let (limits, _events) = limits();
        let job = start(&limits);
        let after = |job: &Job| {
            let (limits, _events) = self::limits();
            limits.restore(serde_json::from_str(&serde_json::to_string(job).unwrap()).unwrap());
            limits
        };
        let (action, notes) = (type_text("hi"), window("notes", 1));
        act(&after(&job), "claude", &action, &[&notes]).unwrap();
        act(&after(&job), "claude", &action, &[&window("mail", 2)]).unwrap_err();
        act(&after(&Job { ends_at_ms: now_ms() - 1, ..job }), "claude", &action, &[&notes]).unwrap_err();
    }

    #[tokio::test]
    async fn running_actions_stop_at_the_end() {
        let (limits, _events) = limits();
        let job = start(&limits).id;
        let soon = Duration::from_millis(50);
        assert!(tokio::time::timeout(soon, limits.revoked(Some(job))).await.is_err());
        assert!(tokio::time::timeout(soon, limits.revoked(None)).await.is_ok(), "an action from before the job");
        let waiting = tokio::spawn({
            let limits = limits.clone();
            async move { limits.revoked(Some(job)).await }
        });
        tokio::time::sleep(soon).await;
        limits.end();
        tokio::time::timeout(Duration::from_millis(500), waiting).await.expect("stops at once").unwrap();
    }
}
