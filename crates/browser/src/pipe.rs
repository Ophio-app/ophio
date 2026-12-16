// SPDX-License-Identifier: Apache-2.0
#[cfg(windows)]
use platform_windows::a11y::browser_pipe as windows_pipe;
use serde_json::{Value, json};
#[cfg(unix)]
use std::process::Stdio;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
#[cfg(unix)]
use tokio::process::{Child, Command};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{Mutex as AsyncMutex, mpsc, oneshot},
};
use voice_control::Error;
#[cfg(windows)]
type Child = windows_pipe::Process;
/// The calls waiting for the browser's answer; none once it has stopped
/// answering.
type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>>>;
type Events = Arc<Mutex<Follower>>;
/// Who follows the browser's events, and whether there will be any more.
#[derive(Default)]
struct Follower {
    sender: Option<mpsc::UnboundedSender<Value>>,
    ended: bool,
}
/// How long one call waits for the browser's answer.
const CALL_WAIT: Duration = Duration::from_secs(3);
/// Capturing waits for the renderer/compositor and PNG encoding, not just
/// the browser process. Give that work the same budget as loading a page:
/// a busy renderer can still return a valid picture after three seconds.
/// Other calls keep their short deadline; a capture is never retried.
const SCREENSHOT_WAIT: Duration = Duration::from_secs(15);
/// The largest message the browser may send that is read whole.
const FRAME_LIMIT: usize = 8 * 1024 * 1024;
/// How much of the end of a larger message is kept, to find its session.
const OVERSIZED_TAIL: usize = 1024;

/// What can be told of a message too large to read whole, from its start
/// and its end. The browser writes a reply's `id`, and an event's `method`
/// and the first of its parameters, before anything a page controls, and
/// adds the session last.
#[derive(Debug, PartialEq)]
enum Oversized {
    /// The reply to this call.
    Reply(u64),
    /// An event with a `requestId` as its first parameter, passed on with
    /// only that and its session, so whoever follows it can still answer
    /// it: a paused request is refused, rather than left waiting forever.
    Event(Value),
}

