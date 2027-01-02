//! What an attacker could try with an answer, without a browser.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycomputer_approval::phone::{Assertion, Enrolment, Phone, Proof};
use anycomputer_approval::{
    Action, AnswerError, Approvals, Change, Choice, Config, Job, Limits, Refusal, Target, to_sign,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate;
use p256::pkcs8::EncodePublicKey;
use sha2::{Digest, Sha256};

const ORIGIN: &str = "https://approve.example";

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Change)>>);

impl Limits for Recorded {
    fn approve(&self, refusal_id: &str, change: Change) -> Result<(), String> {
        if refusal_id == "job-is-over" {
            return Err("the job is over".into());
        }
        self.0.lock().unwrap().push((refusal_id.into(), change));
        Ok(())
    }
}

/// A phone in software, which can be told to do things wrong.
struct FakePhone {
    device: SigningKey,
    passkey: SigningKey,
    origin: &'static str,
    flags: u8,
}

impl FakePhone {
    fn new() -> Self {
        Self { device: SigningKey::generate(), passkey: SigningKey::generate(), origin: ORIGIN, flags: 0x1d }
    }

    fn enrol(&self) -> Phone {
        let spki = |key: &SigningKey| B64.encode(key.verifying_key().to_public_key_der().unwrap());
        Phone::new(&Enrolment { device_key: spki(&self.device), passkey: spki(&self.passkey) }, ORIGIN).unwrap()
    }

    fn sign(&self, request: &str, choice: Choice) -> Proof {
        let message = to_sign(request, choice);
        let device: Signature = self.device.sign(&message);
        let challenge = B64.encode(Sha256::digest(&message));
        let client = format!(r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"{}"}}"#, self.origin);
        let mut authenticator = Sha256::digest(b"approve.example").to_vec();
        authenticator.extend([self.flags, 0, 0, 0, 0]);
        let signed = [&authenticator[..], &Sha256::digest(client.as_bytes())[..]].concat();
        let passkey: Signature = self.passkey.sign(&signed);
        Proof {
            device_signature: B64.encode(device.to_bytes()),
            passkey: Some(Assertion {
                authenticator_data: B64.encode(authenticator),
                client_data: B64.encode(client),
                signature: B64.encode(passkey.to_der()),
            }),
        }
    }
}

struct Setup {
    approvals: Arc<Approvals>,
    limits: Arc<Recorded>,
    phone: FakePhone,
}

fn setup(config: Config) -> Setup {
    let limits = Arc::new(Recorded::default());
    let approvals = Approvals::new("test", config, limits.clone());
    let phone = FakePhone::new();
    approvals.pair(phone.enrol());
    Setup { approvals, limits, phone }
}

fn refusal(id: &str, text: &str) -> Refusal {
    Refusal {
        id: id.into(),
        job: Job { id: 1, name: "job".into(), agent: "agent".into(), ends_at_ms: 0 },
        agent: "agent".into(),
        action: Action { name: "type".into(), detail: String::new(), text: Some(text.into()) },
        breach: String::new(),
        outside: vec![Target { app: "Mail".into(), window: String::new() }],
        can_ask: vec![Change::Once, Change::AddApps],
    }
}

const ONCE: Choice = Choice::Allow(Change::Once);

impl Setup {
    /// Returns the request's id and its exact text.
    fn ask(&self, id: &str, text: &str) -> (String, String) {
        self.approvals.ask(refusal(id, text), || None);
        let request = self.approvals.open_requests().pop().expect("an open request");
        let parsed: serde_json::Value = serde_json::from_str(&request).unwrap();
        (parsed["id"].as_str().unwrap().into(), request)
    }

    fn approved(&self) -> Vec<(String, Change)> {
        self.limits.0.lock().unwrap().clone()
    }

    /// An answer that must be refused because of its proof, and change nothing.
    #[track_caller]
    fn must_fail(&self, id: &str, choice: Choice, proof: &Proof, why: &str) {
        match self.approvals.answer(id, choice, proof) {
            Err(AnswerError::BadProof(said)) => assert!(said.contains(why), "{said}"),
            other => panic!("{other:?}"),
        }
        assert!(self.approved().is_empty());
    }
}

