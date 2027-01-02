//! PROTOTYPE, not to ship. When a job's limits refuse an action, ask the
//! person on their phone, and check that the answer is theirs and is for
//! exactly that request.
//!
//! - [`Refusal`] and [`Limits`] are what the job limits give and take.
//! - [`Approvals`] keeps the open requests and decides on answers.
//! - [`phone`] checks the two signatures on an answer.
//! - [`web`] stands in for pairing and the relay: it serves the phone's page
//!   and carries requests and answers over plain HTTP on this machine.
//! - [`push`] wakes the phone through its maker's push service.

pub mod phone;
pub mod push;
pub mod web;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use phone::{Phone, Proof};

/// What the limits refused. Every name comes from the computer, not the agent.
#[derive(Debug, Clone, Serialize)]
pub struct Refusal {
    /// For the limits. The phone gets the request's own id instead.
    #[serde(skip)]
    pub id: String,
    pub job: Job,
    /// Who really asked, from the connection, which may not be the job's agent.
    pub agent: String,
    pub action: Action,
    /// Which limit it breaks, in words for the person.
    pub breach: String,
    /// What the action would have touched.
    pub outside: Vec<Target>,
    /// The answers that the limits can carry out. Empty: never ask.
    pub can_ask: Vec<Change>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub name: String,
    pub agent: String,
    pub ends_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Action {
    /// In words for the person, such as "Click".
    pub name: String,
    pub detail: String,
    /// Text or keys in full. Nobody can judge "types 24 characters".
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Target {
    pub app: String,
    pub window: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// This exact action on this exact target, one time.
    Once,
    /// The app in the request, until the job ends.
    AddApps,
    /// Move the end of the job.
    Extend { minutes: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Refuse,
    Allow(Change),
}

/// The job limits. They check again when they carry out a change, so an answer
/// for a job that is over does nothing.
pub trait Limits: Send + Sync {
    fn approve(&self, refusal_id: &str, change: Change) -> Result<(), String>;
}

/// A picture of the target, with the place the action would have hit.
#[derive(Debug, Clone)]
pub struct Picture {
    pub png: Vec<u8>,
    pub mark: Option<(u32, u32)>,
}

/// What the phone shows. The phone signs the hash of these exact bytes, so an
/// answer can't be moved to another request, or to a changed one.
#[derive(Serialize)]
struct Request<'a> {
    id: &'a str,
    computer: &'a str,
    asked_at_ms: u64,
    answer_by_ms: u64,
    #[serde(flatten)]
    refusal: &'a Refusal,
    picture: Option<PictureInfo>,
}

#[derive(Serialize)]
struct PictureInfo {
    sha256: String,
    mark: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// How long a person has to answer.
    pub answer_within: Duration,
    /// Requests in a row that nobody answers before we stop asking.
    pub unanswered_limit: u32,
    /// Requests that may be open at once.
    pub open_limit: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { answer_within: Duration::from_secs(10 * 60), unanswered_limit: 2, open_limit: 3 }
    }
}

/// Measured on both clocks. An agent with a mouse may turn the wall clock back,
/// and the other clock may stand still while the computer sleeps.
#[derive(Clone, Copy)]
struct Deadline(Instant, SystemTime);

impl Deadline {
    fn after(d: Duration) -> Self {
        Self(Instant::now() + d, SystemTime::now() + d)
    }
    fn passed(&self) -> bool {
        Instant::now() >= self.0 || SystemTime::now() >= self.1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Open,
    Allowed,
    Refused,
    NoAnswer,
}

struct Entry {
    id: String,
    /// The latest refusal of this same action, which is the one to approve.
    refusal: Refusal,
    json: String,
    picture: Option<Picture>,
    answer_by: Deadline,
    state: State,
}

#[derive(Default)]
struct Inner {
    phone: Option<Phone>,
    entries: Vec<Entry>,
    /// In a row. Any sign of the person sets it back to 0.
    unanswered: u32,
}

/// Why an answer was not accepted. Worded for the phone.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AnswerError {
    #[error("no phone is paired")]
    NotPaired,
    #[error("this computer doesn't know this request")]
    UnknownRequest,
    #[error("this request was already answered")]
    AlreadyAnswered,
    #[error("the time to answer is over, so nothing was allowed")]
    TooLate,
    #[error("this request doesn't offer that answer")]
    NotOffered,
    #[error("the answer doesn't come from the paired phone: {0}")]
    BadProof(&'static str),
    #[error("nothing was allowed: {0}")]
    Limits(String),
}

pub struct Approvals {
    computer: String,
    config: Config,
    limits: Arc<dyn Limits>,
    inner: Mutex<Inner>,
    /// Changes whenever the phone has something new to show.
    version: watch::Sender<u64>,
    /// Requests to wake the phone for.
    pub(crate) new_requests: watch::Sender<Option<String>>,
}

impl Approvals {
    pub fn new(computer: impl Into<String>, config: Config, limits: Arc<dyn Limits>) -> Arc<Self> {
        Arc::new(Self {
            computer: computer.into(),
            config,
            limits,
            inner: Mutex::default(),
            version: watch::channel(0).0,
            new_requests: watch::channel(None).0,
        })
    }

    /// Trust this phone. Only the person may start this, and not while an agent
    /// can see the screen: whoever sees the pairing code can pair a phone.
    pub fn pair(&self, phone: Phone) {
        self.inner.lock().unwrap().phone = Some(phone);
        self.changed();
    }

