// SPDX-License-Identifier: Apache-2.0
use super::*;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpStream,
};

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<String>>,
}
#[async_trait]
impl Connector for Arc<Fake> {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)> {
        let (client, peer) = tokio::io::duplex(MAX_PREVIEW_CHUNK);
        let fake = self.clone();
        tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            let mut text = String::new();
            loop {
                let mut line = String::new();
                if peer.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                text.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let upgrade = text.to_ascii_lowercase().contains("upgrade: websocket");
            let denies_frames = text.starts_with("GET /no-frame ");
            let denies_motion = text.starts_with("GET /no-motion ");
            fake.requests.lock().unwrap().push(text);
            if upgrade {
                peer.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n").await.unwrap();
                let (mut reader, mut writer) = tokio::io::split(peer);
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            } else {
                let frames = if denies_frames {
                    "X-Frame-Options: DENY\r\n"
                } else {
                    ""
                };
                let motion = if denies_motion {
                    "Permissions-Policy: accelerometer=(), gyroscope=(), magnetometer=()\r\n"
                } else {
                    ""
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nSet-Cookie: preview_attack=bad\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\n{frames}{motion}\r\nhello"
                );
                let _ = peer.write_all(reply.as_bytes()).await;
            }
        });
        Ok((client, "[::1]:5173".into(), Cut::default()))
    }
}
#[derive(Debug)]
struct FakeClock(Mutex<Instant>);
impl ports::Clock for FakeClock {
    fn now(&self) -> protocol::time::Timestamp {
        protocol::time::Timestamp::now()
    }
    fn monotonic(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}
#[derive(Default)]
struct Seen(Mutex<Vec<PreviewState>>);
impl Events for Seen {
    fn emit(&self, _id: &str, event: PreviewState) {
        self.0.lock().unwrap().push(event);
    }
}
/// The phone's connection to the computer, as each test sets it.
struct Phone {
    now: Mutex<Option<Live>>,
    kept: AtomicBool,
}
#[async_trait]
impl Source for Phone {
    async fn live(&self) -> Result<Live> {
        let now = self.now.lock().unwrap().clone();
        now.filter(|live| !live.control.is_cancelled())
            .ok_or(Error::Closed)
    }
    async fn kept(&self) -> bool {
        self.kept.load(Ordering::SeqCst)
    }
}
/// One connection, with no other to follow it.
fn on(connector: Arc<dyn Connector>, control: CancellationToken) -> Arc<Phone> {
    Arc::new(Phone {
        now: Mutex::new(Some(Live { connector, control })),
        kept: AtomicBool::new(false),
    })
}
async fn request(authority: &str, path: &str, headers: &str) -> String {
    request_at(authority, authority, path, headers).await
}

async fn request_at(socket: &str, host: &str, path: &str, headers: &str) -> String {
    request_with_method(socket, host, "GET", path, headers).await
}

async fn request_with_method(
    socket: &str,
    host: &str,
    method: &str,
    path: &str,
    headers: &str,
) -> String {
    let mut stream = TcpStream::connect(socket).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{headers}Connection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    answer
}
#[tokio::test]
async fn http_cookie_origin_filtering_upgrade_and_control_loss() {
    let manager = Arc::new(Previews::default());
    let fake = Arc::new(Fake::default());
    let control = CancellationToken::new();
    let seen = Arc::new(Seen::default());
    let id = manager
        .open(
            GateKind::CookieOnly,
            on(Arc::new(fake.clone()), control.clone()),
            Arc::new(AtomicBool::new(true)),
            Arc::new(ports::SystemClock),
            seen.clone(),
        )
        .await
        .unwrap();
    manager.initial_path(&id, "/deep/path?query=yes").unwrap();
    let url = url::Url::parse(&manager.url(&id).unwrap()).unwrap();
    let authority = format!("127.0.0.1:{}", url.port().unwrap());
    assert!(
        request(&authority, "/", "")
            .await
            .starts_with("HTTP/1.1 403")
    );
    assert!(fake.requests.lock().unwrap().is_empty());
    let bootstrap = request(&authority, &format!("{}?query=yes", url.path()), "").await;
    assert!(bootstrap.starts_with("HTTP/1.1 303"));
    assert!(bootstrap.contains("location: /deep/path?query=yes\r\n"));
    let cookie = bootstrap
        .lines()
        .find_map(|s| s.strip_prefix("set-cookie: "))
        .unwrap();
    assert!(cookie.contains("HttpOnly; SameSite=Strict; Path=/"));
    let cookie = cookie.split(';').next().unwrap();
    assert!(
        request(
            &authority,
            "/",
            &format!("Cookie: {cookie}\r\nOrigin: http://127.0.0.1:1\r\n")
        )
        .await
        .starts_with("HTTP/1.1 403")
    );
    assert!(
        request(
            &authority,
            "/",
            &format!("Cookie: {cookie}\r\nSec-Fetch-Site: cross-site\r\n")
        )
        .await
        .starts_with("HTTP/1.1 403")
    );
    let answer = request(
        &authority,
        "/asset.js",
        &format!("Cookie: {cookie}; site=kept\r\nReferer: secret\r\n"),
    )
    .await;
    assert!(answer.ends_with("hello"));
    assert!(!answer.contains("preview_attack"));
    assert!(answer.contains("frame-ancestors 'none'"));
    let text = fake.requests.lock().unwrap()[0].clone();
    assert!(text.contains("GET /asset.js"));
    assert!(text.contains("host: [::1]:5173"));
    assert!(text.contains("site=kept"));
    assert!(!text.contains("preview_"));
    assert!(!text.contains("secret"));
    let mut stream = BufReader::new(TcpStream::connect(&authority).await.unwrap());
    stream.write_all(format!("GET /socket HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").as_bytes()).await.unwrap();
    let mut upgrade_headers = String::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        upgrade_headers.push_str(&line.to_ascii_lowercase());
        if line == "\r\n" {
            break;
        }
    }
    assert!(upgrade_headers.contains("connection: upgrade\r\n"));
    stream.write_all(b"hot-reload").await.unwrap();
    let mut data = [0; 10];
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"hot-reload");
    control.cancel();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), stream.read(&mut data))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(manager.url(&id).is_err());
    assert_eq!(fake.requests.lock().unwrap().len(), 2); // No byte stream was replayed.
}
async fn sandbox_preview(fake: &Arc<Fake>) -> (Arc<Previews>, url::Url, String) {
    let manager = Arc::new(Previews::default());
    let id = manager
        .open(
            GateKind::SandboxedFrames,
            on(Arc::new(fake.clone()), CancellationToken::new()),
            Arc::new(AtomicBool::new(true)),
            Arc::new(ports::SystemClock),
            Arc::new(Seen::default()),
        )
        .await
        .unwrap();
    let url = url::Url::parse(&manager.url(&id).unwrap()).unwrap();
    let authority = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
    (manager, url, authority)
}

