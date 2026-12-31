// SPDX-License-Identifier: Apache-2.0
//! A computer on a real local socket, for tests about when things happen.
use crate::{
    backoff::Ask,
    device::Audio,
    error::{Error, Result},
    keys::{KeyVault, ProtectedKey},
    links::{Events, LinkEvent, Links},
    network,
    profiles::{HostProfile, Record},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, Verifier};
use futures_util::{SinkExt, StreamExt};
use protocol::{
    BootEpoch, ClientFrame, DeviceId, HostId, ProtocolVersion, ServerFrame,
    auth::{
        Authenticated, Challenge, ConnectionKind, Grants, Hello, TLS_EXPORTER_LABEL,
        auth_transcript,
    },
    capability::{Availability, HostCapabilities, HostOs, InputScope},
    fast_load::{CHALLENGE_HEADER, HELLO_HEADER},
};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::Instant,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::{Callback, ErrorResponse, Request, Response},
    },
};

const KEY: [u8; 32] = [7; 32];

/// How this computer signs a phone in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Greeting {
    /// `hello` and `challenge` with the WebSocket request.
    Headers,
    /// As frames, like a computer that predates the headers.
    Frames,
    /// In a header, but not a challenge to this phone.
    Garbled,
}
pub struct Computer {
    acceptor: TlsAcceptor,
    listener: TcpListener,
    pub address: String,
    pub pin: String,
    pub host: HostId,
    pub device: DeviceId,
    pub boot: BootEpoch,
    pub greeting: Greeting,
    /// Connections a phone has made so far.
    pub accepted: AtomicUsize,
}
/// The first byte of a TLS connection.
const HANDSHAKE: u8 = 0x16;
/// A phone's connection as this computer sees it.
pub struct Phone {
    pub ws: WebSocketStream<TlsStream<TcpStream>>,
    pub hello: Hello,
    /// It came in the request's header.
    pub early: bool,
}
impl Phone {
    pub async fn frame(&mut self) -> Option<Value> {
        while let Some(Ok(message)) = self.ws.next().await {
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).ok();
            }
        }
        None
    }
    pub async fn send(&mut self, message: Message) {
        self.ws.send(message).await.unwrap();
    }
    /// Answers pings, as every computer does, until the phone hangs up.
    pub async fn stay(mut self) {
        while let Some(Ok(_)) = self.ws.next().await {}
    }
}
/// Signs in with the WebSocket request, unless the greeting is by frames.
struct InHeaders<'a> {
    greeting: Greeting,
    challenge: &'a Challenge,
    hello: &'a mut Option<Hello>,
}
impl Callback for InHeaders<'_> {
    fn on_request(
        self,
        request: &Request,
        mut response: Response,
    ) -> std::result::Result<Response, ErrorResponse> {
        if self.greeting != Greeting::Frames {
            let hello = request.headers().get(HELLO_HEADER).unwrap();
            let hello = URL_SAFE_NO_PAD.decode(hello).unwrap();
            *self.hello = Some(serde_json::from_slice(&hello).unwrap());
            let mut answer = serde_json::to_vec(self.challenge).unwrap();
            if self.greeting == Greeting::Garbled {
                answer.truncate(40);
            }
            response.headers_mut().insert(
                CHALLENGE_HEADER,
                URL_SAFE_NO_PAD.encode(answer).parse().unwrap(),
            );
        }
        Ok(response)
    }
}
impl Computer {
    pub async fn new(greeting: Greeting) -> Self {
        let certified = rcgen::generate_simple_self_signed(vec!["computer".into()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certified.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der())
                .into(),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            address: listener.local_addr().unwrap().to_string(),
            listener,
            pin: network::fingerprint(certified.cert.der()),
            host: HostId::new(),
            device: DeviceId::new(),
            boot: BootEpoch::new(),
            greeting,
            accepted: AtomicUsize::new(0),
        }
    }
    /// What a phone paired with this computer keeps about it.
    pub fn record(&self, addresses: Vec<String>) -> Record {
        Record {
            profile: HostProfile {
                profile_id: "p".into(),
                host_id: self.host,
                name: "studio".into(),
                addresses,
                cert_sha256: self.pin.clone(),
                paired_at: 1,
                device_id: self.device,
                key_protection: "keystore".into(),
            },
            key: ProtectedKey::Keystore,
        }
    }
    /// The next connection, up to its signature, which is right.
    pub async fn greet(&self) -> Phone {
        let tls = loop {
            let (tcp, _) = self.listener.accept().await.unwrap();
            // A phone that reached the computer another way hangs up, or is
            // on a network that is gone.
            let tls = async {
                // Whatever else looks at new ports on this machine, as Ophio
                // does for previews, is no phone: it doesn't start with TLS.
                let mut first = [0];
                tcp.peek(&mut first).await.ok()?;
                if first == [HANDSHAKE] {
                    self.accepted.fetch_add(1, Ordering::SeqCst);
                }
                self.acceptor.accept(tcp).await.ok()
            };
            if let Ok(Some(tls)) = tokio::time::timeout(Duration::from_secs(1), tls).await {
                break tls;
            }
        };
        let exporter = tls
            .get_ref()
            .1
            .export_keying_material([0; 32], TLS_EXPORTER_LABEL, None)
            .unwrap();
        let server_nonce = *crate::keys::random::<32>().unwrap();
        let challenge = Challenge {
            selected: ProtocolVersion::CURRENT,
            host_id: self.host,
            boot_epoch: self.boot,
            server_nonce: URL_SAFE_NO_PAD.encode(server_nonce),
        };
        let mut early = None;
        let mut ws = tokio_tungstenite::accept_hdr_async(
            tls,
            InHeaders {
                greeting: self.greeting,
                challenge: &challenge,
                hello: &mut early,
            },
        )
        .await
        .unwrap();
        let sent_early = early.is_some();
        let hello = match early {
            Some(hello) => hello,
            None => {
                let Some(Ok(Message::Text(text))) = ws.next().await else {
                    panic!("no hello");
                };
                let Ok(ClientFrame::Hello(hello)) = serde_json::from_str(&text) else {
                    panic!("not a hello: {text}");
                };
                let frame = serde_json::to_string(&ServerFrame::Challenge(challenge)).unwrap();
                ws.send(Message::Text(frame.into())).await.unwrap();
                hello
            }
        };
        let mut phone = Phone {
            ws,
            hello,
            early: sent_early,
        };
        if self.greeting != Greeting::Garbled {
            let frame = phone.frame().await.expect("a signature");
            assert_eq!(frame["type"], "authenticate");
            let signature = URL_SAFE_NO_PAD
                .decode(frame["signature"].as_str().unwrap())
                .unwrap();
            let nonce = URL_SAFE_NO_PAD.decode(&phone.hello.client_nonce).unwrap();
            let transcript = auth_transcript(
                &self.host,
                &self.device,
                phone.hello.channel,
                &nonce,
                &server_nonce,
                &exporter,
            );
            SigningKey::from_bytes(&KEY)
                .verifying_key()
                .verify(
                    &transcript,
                    &ed25519_dalek::Signature::from_slice(&signature).unwrap(),
                )
                .expect("the signature covers this connection");
        }
        phone
    }
    pub async fn sign_in(&self) -> Phone {
        let mut phone = self.greet().await;
        self.accept(&mut phone).await;
        phone
    }
    pub async fn accept(&self, phone: &mut Phone) {
        self.accept_with_features(phone, Vec::new()).await;
    }
    pub async fn accept_with_features(&self, phone: &mut Phone, features: Vec<String>) {
        let auth = ServerFrame::Authenticated(Authenticated {
            host_id: self.host,
            device_id: self.device,
            grants: Grants::default(),
            capabilities: HostCapabilities {
                features,
                ..capabilities()
            },
            companion_version: "0.4.0".into(),
            journal_head: 0,
            control_connection_id: Some(DeviceId::new().to_string()),
        });
        let text = serde_json::to_string(&auth).unwrap();
        phone.send(Message::Text(text.into())).await;
    }
    /// A control link to this computer at `addresses`, asked to connect.
    pub async fn link(&self, addresses: Vec<String>) -> (Arc<Links>, u32, Page) {
        self.link_by(addresses, Arc::new(ports::SystemClock)).await
    }
    pub async fn link_by(
        &self,
        addresses: Vec<String>,
        clock: Arc<dyn ports::Clock>,
    ) -> (Arc<Links>, u32, Page) {
        let links = Links::new(Arc::new(Key), Arc::new(NoAudio), clock);
        self.link_on(links, addresses).await
    }
    pub async fn link_on(&self, links: Links, addresses: Vec<String>) -> (Arc<Links>, u32, Page) {
        let links = Arc::new(links);
        let (seen, page) = mpsc::unbounded_channel();
        let id = links
            .open(
                links.page(),
                self.record(addresses),
                ConnectionKind::Control,
                Arc::new(Seen(seen)),
            )
            .await
            .unwrap();
        links.connect(id, Ask::Page).await.unwrap();
        (links, id, Page(page))
    }
}
fn capabilities() -> HostCapabilities {
    let a = Availability::Available;
    HostCapabilities {
        conversation_access: None,
        os: HostOs::Linux,
        desktop_backend: "test".into(),
        capture: a.clone(),
        input: a.clone(),
        input_scope: InputScope::None,
        terminal: a.clone(),
        lock_session: a.clone(),
        speech: a.clone(),
        library: a.clone(),
        transfers: a.clone(),
        computer_use: a.clone(),
        telegram: a.clone(),
        discord: a,
        features: Vec::new(),
        window_actions: None,
        unlock_session: None,
        app_updates: None,
    }
}
/// What the page is told, with when.
pub struct Page(mpsc::UnboundedReceiver<(Instant, Value)>);
struct Seen(mpsc::UnboundedSender<(Instant, Value)>);
impl Events for Seen {
    fn event(&self, event: LinkEvent) -> Result<()> {
        let event = serde_json::to_value(event).unwrap();
        self.0
            .send((Instant::now(), event))
            .map_err(|_| Error::Closed)
    }
    fn binary(&self, _: Vec<u8>) -> Result<()> {
        panic!("a control connection hands the page only text")
    }
}
impl Page {
    pub async fn next(&mut self) -> (Instant, Value) {
        tokio::time::timeout(Duration::from_secs(20), self.0.recv())
            .await
            .expect("the page is told something")
            .unwrap()
    }
    /// The next thing of this type or state.
    pub async fn until(&mut self, kind: &str) -> (Instant, Value) {
        loop {
            let (at, event) = self.next().await;
            if event["type"] == kind || event["state"]["state"] == kind {
                return (at, event);
            }
        }
    }
    /// The types and states of all it is told within `time`.
    pub async fn during(&mut self, time: Duration) -> Vec<String> {
        let end = Instant::now() + time;
        let mut seen = Vec::new();
        while let Ok(Some((_, event))) = tokio::time::timeout_at(end, self.0.recv()).await {
            let name = event["state"]["state"].as_str().or(event["type"].as_str());
            seen.push(name.unwrap().to_owned());
        }
        seen
    }
}
/// A clock that can be moved on, for what takes longer than a test should.
#[derive(Debug, Default)]
pub struct Later(AtomicU64);
impl Later {
    pub fn by(&self, time: Duration) {
        self.0.fetch_add(time.as_millis() as u64, Ordering::SeqCst);
    }
}
impl ports::Clock for Later {
    fn now(&self) -> protocol::time::Timestamp {
        let now = ports::SystemClock.now().0;
        protocol::time::Timestamp(now + self.0.load(Ordering::SeqCst) as i64)
    }
    fn monotonic(&self) -> std::time::Instant {
        std::time::Instant::now() + Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}
/// An address where something accepts connections and says nothing.
pub async fn dead_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    address
}
/// A way to a computer that can stop carrying anything, both ways, without
/// either end being told, as when the phone changes networks.
pub struct Way {
    pub address: String,
    dead: Arc<std::sync::Mutex<tokio_util::sync::CancellationToken>>,
}
impl Way {
    pub async fn to(address: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let way = Self {
            address: listener.local_addr().unwrap().to_string(),
            dead: Arc::default(),
        };
        let dead = way.dead.clone();
        tokio::spawn(async move {
            while let Ok((mut near, _)) = listener.accept().await {
                let Ok(mut far) = TcpStream::connect(&address).await else {
                    continue;
                };
                let dead = dead.lock().unwrap().clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                        () = dead.cancelled() => {
                            // Hold both ends open and silent.
                            tokio::time::sleep(Duration::from_secs(120)).await;
                        }
                    }
                });
            }
        });
        way
    }
    /// Kills the connections made so far; later ones work.
    pub fn die(&self) {
        std::mem::take(&mut *self.dead.lock().unwrap()).cancel();
    }
}
pub struct Key;
#[async_trait::async_trait]
impl KeyVault for Key {
    async fn generate(&self, _: &str) -> Result<Option<[u8; 32]>> {
        Err(Error::Key)
    }
    async fn sign(&self, _: &str, transcript: &[u8]) -> Result<[u8; 64]> {
        Ok(SigningKey::from_bytes(&KEY).sign(transcript).to_bytes())
    }
    async fn wrap(&self, _: &str, _: &[u8; 32]) -> Result<String> {
        Err(Error::Key)
    }
    async fn unwrap(&self, _: &str, _: &str) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        Err(Error::Key)
    }
    async fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}
pub struct NoAudio;
#[async_trait::async_trait]
impl Audio for NoAudio {
    async fn start(&self, _: u32) -> Result<()> {
        Err(Error::Closed)
    }
    async fn read(&self, _: u32) -> Result<crate::device::AudioChunk> {
        Err(Error::Closed)
    }
    async fn stop(&self, _: u32, _: bool) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
}
