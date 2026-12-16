// SPDX-License-Identifier: Apache-2.0
//! Pushing alerts, as Web Push, to a phone that doesn't confirm them.
mod support;
use axum::{Router, http::HeaderMap, http::StatusCode, routing::post};
use companion::{
    identity::SecretStore,
    push::{Options, Pusher, Servers},
};
use protocol::{
    alerts::{
        Alert, AlertClientFrame, AlertServerFrame, PUSH_FEATURE, PushRegistration, PushStop,
        RECEIPTS_FEATURE,
    },
    auth::ConnectionKind,
    capability::HarnessKind,
    event::Event,
    ids::*,
    model::{AttentionItem, AttentionKind},
    time::Timestamp,
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use support::*;
use zeroize::Zeroizing;

/// How long the phone has to confirm an alert here.
const WAIT: Duration = Duration::from_millis(300);
/// When the fixture's clock starts.
const NOW: i64 = 1_700_000_000_000;

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Option<Vec<u8>>>>);
impl SecretStore for Memory {
    fn load(&self) -> companion::Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(self.0.lock().unwrap().clone().map(Zeroizing::new))
    }
    fn save(&self, bytes: &[u8], _replace: bool) -> companion::Result<()> {
        *self.0.lock().unwrap() = Some(bytes.to_vec());
        Ok(())
    }
}
impl Memory {
    fn saved(&self) -> serde_json::Value {
        let saved = self.0.lock().unwrap().clone().unwrap();
        serde_json::from_slice(&saved).unwrap()
    }
    /// The phones registered, as saved.
    fn devices(&self) -> usize {
        self.saved()["devices"].as_object().map_or(0, |d| d.len())
    }
    /// Why pushing to the one phone saved stopped, if it did.
    fn trouble(&self) -> serde_json::Value {
        let saved = self.saved();
        let devices = saved["devices"].as_object().unwrap();
        devices.values().next().unwrap()["trouble"].clone()
    }
    async fn until(&self, done: impl Fn(&Self) -> bool) {
        for _ in 0..200 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the saved pushes never changed as expected");
    }
}

/// Pushes to the push server on this computer, as tests may.
fn options(servers: Servers) -> Options {
    let mut options = Options::new(servers);
    options.wait = WAIT;
    options.local_test = true;
    options
}

#[derive(Clone)]
struct Sent {
    path: String,
    headers: HeaderMap,
    body: Vec<u8>,
}
impl Sent {
    fn header(&self, name: &str) -> &str {
        (self.headers.get(name))
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }
}

