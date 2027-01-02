//! Wakes the phone. The computer sends this itself to the push service of the
//! phone's browser (Apple, Google or Mozilla), so we need no server for it.
//! The service can't read the message, but it learns that there was one, and
//! when. It says little anyway, as it may show on a locked screen.

use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use web_push_native::WebPushBuilder;
use web_push_native::jwt_simple::algorithms::{ECDSAP256KeyPairLike, ES256KeyPair};
use web_push_native::p256::PublicKey;

use crate::Approvals;

/// What `pushManager.subscribe` returns.
#[derive(Debug, Clone, Deserialize)]
pub struct Subscription {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Serialize)]
struct Message<'a> {
    id: &'a str,
    title: &'a str,
    body: &'a str,
}

pub struct Push {
    /// Tells the push service that all messages come from the same computer.
    key: ES256KeyPair,
    /// Push services want a way to reach the sender. Set by whoever runs this.
    contact: String,
    subscription: Mutex<Option<Subscription>>,
}

impl Push {
    pub fn new(contact: impl Into<String>) -> Arc<Self> {
        Arc::new(Self { key: ES256KeyPair::generate(), contact: contact.into(), subscription: Mutex::default() })
    }

    pub(crate) fn public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.key.key_pair().public_key().to_bytes_uncompressed())
    }

    pub(crate) fn subscribe(&self, subscription: Subscription) {
        *self.subscription.lock().unwrap() = Some(subscription);
    }

    /// Send a notification for each new request.
    pub async fn run(self: Arc<Self>, approvals: Arc<Approvals>) {
        let mut requests = approvals.new_requests.subscribe();
        while requests.changed().await.is_ok() {
            let id = requests.borrow_and_update().clone();
            let (Some(id), Some(to)) = (id, self.subscription.lock().unwrap().clone()) else { continue };
            match self.send(&to, &id).await {
                Ok(status) => tracing::info!(%status, "asked the push service to wake the phone"),
                Err(e) => tracing::warn!("could not wake the phone: {e:#}"),
            }
        }
    }

    async fn send(&self, to: &Subscription, id: &str) -> anyhow::Result<reqwest::StatusCode> {
        let body = "Open to see what it wants to do.";
        let message = serde_json::to_vec(&Message { id, title: "An agent needs your OK", body })?;
        let auth: [u8; 16] = URL_SAFE_NO_PAD.decode(&to.keys.auth)?.as_slice().try_into()?;
        let key = PublicKey::from_sec1_bytes(&URL_SAFE_NO_PAD.decode(&to.keys.p256dh)?)?;
        let request = WebPushBuilder::new(to.endpoint.parse()?, key, auth)
            .with_valid_duration(crate::Config::default().answer_within)
            .with_vapid(&self.key, &self.contact)
            .build(message)?;
        let (parts, body) = request.into_parts();
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build()?;
        let reply = client.post(to.endpoint.as_str()).headers(parts.headers).header("Urgency", "high").body(body);
        Ok(reply.send().await?.error_for_status()?.status())
    }
}