impl Oversized {
    fn of(start: &[u8], end: &[u8]) -> Option<Self> {
        if let Some(rest) = start.strip_prefix(br#"{"id":"#) {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if !matches!(rest.get(digits), Some(b',' | b'}')) {
                return None;
            }
            return std::str::from_utf8(&rest[..digits])
                .ok()?
                .parse()
                .ok()
                .map(Self::Reply);
        }
        let rest = start.strip_prefix(br#"{"method":""#)?;
        let (method, rest) = plain_string(rest)?;
        let rest = rest.strip_prefix(br#","params":{"requestId":""#)?;
        let (request, _) = plain_string(rest)?;
        let mut event = json!({"method": method, "params": {"requestId": request}});
        if let Some(at) = end
            .windows(br#","sessionId":""#.len())
            .rposition(|w| w == br#","sessionId":""#)
            && let Some((session, rest)) = plain_string(&end[at + br#","sessionId":""#.len()..])
            && rest == b"}"
        {
            event["sessionId"] = json!(session);
        }
        Some(Self::Event(event))
    }
}

/// A JSON string's text up to its closing quote, and what follows the
/// quote, when it needs no unescaping.
fn plain_string(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let close = bytes.iter().position(|b| *b == b'"')?;
    let text = std::str::from_utf8(&bytes[..close]).ok()?;
    if text.contains('\\') || text.chars().any(char::is_control) {
        return None;
    }
    Some((text, &bytes[close + 1..]))
}

pub struct Pipe {
    input: mpsc::Sender<Vec<u8>>,
    pending: Pending,
    events: Events,
    next: AtomicU64,
    child: AsyncMutex<Child>,
    closed: Arc<AtomicBool>,
}
impl std::fmt::Debug for Pipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CdpPipe")
    }
}
impl Pipe {
    pub async fn launch(
        executable: &Path,
        profile: &Path,
        headless: bool,
        keep: bool,
        extra: &[&str],
    ) -> Result<Arc<Self>, Error> {
        let mut arguments: Vec<std::ffi::OsString> = [
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-default-apps",
            "--disable-extensions",
            "--metrics-recording-only",
            "--disable-features=MediaRouter",
            "--password-store=basic",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let mut profile_arg = std::ffi::OsString::from("--user-data-dir=");
        profile_arg.push(profile);
        arguments.push(profile_arg);
        if headless {
            arguments.extend(
                ["--headless=new", "--disable-gpu", "--window-size=1000,700"].map(Into::into),
            );
        }
        arguments.extend(extra.iter().map(Into::into));
        #[cfg(test)]
        if headless {
            arguments.push("--no-sandbox".into());
        }
        arguments.push("about:blank".into());
        #[cfg(unix)]
        let (input, output, child) = {
            let mut command = Command::new("/bin/sh");
            // Fixed shell syntax; executable and every argument are separate argv items.
            command
                .arg("-c")
                .arg("exec \"$@\" 3<&0 4>&1")
                .arg("browser-pipe")
                .arg(executable)
                .args(arguments)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(false);
            if headless {
                command
                    .env_remove("DISPLAY")
                    .env_remove("WAYLAND_DISPLAY")
                    .env_remove("DBUS_SESSION_BUS_ADDRESS");
            }
            // It starts while nothing private is being made, as other starts
            // do. It runs as long as the browser, so a pipe it kept from
            // another start would never close: a keychain read waiting for
            // `security` to finish would wait for the browser to end.
            let mut child = containment::inherit::tokio_spawn(&mut command)
                .map_err(|_| Error::Unavailable("The separate browser could not start".into()))?;
            (
                child.stdin.take().ok_or(Error::Stopped)?,
                child.stdout.take().ok_or(Error::Stopped)?,
                child,
            )
        };
        #[cfg(windows)]
        let (input, output, child) = windows_pipe::launch(executable, &arguments)?;
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let events: Events = Arc::default();
        let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(16);
        tokio::spawn(async move {
            let mut input = input;
            while let Some(bytes) = receiver.recv().await {
                if input.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        });
        let pipe = Arc::new(Self {
            input: sender,
            pending: pending.clone(),
            events: events.clone(),
            next: AtomicU64::new(1),
            child: AsyncMutex::new(child),
            closed: Arc::default(),
        });
        let profile = PathBuf::from(profile);
        let closed = Arc::downgrade(&pipe.closed);
        tokio::spawn(async move {
            let mut reader = BufReader::new(output);
            let mut frame = Vec::new();
            let mut tail = Vec::new();
            loop {
                frame.clear();
                tail.clear();
                // A peer cannot make the pipe reader allocate an unbounded
                // message. One too large is read to its end and passed over,
                // keeping only its start and its end, so the browser stays
                // usable: a page can make one, such as by uploading more
                // than the limit, and ending the pipe for it would leave the
                // browser running with nobody able to use or close it.
                let result = async {
                    let mut oversized = false;
                    loop {
                        let available = reader.fill_buf().await?;
                        if available.is_empty() {
                            return Ok::<_, std::io::Error>(None);
                        }
                        let n = available
                            .iter()
                            .position(|b| *b == 0)
                            .map(|n| n + 1)
                            .unwrap_or(available.len());
                        let ends = available[n - 1] == 0;
                        if oversized || frame.len() + n > FRAME_LIMIT {
                            oversized = true;
                            tail.extend_from_slice(&available[..n]);
                            if tail.len() > OVERSIZED_TAIL {
                                tail.drain(..tail.len() - OVERSIZED_TAIL);
                            }
                        } else {
                            frame.extend_from_slice(&available[..n]);
                        }
                        reader.consume(n);
                        if ends {
                            return Ok(Some(oversized));
                        }
                    }
                }
                .await;
                let oversized = match result {
                    Ok(Some(oversized)) => oversized,
                    Ok(None) | Err(_) => break,
                };
                let value = if oversized {
                    tail.pop();
                    match Oversized::of(&frame, &tail) {
                        // Its caller learns at once rather than waiting out
                        // its time.
                        Some(Oversized::Reply(id)) => {
                            if let Ok(mut waiters) = pending.lock()
                                && let Some(tx) = waiters.as_mut().and_then(|w| w.remove(&id))
                            {
                                let _ = tx.send(Err(Error::Unavailable(
                                    "The browser's answer was too large to read".into(),
                                )));
                            }
                            continue;
                        }
                        Some(Oversized::Event(value)) => value,
                        None => continue,
                    }
                } else {
                    frame.pop();
                    let Ok(value) = serde_json::from_slice::<Value>(&frame) else {
                        continue;
                    };
                    value
                };
                if value.get("id").is_none() {
                    // Events go to whoever follows them; nobody may, and then
                    // they are dropped.
                    if let Ok(events) = events.lock()
                        && let Some(sender) = &events.sender
                    {
                        let _ = sender.send(value);
                    }
                    continue;
                }
                if let Some(id) = value["id"].as_u64()
                    && let Ok(mut waiters) = pending.lock()
                    && let Some(tx) = waiters.as_mut().and_then(|w| w.remove(&id))
                {
                    let _ = tx.send(if value.get("error").is_some() {
                        #[cfg(test)]
                        eprintln!(
                            "browser CDP error {}: {}",
                            value["error"]["code"], value["error"]["message"]
                        );
                        Err(Error::Unavailable(
                            "The browser refused the operation".into(),
                        ))
                    } else {
                        Ok(value["result"].clone())
                    });
                }
            }
            // A call made from now on fails at once, rather than waiting
            // out its time for an answer nothing will read.
            if let Ok(mut waiters) = pending.lock() {
                for (_, tx) in waiters.take().into_iter().flatten() {
                    let _ = tx.send(Err(Error::OutcomeUnknown));
                }
            }
            // Followers learn the browser is gone when their stream ends.
            if let Ok(mut events) = events.lock() {
                events.sender = None;
                events.ended = true;
            }
            // The pipe closes when the browser exits, though its helpers may
            // still be finishing. A profile that isn't kept goes once nothing
            // uses it.
            crate::profile::close_when_unused(profile, keep, closed).await;
        });
        Ok(pipe)
    }
    /// Whether the browser has exited and none of its processes remain.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    /// The browser's events from now on, such as paused requests and new
    /// tabs. There is one follower; a new one replaces the last.
    pub fn events(&self) -> mpsc::UnboundedReceiver<Value> {
        let (sender, receiver) = mpsc::unbounded_channel();
        // Once the browser is gone, the stream ends at once.
        if let Ok(mut events) = self.events.lock()
            && !events.ended
        {
            events.sender = Some(sender);
        }
        receiver
    }
    pub async fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let wait = if method == "Page.captureScreenshot" {
            SCREENSHOT_WAIT
        } else {
            CALL_WAIT
        };
        self.call_within(session, method, params, wait).await
    }
    /// [`Self::call`], for operations that can take longer than a moment,
    /// such as opening an address.
    pub async fn call_within(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, Error> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_mut()
            .ok_or(Error::OutcomeUnknown)?
            .insert(id, tx);
        struct Remove<'a>(&'a Pending, u64);
        impl Drop for Remove<'_> {
            fn drop(&mut self) {
                if let Ok(mut p) = self.0.lock()
                    && let Some(p) = p.as_mut()
                {
                    p.remove(&self.1);
                }
            }
        }
        let _remove = Remove(&self.pending, id);
        let mut value = json!({"id":id,"method":method,"params":params});
        if let Some(s) = session {
            value["sessionId"] = json!(s);
        }
        let mut bytes = serde_json::to_vec(&value).map_err(|_| Error::Stopped)?;
        bytes.push(0);
        #[cfg(test)]
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(wait, async {
            // A cancelled caller must not leave half a JSON frame in the private pipe.
            self.input
                .send(bytes)
                .await
                .map_err(|_| Error::OutcomeUnknown)?;
            rx.await.map_err(|_| Error::OutcomeUnknown)?
        })
        .await
        .map_err(|_| Error::OutcomeUnknown)
        .and_then(|result| result);
        // Test failures must identify the operation, without logging its
        // arguments (which may contain a password or other page content).
        // How long it took tells a wait that ran out from a browser that went.
        #[cfg(test)]
        if let Err(error) = &result {
            eprintln!(
                "browser CDP {method} failed after {} ms: {error:?}",
                started.elapsed().as_millis()
            );
        }
        result
    }
    pub async fn close_for_test(&self) {
        self.close().await;
    }
    /// Closes the browser and waits for its process to exit.
    pub async fn close(&self) {
        let _ = self.call(None, "Browser.close", json!({})).await;
        #[cfg(windows)]
        self.child.lock().await.finish().await;
        #[cfg(unix)]
        {
            let mut child = self.child.lock().await;
            if tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    /// The browser's shell starts only while nothing private is being made,
    /// so it keeps none of the pipes another start is making.
    #[tokio::test]
    async fn the_browser_starts_only_between_private_steps() {
        let dir = tempfile::tempdir().unwrap();
        let browser = dir.path().join("browser");
        std::fs::write(&browser, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ended = Arc::new(AtomicBool::new(false));
        let (inside, is_inside) = mpsc::channel();
        let step = {
            let ended = ended.clone();
            thread::spawn(move || {
                containment::inherit::private(|| {
                    inside.send(()).unwrap();
                    thread::sleep(Duration::from_millis(300));
                    ended.store(true, Ordering::SeqCst);
                })
            })
        };
        is_inside.recv().unwrap();
        let launched = super::Pipe::launch(&browser, dir.path(), false, true, &[]).await;
        let started_after = ended.load(Ordering::SeqCst);
        step.join().unwrap();
        let pipe = launched.unwrap();
        pipe.child.lock().await.wait().await.unwrap();
        assert!(started_after, "the browser started during a private step");
    }
}

#[cfg(test)]
mod tests {
    use super::Oversized;
    use serde_json::json;

    /// A call to a browser that has gone fails at once. The first one after
    /// it went used to wait out its whole time, up to the limit for loading
    /// a page, for an answer nothing would read.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_call_after_the_browser_has_gone_fails_at_once() {
        use std::{os::unix::fs::PermissionsExt, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let browser = dir.path().join("browser");
        std::fs::write(&browser, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pipe = super::Pipe::launch(&browser, dir.path(), true, true, &[])
            .await
            .unwrap();
        // The event stream ends once the pipe has.
        let mut events = pipe.events();
        tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap();
        let call = pipe.call_within(
            None,
            "Browser.getVersion",
            json!({}),
            Duration::from_secs(60),
        );
        let outcome = tokio::time::timeout(Duration::from_secs(10), call).await;
        assert!(matches!(
            outcome.expect("the call waited for a browser that has gone"),
            Err(voice_control::Error::OutcomeUnknown)
        ));
    }

    #[test]
    fn an_oversized_reply_is_told_by_its_id() {
        assert_eq!(
            Oversized::of(br#"{"id":42,"result":{"value":"xxxx"#, br#"xxx"}}"#),
            Some(Oversized::Reply(42))
        );
        assert_eq!(Oversized::of(br#"{"id":4x,"#, b""), None);
        assert_eq!(Oversized::of(br#"{"id":"#, b""), None);
    }

    #[test]
    fn an_oversized_paused_request_keeps_its_id_and_session() {
        let start = br#"{"method":"Fetch.requestPaused","params":{"requestId":"interception-job-7.0","request":{"url":"https://site.test/","postData":"xxxx"#;
        assert_eq!(
            Oversized::of(
                start,
                br#"xxxx"},"resourceType":"Fetch"},"sessionId":"AB12"}"#
            ),
            Some(Oversized::Event(json!({
                "method": "Fetch.requestPaused",
                "params": {"requestId": "interception-job-7.0"},
                "sessionId": "AB12",
            })))
        );
        // A page's text that looks like a session is not the session.
        assert_eq!(
            Oversized::of(start, br#"x,\"sessionId\":\"AB12\"}"#),
            Some(Oversized::Event(json!({
                "method": "Fetch.requestPaused",
                "params": {"requestId": "interception-job-7.0"},
            })))
        );
    }

    #[test]
    fn other_oversized_messages_are_passed_over() {
        assert_eq!(
            Oversized::of(
                br#"{"method":"Target.targetInfoChanged","params":{"targetInfo":{"url":"xx"#,
                br#"xx"}},"sessionId":"AB12"}"#
            ),
            None
        );
        assert_eq!(
            Oversized::of(
                br#"{"method":"Fetch.requestPaused","params":{"requestId":"a\"b","#,
                b"}"
            ),
            None
        );
        assert_eq!(Oversized::of(b"garbage", b"}"), None);
    }
}