    /// Ask about a refused action. Never waits. Returns what to tell the agent.
    /// Asking again about the same action doesn't bother the person again.
    pub fn ask(&self, refusal: Refusal, picture: impl FnOnce() -> Option<Picture>) -> String {
        if refusal.can_ask.is_empty() {
            return "This can't be approved. Do something else.".into();
        }
        {
            let mut inner = self.inner.lock().unwrap();
            self.expire(&mut inner);
            if inner.phone.is_none() {
                return "No phone is paired, so nobody can approve this. Do something else.".into();
            }
            if let Some(entry) = inner.entries.iter_mut().rev().find(|e| same(&e.refusal, &refusal)) {
                match entry.state {
                    State::Open => {
                        entry.refusal = refusal;
                        return WAITING.into();
                    }
                    State::Refused => {
                        return "The person said no to this. Don't try it again, and don't look for a way around it."
                            .into();
                    }
                    // Allowed, and used up since. Or nobody answered: ask again.
                    State::Allowed | State::NoAnswer => {}
                }
            }
            if inner.unanswered >= self.config.unanswered_limit {
                return "Nobody is answering on the phone, so the person isn't asked again for now. Finish what you \
                        can without this, and say what is left."
                    .into();
            }
            if inner.entries.iter().filter(|e| e.state == State::Open).count() >= self.config.open_limit {
                return "The person still has other requests to answer. Wait for those first.".into();
            }
        }
        let picture = picture();
        let id = random_id();
        let request = Request {
            id: &id,
            computer: &self.computer,
            asked_at_ms: now_ms(),
            answer_by_ms: now_ms() + self.config.answer_within.as_millis() as u64,
            refusal: &refusal,
            picture: picture.as_ref().map(|p| PictureInfo { sha256: hex(&Sha256::digest(&p.png)), mark: p.mark }),
        };
        let json = serde_json::to_string(&request).expect("a request can be encoded");
        let answer_by = Deadline::after(self.config.answer_within);
        let entry = Entry { id: id.clone(), refusal, json, picture, answer_by, state: State::Open };
        self.inner.lock().unwrap().entries.push(entry);
        self.changed();
        self.new_requests.send_replace(Some(id));
        "The person was asked on their phone. Do other work if there is any. Otherwise wait with computer_wait and \
         try the same action again, about every 30 seconds."
            .into()
    }

    /// Check an answer from the phone, and carry it out.
    pub fn answer(&self, id: &str, choice: Choice, proof: &Proof) -> Result<(), AnswerError> {
        let mut inner = self.inner.lock().unwrap();
        self.expire(&mut inner);
        let Inner { phone, entries, unanswered } = &mut *inner;
        let phone = phone.as_ref().ok_or(AnswerError::NotPaired)?;
        let entry = entries.iter_mut().find(|e| e.id == id).ok_or(AnswerError::UnknownRequest)?;
        // Against our own copy of the request, whatever the phone was shown.
        phone.check(&to_sign(&entry.json, choice), choice != Choice::Refuse, proof).map_err(AnswerError::BadProof)?;
        match entry.state {
            State::Open => {}
            State::NoAnswer => return Err(AnswerError::TooLate),
            State::Allowed | State::Refused => return Err(AnswerError::AlreadyAnswered),
        }
        if let Choice::Allow(change) = choice {
            if !entry.refusal.can_ask.contains(&change) {
                return Err(AnswerError::NotOffered);
            }
            // Used up even if the limits say no: one answer, one try.
            entry.state = State::Allowed;
            let done = self.limits.approve(&entry.refusal.id, change);
            if done.is_err() {
                entry.state = State::NoAnswer;
            }
            *unanswered = 0;
            self.changed();
            return done.map_err(AnswerError::Limits);
        }
        entry.state = State::Refused;
        *unanswered = 0;
        self.changed();
        Ok(())
    }

    /// The open requests, oldest first, as the phone gets them.
    pub fn open_requests(&self) -> Vec<String> {
        let mut inner = self.inner.lock().unwrap();
        self.expire(&mut inner);
        inner.entries.iter().filter(|e| e.state == State::Open).map(|e| e.json.clone()).collect()
    }

    /// The person opened the page on the paired phone, so they are there.
    fn person_is_there(&self) {
        self.inner.lock().unwrap().unanswered = 0;
    }

    fn expire(&self, inner: &mut Inner) {
        for entry in inner.entries.iter_mut().filter(|e| e.state == State::Open && e.answer_by.passed()) {
            entry.state = State::NoAnswer;
            inner.unanswered += 1;
        }
    }

    fn changed(&self) {
        self.version.send_modify(|v| *v += 1);
    }
}

const WAITING: &str = "The person was asked on their phone and hasn't answered yet. Do other work if there is any. \
    Otherwise wait with computer_wait and try the same action again, about every 30 seconds.";

fn same(a: &Refusal, b: &Refusal) -> bool {
    (&a.agent, &a.action, &a.outside, &a.breach) == (&b.agent, &b.action, &b.outside, &b.breach)
}

/// The bytes that the phone signs.
pub fn to_sign(request_json: &str, choice: Choice) -> Vec<u8> {
    let choice = serde_json::to_string(&choice).expect("a choice can be encoded");
    format!("anycomputer approval 1\n{}\n{choice}", hex(&Sha256::digest(request_json.as_bytes()))).into_bytes()
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system's random generator works");
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