#[tokio::test]
async fn localhost_preview_serves_the_same_gate_on_ipv6_and_ipv4() {
    let fake = Arc::new(Fake::default());
    let (_manager, url, authority) = sandbox_preview(&fake).await;
    let port = url.port().unwrap();
    let ipv6 = format!("[::1]:{port}");
    let start = request_at(&ipv6, &authority, url.path(), "").await;
    assert!(start.starts_with("HTTP/1.1 303"));
    let cookie = gate_cookie(&start);
    let ipv4 = format!("127.0.0.1:{port}");
    for socket in [&ipv4, &ipv6] {
        let page = request_at(socket, &authority, "/", &format!("Cookie: {cookie}\r\n")).await;
        assert!(page.starts_with("HTTP/1.1 200"));
    }
    // The opposite address family still has to present the private Host.
    assert!(
        request_at(&ipv6, &ipv6, "/", &format!("Cookie: {cookie}\r\n"))
            .await
            .starts_with("HTTP/1.1 403")
    );
}

#[tokio::test]
async fn localhost_preview_skips_a_port_with_an_ipv6_listener() {
    use std::net::Ipv6Addr;
    let occupied = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let old_port = occupied.local_addr().unwrap().port();
    let mut candidates = [old_port, 0].into_iter();
    let listener = Loopback::bind_from(GateKind::SandboxedFrames, async || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, candidates.next().unwrap())).await
    })
    .await
    .unwrap();
    assert_ne!(listener.v4.local_addr().unwrap().port(), old_port);
    // The rejected IPv4 reservation was dropped, not left listening.
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, old_port))
            .await
            .is_ok()
    );
}

fn gate_cookie(answer: &str) -> &str {
    answer
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
}