#[test]
fn a_good_answer_works_once() {
    let s = setup(Config::default());
    let (id, request) = s.ask("1", "hello");
    let proof = s.phone.sign(&request, ONCE);
    assert_eq!(s.approvals.answer(&id, ONCE, &proof), Ok(()));
    assert_eq!(s.approvals.answer(&id, ONCE, &proof), Err(AnswerError::AlreadyAnswered));
    assert_eq!(s.approved(), [("1".to_string(), Change::Once)]);
}

#[test]
fn an_answer_fits_one_request_and_one_choice() {
    let s = setup(Config::default());
    let (_, harmless) = s.ask("1", "hello");
    let (other, _) = s.ask("2", "rm -rf ~");
    let proof = s.phone.sign(&harmless, ONCE);
    s.must_fail(&other, ONCE, &proof, "signature is wrong");
    // The same request, but more than the person agreed to.
    let (id, request) = s.ask("3", "third");
    let proof = s.phone.sign(&request, ONCE);
    s.must_fail(&id, Choice::Allow(Change::AddApps), &proof, "signature is wrong");
    // The phone was shown something else than what would be allowed.
    let proof = s.phone.sign(&request.replace("third", "nice"), ONCE);
    s.must_fail(&id, ONCE, &proof, "signature is wrong");
}

#[test]
fn both_keys_are_needed() {
    let s = setup(Config::default());
    let (id, request) = s.ask("1", "hello");
    let good = s.phone.sign(&request, ONCE);

    // iPhone Mirroring: the page's own key, but no Face ID.
    s.must_fail(&id, ONCE, &Proof { passkey: None, ..good.clone() }, "Face ID");
    let unverified =
        FakePhone { flags: 1, device: s.phone.device.clone(), passkey: s.phone.passkey.clone(), ..s.phone };
    s.must_fail(&id, ONCE, &unverified.sign(&request, ONCE), "that it is you");

    // The passkey copied to the Mac through iCloud, but not the phone's own key.
    let other = FakePhone::new();
    let stolen = Proof { device_signature: other.sign(&request, ONCE).device_signature, ..good.clone() };
    s.must_fail(&id, ONCE, &stolen, "phone's signature is wrong");

    // The phone's own key with somebody else's passkey.
    let foreign = Proof { passkey: other.sign(&request, ONCE).passkey, ..good.clone() };
    s.must_fail(&id, ONCE, &foreign, "passkey's signature is wrong");

    s.must_fail(&id, ONCE, &Proof::default(), "malformed");
    assert_eq!(s.approvals.answer(&id, ONCE, &good), Ok(()));
}

#[test]
fn a_page_elsewhere_cannot_use_the_passkey() {
    let mut s = setup(Config::default());
    s.phone.origin = "https://approve.example.evil";
    let (id, request) = s.ask("1", "hello");
    s.must_fail(&id, ONCE, &s.phone.sign(&request, ONCE), "another page");
}

#[test]
fn only_what_was_offered() {
    let s = setup(Config::default());
    let (id, request) = s.ask("1", "hello");
    let more = Choice::Allow(Change::Extend { minutes: 600 });
    assert_eq!(s.approvals.answer(&id, more, &s.phone.sign(&request, more)), Err(AnswerError::NotOffered));
    assert!(s.approved().is_empty());
}

#[test]
fn saying_no_needs_no_face_id_and_sticks() {
    let s = setup(Config::default());
    let (id, request) = s.ask("1", "hello");
    let proof = Proof { passkey: None, ..s.phone.sign(&request, Choice::Refuse) };
    assert_eq!(s.approvals.answer(&id, Choice::Refuse, &proof), Ok(()));
    let told = s.approvals.ask(refusal("2", "hello"), || None);
    assert!(told.contains("said no"), "{told}");
    assert!(s.approvals.open_requests().is_empty());
}

#[test]
fn nobody_answers() {
    let s = setup(Config { answer_within: Duration::from_millis(30), ..Config::default() });
    let (id, request) = s.ask("1", "hello");
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(s.approvals.answer(&id, ONCE, &s.phone.sign(&request, ONCE)), Err(AnswerError::TooLate));
    s.ask("2", "something else");
    std::thread::sleep(Duration::from_millis(40));
    // Two in a row: stop sending notifications.
    let told = s.approvals.ask(refusal("3", "a third thing"), || None);
    assert!(told.contains("Nobody is answering"), "{told}");
    assert!(s.approvals.open_requests().is_empty());
    assert!(s.approved().is_empty());
}

