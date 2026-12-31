// SPDX-License-Identifier: Apache-2.0
//! Private loopback HTTP origin. Each request gets a fresh, non-replaying side stream.
use crate::{
    error::{Error, Result},
    keys::KeyVault,
    network,
    profiles::Record,
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{Request, Response, StatusCode, body::Incoming, header, service::service_fn};
use hyper_util::rt::TokioIo;
use protocol::{PreviewId, ServerFrame, auth::ConnectionKind, preview::*};
use serde::Serialize;
use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    net::TcpListener,
    sync::watch,
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

mod follow;
pub use follow::{Live, Source};

type Failure = Box<dyn std::error::Error + Send + Sync>;
type Body = UnsyncBoxBody<Bytes, Failure>;
/// Connections a preview holds open at once, WebSocket relays included.
const LIMIT: usize = 16;
/// A WebSocket relay, handed from the request that upgraded a connection to
/// the task that owns the connection.
type Relay = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Set before a stream ends for any reason but the page's server closing it.
type Cut = Arc<AtomicBool>;

#[async_trait]
pub trait Connector: Send + Sync {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)>;
}
pub struct Remote {
    pub record: Record,
    pub vault: Arc<dyn KeyVault>,
    pub owner: String,
    pub preview: PreviewId,
    pub stop: CancellationToken,
}
#[async_trait]
impl Connector for Remote {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)> {
        let (mut ws, _, _) = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(Error::Closed),
            result = network::authenticate(&self.record, ConnectionKind::Preview, self.vault.as_ref(), || {}) => result?,
        };
        network::send_json(
            &mut ws,
            &PreviewClientFrame::Open {
                preview_id: self.preview,
                control_connection_id: Some(self.owner.clone()),
            },
        )
        .await?;
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .map_err(|_| Error::Timeout)?
            .ok_or(Error::Closed)?
            .map_err(|_| Error::Closed)?;
        let tokio_tungstenite::tungstenite::Message::Text(text) = frame else {
            return Err(Error::Closed);
        };
        let address = match serde_json::from_str::<PreviewServerFrame>(&text) {
            Ok(PreviewServerFrame::Opened {
                connected_address: Some(address),
                ..
            }) => address,
            Ok(PreviewServerFrame::Closed {
                error: Some(error), ..
            }) => return Err(Error::Remote(error)),
            _ => {
                if let Ok(ServerFrame::Fatal(error)) = serde_json::from_str(&text) {
                    return Err(Error::Remote(error));
                }
                return Err(Error::Closed);
            }
        };
        loopback_socket(&address)?;
        let (client, relay) = tokio::io::duplex(MAX_PREVIEW_CHUNK);
        let stop = self.stop.clone();
        let cut = Cut::default();
        let ended = cut.clone();
        tokio::spawn(async move {
            use tokio_tungstenite::tungstenite::Message;
            let (mut to_host, mut from_host) = ws.split();
            let (mut reader, mut writer) = tokio::io::split(relay);
            let up = async {
                let mut buffer = vec![0; MAX_PREVIEW_CHUNK];
                loop {
                    let count = reader.read(&mut buffer).await.map_err(|_| Error::Closed)?;
                    if count == 0 {
                        return Ok::<_, Error>(false);
                    }
                    tokio::time::timeout(
                        network::WRITE_TIMEOUT,
                        to_host.send(Message::Binary(Bytes::copy_from_slice(&buffer[..count]))),
                    )
                    .await
                    .map_err(|_| Error::Timeout)?
                    .map_err(|_| Error::Closed)?;
                }
            };
            let down = async {
                while let Some(Ok(message)) = from_host.next().await {
                    match message {
                        Message::Binary(bytes) if bytes.len() <= MAX_PREVIEW_CHUNK => {
                            writer.write_all(&bytes).await.map_err(|_| Error::Closed)?
                        }
                        Message::Ping(_) | Message::Pong(_) => {}
                        Message::Text(text) => return Ok(server_closed(&text)),
                        _ => break,
                    }
                }
                Ok::<_, Error>(false)
            };
            let whole = tokio::select! { biased; _ = stop.cancelled() => Ok(false), sent = up => sent, came = down => came };
            // Before the stream's end can be read, which is when it is asked about.
            ended.store(!whole.unwrap_or(false), Ordering::SeqCst);
        });
        Ok((client, address, cut))
    }
}

/// The computer says how each stream ended; only this one leaves nothing out.
fn server_closed(frame: &str) -> bool {
    matches!(
        serde_json::from_str(frame),
        Ok(PreviewServerFrame::Closed {
            error: None,
            // An older computer gives no reason.
            reason: None | Some(PreviewCloseReason::ServerClosed),
        })
    )
}