#[tokio::test]
async fn null_origin_form_post_requires_same_origin_navigation_and_cookie() {
    let fake = Arc::new(Fake::default());
    let (_manager, url, authority) = sandbox_preview(&fake).await;
    let socket = format!("127.0.0.1:{}", url.port().unwrap());
    let start = request_at(&socket, &authority, url.path(), "").await;
    let cookie = gate_cookie(&start);
    let form = format!(
        "Origin: null\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\nCookie: {cookie}\r\n"
    );
    assert!(
        request_with_method(&socket, &authority, "POST", "/form", &form)
            .await
            .starts_with("HTTP/1.1 200")
    );
    for headers in [
        form.replace("same-origin", "cross-site"),
        form.replace("same-origin", "same-site"),
        form.replace("navigate", "cors"),
        form.replace(&format!("Cookie: {cookie}\r\n"), ""),
        format!("{form}Sec-Fetch-Site: same-origin\r\n"),
        format!("{form}Sec-Fetch-Mode: navigate\r\n"),
        format!("{form}Origin: null\r\n"),
    ] {
        assert!(
            request_with_method(&socket, &authority, "POST", "/form", &headers)
                .await
                .starts_with("HTTP/1.1 403")
        );
    }
    assert!(
        request_at(&socket, &authority, "/form", &form)
            .await
            .starts_with("HTTP/1.1 403")
    );
    assert!(
        request_with_method(&socket, &socket, "POST", "/form", &form)
            .await
            .starts_with("HTTP/1.1 403")
    );
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("origin: http://[::1]:5173\r\n"));
    assert!(!requests[0].contains("origin: null"));
}

#[tokio::test]
async fn preview_leaves_motion_permissions_to_the_served_page() {
    let fake = Arc::new(Fake::default());
    let (_manager, url, authority) = sandbox_preview(&fake).await;
    let socket = format!("127.0.0.1:{}", url.port().unwrap());
    let start = request_at(&socket, &authority, url.path(), "").await;
    let headers = format!("Cookie: {}\r\n", gate_cookie(&start));
    let page = request_at(&socket, &authority, "/", &headers).await;
    assert!(page.starts_with("HTTP/1.1 200"));
    assert!(!page.contains("permissions-policy:"));
    let opt_out = request_at(&socket, &authority, "/no-motion", &headers).await;
    assert!(opt_out.starts_with("HTTP/1.1 200"));
    assert!(
        opt_out.contains("permissions-policy: accelerometer=(), gyroscope=(), magnetometer=()\r\n")
    );
}

#[tokio::test]
async fn opaque_request_does_not_forward_cookies_or_authorization() {
    let fake = Arc::new(Fake::default());
    let (_manager, url, authority) = sandbox_preview(&fake).await;
    let socket = format!("127.0.0.1:{}", url.port().unwrap());
    let headers = "Origin: null\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: cors\r\nCookie: login=secret\r\nCookie: other=value\r\nAuthorization: Basic dGVzdA==\r\nAuthorization: Bearer not-a-token\r\n";
    assert!(
        request_at(&socket, &authority, "/asset", headers)
            .await
            .starts_with("HTTP/1.1 200")
    );
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].contains("cookie:"));
    assert!(!requests[0].contains("authorization:"));
}