#[test]
fn asking_again_does_not_bother_the_person_again() {
    let s = setup(Config::default());
    let (id, request) = s.ask("1", "hello");
    let told = s.approvals.ask(refusal("2", "hello"), || panic!("no new picture"));
    assert!(told.contains("hasn't answered yet"), "{told}");
    assert_eq!(s.approvals.open_requests(), std::slice::from_ref(&request));
    // The limits get the newest refusal of that action, not one that is too old.
    s.approvals.answer(&id, ONCE, &s.phone.sign(&request, ONCE)).unwrap();
    assert_eq!(s.approved(), [("2".to_string(), Change::Once)]);
    for n in 0..3 {
        s.ask(&format!("more {n}"), &format!("{n}"));
    }
    let told = s.approvals.ask(refusal("9", "one too many"), || None);
    assert!(told.contains("other requests"), "{told}");
}

#[test]
fn some_things_are_never_asked() {
    let s = setup(Config::default());
    let told = s.approvals.ask(Refusal { can_ask: vec![], ..refusal("1", "hello") }, || None);
    assert!(told.contains("can't be approved"), "{told}");
    assert!(s.approvals.open_requests().is_empty());
}

#[test]
fn an_answer_for_a_job_that_is_over_does_nothing() {
    let s = setup(Config::default());
    let (id, request) = s.ask("job-is-over", "hello");
    let answered = s.approvals.answer(&id, ONCE, &s.phone.sign(&request, ONCE));
    assert_eq!(answered, Err(AnswerError::Limits("the job is over".into())));
}

#[test]
fn an_agent_cannot_wear_the_person_down() {
    let s = setup(Config::default());
    for n in 0..2 {
        let (id, request) = s.ask(&format!("{n}"), &format!("try {n}"));
        s.approvals.answer(&id, Choice::Refuse, &s.phone.sign(&request, Choice::Refuse)).unwrap();
    }
    let told = s.approvals.ask(refusal("3", "try 3"), || None);
    assert!(told.contains("no to this several times"), "{told}");
    let mut other_job = refusal("4", "try 4");
    other_job.job.id = 2;
    s.approvals.ask(other_job, || None);
    assert_eq!(s.approvals.open_requests().len(), 1);
}

/// With the real limits: the job's time is up, and the phone gives it more.
#[tokio::test]
async fn gives_a_real_job_more_time() {
    use anycomputer_platform::{App, Controller, DisplaySelector, LocalComputer, NewJob, Over, ScreenshotBounds};
    use anycomputer_protocol::Computer;
    use anycomputer_protocol::v1::{Screenshot, perform_request, perform_response};

    let controller = Arc::new(Controller::new(false));
    let limits = controller.limits().clone();
    let apps = vec![App { id: "notes".into(), name: "Notes".into() }];
    let job = limits.start(NewJob { name: "job".into(), agent: None, apps, minutes: 1 }).unwrap();
    limits.restore(anycomputer_platform::Job { ends_at_ms: 1, ..job });
    assert_eq!(limits.job().unwrap().over, Some(Over::Time));

    let approvals = Approvals::new("test", Config::default(), limits.clone());
    let phone = FakePhone::new();
    approvals.pair(phone.enrol());
    anycomputer_approval::limits::connect(&limits, approvals.clone(), Arc::new(|_| Box::pin(async { None })));
    let computer = LocalComputer::new(DisplaySelector::Primary, ScreenshotBounds::default(), controller, None);
    let action = perform_request::Action::Screenshot(Screenshot {});
    let Some(perform_response::Result::Error(error)) = computer.perform(action.into()).await.result else {
        panic!("not refused")
    };
    assert!(error.message.contains("is over. The person was asked"), "{}", error.message);

    tokio::time::sleep(Duration::from_millis(50)).await;
    let request = approvals.open_requests().pop().expect("a request");
    let parsed: serde_json::Value = serde_json::from_str(&request).unwrap();
    assert_eq!(parsed["can_ask"], serde_json::json!([{"extend": {"minutes": 15}}, {"extend": {"minutes": 60}}]));
    let more = Choice::Allow(Change::Extend { minutes: 15 });
    approvals.answer(parsed["id"].as_str().unwrap(), more, &phone.sign(&request, more)).unwrap();
    assert_eq!(limits.job().unwrap().over, None);
}
