//! STAND-IN for pairing and the relay, which are built elsewhere. It serves the
//! phone's page, pairs one phone with a one-time code, and carries requests and
//! answers. Real phones need HTTPS in front of it, or they refuse passkeys and
//! notifications.
//!
//! Nothing here decides anything: an agent on this computer can reach these
//! addresses too, and gets nowhere without the phone's keys.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::phone::{Enrolment, Phone, Proof};
use crate::push::{Push, Subscription};
use crate::{Approvals, Choice, random_id};

pub struct Web {
    approvals: Arc<Approvals>,
    push: Arc<Push>,
    origin: String,
    /// Gone once a phone used it.
    code: Mutex<Option<String>>,
    /// What the paired phone sends to read requests. Empty until then.
    token: Mutex<String>,
}

impl Web {
    /// Returns the address for the person to open on their phone.
    pub fn new(approvals: Arc<Approvals>, push: Arc<Push>, origin: &str) -> (Arc<Self>, String) {
        let code = random_id();
        let address = format!("{origin}/#{code}");
        let web =
            Self { approvals, push, origin: origin.into(), code: Mutex::new(Some(code)), token: Mutex::default() };
        (Arc::new(web), address)
    }

    fn allows(&self, headers: &HeaderMap) -> bool {
        let token = self.token.lock().unwrap();
        let sent = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        !token.is_empty() && sent == Some(&format!("Bearer {token}"))
    }
}

pub fn router(web: Arc<Web>) -> Router {
    let file = |kind: &'static str, body: &'static str| {
        get(move || async move {
            let csp = "default-src 'self'; img-src blob: 'self'; frame-ancestors 'none'";
            ([(header::CONTENT_TYPE, kind), (header::CONTENT_SECURITY_POLICY, csp)], body)
        })
    };
    Router::new()
        .route("/", file("text/html; charset=utf-8", include_str!("../phone/index.html")))
        .route("/phone.js", file("text/javascript", include_str!("../phone/phone.js")))
        .route("/phone.css", file("text/css", include_str!("../phone/phone.css")))
        .route("/sw.js", file("text/javascript", include_str!("../phone/sw.js")))
        .route("/icon.svg", file("image/svg+xml", include_str!("../phone/icon.svg")))
        .route("/app.webmanifest", file("application/manifest+json", include_str!("../phone/app.webmanifest")))
        .route("/pair", post(pair))
        .route("/requests", get(requests))
        .route("/picture/{id}", get(picture))
        .route("/answer", post(answer))
        .route("/subscribe", post(subscribe))
        .with_state(web)
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    #[serde(flatten)]
    enrolment: Enrolment,
}

async fn pair(State(web): State<Arc<Web>>, Json(request): Json<PairRequest>) -> Response {
    let mut code = web.code.lock().unwrap();
    if code.as_deref() != Some(&request.code) {
        return (StatusCode::FORBIDDEN, "this pairing link was already used or is wrong").into_response();
    }
    let phone = match Phone::new(&request.enrolment, &web.origin) {
        Ok(phone) => phone,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    };
    *code = None;
    web.approvals.pair(phone);
    let token = random_id();
    *web.token.lock().unwrap() = token.clone();
    tracing::info!("a phone was paired");
    Json(json!({ "token": token, "push_key": web.push.public_key() })).into_response()
}

#[derive(Serialize)]
struct Listed {
    /// The exact bytes to hash and sign, so a string and not an object.
    request: String,
    state: crate::State,
}

#[derive(Deserialize)]
struct Since {
    #[serde(default)]
    version: u64,
}

/// The newest requests. Waits until something differs from `version`.
async fn requests(State(web): State<Arc<Web>>, Query(since): Query<Since>, headers: HeaderMap) -> Response {
    if !web.allows(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    web.approvals.person_is_there();
    let mut version = web.approvals.version.subscribe();
    let _ = tokio::time::timeout(Duration::from_secs(20), version.wait_for(|v| *v != since.version)).await;
    let now = *version.borrow();
    let mut inner = web.approvals.inner.lock().unwrap();
    web.approvals.expire(&mut inner);
    let list = inner.entries.iter().rev().filter_map(|e| Some((e.json.clone()?, e.state))).take(10);
    let list: Vec<_> = list.map(|(request, state)| Listed { request, state }).collect();
    Json(json!({ "version": now, "requests": list })).into_response()
}

async fn picture(State(web): State<Arc<Web>>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    if !web.allows(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let inner = web.approvals.inner.lock().unwrap();
    match inner.entries.iter().find(|e| e.id == id).and_then(|e| e.picture.as_ref()) {
        Some(picture) => ([(header::CONTENT_TYPE, "image/png")], picture.png.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct Answer {
    id: String,
    choice: Choice,
    #[serde(flatten)]
    proof: Proof,
}

async fn answer(State(web): State<Arc<Web>>, Json(answer): Json<Answer>) -> Response {
    match web.approvals.answer(&answer.id, answer.choice, &answer.proof) {
        Ok(()) => {
            tracing::info!(choice = ?answer.choice, "the person answered");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => {
            tracing::warn!("an answer was not accepted: {e}");
            (StatusCode::FORBIDDEN, e.to_string()).into_response()
        }
    }
}

async fn subscribe(State(web): State<Arc<Web>>, headers: HeaderMap, Json(to): Json<Subscription>) -> StatusCode {
    if !web.allows(&headers) {
        return StatusCode::UNAUTHORIZED;
    }
    web.push.subscribe(to);
    StatusCode::NO_CONTENT
}