#[tokio::test]
async fn opaque_cross_site_websocket_is_refused() {
    let fake = Arc::new(Fake::default());
    let (_manager, url, authority) = sandbox_preview(&fake).await;
    let socket = format!("127.0.0.1:{}", url.port().unwrap());
    for mode in ["websocket", "cors"] {
        let headers = format!(
            "Origin: null\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: {mode}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        );
        assert!(
            request_at(&socket, &authority, "/socket", &headers)
                .await
                .starts_with("HTTP/1.1 403")
        );
    }
    assert!(fake.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn same_preview_sandbox_can_frame_and_fetch_without_a_cookie() {
    let manager = Arc::new(Previews::default());
    let fake = Arc::new(Fake::default());
    let id = manager
        .open(
            GateKind::SandboxedFrames,
            on(Arc::new(fake.clone()), CancellationToken::new()),
            Arc::new(AtomicBool::new(true)),
            Arc::new(ports::SystemClock),
            Arc::new(Seen::default()),
        )
        .await
        .unwrap();
    let url = url::Url::parse(&manager.url(&id).unwrap()).unwrap();
    let port = url.port().unwrap();
    let host = url.host_str().unwrap();
    let authority = format!("{host}:{port}");
    let socket = format!("127.0.0.1:{port}");
    let start = request_at(&socket, &authority, url.path(), "").await;
    assert!(start.starts_with("HTTP/1.1 303"));
    assert!(start.contains("HttpOnly; SameSite=Strict; Path=/; Secure"));
    let cookie = start
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();

    let frame = request_at(
        &socket,
        &authority,
        "/game/index.html",
        &format!("Cookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: iframe\r\n"),
    )
    .await;
    assert!(frame.starts_with("HTTP/1.1 200"));
    assert!(frame.contains("frame-ancestors 'self'"));
    assert!(!frame.contains("access-control-allow-origin:"));
    assert!(!frame.contains("preview_attack"));

    let cors = "Origin: null\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: cors\r\nSec-Fetch-Dest: empty\r\n";
    let asset = request_at(&socket, &authority, "/game/data", cors).await;
    assert!(asset.starts_with("HTTP/1.1 200"));
    assert!(asset.contains("access-control-allow-origin: *\r\n"));
    assert!(asset.contains("vary: Origin, Sec-Fetch-Site, Sec-Fetch-Mode\r\n"));
    assert!(!asset.contains("access-control-allow-credentials:"));
    let script = request_at(
        &socket,
        &authority,
        "/game/loader.js",
        "Sec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: no-cors\r\nSec-Fetch-Dest: script\r\n",
    )
    .await;
    assert!(script.starts_with("HTTP/1.1 200"));
    assert!(!script.contains("access-control-allow-origin:"));

    let other = format!("different.localhost:{port}");
    for wrong_host in [&socket, &other] {
        let answer = request_at(&socket, wrong_host, "/game/data", cors).await;
        assert!(answer.starts_with("HTTP/1.1 403"));
    }
    for (method, headers) in [
        ("POST", cors.to_owned()),
        (
            "OPTIONS",
            format!("{cors}Access-Control-Request-Method: POST\r\n"),
        ),
        ("GET", format!("{cors}Host: {authority}\r\n")),
        (
            "GET",
            format!("{cors}Origin: https://different.example\r\n"),
        ),
        (
            "GET",
            format!(
                "Cookie: {cookie}\r\nSec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: iframe\r\n"
            ),
        ),
        (
            "GET",
            format!(
                "Cookie: {cookie}\r\nOrigin: http://{host}:1\r\nSec-Fetch-Site: same-site\r\nSec-Fetch-Mode: cors\r\nSec-Fetch-Dest: empty\r\n"
            ),
        ),
        ("GET", String::new()),
    ] {
        let answer = request_with_method(&socket, &authority, method, "/game/data", &headers).await;
        assert!(answer.starts_with("HTTP/1.1 403"));
    }
    let preflight = request_with_method(
        &socket,
        &authority,
        "OPTIONS",
        "/game/data",
        &format!("{cors}Access-Control-Request-Method: GET\r\n"),
    )
    .await;
    assert!(preflight.starts_with("HTTP/1.1 200"));
    assert!(preflight.contains("access-control-allow-origin: *\r\n"));
    let denied = request_at(
        &socket,
        &authority,
        "/no-frame",
        &format!("Cookie: {cookie}\r\n"),
    )
    .await;
    assert!(denied.contains("frame-ancestors 'none'"));
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests[1].contains("origin: null\r\n"));
    assert!(requests.iter().all(|request| !request.contains(host)));
}

#[tokio::test]
async fn native_recording_keeps_only_its_own_static_preview_open() {
    let manager = Arc::new(Previews::default());
    let clock = Arc::new(FakeClock(Mutex::new(Instant::now())));
    let fake = Arc::new(Fake::default());
    let open = || {
        manager.open(
            GateKind::SandboxedFrames,
            on(Arc::new(fake.clone()), CancellationToken::new()),
            Arc::new(AtomicBool::new(true)),
            clock.clone(),
            Arc::new(Seen::default()),
        )
    };
    let recording = open().await.unwrap();
    let idle = open().await.unwrap();
    let deadline = Duration::from_millis(PREVIEW_IDLE_TIMEOUT_MS.into());
    *clock.0.lock().unwrap() += deadline / 2;
    manager.interacted(&recording);
    *clock.0.lock().unwrap() += deadline / 2;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(manager.url(&recording).is_ok());
    assert!(manager.url(&idle).is_err());
    manager.interacted(&idle);
    *clock.0.lock().unwrap() += deadline / 2;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(manager.url(&recording).is_err());
}

#[tokio::test]
async fn background_idle_deadline_closes_origin_and_reports_reason() {
    let manager = Arc::new(Previews::default());
    let fake = Arc::new(Fake::default());
    let clock = Arc::new(FakeClock(Mutex::new(Instant::now())));
    let seen = Arc::new(Seen::default());
    let id = manager
        .open(
            GateKind::CookieOnly,
            on(Arc::new(fake), CancellationToken::new()),
            Arc::new(AtomicBool::new(false)),
            clock.clone(),
            seen.clone(),
        )
        .await
        .unwrap();
    tokio::task::yield_now().await;
    *clock.0.lock().unwrap() += Duration::from_millis(PREVIEW_IDLE_TIMEOUT_MS as u64 + 1);
    tokio::time::timeout(Duration::from_secs(3), async {
        while manager.url(&id).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        seen.0
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PreviewState::Closed { reason } if reason == "idle_timeout"))
    );
}

/// The preview's address, and the cookie its bootstrap link sets.
async fn bootstrap(manager: &Previews, id: &str) -> (String, String) {
    let url = url::Url::parse(&manager.url(id).unwrap()).unwrap();
    let authority = format!("127.0.0.1:{}", url.port().unwrap());
    let answer = request(&authority, url.path(), "").await;
    let cookie = answer
        .lines()
        .find_map(|s| s.strip_prefix("set-cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (authority, cookie)
}
/// A WebSocket through the preview to the fake's echo, checked end to end.
async fn websocket(authority: &str, cookie: &str) -> BufReader<TcpStream> {
    let mut stream = BufReader::new(TcpStream::connect(authority).await.unwrap());
    stream.write_all(format!("GET /socket HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").as_bytes()).await.unwrap();
    let mut status = String::new();
    stream.read_line(&mut status).await.unwrap();
    assert!(status.starts_with("HTTP/1.1 101"), "{status}");
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
    }
    stream.write_all(b"ping").await.unwrap();
    let mut echo = [0; 4];
    stream.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping");
    stream
}
/// Whether the preview answers a request on a new connection.
async fn answered(authority: &str, cookie: &str) -> bool {
    let mut stream = TcpStream::connect(authority).await.unwrap();
    let _ = stream
        .write_all(
            format!("GET / HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await;
    let mut answer = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut answer)).await;
    answer.starts_with("HTTP/1.1 200")
}
#[tokio::test]
async fn websocket_relays_count_against_the_connection_limit() {
    let manager = Arc::new(Previews::default());
    let id = manager
        .open(
            GateKind::CookieOnly,
            on(
                Arc::new(Arc::new(Fake::default())),
                CancellationToken::new(),
            ),
            Arc::new(AtomicBool::new(true)),
            Arc::new(ports::SystemClock),
            Arc::new(Seen::default()),
        )
        .await
        .unwrap();
    let (authority, cookie) = bootstrap(&manager, &id).await;
    let mut sockets = Vec::new();
    for _ in 0..LIMIT {
        sockets.push(websocket(&authority, &cookie).await);
    }
    // Every connection the preview allows is an open relay.
    assert!(!answered(&authority, &cookie).await);
    // Closing one lets another connection in.
    drop(sockets.pop());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !answered(&authority, &cookie).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

/// Streams a response to a GET one chunk at a time, as the test lets each
/// go, and counts the bytes of a POST's body as they arrive.
struct Streaming {
    chunks: tokio::sync::Semaphore,
    received: std::sync::atomic::AtomicUsize,
}
impl Default for Streaming {
    fn default() -> Self {
        Self {
            chunks: tokio::sync::Semaphore::new(0),
            received: Default::default(),
        }
    }
}
#[async_trait]
impl Connector for Arc<Streaming> {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)> {
        let (client, peer) = tokio::io::duplex(MAX_PREVIEW_CHUNK);
        let fake = self.clone();
        tokio::spawn(async move {
            let (reader, mut writer) = tokio::io::split(peer);
            let mut reader = BufReader::new(reader);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            if head.starts_with("POST") {
                let mut bytes = [0; 64];
                while let Ok(count @ 1..) = reader.read(&mut bytes).await {
                    fake.received.fetch_add(count, Ordering::SeqCst);
                }
                return;
            }
            let _ = writer
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await;
            while let Ok(permit) = fake.chunks.acquire().await {
                permit.forget();
                if writer.write_all(b"1\r\nx\r\n").await.is_err() {
                    return;
                }
            }
        });
        Ok((client, "127.0.0.1:5173".into(), Cut::default()))
    }
}
#[tokio::test]
async fn bytes_streaming_either_way_keep_a_preview_open() {
    let manager = Arc::new(Previews::default());
    let fake = Arc::new(Streaming::default());
    let clock = Arc::new(FakeClock(Mutex::new(Instant::now())));
    let seen = Arc::new(Seen::default());
    let id = manager
        .open(
            GateKind::CookieOnly,
            on(Arc::new(fake.clone()), CancellationToken::new()),
            Arc::new(AtomicBool::new(true)),
            clock.clone(),
            seen.clone(),
        )
        .await
        .unwrap();
    let (authority, cookie) = bootstrap(&manager, &id).await;
    let most = Duration::from_millis(u64::from(PREVIEW_IDLE_TIMEOUT_MS) * 3 / 4);
    let advance = |by: Duration| *clock.0.lock().unwrap() += by;
    // The idle deadline is checked each second.
    let still_open = || async {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(manager.url(&id).is_ok());
    };

    // A long download: each chunk comes most of the idle time after the last.
    let mut download = BufReader::new(TcpStream::connect(&authority).await.unwrap());
    download
        .write_all(
            format!("GET /events HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    loop {
        let mut line = String::new();
        download.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
    }
    for _ in 0..2 {
        advance(most);
        fake.chunks.add_permits(1);
        let mut chunk = String::new();
        download.read_line(&mut chunk).await.unwrap();
        download.read_line(&mut chunk).await.unwrap();
        assert_eq!(chunk, "1\r\nx\r\n");
        still_open().await;
    }

    // A long upload, the same way.
    let mut upload = TcpStream::connect(&authority).await.unwrap();
    upload
        .write_all(
            format!("POST /upload HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\nTransfer-Encoding: chunked\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    for _ in 0..2 {
        advance(most);
        let before = fake.received.load(Ordering::SeqCst);
        upload.write_all(b"1\r\ny\r\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while fake.received.load(Ordering::SeqCst) == before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        still_open().await;
    }

    // With nothing moving, the preview still closes when idle.
    advance(most * 2);
    tokio::time::timeout(Duration::from_secs(3), async {
        while manager.url(&id).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        seen.0
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PreviewState::Closed { reason } if reason == "idle_timeout"))
    );
}

// The companion reports the socket it reached, and the phone sends that as
// the Host header. Any loopback socket is accepted, including IPv4 loopback
// written as IPv6, which the companion and the app both treat as loopback;
// nothing else is.
#[test]
fn the_computer_may_report_a_loopback_socket_and_nothing_else() {
    for address in [
        "127.0.0.1:3000",
        "127.8.9.10:1",
        "[::1]:5173",
        "[::ffff:127.0.0.1]:3000",
    ] {
        assert!(loopback_socket(address).is_ok(), "{address}");
    }
    for address in [
        "10.0.0.1:3000",
        "[::ffff:10.0.0.1]:3000",
        "[::2]:3000",
        "localhost:3000",
        "127.0.0.1",
        "127.0.0.1:3000\r\nX-Other: 1",
    ] {
        assert!(loopback_socket(address).is_err(), "{address}");
    }
}

/// Answers with a file whose end only the connection closing marks, and says
/// whether the server closed it or something on the way did.
struct OpenEnded {
    cut: bool,
}
#[async_trait]
impl Connector for OpenEnded {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)> {
        let (client, mut peer) = tokio::io::duplex(MAX_PREVIEW_CHUNK);
        let cut = Cut::default();
        let (ended, was_cut) = (cut.clone(), self.cut);
        tokio::spawn(async move {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                match peer.read_u8().await {
                    Ok(byte) => head.push(byte),
                    Err(_) => return,
                }
            }
            let _ = peer.write_all(b"HTTP/1.0 200 OK\r\n\r\nhello").await;
            ended.store(was_cut, Ordering::SeqCst);
        });
        Ok((client, "127.0.0.1:5173".into(), cut))
    }
}
#[tokio::test]
async fn an_answer_cut_short_never_reads_as_whole() {
    for cut in [false, true] {
        let manager = Arc::new(Previews::default());
        let id = manager
            .open(
                GateKind::CookieOnly,
                on(Arc::new(OpenEnded { cut }), CancellationToken::new()),
                Arc::new(AtomicBool::new(true)),
                Arc::new(ports::SystemClock),
                Arc::new(Seen::default()),
            )
            .await
            .unwrap();
        let (authority, cookie) = bootstrap(&manager, &id).await;
        let mut stream = TcpStream::connect(&authority).await.unwrap();
        stream
            .write_all(
                format!("GET /file HTTP/1.1\r\nHost: {authority}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(
            answer
                .to_ascii_lowercase()
                .contains("transfer-encoding: chunked"),
            "{answer}"
        );
        // The empty chunk is what tells the phone it has all of it.
        assert_eq!(
            answer.ends_with("5\r\nhello\r\n0\r\n\r\n"),
            !cut,
            "{answer}"
        );
    }
}
#[test]
fn only_the_servers_own_close_leaves_nothing_out() {
    let closed = |error, reason| {
        serde_json::to_string(&PreviewServerFrame::Closed { error, reason }).unwrap()
    };
    assert!(server_closed(&closed(
        None,
        Some(PreviewCloseReason::ServerClosed)
    )));
    assert!(!server_closed(&closed(
        None,
        Some(PreviewCloseReason::ControlLost)
    )));
    // A computer from before reasons were given.
    assert!(server_closed(&closed(None, None)));
    let lost = protocol::ProtocolError::new(protocol::ErrorCode::TemporarilyUnavailable, "gone");
    assert!(!server_closed(&closed(Some(lost), None)));
    assert!(!server_closed("{}"));
}

/// Opens a stream, or fails as the computer or the network would.
#[derive(Default)]
struct Says {
    error: Mutex<Option<Error>>,
    opened: std::sync::atomic::AtomicUsize,
}
impl Says {
    fn code(&self, code: protocol::ErrorCode) {
        *self.error.lock().unwrap() = Some(Error::Remote(protocol::ProtocolError::new(
            code,
            "Why it was refused",
        )));
    }
}
#[async_trait]
impl Connector for Arc<Says> {
    async fn open(&self) -> Result<(DuplexStream, String, Cut)> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        match &*self.error.lock().unwrap() {
            None => Ok((
                tokio::io::duplex(64).0,
                "127.0.0.1:5173".into(),
                Cut::default(),
            )),
            Some(Error::Remote(error)) => Err(Error::Remote(error.clone())),
            Some(_) => Err(Error::Unreachable),
        }
    }
}
/// A preview following `phone`, without its page.
struct Followed {
    phone: Arc<Phone>,
    seen: Arc<Seen>,
    streams: watch::Receiver<Option<Live>>,
    over: tokio::task::JoinHandle<String>,
}
impl Followed {
    fn new(connector: &Arc<Says>, control: &CancellationToken) -> Self {
        let phone = on(Arc::new(connector.clone()), control.clone());
        phone.kept.store(true, Ordering::SeqCst);
        let seen = Arc::new(Seen::default());
        let (live, streams) = watch::channel(phone.now.lock().unwrap().clone());
        let over = tokio::spawn(follow::follow(
            "a".into(),
            phone.clone(),
            live,
            "127.0.0.1:5173".into(),
            seen.clone(),
        ));
        Self {
            phone,
            seen,
            streams,
            over,
        }
    }
    fn states(&self) -> Vec<PreviewState> {
        self.seen.0.lock().unwrap().clone()
    }
}
fn open_state() -> PreviewState {
    PreviewState::Open {
        connected_address: "127.0.0.1:5173".into(),
    }
}
const MOMENT: Duration = Duration::from_secs(6);

// Munchies closed under the person playing it when the phone changed
// networks for a few seconds.
#[tokio::test]
async fn a_page_stays_open_while_the_phone_finds_the_computer_again() {
    let manager = Arc::new(Previews::default());
    let (first, second) = (Arc::new(Fake::default()), Arc::new(Fake::default()));
    let lost = CancellationToken::new();
    let phone = on(Arc::new(first.clone()), lost.clone());
    phone.kept.store(true, Ordering::SeqCst);
    let seen = Arc::new(Seen::default());
    let id = manager
        .open(
            GateKind::CookieOnly,
            phone.clone(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(ports::SystemClock),
            seen.clone(),
        )
        .await
        .unwrap();
    let (authority, cookie) = bootstrap(&manager, &id).await;

    lost.cancel();
    let cookie = format!("Cookie: {cookie}\r\n");
    let waiting = tokio::spawn({
        let (authority, cookie) = (authority.clone(), cookie.clone());
        async move { request(&authority, "/next.js", &cookie).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    assert!(manager.url(&id).is_ok());

    *phone.now.lock().unwrap() = Some(Live {
        connector: Arc::new(second.clone()),
        control: CancellationToken::new(),
    });
    // Asked once, through the new connection.
    assert!(waiting.await.unwrap().ends_with("hello"));
    let asked = |fake: &Arc<Fake>| {
        (fake.requests.lock().unwrap().iter())
            .filter(|text| text.starts_with("GET /next.js "))
            .count()
    };
    assert_eq!((asked(&first), asked(&second)), (0, 1));
    assert!(request(&authority, "/", &cookie).await.ends_with("hello"));
    let states = seen.0.lock().unwrap().clone();
    assert!(
        matches!(
            states.as_slice(),
            [
                PreviewState::Open { .. },
                PreviewState::Reconnecting,
                PreviewState::Open { .. }
            ]
        ),
        "{states:?}"
    );
    manager.close(&id);
}

#[tokio::test(start_paused = true)]
async fn a_page_outlives_its_own_server_and_a_full_computer() {
    let computer = Arc::new(Says::default());
    let page = Followed::new(&computer, &CancellationToken::new());
    tokio::time::sleep(MOMENT).await;
    assert_eq!(page.states(), []);
    // The server an agent started stops with the agent.
    computer.code(protocol::ErrorCode::TemporarilyUnavailable);
    tokio::time::sleep(MOMENT).await;
    assert_eq!(page.states(), [PreviewState::ServerStopped]);
    // The page's own requests hear so at once.
    let asked = tokio::time::Instant::now();
    assert!(follow::open_stream(page.streams.clone()).await.is_err());
    assert_eq!(asked.elapsed(), Duration::ZERO);
    *computer.error.lock().unwrap() = None;
    tokio::time::sleep(MOMENT).await;
    assert_eq!(page.states(), [PreviewState::ServerStopped, open_state()]);
    // The page's own requests are all the computer allows at once.
    computer.code(protocol::ErrorCode::LimitExceeded);
    tokio::time::sleep(MOMENT * 3).await;
    assert_eq!(page.states().len(), 2);
    assert!(!page.over.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_long_break_keeps_the_page_and_fails_its_requests() {
    let computer = Arc::new(Says::default());
    let control = CancellationToken::new();
    let page = Followed::new(&computer, &control);
    *computer.error.lock().unwrap() = Some(Error::Unreachable);
    control.cancel();
    let asked = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(matches!(
        follow::open_stream(page.streams.clone()).await,
        Err(Error::Timeout)
    ));
    assert!(asked.elapsed() < Duration::from_secs(15));
    tokio::time::sleep(Duration::from_secs(120)).await;
    // Said once, however often it is tried.
    assert_eq!(page.states(), [PreviewState::Reconnecting]);
    assert!(!page.over.is_finished());
    *computer.error.lock().unwrap() = None;
    *page.phone.now.lock().unwrap() = Some(Live {
        connector: Arc::new(computer.clone()),
        control: CancellationToken::new(),
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(page.states(), [PreviewState::Reconnecting, open_state()]);
    assert!(follow::open_stream(page.streams.clone()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_page_closes_when_the_computer_or_the_app_is_done_with_it() {
    use protocol::ErrorCode;
    for (code, reason) in [
        (ErrorCode::NotFound, "removed"),
        (ErrorCode::Unauthenticated, "device_revoked"),
        (ErrorCode::PermissionDenied, "Why it was refused"),
    ] {
        let computer = Arc::new(Says::default());
        let page = Followed::new(&computer, &CancellationToken::new());
        computer.code(code);
        let over = tokio::time::timeout(Duration::from_secs(20), page.over);
        assert_eq!(over.await.unwrap().unwrap(), reason, "{code:?}");
        // Nothing of the page's went through meanwhile.
        assert!(follow::open_stream(page.streams).await.is_err());
    }
    // A connection the computer has already let go of is refused as well,
    // until the phone has its next one.
    let (old, next) = (Arc::new(Says::default()), Arc::new(Says::default()));
    let page = Followed::new(&old, &CancellationToken::new());
    old.code(ErrorCode::PermissionDenied);
    tokio::time::sleep(MOMENT).await;
    *page.phone.now.lock().unwrap() = Some(Live {
        connector: Arc::new(next.clone()),
        control: CancellationToken::new(),
    });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(page.states(), [PreviewState::Reconnecting, open_state()]);
    assert!(!page.over.is_finished());
    // The person removed the computer, or the app's screen started again.
    page.phone.kept.store(false, Ordering::SeqCst);
    let now = page.phone.now.lock().unwrap().take().unwrap();
    now.control.cancel();
    let over = tokio::time::timeout(Duration::from_secs(2), page.over);
    assert_eq!(over.await.unwrap().unwrap(), "lost_connection");
}