/// The host can only report a loopback socket, never inject a Host header.
/// IPv4 loopback written as IPv6 (`[::ffff:127.0.0.1]`) is loopback too: the
/// companion connects that way to a preview registered at that address.
fn loopback_socket(address: &str) -> Result<()> {
    let socket: std::net::SocketAddr = address.parse().map_err(|_| Error::Closed)?;
    if !socket.ip().to_canonical().is_loopback() {
        return Err(Error::Closed);
    }
    Ok(())
}

struct Loopback {
    v4: TcpListener,
    v6: Option<TcpListener>,
}
impl Loopback {
    async fn bind(kind: GateKind) -> io::Result<Self> {
        Self::bind_from(kind, async || {
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await
        })
        .await
    }

    // A candidate supplier lets tests force the otherwise rare IPv6 port collision.
    async fn bind_from(
        kind: GateKind,
        mut bind_v4: impl AsyncFnMut() -> io::Result<TcpListener>,
    ) -> io::Result<Self> {
        const ATTEMPTS: usize = 8;
        for attempt in 1..=ATTEMPTS {
            let v4 = bind_v4().await?;
            if kind == GateKind::CookieOnly {
                return Ok(Self { v4, v6: None });
            }
            // Chromium may try ::1 first for *.localhost. Reserve both addresses
            // before exposing the capability URL so no other listener receives it.
            match Self::bind_v6(v4.local_addr()?.port()) {
                Ok(v6) => return Ok(Self { v4, v6 }),
                Err(error) if error.kind() == io::ErrorKind::AddrInUse && attempt < ATTEMPTS => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    }

    fn bind_v6(port: u16) -> io::Result<Option<TcpListener>> {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        socket.set_only_v6(true)?;
        if let Err(error) = socket.bind(&SocketAddr::from((Ipv6Addr::LOCALHOST, port)).into()) {
            // Only a missing loopback address permits IPv4-only operation.
            return if error.kind() == io::ErrorKind::AddrNotAvailable {
                Ok(None)
            } else {
                Err(error)
            };
        }
        socket.listen(128)?;
        socket.set_nonblocking(true)?;
        TcpListener::from_std(socket.into()).map(Some)
    }

    async fn accept(&self) -> io::Result<(tokio::net::TcpStream, SocketAddr)> {
        if let Some(v6) = &self.v6 {
            tokio::select! {
                result = self.v4.accept() => result,
                result = v6.accept() => result,
            }
        } else {
            self.v4.accept().await
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GateKind {
    CookieOnly,
    SandboxedFrames,
}

/// Normal browsing still needs the HttpOnly cookie. In a script-only iframe
/// Chromium omits that cookie from subresource requests, so the unguessable
/// listener hostname authenticates this narrow class of requests instead.
struct Gate {
    secret: zeroize::Zeroizing<String>,
    authority: zeroize::Zeroizing<String>,
    cookie: String,
    kind: GateKind,
}
impl Gate {
    fn new(port: u16, kind: GateKind) -> Result<Self> {
        let secret = URL_SAFE_NO_PAD.encode(*crate::keys::random::<32>()?);
        let authority = if kind == GateKind::SandboxedFrames {
            let random = crate::keys::random::<24>()?;
            let mut host = String::from("preview-");
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for byte in random.iter() {
                host.push(char::from(HEX[(byte >> 4) as usize]));
                host.push(char::from(HEX[(byte & 15) as usize]));
            }
            format!("{host}.localhost:{port}")
        } else {
            format!("127.0.0.1:{port}")
        };
        Ok(Self {
            secret: zeroize::Zeroizing::new(secret),
            authority: zeroize::Zeroizing::new(authority),
            kind,
            cookie: format!(
                "preview_{port}_{}",
                URL_SAFE_NO_PAD.encode(*crate::keys::random::<12>()?)
            ),
        })
    }
    fn url(&self) -> String {
        format!(
            "http://{}/{}/",
            self.authority.as_str(),
            self.secret.as_str()
        )
    }
    fn host_ok(&self, headers: &header::HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        hosts
            .next()
            .is_some_and(|host| constant_equal(host.as_bytes(), self.authority.as_bytes()))
            && hosts.next().is_none()
    }
    fn same_origin(&self, headers: &header::HeaderMap) -> bool {
        let mut origins = headers.get_all(header::ORIGIN).iter();
        if let Some(origin) = origins.next() {
            let Some(authority) = origin.as_bytes().strip_prefix(b"http://") else {
                return false;
            };
            if !constant_equal(authority, self.authority.as_bytes()) || origins.next().is_some() {
                return false;
            }
        }
        !headers
            .get_all("sec-fetch-site")
            .iter()
            .any(|v| v != "same-origin" && v != "none")
    }
    fn opaque_resource<B>(&self, request: &Request<B>) -> bool {
        // Metadata only narrows which requests can use the private hostname
        // alone. The caller must already know that unguessable hostname.
        if self.kind != GateKind::SandboxedFrames {
            return false;
        }
        let headers = request.headers();
        if headers.contains_key(header::UPGRADE)
            || !one_header(headers, "sec-fetch-site", "cross-site")
        {
            return false;
        }
        let read = matches!(*request.method(), hyper::Method::GET | hyper::Method::HEAD);
        if one_header(headers, "sec-fetch-mode", "cors") {
            let preflight = request.method() == hyper::Method::OPTIONS
                && ["GET", "HEAD"].iter().any(|method| {
                    one_header(headers, header::ACCESS_CONTROL_REQUEST_METHOD, method)
                });
            return (read || preflight) && one_header(headers, header::ORIGIN, "null");
        }
        // Classic scripts, styles and images don't necessarily send Origin.
        // Fetch metadata is set by the browser, not by page JavaScript.
        read && !headers.contains_key(header::ORIGIN)
            && one_header(headers, "sec-fetch-mode", "no-cors")
            && [
                "script", "style", "image", "font", "audio", "video", "track", "empty",
            ]
            .iter()
            .any(|dest| one_header(headers, "sec-fetch-dest", dest))
    }
    fn cookie_ok(&self, headers: &header::HeaderMap) -> bool {
        let mut values = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|v| v.trim().split_once('='))
            .filter(|(k, _)| *k == self.cookie);
        let found = values.next().map(|(_, value)| value);
        values.next().is_none()
            && found.is_some_and(|v| constant_equal(v.as_bytes(), self.secret.as_bytes()))
    }
    fn bootstrap(&self, path: &str) -> Option<String> {
        let rest = path.strip_prefix('/')?;
        let (secret, path) = rest.split_once('/')?;
        constant_equal(secret.as_bytes(), self.secret.as_bytes()).then(|| format!("/{path}"))
    }
}
fn one_header(
    headers: &header::HeaderMap,
    name: impl header::AsHeaderName,
    expected: &str,
) -> bool {
    let mut values = headers.get_all(name).iter();
    values.next().is_some_and(|value| value == expected) && values.next().is_none()
}
fn constant_equal(a: &[u8], b: &[u8]) -> bool {
    // Length is public; perform the full equal-length comparison without early exit.
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}
fn response(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never: Infallible| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        "referrer-policy",
        header::HeaderValue::from_static("no-referrer"),
    );
    response
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PreviewState {
    Open {
        connected_address: String,
    },
    /// Still open. The phone has lost the computer and is finding it again.
    Reconnecting,
    /// Still open. The computer answers, and the page's own server doesn't.
    ServerStopped,
    Closed {
        reason: String,
    },
}
pub trait Events: Send + Sync {
    fn emit(&self, id: &str, state: PreviewState);
    fn dismiss(&self, _id: &str) {}
}
struct Entry {
    url: String,
    activity: Arc<Mutex<Instant>>,
    clock: Arc<dyn ports::Clock>,
    stop: CancellationToken,
}
#[derive(Default)]
pub struct Previews {
    entries: Mutex<HashMap<String, Entry>>,
}
impl Previews {
    pub fn url(&self, id: &str) -> Result<String> {
        self.entries
            .lock()
            .map_err(|_| Error::Closed)?
            .get(id)
            .filter(|e| !e.stop.is_cancelled())
            .map(|e| e.url.clone())
            .ok_or(Error::Closed)
    }
    fn initial_path(&self, id: &str, path: &str) -> Result<()> {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['\r', '\n', '\\', '#'])
            || path.len() > 8192
            || path.parse::<hyper::http::uri::PathAndQuery>().is_err()
        {
            return Err(Error::Invalid("Invalid preview path."));
        }
        let mut entries = self.entries.lock().map_err(|_| Error::Closed)?;
        let entry = entries.get_mut(id).ok_or(Error::Closed)?;
        entry.url.push_str(&path[1..]);
        Ok(())
    }
    /// Native input or an active recording in this specific preview. The
    /// background deadline, control link and authorization probes still apply.
    pub fn interacted(&self, id: &str) {
        if let Ok(entries) = self.entries.lock()
            && let Some(entry) = entries.get(id)
        {
            touch(&entry.activity, entry.clock.as_ref());
        }
    }
    pub fn close(&self, id: &str) {
        if let Ok(mut entries) = self.entries.lock()
            && let Some(entry) = entries.remove(id)
        {
            entry.stop.cancel();
        }
    }
    async fn open(
        self: &Arc<Self>,
        kind: GateKind,
        source: Arc<dyn Source>,
        foreground: Arc<AtomicBool>,
        clock: Arc<dyn ports::Clock>,
        events: Arc<dyn Events>,
    ) -> Result<String> {
        let listener = Loopback::bind(kind).await.map_err(|_| Error::Unreachable)?;
        let gate = Arc::new(Gate::new(
            listener.v4.local_addr().map_err(|_| Error::Closed)?.port(),
            kind,
        )?);
        let first = source.live().await?;
        let (probe, address, _) = first.connector.open().await?;
        drop(probe);
        if first.control.is_cancelled() {
            return Err(Error::Closed);
        }
        let id = protocol::CommandId::new().to_string();
        let stop = CancellationToken::new();
        let activity = Arc::new(Mutex::new(clock.monotonic()));
        {
            let mut entries = self.entries.lock().map_err(|_| Error::Closed)?;
            entries.retain(|_, e| !e.stop.is_cancelled());
            if entries.len() >= 4 {
                return Err(Error::Busy);
            }
            entries.insert(
                id.clone(),
                Entry {
                    url: gate.url(),
                    activity: activity.clone(),
                    clock: clock.clone(),
                    stop: stop.clone(),
                },
            );
        }
        events.emit(
            &id,
            PreviewState::Open {
                connected_address: address.clone(),
            },
        );
        let (live, streams) = watch::channel(Some(first));
        let following = follow::follow(id.clone(), source, live, address, events.clone());
        let manager = Arc::downgrade(self);
        let key = id.clone();
        tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            let mut background_at: Option<Instant> = None;
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            tokio::pin!(following);
            let reason = loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break "closed".to_owned(),
                    reason = &mut following => break reason,
                    _ = tick.tick() => {
                        let now = clock.monotonic();
                        if foreground.load(Ordering::SeqCst) { background_at = None; }
                        else { background_at.get_or_insert(now); }
                        let expired = |at| now.saturating_duration_since(at) >= Duration::from_millis(PREVIEW_IDLE_TIMEOUT_MS.into());
                        if background_at.is_some_and(expired) || activity.lock().map_or(true, |at| expired(*at)) { break "idle_timeout".to_owned(); }
                    }
                    Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
                    accepted = listener.accept() => {
                        let Ok((tcp, _)) = accepted else { break "lost_connection".to_owned() };
                        if tasks.len() >= LIMIT { drop(tcp); continue; }
                        let gate = gate.clone(); let streams = streams.clone(); let activity = activity.clone(); let clock = clock.clone(); let stop = stop.clone();
                        tasks.spawn(async move {
                            let upgraded: Arc<Mutex<Option<Relay>>> = Arc::default();
                            let relay = upgraded.clone();
                            let service = service_fn(move |request| serve(request, gate.clone(), streams.clone(), activity.clone(), clock.clone(), stop.clone(), relay.clone()));
                            let mut http = hyper::server::conn::http1::Builder::new();
                            http.keep_alive(true).max_buf_size(32 * 1024).timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(10));
                            let _ = http.serve_connection(TokioIo::new(tcp), service).with_upgrades().await;
                            // An upgraded connection goes on as a relay in this task, so
                            // it counts against the limit until it closes.
                            let relay = upgraded.lock().ok().and_then(|mut relay| relay.take());
                            if let Some(relay) = relay { relay.await; }
                        });
                    }
                }
            };
            stop.cancel();
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            if let Some(manager) = manager.upgrade() {
                manager.close(&key);
            }
            events.dismiss(&key);
            events.emit(&key, PreviewState::Closed { reason });
        });
        Ok(id)
    }
}
async fn serve(
    mut request: Request<Incoming>,
    gate: Arc<Gate>,
    streams: watch::Receiver<Option<Live>>,
    activity: Arc<Mutex<Instant>>,
    clock: Arc<dyn ports::Clock>,
    stop: CancellationToken,
    upgraded: Arc<Mutex<Option<Relay>>>,
) -> std::result::Result<Response<Body>, Infallible> {
    if !gate.host_ok(request.headers())
        || request.uri().scheme().is_some()
        || request.method() == hyper::Method::CONNECT
    {
        return Ok(response(StatusCode::FORBIDDEN, "Preview access refused"));
    }
    let headers = request.headers();
    let same_origin = gate.same_origin(headers);
    // Chromium intentionally serializes Origin as null for form navigations
    // under no-referrer. Only a cookie-authenticated same-origin POST qualifies.
    let same_origin_form = request.method() == hyper::Method::POST
        && one_header(headers, header::ORIGIN, "null")
        && one_header(headers, "sec-fetch-site", "same-origin")
        && one_header(headers, "sec-fetch-mode", "navigate")
        && !headers.contains_key(header::UPGRADE);
    let opaque = gate.opaque_resource(&request);
    if let Some(path) = gate.bootstrap(request.uri().path_and_query().map_or("/", |p| p.as_str())) {
        if !same_origin
            || request.method() != hyper::Method::GET
            || path.starts_with("//")
            || path.contains(['\r', '\n', '\\'])
        {
            return Ok(response(StatusCode::FORBIDDEN, "Preview access refused"));
        }
        let mut answer = response(StatusCode::SEE_OTHER, "");
        if let (Ok(location), Ok(cookie)) = (
            header::HeaderValue::from_str(&path),
            header::HeaderValue::from_str(&format!(
                "{}={}; HttpOnly; SameSite=Strict; Path=/{}",
                gate.cookie,
                gate.secret.as_str(),
                if gate.kind == GateKind::SandboxedFrames {
                    "; Secure"
                } else {
                    ""
                }
            )),
        ) {
            answer.headers_mut().insert(header::LOCATION, location);
            answer.headers_mut().insert(header::SET_COOKIE, cookie);
        } else {
            return Ok(response(StatusCode::FORBIDDEN, "Preview access refused"));
        }
        return Ok(answer);
    }
    let upgrade = request
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(b"websocket"));
    if !((same_origin || same_origin_form) && gate.cookie_ok(request.headers()) || opaque) {
        return Ok(response(StatusCode::FORBIDDEN, "Preview access refused"));
    }
    let opaque_cors = opaque && one_header(request.headers(), header::ORIGIN, "null");
    let (stream, address, cut) = match follow::open_stream(streams).await {
        Ok(remote) => remote,
        Err(_) => {
            return Ok(response(
                StatusCode::BAD_GATEWAY,
                "The computer could not open this preview",
            ));
        }
    };
    // A page that keeps asking while the computer is out of reach isn't in use.
    touch(&activity, clock.as_ref());
    let local_upgrade = upgrade.then(|| hyper::upgrade::on(&mut request));
    if opaque {
        request.headers_mut().remove(header::COOKIE);
        request.headers_mut().remove(header::AUTHORIZATION);
    } else {
        let cookies = request
            .headers()
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter(|v| !v.trim_start().starts_with("preview_"))
            .collect::<Vec<_>>()
            .join(";");
        request.headers_mut().remove(header::COOKIE);
        if !cookies.is_empty()
            && let Ok(cookies) = header::HeaderValue::from_str(&cookies)
        {
            request.headers_mut().insert(header::COOKIE, cookies);
        }
    }
    request.headers_mut().remove(header::REFERER);
    let Ok(host) = header::HeaderValue::from_str(&address) else {
        return Ok(response(StatusCode::BAD_GATEWAY, "Invalid preview address"));
    };
    request.headers_mut().insert(header::HOST, host);
    // A same-origin form post arrives with `Origin: null` only because of the
    // gate's own no-referrer policy; give it the origin a browser would send.
    if (same_origin || same_origin_form)
        && request.headers().contains_key(header::ORIGIN)
        && let Ok(origin) = header::HeaderValue::from_str(&format!("http://{address}"))
    {
        request.headers_mut().insert(header::ORIGIN, origin);
    }
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    else {
        return Ok(response(StatusCode::BAD_GATEWAY, "Preview connection lost"));
    };
    let connection_stop = stop.clone();
    tokio::spawn(async move {
        tokio::select! { biased; _ = connection_stop.cancelled() => {}, _ = connection.with_upgrades() => {} }
    });
    let request = request.map(|body| Active {
        body,
        activity: activity.clone(),
        clock: clock.clone(),
    });
    let answer = tokio::select! { biased; _ = stop.cancelled() => return Ok(response(StatusCode::BAD_GATEWAY, "Preview closed")), answer = sender.send_request(request) => answer };
    let Ok(mut answer) = answer else {
        return Ok(response(StatusCode::BAD_GATEWAY, "Preview connection lost"));
    };
    if answer.status() == StatusCode::SWITCHING_PROTOCOLS {
        let (Some(local), Ok(mut relay)) = (local_upgrade, upgraded.lock()) else {
            return Ok(response(
                StatusCode::BAD_GATEWAY,
                "Unexpected preview upgrade",
            ));
        };
        let remote = hyper::upgrade::on(&mut answer);
        let (activity, clock) = (activity.clone(), clock.clone());
        *relay = Some(Box::pin(async move {
            tokio::select! { biased; _ = stop.cancelled() => {}, _ = async {
                if let (Ok(local), Ok(remote)) = tokio::join!(local, remote) {
                    let mut local = TokioIo::new(local); let mut remote = TokioIo::new(remote);
                    let (mut lr, mut lw) = tokio::io::split(&mut local); let (mut rr, mut rw) = tokio::io::split(&mut remote);
                    let _ = tokio::try_join!(copy_active(&mut lr, &mut rw, &activity, clock.as_ref()), copy_active(&mut rr, &mut lw, &activity, clock.as_ref()));
                }
            } => {} }
        }));
    }
    // Upstream cannot overwrite the gate cookie.
    let cookies: Vec<_> = answer
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|v| {
            v.to_str()
                .ok()
                .is_some_and(|v| !v.trim_start().starts_with("preview_"))
        })
        .cloned()
        .collect();
    answer.headers_mut().remove(header::SET_COOKIE);
    for cookie in cookies {
        answer.headers_mut().append(header::SET_COOKIE, cookie);
    }
    // Only expose an upstream CORS opt-in to an opaque, credentialless
    // request. Never let a site opt unrelated browser origins in.
    const ALLOW_ORIGIN: header::HeaderName = header::ACCESS_CONTROL_ALLOW_ORIGIN;
    if gate.kind == GateKind::SandboxedFrames {
        answer.headers_mut().append(
            header::VARY,
            header::HeaderValue::from_static("Origin, Sec-Fetch-Site, Sec-Fetch-Mode"),
        );
    }
    if !opaque_cors
        || !(one_header(answer.headers(), ALLOW_ORIGIN, "*")
            || one_header(answer.headers(), ALLOW_ORIGIN, "null"))
    {
        answer.headers_mut().remove(ALLOW_ORIGIN);
    }
    answer
        .headers_mut()
        .remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    answer.headers_mut().insert(
        "referrer-policy",
        header::HeaderValue::from_static("no-referrer"),
    );
    answer.headers_mut().append(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static("default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'"),
    );
    // Browsers ignore X-Frame-Options when frame-ancestors is present.
    // Keep the upstream's explicit refusal even on previews that allow frames.
    let denies_frames = answer
        .headers()
        .get_all(header::X_FRAME_OPTIONS)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case("deny"));
    let ancestors = if gate.kind == GateKind::SandboxedFrames && !denies_frames {
        "frame-ancestors 'self'"
    } else {
        "frame-ancestors 'none'"
    };
    answer.headers_mut().append(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(ancestors),
    );
    // With no size and no chunks, only the connection closing says an answer is whole, and a
    // lost connection closes too. So this phone sends it on in chunks, whose end it can hold back.
    let open_ended = hyper::body::Body::size_hint(answer.body())
        .exact()
        .is_none()
        && !answer.headers().contains_key(header::TRANSFER_ENCODING);
    if open_ended {
        *answer.version_mut() = hyper::Version::HTTP_11;
    }
    Ok(answer.map(|body| {
        let body = Active {
            body,
            activity,
            clock,
        }
        .map_err(|error| Box::new(error) as Failure);
        if open_ended {
            Whole { body, cut }.boxed_unsync()
        } else {
            body.boxed_unsync()
        }
    }))
}
/// A body that ends in an error, not quietly, when its stream was cut short.
struct Whole<B> {
    body: B,
    cut: Cut,
}
impl<B: hyper::body::Body<Data = Bytes, Error = Failure> + Unpin> hyper::body::Body for Whole<B> {
    type Data = Bytes;
    type Error = Failure;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, Failure>>> {
        match std::pin::Pin::new(&mut self.body).poll_frame(cx) {
            std::task::Poll::Ready(None) if self.cut.load(Ordering::SeqCst) => {
                std::task::Poll::Ready(Some(Err(
                    io::Error::from(io::ErrorKind::UnexpectedEof).into()
                )))
            }
            frame => frame,
        }
    }
}
/// Marks the preview in use. Bytes moving either way count, so a long
/// streamed response or upload keeps it open.
fn touch(activity: &Mutex<Instant>, clock: &dyn ports::Clock) {
    if let Ok(mut at) = activity.lock() {
        *at = clock.monotonic();
    }
}
/// A request or response body whose bytes count as activity.
struct Active<B> {
    body: B,
    activity: Arc<Mutex<Instant>>,
    clock: Arc<dyn ports::Clock>,
}
impl<B: hyper::body::Body + Unpin> hyper::body::Body for Active<B> {
    type Data = B::Data;
    type Error = B::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<B::Data>, B::Error>>> {
        let frame = std::pin::Pin::new(&mut self.body).poll_frame(cx);
        if matches!(frame, std::task::Poll::Ready(Some(Ok(_)))) {
            touch(&self.activity, self.clock.as_ref());
        }
        frame
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_unique_and_cookies_require_exact_single_value() {
        let gate = Gate::new(34567, GateKind::SandboxedFrames).unwrap();
        let other = Gate::new(34567, GateKind::SandboxedFrames).unwrap();
        assert_ne!(*gate.secret, *other.secret);
        assert_ne!(*gate.authority, *other.authority);
        let label = gate.authority.strip_suffix(".localhost:34567").unwrap();
        let token = label.strip_prefix("preview-").unwrap();
        assert_eq!(token.len(), 48);
        assert!(
            token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_ne!(gate.cookie, other.cookie);
        assert_eq!(
            gate.bootstrap(&format!("/{}/path?x=1", gate.secret.as_str())),
            Some("/path?x=1".into())
        );
        assert!(gate.bootstrap("/guess/").is_none());
        let mut headers = header::HeaderMap::new();
        assert!(!gate.cookie_ok(&headers));
        headers.insert(
            header::COOKIE,
            format!("{}={}", gate.cookie, gate.secret.as_str())
                .parse()
                .unwrap(),
        );
        assert!(gate.cookie_ok(&headers));
        assert!(!other.cookie_ok(&headers));
        headers.append(
            header::COOKIE,
            format!("{}={}", gate.cookie, gate.secret.as_str())
                .parse()
                .unwrap(),
        );
        assert!(!gate.cookie_ok(&headers));
    }
}

/// The preview's computer, as the app is connected to it now.
struct Linked {
    links: Arc<crate::links::Links>,
    vault: Arc<dyn KeyVault>,
    profile: String,
    preview: PreviewId,
}
#[async_trait]
impl Source for Linked {
    async fn live(&self) -> Result<Live> {
        let (record, owner, stop) = self.links.preview_owner(&self.profile).await?;
        Ok(Live {
            connector: Arc::new(Remote {
                record,
                vault: self.vault.clone(),
                owner,
                preview: self.preview,
                stop: stop.clone(),
            }),
            control: stop,
        })
    }
    async fn kept(&self) -> bool {
        self.links.control_kept(&self.profile).await
    }
}

/// Tells the app's screen, and the phone's own window over the page.
struct ChannelEvents {
    channel: tauri::ipc::Channel<PreviewState>,
    device: crate::device::AndroidDevice,
    /// The preview and its state, for the window. Only the latest matters.
    window: watch::Sender<(String, &'static str)>,
}
impl ChannelEvents {
    fn new(
        channel: tauri::ipc::Channel<PreviewState>,
        device: crate::device::AndroidDevice,
    ) -> Self {
        let (window, mut latest) = watch::channel((String::new(), "open"));
        let shown = device.clone();
        tokio::spawn(async move {
            while latest.changed().await.is_ok() {
                let (id, state) = latest.borrow_and_update().clone();
                let _ = shown
                    .call::<()>("previewLink", serde_json::json!({"id":id,"state":state}))
                    .await;
            }
        });
        Self {
            channel,
            device,
            window,
        }
    }
}
impl Events for ChannelEvents {
    fn emit(&self, id: &str, state: PreviewState) {
        let window = match &state {
            PreviewState::Open { .. } => Some("open"),
            PreviewState::Reconnecting => Some("reconnecting"),
            PreviewState::ServerStopped => Some("server_stopped"),
            // The window itself goes.
            PreviewState::Closed { .. } => None,
        };
        if let Some(state) = window {
            self.window.send_if_modified(|shown| {
                // A window opens with nothing to say.
                let news = shown.1 != state;
                *shown = (id.to_owned(), state);
                news
            });
        }
        let _ = self.channel.send(state);
    }
    fn dismiss(&self, id: &str) {
        let device = self.device.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let _ = device
                .call::<()>("previewClose", serde_json::json!({"id":id}))
                .await;
        });
    }
}
#[tauri::command]
pub async fn preview_open(
    core: tauri::State<'_, crate::ipc::AppCore>,
    profile_id: String,
    preview_id: PreviewId,
    path: String,
    events: tauri::ipc::Channel<PreviewState>,
) -> Result<String> {
    let source = Arc::new(Linked {
        links: core.links.clone(),
        vault: Arc::new(core.device.clone()),
        profile: profile_id,
        preview: preview_id,
    });
    let id = core
        .previews
        .open(
            if cfg!(target_os = "android") {
                GateKind::SandboxedFrames
            } else {
                GateKind::CookieOnly
            },
            source,
            core.links.foreground.clone(),
            Arc::new(ports::SystemClock),
            Arc::new(ChannelEvents::new(events, core.device.clone())),
        )
        .await?;
    if let Err(error) = core.previews.initial_path(&id, &path) {
        core.previews.close(&id);
        return Err(error);
    }
    Ok(id)
}
#[tauri::command]
pub async fn preview_close(core: tauri::State<'_, crate::ipc::AppCore>, id: String) -> Result<()> {
    core.previews.close(&id);
    core.device
        .call("previewClose", serde_json::json!({"id":id}))
        .await
}
#[tauri::command]
// Each argument is a field the app's screen sends by name.
#[allow(clippy::too_many_arguments)]
pub async fn preview_show(
    core: tauri::State<'_, crate::ipc::AppCore>,
    id: String,
    profile_id: String,
    preview_id: String,
    task_id: Option<String>,
    // For the copy action only. The WebView still loads the tunnel URL below.
    source_url: String,
    // What the agent asked about the page and the answers so far, shown
    // beside it; the preview hands back the answers as it closes.
    questions: Option<Vec<serde_json::Value>>,
    answers: Option<Vec<serde_json::Value>>,
    feedback: Option<bool>,
    record_again: Option<bool>,
) -> Result<serde_json::Value> {
    let url = core.previews.url(&id)?;
    let questions = questions.unwrap_or_default();
    let answers = answers.unwrap_or_default();
    let feedback = cfg!(target_os = "android") && feedback == Some(true);
    if questions.len() > 6 || answers.len() != questions.len() {
        return Err(Error::Closed);
    }
    let result = core
        .device
        .call(
            "previewShow",
            serde_json::json!({
                "id": id,
                "url": url,
                "sourceUrl": source_url,
                "profileId": profile_id,
                "previewId": preview_id,
                "taskId": task_id.unwrap_or_default(),
                "questions": questions,
                "answers": answers,
                "feedback": feedback,
                "recordAgain": feedback && record_again == Some(true),
            }),
        )
        .await;
    core.previews.close(&id);
    result
}
#[tauri::command]
pub async fn preview_picture_read(
    core: tauri::State<'_, crate::ipc::AppCore>,
    id: String,
    offset: u64,
) -> Result<tauri::ipc::Response> {
    let value: serde_json::Value = core
        .device
        .call(
            "previewPictureRead",
            serde_json::json!({"id":id,"offset":offset}),
        )
        .await?;
    let bytes = URL_SAFE_NO_PAD
        .decode(value["bytes"].as_str().ok_or(Error::Closed)?)
        .map_err(|_| Error::Closed)?;
    if bytes.len() > 256 * 1024 {
        return Err(Error::Closed);
    }
    Ok(tauri::ipc::Response::new(bytes))
}
#[tauri::command]
pub async fn preview_picture_ack(
    core: tauri::State<'_, crate::ipc::AppCore>,
    id: String,
) -> Result<()> {
    core.device
        .call("previewPictureAck", serde_json::json!({"id":id}))
        .await
}

async fn copy_active<R: tokio::io::AsyncRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    activity: &Mutex<Instant>,
    clock: &dyn ports::Clock,
) -> std::io::Result<()> {
    let mut bytes = vec![0; MAX_PREVIEW_CHUNK];
    loop {
        let count = reader.read(&mut bytes).await?;
        if count == 0 {
            writer.shutdown().await?;
            return Ok(());
        }
        touch(activity, clock);
        writer.write_all(&bytes[..count]).await?;
    }
}

#[cfg(test)]
#[path = "preview/tests.rs"]
mod transport_tests;

#[tauri::command]
pub async fn preview_pending(
    core: tauri::State<'_, crate::ipc::AppCore>,
    profile_id: String,
    preview_id: String,
) -> Result<serde_json::Value> {
    core.device
        .call(
            "previewPending",
            serde_json::json!({"profileId":profile_id,"previewId":preview_id}),
        )
        .await
}