/// A Web Push server on this computer that keeps what it is sent.
struct PushServer {
    url: String,
    sent: Arc<Mutex<Vec<Sent>>>,
    status: Arc<AtomicU16>,
}
async fn push_server() -> PushServer {
    let sent: Arc<Mutex<Vec<Sent>>> = Arc::default();
    let status = Arc::new(AtomicU16::new(201));
    let app = Router::new().route(
        "/up/{topic}",
        post({
            let (sent, status) = (sent.clone(), status.clone());
            move |uri: axum::http::Uri, headers: HeaderMap, body: axum::body::Bytes| async move {
                sent.lock().unwrap().push(Sent {
                    path: uri.path().to_string(),
                    headers,
                    body: body.to_vec(),
                });
                StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    PushServer { url, sent, status }
}
impl PushServer {
    /// The `n`th send, waiting for it.
    async fn sent(&self, n: usize) -> Sent {
        for _ in 0..200 {
            if let Some(sent) = self.sent.lock().unwrap().get(n) {
                return sent.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the push server was sent nothing");
    }
    fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

/// The phone's side of a registration: what its push app gave it.
struct Phone {
    receiver: push::Receiver,
    registration: PushRegistration,
}
fn phone(server: &str) -> Phone {
    let random = SystemRandom::new();
    let (receiver, _) = push::Receiver::generate(&random).unwrap();
    let mut topic = [0u8; 12];
    random.fill(&mut topic).unwrap();
    let registration = PushRegistration {
        endpoint: format!("{server}/up/{}", push::encode(&topic)),
        key: receiver.public_base64(),
        auth: receiver.auth_base64(),
    };
    Phone {
        receiver,
        registration,
    }
}

fn alert(kind: AttentionKind) -> Alert {
    let mut alert: Alert = serde_json::from_value(serde_json::json!({
        "attention_id": AttentionId::new(),
        "kind": kind,
        "project_id": ProjectId::new(),
        "project": "Site",
        "task_id": TaskId::new(),
        "task": "Fix the header",
        "harness": HarnessKind::ClaudeCode,
        "created_at": NOW,
    }))
    .unwrap();
    alert.created_at = Timestamp(NOW);
    alert
}
fn item(alert: &Alert) -> AttentionItem {
    serde_json::from_value(serde_json::json!({
        "attention_id": alert.attention_id,
        "kind": alert.kind,
        "title": "Done",
        "task_id": alert.task_id,
        "created_at": alert.created_at,
        "priority": 1,
    }))
    .unwrap()
}

/// Raises `alert` on the computer.
fn raise(fixture: &Fixture, alert: &Alert) {
    fixture
        .hub
        .alerts
        .lock()
        .unwrap()
        .push((alert.clone(), true));
    fixture
        .hub
        .publish(Event::AttentionUpserted { item: item(alert) });
}

/// A phone's alerts connection: its open list's features and push key.
async fn watching(fixture: &Fixture) -> (support::Client, Vec<String>, Option<String>) {
    let mut client = fixture.authenticated(ConnectionKind::Alerts).await;
    client
        .send(&AlertClientFrame::Watch {
            showing: Vec::new(),
            quiet: true,
            reports: true,
            sign_in: true,
            new_version: true,
            agent_updates: true,
            features: vec![],
            handled: vec![],
            types: true,
        })
        .await;
    let AlertServerFrame::Open {
        features, push_key, ..
    } = client.receive().await
    else {
        panic!("the open list first")
    };
    (client, features, push_key)
}

/// Offers `registration` and returns the computer's answer.
async fn offer(client: &mut support::Client, registration: &PushRegistration) -> AlertServerFrame {
    client
        .send(&AlertClientFrame::Push {
            push: registration.clone(),
        })
        .await;
    client.receive().await
}

struct Registered {
    fixture: Fixture,
    memory: Memory,
    client: support::Client,
    phone: Phone,
    signer: [u8; 32],
    push_key: String,
}

/// A computer that pushes to `server`, and a phone registered with it.
async fn registered(server: &PushServer) -> Registered {
    let memory = Memory::default();
    let pusher = Pusher::open(Box::new(memory.clone()), options(Servers::Any)).unwrap();
    let fixture = Fixture::with_push(pusher).await;
    let (mut client, features, push_key) = watching(&fixture).await;
    assert_eq!(features, vec![RECEIPTS_FEATURE, PUSH_FEATURE]);
    let push_key = push_key.expect("the computer's VAPID key");
    let phone = phone(&server.url);
    let AlertServerFrame::Push { signer } = offer(&mut client, &phone.registration).await else {
        panic!("the computer's push key")
    };
    let signer: [u8; 32] = push::decode(&signer).unwrap().try_into().unwrap();
    assert_eq!(memory.devices(), 1);
    Registered {
        fixture,
        memory,
        client,
        phone,
        signer,
        push_key,
    }
}

/// Opens what the push server was sent as the phone would.
fn opened(r: &Registered, sent: &Sent) -> push::Message {
    push::open(
        &sent.body,
        &r.fixture.hub.device,
        &r.phone.receiver,
        &r.signer,
    )
    .unwrap()
}

#[tokio::test]
async fn a_computer_with_pushing_off_says_so() {
    let fixture = Fixture::new().await;
    let (mut client, features, push_key) = watching(&fixture).await;
    // Named, so the phone doesn't call this computer too old.
    assert_eq!(features, vec![RECEIPTS_FEATURE, PUSH_FEATURE]);
    assert_eq!(push_key, None);
    let answer = offer(
        &mut client,
        &phone("https://push.example.test").registration,
    )
    .await;
    assert_eq!(
        answer,
        AlertServerFrame::PushStopped {
            reason: PushStop::Off
        }
    );
}

#[tokio::test]
async fn an_alert_the_phone_does_not_confirm_is_pushed_sealed_for_it_then_cleared() {
    let server = push_server().await;
    let mut r = registered(&server).await;
    let waiting = alert(AttentionKind::Question);
    raise(&r.fixture, &waiting);
    // It reaches the connection, but the phone says nothing: its network
    // went quietly.
    let AlertServerFrame::Raised { alert: sent } = r.client.receive().await else {
        panic!("raised")
    };
    assert_eq!(sent.attention_id, waiting.attention_id);

    let pushed = server.sent(0).await;
    assert_eq!(
        pushed.path,
        r.phone
            .registration
            .endpoint
            .trim_start_matches(&server.url)
    );
    // Standard Web Push, one fixed size, signed for the push server with
    // the key the open list named.
    assert_eq!(pushed.header("content-encoding"), "aes128gcm");
    assert_eq!(pushed.header("urgency"), "high");
    assert!(pushed.header("ttl").parse::<u64>().unwrap() > 0);
    assert_eq!(pushed.body.len(), push::SEALED_LEN);
    let authorization = pushed.header("authorization");
    assert!(authorization.starts_with("vapid t="));
    assert!(authorization.ends_with(&format!(", k={}", r.push_key)));
    let token = authorization["vapid t=".len()..].split(',').next().unwrap();
    let claims = push::decode(token.split('.').nth(1).unwrap()).unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
    assert_eq!(claims["aud"], server.url.as_str());

    let first = opened(&r, &pushed);
    assert_eq!(
        first.frame,
        AlertServerFrame::Raised {
            alert: Box::new(waiting.clone())
        }
    );
    // The saved sequence reaches past every push, so a restart doesn't
    // number new pushes as old.
    assert!(r.memory.saved()["seq"].as_u64().unwrap() > first.seq);

    // Answered on the computer: the notification is cleared, not urgently.
    r.fixture.hub.alerts.lock().unwrap()[0].1 = false;
    r.fixture.hub.publish(Event::AttentionResolved {
        attention_id: waiting.attention_id,
    });
    let cleared = server.sent(1).await;
    assert_eq!(cleared.header("urgency"), "normal");
    let second = opened(&r, &cleared);
    assert_eq!(
        second.frame,
        AlertServerFrame::Resolved {
            attention_id: waiting.attention_id
        }
    );
    assert!(second.seq > first.seq);
}

#[tokio::test]
async fn an_alert_the_phone_confirms_is_not_pushed() {
    let server = push_server().await;
    let mut r = registered(&server).await;
    let confirmed = alert(AttentionKind::Question);
    raise(&r.fixture, &confirmed);
    let _: AlertServerFrame = r.client.receive().await;
    r.client
        .send(&AlertClientFrame::Received {
            attention_ids: vec![confirmed.attention_id],
        })
        .await;
    // A quiet one is never pushed: the phone would show nothing.
    let mut quiet = alert(AttentionKind::Completed);
    quiet.quiet = true;
    raise(&r.fixture, &quiet);
    let _: AlertServerFrame = r.client.receive().await;
    // One it doesn't confirm, after both, is the first pushed.
    tokio::time::sleep(WAIT * 2).await;
    let missed = alert(AttentionKind::Approval);
    raise(&r.fixture, &missed);
    let pushed = server.sent(0).await;
    let AlertServerFrame::Raised { alert } = opened(&r, &pushed).frame else {
        panic!("raised")
    };
    assert_eq!(alert.attention_id, missed.attention_id);
    // Answering the confirmed one while the phone is connected sends no
    // clear: the connection tells it.
    r.fixture.hub.publish(Event::AttentionResolved {
        attention_id: confirmed.attention_id,
    });
    tokio::time::sleep(WAIT * 2).await;
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn turning_push_off_forgets_the_phone() {
    let server = push_server().await;
    let mut r = registered(&server).await;
    r.client.send(&AlertClientFrame::PushOff).await;
    r.memory.until(|m| m.devices() == 0).await;
    raise(&r.fixture, &alert(AttentionKind::Question));
    let _: AlertServerFrame = r.client.receive().await;
    tokio::time::sleep(WAIT * 3).await;
    assert_eq!(server.count(), 0);
}

#[tokio::test]
async fn an_address_the_computer_will_not_send_to_is_refused() {
    let server = push_server().await;
    let memory = Memory::default();
    let pusher = Pusher::open(Box::new(memory.clone()), options(Servers::Any)).unwrap();
    let fixture = Fixture::with_push(pusher).await;
    let (mut client, _, _) = watching(&fixture).await;
    let not_allowed = AlertServerFrame::PushStopped {
        reason: PushStop::NotAllowed,
    };
    // Inside the owner's network, plain http elsewhere, a user name, or
    // far too long.
    for endpoint in [
        "https://192.168.1.20/up/x".to_string(),
        "https://169.254.169.254/latest".to_string(),
        "http://1.1.1.1/up/x".to_string(),
        "https://someone@push.example.test/up/x".to_string(),
        format!("https://push.example.test/{}", "a".repeat(2048)),
    ] {
        let mut elsewhere = phone(&server.url);
        elsewhere.registration.endpoint = endpoint;
        assert_eq!(
            offer(&mut client, &elsewhere.registration).await,
            not_allowed
        );
    }
    // A key that isn't one goes unanswered: the next frame is the alert.
    let mut broken = phone(&server.url);
    broken.registration.key = push::encode(&[4; 65]);
    client
        .send(&AlertClientFrame::Push {
            push: broken.registration,
        })
        .await;
    let raised = alert(AttentionKind::Question);
    raise(&fixture, &raised);
    let AlertServerFrame::Raised { .. } = client.receive().await else {
        panic!("no answer to a broken key")
    };
    assert!(memory.0.lock().unwrap().is_none() || memory.devices() == 0);
    tokio::time::sleep(WAIT * 3).await;
    assert_eq!(server.count(), 0);
}

#[tokio::test]
async fn an_address_the_push_server_no_longer_knows_stops_and_the_phone_is_told() {
    let server = push_server().await;
    let mut r = registered(&server).await;
    server.status.store(410, Ordering::SeqCst);
    raise(&r.fixture, &alert(AttentionKind::Question));
    let _: AlertServerFrame = r.client.receive().await;
    // Told on its connection, as it offered on this one.
    assert_eq!(
        r.client.receive::<AlertServerFrame>().await,
        AlertServerFrame::PushStopped {
            reason: PushStop::Gone
        }
    );
    assert_eq!(r.memory.trouble(), "gone");
    // That address won't work again.
    assert_eq!(
        offer(&mut r.client, &r.phone.registration).await,
        AlertServerFrame::PushStopped {
            reason: PushStop::Gone
        }
    );
    // A new one from the push app does.
    server.status.store(201, Ordering::SeqCst);
    let renewed = phone(&server.url);
    let AlertServerFrame::Push { .. } = offer(&mut r.client, &renewed.registration).await else {
        panic!("a new address is taken")
    };
    assert!(r.memory.trouble().is_null());
}

#[tokio::test]
async fn a_push_server_that_keeps_refusing_stops_pushes() {
    let server = push_server().await;
    let mut r = registered(&server).await;
    server.status.store(403, Ordering::SeqCst);
    for _ in 0..3 {
        raise(&r.fixture, &alert(AttentionKind::Question));
        let _: AlertServerFrame = r.client.receive().await;
    }
    assert_eq!(
        r.client.receive::<AlertServerFrame>().await,
        AlertServerFrame::PushStopped {
            reason: PushStop::Refused
        }
    );
    assert_eq!(r.memory.trouble(), "refused");
    assert_eq!(server.count(), 3);
}

#[tokio::test]
async fn a_saved_registration_for_an_unpaired_phone_goes() {
    let server = push_server().await;
    let r = registered(&server).await;
    r.fixture.stop().await;
    assert_eq!(r.memory.devices(), 1);
    // The same keys come back with the saved registration.
    let again = Pusher::open(Box::new(r.memory.clone()), options(Servers::Any)).unwrap();
    assert_eq!(again.vapid_public(), r.push_key);
    assert_eq!(push::decode(again.signer()).unwrap(), r.signer);
    // A new computer's hub knows no such phone.
    let _fixture = Fixture::with_push(again).await;
    r.memory.until(|m| m.devices() == 0).await;
}

#[tokio::test]
async fn a_saved_registration_that_stopped_for_an_unpaired_phone_goes_too() {
    let server = push_server().await;
    let r = registered(&server).await;
    r.fixture.stop().await;
    // Pushing to it had stopped, so no dispatcher runs for it.
    let mut saved = r.memory.saved();
    for entry in saved["devices"].as_object_mut().unwrap().values_mut() {
        entry["trouble"] = "refused".into();
    }
    *r.memory.0.lock().unwrap() = Some(serde_json::to_vec(&saved).unwrap());
    let again = Pusher::open(Box::new(r.memory.clone()), options(Servers::Any)).unwrap();
    let _fixture = Fixture::with_push(again).await;
    r.memory.until(|m| m.devices() == 0).await;
}
