// SPDX-License-Identifier: Apache-2.0
//! Bounded, independently authenticated links. No frame survives a reconnect.
use crate::{
    backoff::{self, Backoff},
    device::Audio,
    error::{Error, Result},
    keys::KeyVault,
    network::{self, Connected, Socket},
    opening::{Opening, Slot},
    probe::{self, Attempt, Probe, Turn},
    profiles::Record,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{FutureExt, SinkExt, StreamExt};
use protocol::{
    ServerFrame,
    auth::{Authenticated, Challenge, ConnectionKind},
    media::SpeechClientFrame,
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify, mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinkState {
    Idle,
    Parked,
    Connecting {
        attempt: u32,
    },
    Authenticating,
    Offline {
        since: i64,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<protocol::ErrorCode>,
        #[serde(rename = "retryAt")]
        retry_at: Option<i64>,
        /// No address presented the pinned certificate: another device
        /// answered at the computer's address. The link keeps trying, since
        /// the computer may answer again once the phone is back on its network.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        mismatch: bool,
        /// The computer is reached over Tailscale and this phone is not on it,
        /// so the page can say so where it would only say offline.
        #[serde(rename = "noTailscale", skip_serializing_if = "std::ops::Not::not")]
        no_tailscale: bool,
    },
    Failed {
        reason: &'static str,
        detail: String,
    },
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinkEvent {
    State {
        state: LinkState,
    },
    Authenticated {
        challenge: Challenge,
        auth: Box<Authenticated>,
        /// The page's opening that was sent, whose answers follow.
        #[serde(skip_serializing_if = "Option::is_none")]
        opened: Option<u32>,
    },
    Text {
        text: String,
    },
    Level {
        rms: f64,
    },
    /// The phone's microphone started: a speech session's times count from
    /// here, not from the tap that asked for it.
    Capturing,
}
pub trait Events: Send + Sync {
    fn event(&self, event: LinkEvent) -> Result<()>;
    fn binary(&self, bytes: Vec<u8>) -> Result<()>;
}
/// Counts what a link hands the page, a failed handover too: the page's
/// channel numbered that message all the same, and holds back every later
/// one until it arrives. See [`Links::sent`].
struct Counted {
    events: Arc<dyn Events>,
    sent: Arc<AtomicU64>,
}
impl Events for Counted {
    fn event(&self, event: LinkEvent) -> Result<()> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        self.events.event(event)
    }
    fn binary(&self, bytes: Vec<u8>) -> Result<()> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        self.events.binary(bytes)
    }
}
struct Outgoing {
    #[cfg(ophio_personal_signing)]
    batch: bool,
    generation: u64,
    message: Message,
    reply: oneshot::Sender<bool>,
}
struct Handle {
    id: u32,
    /// The page that opened it: see [`Links::page`].
    page: u64,
    kind: ConnectionKind,
    record: Record,
    generation: AtomicU64,
    /// It failed for good, as when the computer removed this phone. Only the
    /// person asking tries again.
    failed: AtomicBool,
    start: AtomicBool,
    wake: Notify,
    /// The page asked to try again: ends a wait before the next attempt,
    /// or restarts a link that failed, as [`backoff::Asks`] allows.
    retry: Notify,
    /// The strongest request to try again since the link last looked.
    asked: std::sync::Mutex<Option<backoff::Ask>>,
    /// The app or its network came back: ends a wait between attempts, and
    /// has a live session prove it still is one.
    check: Notify,
    opening: std::sync::Mutex<Slot>,
    reset: Notify,
    stop: CancellationToken,
    queue: mpsc::Sender<Outgoing>,
    events: Arc<dyn Events>,
    sent: Arc<AtomicU64>,
    preview_owner: std::sync::Mutex<Option<(String, CancellationToken)>>,
    parking: watch::Sender<(u32, bool)>,
}
impl Handle {
    fn check(&self) {
        if self.kind == ConnectionKind::Control && self.start.load(Ordering::SeqCst) {
            self.check.notify_one();
        }
    }
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
pub struct Links {
    handles: Mutex<BTreeMap<u32, Arc<Handle>>>,
    next: AtomicU32,
    page: AtomicU64,
    /// Held while an earlier page's links end, so whoever waits for them
    /// waits until all have.
    ending: Mutex<()>,
    vault: Arc<dyn KeyVault>,
    audio: Arc<dyn Audio>,
    clock: Arc<dyn ports::Clock>,
    pub foreground: Arc<AtomicBool>,
    background: watch::Sender<Option<Instant>>,
    pub(crate) alert_coverage: Option<watch::Receiver<crate::alerts::ParkingCoverage>>,
    /// See [`KEEP_ALIVE`].
    pub keep_alive: Duration,
}
impl Links {
    pub fn new(
        vault: Arc<dyn KeyVault>,
        audio: Arc<dyn Audio>,
        clock: Arc<dyn ports::Clock>,
    ) -> Self {
        Self {
            handles: Mutex::new(BTreeMap::new()),
            next: AtomicU32::new(1),
            page: AtomicU64::new(0),
            ending: Mutex::new(()),
            vault,
            audio,
            clock,
            foreground: Arc::new(AtomicBool::new(true)),
            background: watch::Sender::new(None),
            alert_coverage: cfg!(target_os = "android").then(crate::alerts::parking_coverage),
            keep_alive: KEEP_ALIVE,
        }
    }
    /// Opens a link for `page`, the page that asked for it. A page that has
    /// since been left gets [`Error::Closed`], even when it asked before
    /// the next began loading: nothing could reach the link. The earlier
    /// pages' links have ended before the new page's opens.
    pub async fn open(
        &self,
        page: u64,
        record: Record,
        kind: ConnectionKind,
        events: Arc<dyn Events>,
    ) -> Result<u32> {
        self.end_earlier_pages().await;
        let mut handles = self.handles.lock().await;
        if page != self.page() {
            return Err(Error::Closed);
        }
        if handles.len() >= 64
            || handles
                .values()
                .filter(|h| {
                    h.kind == kind && h.record.profile.profile_id == record.profile.profile_id
                })
                .count()
                >= links_per_computer(kind)
        {
            return Err(Error::Busy);
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if id == u32::MAX {
            return Err(Error::Busy);
        }
        let (queue, receiver) = mpsc::channel(waiting_frames(kind));
        let sent = Arc::new(AtomicU64::new(0));
        let events = Arc::new(Counted {
            events,
            sent: sent.clone(),
        });
        let handle = Arc::new(Handle {
            id,
            page,
            kind,
            record,
            generation: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            start: AtomicBool::new(kind != ConnectionKind::Control),
            wake: Notify::new(),
            retry: Notify::new(),
            asked: std::sync::Mutex::new(None),
            check: Notify::new(),
            opening: std::sync::Mutex::default(),
            reset: Notify::new(),
            stop: CancellationToken::new(),
            queue,
            events,
            sent,
            preview_owner: std::sync::Mutex::new(None),
            parking: watch::Sender::new((0, false)),
        });
        handles.insert(id, handle.clone());
        let vault = self.vault.clone();
        let audio = self.audio.clone();
        let clock = self.clock.clone();
        let foreground = self.foreground.clone();
        tauri::async_runtime::spawn(run(
            handle,
            receiver,
            vault,
            audio,
            clock,
            self.keep_alive,
            Lifecycle {
                foreground,
                background: self.background.subscribe(),
                alert_coverage: self.alert_coverage.clone(),
            },
        ));
        Ok(id)
    }
    pub async fn connect(&self, id: u32, ask: backoff::Ask) -> Result<()> {
        let handle = self
            .handles
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(Error::Closed)?;
        if !handle.start.swap(true, Ordering::SeqCst) {
            handle.wake.notify_one();
        } else if handle.kind == ConnectionKind::Control {
            if let Ok(mut asked) = handle.asked.lock() {
                *asked = (*asked).max(Some(ask));
            }
            handle.retry.notify_one();
        }
        Ok(())
    }
    /// Full background only: a dialog can pause the activity without stopping it.
    pub fn background(&self) {
        self.background.send_if_modified(|since| {
            if since.is_some() {
                return false;
            }
            *since = Some(Instant::now());
            true
        });
    }
    pub fn foreground(&self) {
        self.foreground.store(true, Ordering::SeqCst);
        self.background
            .send_if_modified(|since| since.take().is_some());
    }
    /// A newer page observation supersedes any older one still crossing IPC.
    pub async fn parkable(&self, id: u32, revision: u32, allowed: bool) -> Result<()> {
        let handles = self.handles.lock().await;
        let handle = handles.get(&id).ok_or(Error::Closed)?;
        if handle.kind != ConnectionKind::Control {
            return Err(Error::Invalid(
                "Only the page connection can pause in the background.",
            ));
        }
        handle.parking.send_if_modified(|current| {
            if revision <= current.0 {
                return false;
            }
            *current = (revision, allowed);
            true
        });
        Ok(())
    }

    /// What the next connection of control link `id` opens with, if the
    /// computer is still in the boot it was made for.
    pub async fn opening(&self, id: u32, opening: Option<Opening>) -> Result<()> {
        let handle = self
            .handles
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(Error::Closed)?;
        if handle.kind != ConnectionKind::Control {
            return Err(Error::Invalid(
                "Only the control connection opens with reads.",
            ));
        }
        handle.slot().set(opening);
        Ok(())
    }
    /// Has link `id` make sure of its connection now: see [`Handle::check`].
    pub async fn check(&self, id: u32) -> Result<()> {
        let handles = self.handles.lock().await;
        handles.get(&id).ok_or(Error::Closed)?.check();
        Ok(())
    }
    /// [`Links::check`] for every link.
    pub async fn check_all(&self) {
        for handle in self.handles.lock().await.values() {
            handle.check();
        }
    }
    /// How many messages link `id` has handed the page. A page that stays
    /// behind this lost one on the way, and with it every later one, so it
    /// opens the link again.
    pub async fn sent(&self, id: u32) -> Result<u64> {
        let handles = self.handles.lock().await;
        let handle = handles.get(&id).ok_or(Error::Closed)?;
        Ok(handle.sent.load(Ordering::SeqCst))
    }
    pub async fn send(&self, id: u32, message: Message) -> Result<bool> {
        let handle = self
            .handles
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(Error::Closed)?;
        let _kind =
            validate_outgoing(handle.kind, &message).inspect_err(|_| handle.reset.notify_one())?;
        #[cfg(ophio_personal_signing)]
        let batch = matches!(_kind, FrameKind::Batch);
        #[cfg(ophio_personal_signing)]
        if batch && (handle.kind != ConnectionKind::Control || handle.queue.capacity() < 8) {
            // Never compete with an already backed-up control connection.
            return Ok(false);
        }
        if handle.kind == ConnectionKind::Control
            && !self.foreground.load(Ordering::SeqCst)
            && let Some(handled) = covered_control(&message)
        {
            if !handled {
                handle.reset.notify_one();
            }
            return Ok(handled);
        }
        let generation = handle.generation.load(Ordering::SeqCst);
        if generation == 0 || handle.stop.is_cancelled() {
            return Ok(false);
        }
        let (reply, done) = oneshot::channel();
        if handle
            .queue
            .try_send(Outgoing {
                #[cfg(ophio_personal_signing)]
                batch,
                generation,
                message,
                reply,
            })
            .is_err()
        {
            #[cfg(ophio_personal_signing)]
            if batch {
                return Ok(false);
            }
            // The JS send interface is synchronous. Once it has observed a
            // refused asynchronous write, reset the transport so its offline
            // state is followed by an honest new authentication, never a
            // permanently stranded native-online/JS-offline split.
            handle.reset.notify_one();
            return Ok(false);
        }
        Ok(done.await.unwrap_or(false))
    }
    pub async fn close(&self, id: u32) {
        let handle = self.handles.lock().await.remove(&id);
        if let Some(handle) = handle {
            handle.generation.store(0, Ordering::SeqCst);
            handle.stop.cancel();
            end_previews(&handle);
            if handle.kind == ConnectionKind::Speech {
                let _ = self.audio.stop(id, false).await;
            }
        }
    }
    pub async fn forget(&self, profile: &str) {
        let ids: Vec<_> = self
            .handles
            .lock()
            .await
            .values()
            .filter(|h| h.record.profile.profile_id == profile)
            .map(|h| h.id)
            .collect();
        for id in ids {
            self.close(id).await;
        }
    }
    /// The page loaded now. A page asks once, and opens its links with it.
    pub fn page(&self) -> u64 {
        self.page.load(Ordering::SeqCst)
    }
    /// A new page began loading. The earlier page can no longer reach its
    /// links, and would otherwise find them holding its computers: they
    /// end with [`Links::end_earlier_pages`].
    pub fn page_started(&self) {
        self.page.fetch_add(1, Ordering::SeqCst);
    }
    /// Ends every link an earlier page opened, and returns once all have
    /// ended, however many ask at once.
    pub async fn end_earlier_pages(&self) {
        let _ending = self.ending.lock().await;
        let page = self.page();
        let ids: Vec<_> = self
            .handles
            .lock()
            .await
            .values()
            .filter(|h| h.page < page)
            .map(|h| h.id)
            .collect();
        for id in ids {
            self.close(id).await;
        }
    }
    pub async fn preview_owner(
        &self,
        profile: &str,
    ) -> Result<(Record, String, CancellationToken)> {
        let handles = self.handles.lock().await;
        let handle = handles
            .values()
            .find(|h| {
                h.kind == ConnectionKind::Control
                    && h.record.profile.profile_id == profile
                    && h.generation.load(Ordering::SeqCst) != 0
            })
            .ok_or(Error::Closed)?;
        let owner = handle.preview_owner.lock().map_err(|_| Error::Closed)?;
        let (id, stop) = owner
            .as_ref()
            .filter(|(_, stop)| !stop.is_cancelled())
            .ok_or(Error::Closed)?;
        Ok((handle.record.clone(), id.clone(), stop.clone()))
    }
    /// Whether the app's screen is keeping a connection to this computer,
    /// live now or being made again.
    pub async fn control_kept(&self, profile_id: &str) -> bool {
        self.handles.lock().await.values().any(|h| {
            h.kind == ConnectionKind::Control
                && h.record.profile.profile_id == profile_id
                && !h.failed.load(Ordering::SeqCst)
        })
    }
    /// Whether the app's screen has a live connection to this computer.
    pub async fn control_online(&self, profile_id: &str) -> bool {
        self.handles.lock().await.values().any(|h| {
            h.kind == ConnectionKind::Control
                && h.record.profile.profile_id == profile_id
                && h.generation.load(Ordering::SeqCst) != 0
        })
    }
}
fn end_previews(handle: &Handle) {
    if let Ok(mut owner) = handle.preview_owner.lock()
        && let Some((_, stop)) = owner.take()
    {
        stop.cancel();
    }
}
/// How many links of one kind a computer gets at once. Files move side by
/// side, so a long one doesn't hold up the pictures in a chat. The page makes
/// any more wait their turn: `TRANSFER_LINKS` in `native.ts` is this number.
const fn links_per_computer(kind: ConnectionKind) -> usize {
    match kind {
        ConnectionKind::Transfer => 4,
        _ => 1,
    }
}
/// How many frames may wait to be sent before the link starts over. A page
/// asks everything it needs the moment it connects, one question for each
/// project among them, so its small control frames get more room than a
/// transfer's chunks.
const fn waiting_frames(kind: ConnectionKind) -> usize {
    match kind {
        ConnectionKind::Control => 256,
        _ => 16,
    }
}
enum FrameKind {
    Regular,
    #[cfg(ophio_personal_signing)]
    Batch,
}
fn validate_outgoing(kind: ConnectionKind, message: &Message) -> Result<FrameKind> {
    match message {
        Message::Text(s) if s.len() <= network::MAX_TEXT => {
            let v: serde_json::Value =
                serde_json::from_str(s).map_err(|_| Error::Invalid("Invalid JSON frame."))?;
            if !v.is_object()
                || !v.get("type").is_some_and(serde_json::Value::is_string)
                || matches!(v["type"].as_str(), Some("hello" | "authenticate"))
            {
                return Err(Error::Invalid("Invalid application frame."));
            }
            #[cfg(ophio_personal_signing)]
            if v["type"] == "trouble_batch" {
                return Ok(FrameKind::Batch);
            }
            Ok(FrameKind::Regular)
        }
        Message::Binary(bytes) if kind == ConnectionKind::Speech && recorded_pcm(bytes) => {
            Ok(FrameKind::Regular)
        }
        Message::Binary(bytes)
            if bytes.len() <= protocol::transfer::MAX_CHUNK_BYTES
                && matches!(kind, ConnectionKind::Transfer | ConnectionKind::Terminal) =>
        {
            Ok(FrameKind::Regular)
        }
        _ => Err(Error::Invalid(
            "This frame is too large or is not allowed on this connection.",
        )),
    }
}
fn covered_control(message: &Message) -> Option<bool> {
    let Message::Text(text) = message else {
        return None;
    };
    match serde_json::from_str::<serde_json::Value>(text).ok()?["type"].as_str() {
        // A heartbeat racing a native pause must not reach the companion,
        // but losing it does not require tearing down the whole connection.
        Some("renew_lease") => Some(true),
        Some("input") => Some(false),
        _ => None,
    }
}
fn state(handle: &Handle, s: LinkState) -> Result<()> {
    handle.events.event(LinkEvent::State { state: s })
}
/// Makes one connection, telling the page once the computer is reached if
/// `progress` is shown to it.
fn connect<'a>(
    handle: &'a Handle,
    vault: &'a dyn KeyVault,
    progress: Arc<Progress>,
) -> Attempt<'a> {
    Box::pin(async move {
        network::connect(
            &handle.record,
            handle.kind,
            vault,
            handle.kind == ConnectionKind::Control,
            || {
                progress.reached.store(true, Ordering::SeqCst);
                progress.tell(handle);
            },
            |boot| handle.slot().take(boot),
        )
        .await
        .map(Box::new)
    })
}
/// How far an attempt to connect is, which the page hears of only while the
/// link has no live session.
#[derive(Default)]
struct Progress {
    shown: AtomicBool,
    reached: AtomicBool,
}
impl Progress {
    fn show(&self, handle: &Handle) {
        self.shown.store(true, Ordering::SeqCst);
        self.tell(handle);
    }
    fn tell(&self, handle: &Handle) {
        if self.shown.load(Ordering::SeqCst) && self.reached.load(Ordering::SeqCst) {
            let _ = state(handle, LinkState::Authenticating);
        }
    }
}
/// What a session that ended left for the next to start with.
enum Next<'a> {
    Connected(Box<Connected>),
    Connecting(Attempt<'a>),
}
struct Replacement<'a> {
    next: Option<Next<'a>>,
    progress: Arc<Progress>,
}
/// Keep a quick app switch free of a handshake, but leave well before the
/// computer's 30-second silence deadline. This clock is not the WebView's.
const PARK_GRACE: Duration = Duration::from_secs(5);

struct Lifecycle {
    foreground: Arc<AtomicBool>,
    background: watch::Receiver<Option<Instant>>,
    alert_coverage: Option<watch::Receiver<crate::alerts::ParkingCoverage>>,
}

struct Parking {
    background: watch::Receiver<Option<Instant>>,
    allowed: watch::Receiver<(u32, bool)>,
    alert_coverage: Option<watch::Receiver<crate::alerts::ParkingCoverage>>,
}
impl Parking {
    fn allowed(&self, profile_id: &str) -> bool {
        self.allowed.borrow().1
            && self
                .alert_coverage
                .as_ref()
                .is_none_or(|status| status.borrow().covers(profile_id))
    }
    fn ready(&self, profile_id: &str) -> bool {
        self.allowed(profile_id)
            && self
                .background
                .borrow()
                .is_some_and(|at| at.elapsed() >= PARK_GRACE)
    }
    async fn due(&mut self, profile_id: &str) {
        loop {
            let since = *self.background.borrow_and_update();
            self.allowed.borrow_and_update();
            if let Some(status) = &mut self.alert_coverage {
                status.borrow_and_update();
            }
            let deadline = since
                .filter(|_| self.allowed(profile_id))
                .map(|at| at + PARK_GRACE);
            tokio::select! {
                biased;
                _ = self.background.changed() => {},
                _ = self.allowed.changed() => {},
                _ = coverage_changed(&mut self.alert_coverage) => {},
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => return,
            }
        }
    }
    async fn needed(&mut self, profile_id: &str) {
        loop {
            let hidden = self.background.borrow_and_update().is_some();
            self.allowed.borrow_and_update();
            if let Some(status) = &mut self.alert_coverage {
                status.borrow_and_update();
            }
            if !hidden || !self.allowed(profile_id) {
                return;
            }
            tokio::select! {
                _ = self.background.changed() => {},
                _ = self.allowed.changed() => {},
                _ = coverage_changed(&mut self.alert_coverage) => {},
            }
        }
    }
}

async fn coverage_changed(status: &mut Option<watch::Receiver<crate::alerts::ParkingCoverage>>) {
    if let Some(status) = status
        && status.changed().await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

async fn run(
    handle: Arc<Handle>,
    mut queue: mpsc::Receiver<Outgoing>,
    vault: Arc<dyn KeyVault>,
    audio: Arc<dyn Audio>,
    clock: Arc<dyn ports::Clock>,
    keep_alive: Duration,
    lifecycle: Lifecycle,
) {
    let Lifecycle {
        foreground,
        background,
        alert_coverage,
    } = lifecycle;
    let mut parking = Parking {
        background,
        allowed: handle.parking.subscribe(),
        alert_coverage,
    };
    let profile_id = &handle.record.profile.profile_id;
    let mut backoff = Backoff::default();
    let mut asks = backoff::Asks::default();
    let mut reachability = Reachability::default();
    let mut attempt = 0_u32;
    let mut generation = 0_u64;
    let mut replacement = Replacement {
        next: None,
        progress: Arc::default(),
    };
    while !handle.start.load(Ordering::SeqCst) {
        tokio::select! { _ = handle.stop.cancelled() => return, _ = handle.wake.notified() => {} }
    }
    let mut parked = false;
    loop {
        if parked || parking.ready(profile_id) {
            replacement.next = None;
            handle.slot().ended();
            if state(&handle, LinkState::Parked).is_err() {
                break;
            }
            tokio::select! { _ = handle.stop.cancelled() => break, _ = parking.needed(profile_id) => {} }
            parked = false;
            attempt = 0;
            backoff = Backoff::default();
            // An earlier request to probe/retry is no longer relevant.
            let _ = handle.check.notified().now_or_never();
            let _ = handle.retry.notified().now_or_never();
            if let Ok(mut pending) = handle.asked.lock() {
                *pending = None;
            }
        }
        attempt = attempt.saturating_add(1);
        if state(&handle, LinkState::Connecting { attempt }).is_err() {
            break;
        }
        let connection = match replacement.next.take() {
            Some(Next::Connected(connected)) => {
                replacement.progress.show(&handle);
                Ok(connected)
            }
            next => {
                let started = match next {
                    Some(Next::Connecting(started)) => {
                        replacement.progress.show(&handle);
                        Some(started)
                    }
                    _ => None,
                };
                tokio::select! {
                    biased;
                    _ = handle.stop.cancelled() => break,
                    _ = parking.due(profile_id) => { parked = true; continue; },
                    result = attempt_now(&handle, vault.as_ref(), clock.as_ref(), started) => result,
                }
            }
        };
        let error = match connection {
            Ok(connected) => {
                let Connected {
                    mut socket,
                    challenge,
                    auth,
                    round_trip,
                    ..
                } = *connected;
                let connected = clock.monotonic();
                reachability.heard();
                if handle.kind == ConnectionKind::Control
                    && let Ok(mut owner) = handle.preview_owner.lock()
                {
                    *owner = auth
                        .control_connection_id
                        .as_ref()
                        .map(|id| (id.clone(), handle.stop.child_token()));
                }
                attempt = 0;
                generation = generation.saturating_add(1).max(1);
                begin_session(&handle, generation);
                let opened = handle.slot().signed_in();
                #[cfg(ophio_personal_signing)]
                let accepts_batches = auth
                    .capabilities
                    .features
                    .iter()
                    .any(|f| f == "trouble_log_v1");
                if handle
                    .events
                    .event(LinkEvent::Authenticated {
                        challenge,
                        auth: Box::new(auth),
                        opened,
                    })
                    .is_err()
                {
                    break;
                }
                let shell = Shell {
                    #[cfg(ophio_personal_signing)]
                    accepts_batches,
                    handle: &handle,
                    vault: vault.as_ref(),
                    audio: audio.as_ref(),
                    foreground: &foreground,
                    keep_alive,
                    // Connections that keep failing one after another wait
                    // their turn, however often the page asks.
                    replaces: !backoff.unsteady(),
                };
                let ended = tokio::select! {
                    biased;
                    _ = handle.stop.cancelled() => Error::Closed,
                    _ = parking.due(profile_id) => { parked = true; Error::Closed },
                    _ = handle.reset.notified() => Error::Busy,
                    result = session(shell, &mut socket, round_trip, &mut queue, generation, &mut replacement) => result.err().unwrap_or(Error::Closed),
                };
                if parked {
                    // Tell the computer this was intentional if it can hear
                    // us. Do not keep the socket open waiting for a reply.
                    let _ =
                        tokio::time::timeout(Duration::from_millis(150), socket.close(None)).await;
                }
                // From a problem report: the phone connected and lost the computer
                // dozens of times in a row. Only a connection that lasted
                // starts the waits over.
                backoff.ended_after(clock.monotonic().saturating_duration_since(connected));
                ended
            }
            Err(e) => e,
        };
        let error = reachability.failed(error);
        handle.generation.store(0, Ordering::SeqCst);
        handle.slot().ended();
        end_previews(&handle);
        while let Ok(out) = queue.try_recv() {
            let _ = out.reply.send(false);
        }
        if handle.kind == ConnectionKind::Speech {
            let _ = audio.stop(handle.id, false).await;
        }
        if handle.stop.is_cancelled() {
            break;
        }
        if parked {
            continue;
        }
        if let Some(reason) = error.failure() {
            handle.failed.store(true, Ordering::SeqCst);
            let _ = state(
                &handle,
                LinkState::Failed {
                    reason,
                    detail: error.connection_message(),
                },
            );
            // Only the person asking tries again, as after updating the
            // computer or returning to the network it was paired on.
            tokio::select! { _ = handle.stop.cancelled() => break, _ = asked_now(&handle, clock.as_ref(), &mut asks, false) => {} }
            handle.failed.store(false, Ordering::SeqCst);
            continue;
        }
        let entropy = crate::keys::random::<2>()
            .map(|r| u16::from_ne_bytes(*r))
            .unwrap_or(32768);
        let retry =
            (handle.kind == ConnectionKind::Control).then(|| backoff.next(clock.as_ref(), entropy));
        let replaced = replacement.next.is_some();
        if state(
            &handle,
            LinkState::Offline {
                since: clock.now().0,
                reason: error.connection_message(),
                code: error.remote_code(),
                retry_at: retry
                    .as_ref()
                    .map(|r| if replaced { clock.now().0 } else { r.wall_ms }),
                mismatch: matches!(error, Error::CertificateMismatch),
                no_tailscale: matches!(
                    error,
                    Error::NoTailscale | Error::NoTailscaleWithLocalNetworkOff
                ),
            },
        )
        .is_err()
        {
            break;
        }
        let Some(retry) = retry else { return };
        if replaced {
            continue;
        }
        tokio::select! {
            biased;
            _ = handle.stop.cancelled() => break,
            _ = parking.due(profile_id) => parked = true,
            ask = asked_now(&handle, clock.as_ref(), &mut asks, true) => if ask != backoff::Ask::Page { backoff.shorten() },
            _ = backoff::wait(clock.as_ref(), retry.at) => {}
        }
    }
    handle.generation.store(0, Ordering::SeqCst);
    let _ = state(&handle, LinkState::Idle);
}
/// Connects, going on with the attempt `started` if there is one. An attempt
/// that has been under way for a while when the app or its network comes back
/// may be on a network that is gone, and starts over instead of timing out.
async fn attempt_now<'a>(
    handle: &'a Handle,
    vault: &'a dyn KeyVault,
    clock: &dyn ports::Clock,
    started: Option<Attempt<'a>>,
) -> Result<Box<Connected>> {
    let fresh = || {
        let progress = Arc::new(Progress::default());
        progress.show(handle);
        connect(handle, vault, progress)
    };
    let mut attempt = started.unwrap_or_else(fresh);
    let mut since = (clock.monotonic(), clock.now().0);
    let mut checked = false;
    let result = loop {
        tokio::select! {
            result = &mut attempt => break result,
            () = handle.check.notified() => {
                // The monotonic clock stops while the phone sleeps.
                let asleep = Duration::from_millis(
                    u64::try_from(clock.now().0.saturating_sub(since.1)).unwrap_or(0),
                );
                let age = clock.monotonic().saturating_duration_since(since.0).max(asleep);
                if age >= probe::OLD_ATTEMPT {
                    // An opening it sent went with it.
                    handle.slot().ended();
                    attempt = fresh();
                    since = (clock.monotonic(), clock.now().0);
                } else {
                    checked = true;
                }
            }
        }
    };
    if checked && result.is_err() {
        // Asked for while this attempt was already failing: try again now.
        handle.check.notify_one();
    }
    result
}

/// Makes `generation` the live session. A reset asked for while no session
/// was live (a refused frame while offline, or one racing the end of the
/// last session) is not for this one: `Notify` keeps that request until
/// someone waits, and it would end the new session the moment it began.
fn begin_session(handle: &Handle, generation: u64) {
    let _ = handle.reset.notified().now_or_never();
    let _ = handle.check.notified().now_or_never();
    handle.generation.store(generation, Ordering::SeqCst);
}
/// Returns who asked once someone has asked to try now and [`backoff::Asks`]
/// lets the request end the wait. A request it drops leaves the wait as it
/// was. `checks` says whether the app coming back is such a request.
async fn asked_now(
    handle: &Handle,
    clock: &dyn ports::Clock,
    asks: &mut backoff::Asks,
    checks: bool,
) -> backoff::Ask {
    let mut due = None;
    loop {
        let ask = tokio::select! {
            () = handle.retry.notified() => handle
                .asked
                .lock()
                .ok()
                .and_then(|mut asked| asked.take())
                .unwrap_or(backoff::Ask::Page),
            () = handle.check.notified(), if checks => backoff::Ask::Event,
            () = backoff::wait(clock, due.unwrap_or_else(|| clock.monotonic())), if due.is_some() => backoff::Ask::Event,
        };
        if asks.take(ask, clock.monotonic()) {
            return ask;
        }
        if ask == backoff::Ask::Event {
            due = Some(asks.event_due(clock.monotonic()));
        }
    }
}
/// What a session works with.
#[derive(Clone, Copy)]
struct Shell<'a> {
    #[cfg(ophio_personal_signing)]
    accepts_batches: bool,
    handle: &'a Handle,
    vault: &'a dyn KeyVault,
    audio: &'a dyn Audio,
    foreground: &'a AtomicBool,
    keep_alive: Duration,
    /// Whether a connection found dead is replaced while it is still held.
    replaces: bool,
}
/// Exchanges frames until the connection ends. A connection that replaces it,
/// or an attempt at one, is left in `replacement`; the page hears of neither
/// before this one is over.
async fn session<'a>(
    shell: Shell<'a>,
    socket: &mut Socket,
    round_trip: Duration,
    queue: &mut mpsc::Receiver<Outgoing>,
    generation: u64,
    replacement: &mut Replacement<'a>,
) -> Result<()> {
    let mut probe = Probe::new(round_trip);
    let ended = exchange(shell, socket, queue, generation, &mut probe, replacement).await;
    if replacement.next.is_none()
        && matches!(
            ended,
            Err(Error::Closed | Error::Timeout | Error::Unreachable)
        )
    {
        replacement.next = probe.attempt().map(Next::Connecting);
    }
    ended
}
async fn exchange<'a>(
    shell: Shell<'a>,
    socket: &mut Socket,
    queue: &mut mpsc::Receiver<Outgoing>,
    generation: u64,
    probe: &mut Probe<'a>,
    replacement: &mut Replacement<'a>,
) -> Result<()> {
    let Shell {
        handle,
        audio,
        foreground,
        keep_alive,
        ..
    } = shell;
    let mut speech = SpeechSource::Idle;
    let heard = network::heard(socket);
    let mut silence = Silence::new(handle.kind, heard.clone());
    let mut tick = tokio::time::interval(Duration::from_millis(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut said = tokio::time::Instant::now();
    loop {
        probe.alive(&heard);
        silence.held = probe.under_way();
        tokio::select! {
            // Handle cancellation and application commands before another PCM batch.
            biased;
            Some(out) = queue.recv() => {
                // A reconnect may have overtaken a send from the WebView.
                #[cfg(ophio_personal_signing)]
                if out.batch && (!shell.accepts_batches || out.generation != generation) {
                    let _ = out.reply.send(false);
                    continue;
                }
                if out.generation != generation { let _ = out.reply.send(false); handle.reset.notify_one(); continue; }
                if handle.kind == ConnectionKind::Control && !foreground.load(Ordering::SeqCst)
                    && let Some(handled) = covered_control(&out.message) {
                    let _ = out.reply.send(handled);
                    if !handled { handle.reset.notify_one(); }
                    continue;
                }
                let sent = if handle.kind == ConnectionKind::Speech {
                    speech_command(handle, socket, audio, &mut speech, out.message).await
                } else { network::send(socket, out.message).await };
                let _ = out.reply.send(sent.is_ok()); sent?;
                said = tokio::time::Instant::now();
            }
            () = handle.check.notified() => probe.check(),
            () = tokio::time::sleep_until(said + keep_alive), if handle.kind == ConnectionKind::Control => {
                said = tokio::time::Instant::now();
                // Never waits: what fills the connection says as much.
                if let Some(Err(_)) = socket.send(Message::Ping(Vec::new().into())).now_or_never() { return Err(Error::Closed); }
            }
            message = silence.next(socket) => {
                let message = match message {
                    // It may only be the phone that slept. A computer that is
                    // there says so at once.
                    Err(Error::Unreachable) => { probe.check(); continue; }
                    message => message?,
                };
                match message {
                    Message::Text(text) => received(handle, text.to_string(), audio, &mut speech).await?,
                    Message::Binary(bytes) if handle.kind == ConnectionKind::Control => received(handle, network::inflate(&bytes)?, audio, &mut speech).await?,
                    Message::Binary(bytes) => handle.events.binary(validate_incoming(handle.kind, &bytes)?)?,
                    Message::Ping(_) => { tokio::time::timeout(network::WRITE_TIMEOUT, socket.flush()).await.map_err(|_| Error::Timeout)?.map_err(|_| Error::Closed)?; }
                    // The others answer what kept the connection open.
                    Message::Pong(answer) if answer == probe::ALIVE => probe.ponged(),
                    Message::Pong(_) => {}
                    Message::Close(_) => return Err(Error::Closed),
                    Message::Frame(_) => return Err(Error::Invalid("Unexpected WebSocket frame.")),
                }
            }
            turn = probe.turn() => match turn {
                Turn::Ping => {
                    // Never waits: a full connection is as good a sign of a
                    // dead one as no answer.
                    let ping = Message::Ping(probe.ping().into());
                    if let Some(Err(_)) = socket.send(ping).now_or_never() { return Err(Error::Closed); }
                }
                _ if probe.alive(&heard) => {}
                Turn::Replace if shell.replaces => {
                    replacement.progress = Arc::default();
                    probe.replace(connect(handle, shell.vault, replacement.progress.clone()));
                }
                Turn::Replace | Turn::GiveUp => return Err(Error::Unreachable),
                Turn::Replaced(Ok(connected)) => {
                    replacement.next = Some(Next::Connected(connected));
                    return Err(Error::Unreachable);
                }
                // The computer refuses this phone.
                Turn::Replaced(Err(error)) if error.failure().is_some() => return Err(error),
                Turn::Replaced(Err(_)) => probe.retry(),
            },
            _ = tick.tick(), if speech == SpeechSource::Microphone => {
                let chunk = audio.read(handle.id).await?;
                if let Some(error) = chunk.error {
                    let _ = audio.stop(handle.id, false).await; speech = SpeechSource::Idle;
                    network::send_json(socket, &SpeechClientFrame::Cancel).await?;
                    speech_error(handle, &error)?;
                } else if let Some(pcm) = chunk.pcm {
                    let bytes = URL_SAFE_NO_PAD.decode(pcm).map_err(|_| Error::Invalid("Invalid microphone audio."))?;
                    if bytes.len() > 32 * 1024 || bytes.len() % 2 != 0 { return Err(Error::Invalid("Invalid microphone audio.")); }
                    if !bytes.is_empty() { network::send(socket, Message::Binary(bytes.into())).await?; }
                    handle.events.event(LinkEvent::Level { rms: if chunk.rms.is_finite() { chunk.rms.clamp(0.0, 1.0) } else { 0.0 } })?;
                }
            }
        }
    }
}
/// Hands the page a text frame, compressed or not on its way here.
async fn received(
    handle: &Handle,
    text: String,
    audio: &dyn Audio,
    speech: &mut SpeechSource,
) -> Result<()> {
    if text.len() > network::MAX_TEXT {
        return Err(Error::Invalid("The computer sent an oversized text frame."));
    }
    let kind = kind(&text);
    if kind.as_deref() == Some("fatal")
        && let Ok(ServerFrame::Fatal(error)) = serde_json::from_str(&text)
    {
        return Err(Error::Remote(error));
    }
    if handle.kind == ConnectionKind::Speech
        && matches!(kind.as_deref(), Some("error" | "finished"))
    {
        let _ = audio.stop(handle.id, false).await;
        *speech = SpeechSource::Idle;
    }
    handle.events.event(LinkEvent::Text { text })
}
/// What a frame says it is, without building the rest of it: a frame can be
/// hundreds of kilobytes, and the page reads it whole anyway.
fn kind(text: &str) -> Option<Cow<'_, str>> {
    #[derive(serde::Deserialize)]
    struct Tagged<'a> {
        #[serde(rename = "type", borrow)]
        kind: Cow<'a, str>,
    }
    serde_json::from_str::<Tagged<'_>>(text)
        .ok()
        .map(|tagged| tagged.kind)
}
/// What the link says about a computer between attempts. A retry that times
/// out while the computer is silent meets the same silence, so once the link
/// has said the computer is unreachable it keeps saying so until the computer
/// answers again, instead of each retry giving a new reason.
#[derive(Default)]
struct Reachability {
    unreachable: bool,
}
impl Reachability {
    fn heard(&mut self) {
        self.unreachable = false;
    }
    fn failed(&mut self, error: Error) -> Error {
        match error {
            Error::Timeout if self.unreachable => return Error::Unreachable,
            Error::Unreachable
            | Error::NoTailscale
            | Error::NoTailscaleWithLocalNetworkOff
            | Error::AlternateUnreachableWithLocalNetworkOff => self.unreachable = true,
            // The computer answered, if only to refuse.
            Error::Remote(_) => self.heard(),
            _ => {}
        }
        error
    }
}
/// The computer hangs up on a control connection it hears nothing on for 30 s.
/// The page's own pings stop when Android stops the timers of a page that has
/// been out of sight for a few minutes, and the connection was then lost and
/// made again every 30 s for as long as the app stayed there. So one that has
/// had nothing to say for this long says so from here.
const KEEP_ALIVE: Duration = Duration::from_secs(20);
/// The app pings the computer every 15 s on the control connection and the
/// companion answers each ping at once. Hearing nothing for this long means the
/// computer is unreachable even while the connection looks open, as when it is
/// asleep or frozen: at least two pings have gone 15 s without an answer.
const SILENCE: Duration = Duration::from_secs(45);
/// The timer below runs on the monotonic clock, which stops while the phone
/// sleeps, so silence is looked at again this often: on waking, a computer
/// that went quiet meanwhile is found within this time, not a bound later.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
/// Reads what the computer sends. Only the control connection is pinged, so
/// only there does silence end the session; the others may rightly go quiet.
/// Silence is counted from the last byte, not the last whole message, so a
/// large message arriving slowly keeps a working link.
struct Silence {
    limit: Option<Duration>,
    /// A probe is finding out, so silence says nothing by itself.
    held: bool,
    heard: network::Heard,
}
impl Silence {
    fn new(kind: ConnectionKind, heard: network::Heard) -> Self {
        Self {
            limit: (kind == ConnectionKind::Control).then_some(SILENCE),
            held: false,
            heard,
        }
    }
    async fn next<S, E>(&mut self, socket: &mut S) -> Result<Message>
    where
        S: futures_util::Stream<Item = std::result::Result<Message, E>> + Unpin,
    {
        let message = loop {
            let Some(limit) = self.limit.filter(|_| !self.held) else {
                break socket.next().await;
            };
            let wait = limit
                .saturating_sub(self.heard.silent_for())
                .min(LOOK_AGAIN);
            match tokio::time::timeout(wait, socket.next()).await {
                Ok(message) => break message,
                // Bytes arrived in the meantime, or not yet for long enough.
                Err(_) if self.heard.silent_for() < limit => {}
                Err(_) => return Err(Error::Unreachable),
            }
        };
        message.ok_or(Error::Closed)?.map_err(|_| Error::Closed)
    }
}
/// Check a binary frame from the computer and pass it on whole: the app reads
/// the terminal output offset itself to replay after a reattach.
fn validate_incoming(kind: ConnectionKind, bytes: &[u8]) -> Result<Vec<u8>> {
    match kind {
        ConnectionKind::Terminal => {
            let (_, output) = protocol::terminal::split_output_frame(bytes).ok_or(
                Error::Invalid("The computer sent an invalid terminal frame."),
            )?;
            if output.len() > protocol::transfer::MAX_CHUNK_BYTES {
                return Err(Error::Invalid("The terminal frame is too large."));
            }
        }
        ConnectionKind::Transfer if bytes.len() <= protocol::transfer::MAX_CHUNK_BYTES => {}
        ConnectionKind::Media if bytes.len() <= network::MAX_MEDIA => {}
        _ => {
            return Err(Error::Invalid(
                "The computer sent an unexpected binary frame.",
            ));
        }
    }
    Ok(bytes.to_vec())
}
fn speech_error(handle: &Handle, message: &str) -> Result<()> {
    speech_error_to(handle.events.as_ref(), message)
}
fn speech_error_to(events: &dyn Events, message: &str) -> Result<()> {
    events.event(LinkEvent::Text {
        text: serde_json::json!({"type":"error","message":message}).to_string(),
    })
}
/// Starts the pre-authorized microphone before asking the computer to listen.
/// Whether it captures; capture is stopped on failure.
async fn start_capture(id: u32, events: &dyn Events, audio: &dyn Audio) -> Result<bool> {
    if let Err(error) = audio.start(id).await {
        speech_error_to(events, &error.to_string())?;
        return Ok(false);
    }
    events.event(LinkEvent::Capturing)?;
    Ok(true)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpeechSource {
    Idle,
    Microphone,
    Recorded(usize),
}

fn recorded_pcm(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() <= 32_000 && bytes.len().is_multiple_of(2)
}

impl SpeechSource {
    fn accept_recorded(&mut self, bytes: &[u8]) -> Result<()> {
        if let Self::Recorded(total) = self
            && recorded_pcm(bytes)
            && *total + bytes.len() <= 300 * 32_000
        {
            *total += bytes.len();
            return Ok(());
        }
        Err(Error::Invalid("Unexpected recorded speech audio."))
    }
}

async fn speech_command(
    handle: &Handle,
    socket: &mut Socket,
    audio: &dyn Audio,
    source: &mut SpeechSource,
    message: Message,
) -> Result<()> {
    if let Message::Binary(bytes) = &message {
        source.accept_recorded(bytes)?;
        return network::send(socket, message).await;
    }
    let Message::Text(text) = &message else {
        return Err(Error::Invalid("Invalid speech message."));
    };
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|_| Error::Invalid("Invalid speech request."))?;
    let recorded = value
        .get("recorded")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let frame: SpeechClientFrame =
        serde_json::from_value(value).map_err(|_| Error::Invalid("Invalid speech request."))?;
    match frame {
        SpeechClientFrame::Start { keep_audio, .. } => {
            if *source != SpeechSource::Idle {
                return Err(Error::Busy);
            }
            // This is a local choice of PCM source, never a new request to
            // the computer. A recorded review does not open the microphone
            // and the recognizer must not keep a second copy of the voice.
            if recorded {
                if keep_audio {
                    return Err(Error::Invalid("Recorded speech cannot be retained."));
                }
                *source = SpeechSource::Recorded(0);
            } else {
                if !start_capture(handle.id, handle.events.as_ref(), audio).await? {
                    return Ok(());
                }
                *source = SpeechSource::Microphone;
            }
        }
        SpeechClientFrame::Finish => {
            if *source == SpeechSource::Microphone {
                let remaining = audio.stop(handle.id, true).await?;
                if !remaining.is_empty() {
                    network::send(socket, Message::Binary(remaining.into())).await?;
                }
            }
            *source = SpeechSource::Idle;
        }
        SpeechClientFrame::Cancel => {
            if *source == SpeechSource::Microphone {
                let _ = audio.stop(handle.id, false).await;
            }
            *source = SpeechSource::Idle;
        }
    }
    network::send_json(socket, &frame).await
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncWriteExt, DuplexStream},
        time::Instant,
    };
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::protocol::{
            Role,
            frame::{
                Frame,
                coding::{Data, OpCode},
            },
        },
    };
    #[test]
    fn covered_control_skips_heartbeats_without_resetting_the_transport() {
        let frame = |kind| Message::Text(serde_json::json!({"type": kind}).to_string().into());
        assert_eq!(covered_control(&frame("renew_lease")), Some(true));
        assert_eq!(covered_control(&frame("input")), Some(false));
        assert_eq!(covered_control(&frame("command")), None);
    }
    #[test]
    fn binary_limits_and_auth_cannot_be_bypassed_from_webview() {
        assert!(
            validate_outgoing(
                ConnectionKind::Transfer,
                &Message::Binary(vec![0; protocol::transfer::MAX_CHUNK_BYTES].into())
            )
            .is_ok()
        );
        assert!(
            validate_outgoing(
                ConnectionKind::Transfer,
                &Message::Binary(vec![0; protocol::transfer::MAX_CHUNK_BYTES + 1].into())
            )
            .is_err()
        );
        assert!(
            validate_outgoing(
                ConnectionKind::Control,
                &Message::Text("{\"type\":\"authenticate\"}".into())
            )
            .is_err()
        );
        assert!(
            validate_outgoing(
                ConnectionKind::Speech,
                &Message::Binary(vec![0; 32_002].into())
            )
            .is_err()
        );
    }
    #[test]
    fn feedback_pcm_cannot_mix_with_live_speech_or_exceed_five_minutes() {
        assert!(SpeechSource::Idle.accept_recorded(&[1, 2]).is_err());
        assert!(SpeechSource::Microphone.accept_recorded(&[1, 2]).is_err());
        let mut speech = SpeechSource::Recorded(0);
        assert!(speech.accept_recorded(&[0; 3]).is_err());
        assert!(speech.accept_recorded(&[0; 32_002]).is_err());
        for _ in 0..300 {
            speech.accept_recorded(&[0; 32_000]).unwrap();
        }
        assert!(speech.accept_recorded(&[0; 2]).is_err());
    }
    /// A control socket over an in-memory pipe, and the far end, where the
    /// test writes what the computer sends.
    async fn pipe() -> (
        WebSocketStream<network::HeardStream<DuplexStream>>,
        network::Heard,
        DuplexStream,
    ) {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let near = network::HeardStream::new(near);
        let heard = near.heard();
        let socket = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        (socket, heard, far)
    }
    fn text_frame(len: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        Frame::message(vec![b'a'; len], OpCode::Data(Data::Text), true)
            .format(&mut bytes)
            .unwrap();
        bytes
    }
    #[tokio::test(start_paused = true)]
    async fn a_silent_computer_is_unreachable_after_the_bound() {
        let start = Instant::now();
        // One message 30 s in, then nothing: each byte restarts the count.
        let (mut socket, heard, mut computer) = pipe().await;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            computer.write_all(&text_frame(2)).await.unwrap();
            std::future::pending::<()>().await;
        });
        let mut control = Silence::new(ConnectionKind::Control, heard);
        assert!(matches!(
            control.next(&mut socket).await,
            Ok(Message::Text(_))
        ));
        assert!(matches!(
            control.next(&mut socket).await,
            Err(Error::Unreachable)
        ));
        assert_eq!(start.elapsed(), Duration::from_secs(30) + SILENCE);
        let (mut quiet, heard, _computer) = pipe().await;
        let mut terminal = Silence::new(ConnectionKind::Terminal, heard);
        assert!(
            tokio::time::timeout(SILENCE * 4, terminal.next(&mut quiet))
                .await
                .is_err()
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_computer_that_went_quiet_while_the_phone_slept_is_found_on_waking() {
        let (mut socket, heard, _computer) = pipe().await;
        let mut control = Silence::new(ConnectionKind::Control, heard.clone());
        let next = control.next(&mut socket);
        tokio::pin!(next);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), &mut next)
                .await
                .is_err()
        );
        // Two hours asleep: the wall clock moved and the monotonic one did not.
        heard.slept(Duration::from_secs(2 * 3600));
        let woke = Instant::now();
        assert!(matches!(next.await, Err(Error::Unreachable)));
        assert!(woke.elapsed() <= LOOK_AGAIN);
    }
    #[tokio::test(start_paused = true)]
    async fn a_large_message_arriving_slowly_keeps_the_link() {
        let start = Instant::now();
        let (mut socket, heard, mut computer) = pipe().await;
        tokio::spawn(async move {
            // The largest message at 16 KiB/s takes 64 s, more than the bound.
            for chunk in text_frame(network::MAX_TEXT).chunks(16 * 1024) {
                computer.write_all(chunk).await.unwrap();
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            std::future::pending::<()>().await;
        });
        let mut control = Silence::new(ConnectionKind::Control, heard);
        let Ok(Message::Text(text)) = control.next(&mut socket).await else {
            panic!("the message did not arrive whole");
        };
        assert_eq!(text.len(), network::MAX_TEXT);
        let arrived = start.elapsed();
        assert!(arrived > SILENCE, "{arrived:?}");
        // After it, silence ends the link, counted from its last byte.
        assert!(matches!(
            control.next(&mut socket).await,
            Err(Error::Unreachable)
        ));
        assert_eq!(start.elapsed(), arrived + SILENCE);
    }
    #[test]
    fn a_silent_computer_stays_unreachable_through_retries_until_it_answers() {
        let mut link = Reachability::default();
        // Silence ends the session, then retries reach the computer but time
        // out in the handshake, or fail to reach it at all.
        for error in [
            Error::Unreachable,
            Error::Timeout,
            Error::Timeout,
            Error::Unreachable,
            Error::Timeout,
        ] {
            assert!(matches!(link.failed(error), Error::Unreachable));
        }
        // A connection closing mid-handshake is not the computer answering.
        assert!(matches!(link.failed(Error::Closed), Error::Closed));
        assert!(matches!(link.failed(Error::Timeout), Error::Unreachable));
        // It answers: a later timeout is a new, different failure.
        link.heard();
        assert!(matches!(link.failed(Error::Timeout), Error::Timeout));
        // A refusal is an answer too.
        link.failed(Error::Unreachable);
        let refusal =
            protocol::ProtocolError::new(protocol::ErrorCode::TemporarilyUnavailable, "Busy");
        assert!(matches!(
            link.failed(Error::Remote(refusal)),
            Error::Remote(_)
        ));
        assert!(matches!(link.failed(Error::Timeout), Error::Timeout));
        // A computer that was never silent times out as it always did.
        let mut fresh = Reachability::default();
        assert!(matches!(fresh.failed(Error::Timeout), Error::Timeout));
        assert!(matches!(fresh.failed(Error::Closed), Error::Closed));
        assert!(matches!(fresh.failed(Error::Timeout), Error::Timeout));
    }
    #[test]
    fn a_phone_off_tailscale_says_so_until_it_reaches_the_computer() {
        let mut link = Reachability::default();
        assert!(matches!(
            link.failed(Error::NoTailscale),
            Error::NoTailscale
        ));
        assert!(matches!(
            link.failed(Error::NoTailscale),
            Error::NoTailscale
        ));
        // Tailscale back on, and the computer still silent in the handshake.
        assert!(matches!(link.failed(Error::Timeout), Error::Unreachable));
        link.heard();
        assert!(matches!(link.failed(Error::Timeout), Error::Timeout));
    }
    #[test]
    fn the_page_is_told_when_the_phone_is_off_tailscale() {
        let offline = |no_tailscale| {
            serde_json::to_value(LinkState::Offline {
                since: 1,
                reason: "r".into(),
                code: None,
                retry_at: None,
                mismatch: false,
                no_tailscale,
            })
            .unwrap()
        };
        assert_eq!(offline(true)["noTailscale"], true);
        assert!(offline(false).get("noTailscale").is_none());
    }
    struct States(mpsc::UnboundedSender<LinkState>);
    impl Events for States {
        fn event(&self, event: LinkEvent) -> Result<()> {
            if let LinkEvent::State { state } = event {
                let _ = self.0.send(state);
            }
            Ok(())
        }
        fn binary(&self, _: Vec<u8>) -> Result<()> {
            Ok(())
        }
    }
    struct NoKeys;
    #[async_trait::async_trait]
    impl KeyVault for NoKeys {
        async fn generate(&self, _: &str) -> Result<Option<[u8; 32]>> {
            Err(Error::Key)
        }
        async fn sign(&self, _: &str, _: &[u8]) -> Result<[u8; 64]> {
            Err(Error::Key)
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
    struct NoAudio;
    #[async_trait::async_trait]
    impl Audio for NoAudio {
        async fn start(&self, _: u32) -> Result<()> {
            Ok(())
        }
        async fn read(&self, _: u32) -> Result<crate::device::AudioChunk> {
            Ok(crate::device::AudioChunk::default())
        }
        async fn stop(&self, _: u32, _: bool) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }
    }
    /// A microphone behind a permission prompt answered after five seconds.
    struct Prompted(bool);
    #[async_trait::async_trait]
    impl Audio for Prompted {
        async fn start(&self, _: u32) -> Result<()> {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if self.0 {
                Ok(())
            } else {
                Err(Error::Invalid("Microphone permission was denied."))
            }
        }
        async fn read(&self, _: u32) -> Result<crate::device::AudioChunk> {
            Ok(crate::device::AudioChunk::default())
        }
        async fn stop(&self, _: u32, _: bool) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }
    }
    /// Events as they arrive, with when.
    #[derive(Default)]
    struct Heard(
        std::sync::Mutex<Vec<(Duration, serde_json::Value)>>,
        Option<Instant>,
    );
    impl Events for Heard {
        fn event(&self, event: LinkEvent) -> Result<()> {
            let at = self.1.map(|s| s.elapsed()).unwrap_or_default();
            self.0
                .lock()
                .unwrap()
                .push((at, serde_json::to_value(event).unwrap()));
            Ok(())
        }
        fn binary(&self, _: Vec<u8>) -> Result<()> {
            Ok(())
        }
    }
    #[tokio::test(start_paused = true)]
    async fn speech_is_timed_from_when_the_microphone_captures() {
        let heard = Heard(Default::default(), Some(Instant::now()));
        assert!(start_capture(1, &heard, &Prompted(true)).await.unwrap());
        assert_eq!(
            *heard.0.lock().unwrap(),
            [(
                Duration::from_secs(5),
                serde_json::json!({"type": "capturing"})
            )]
        );
        // Refused: an error, and nothing to count from.
        let heard = Heard::default();
        assert!(!start_capture(1, &heard, &Prompted(false)).await.unwrap());
        let events = heard.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        let text: serde_json::Value =
            serde_json::from_str(events[0].1["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["type"], "error");
    }
    /// A clock that never reaches the time of the next attempt.
    #[derive(Debug)]
    struct Stopped(std::time::Instant);
    impl ports::Clock for Stopped {
        fn now(&self) -> protocol::time::Timestamp {
            protocol::time::Timestamp(1_000)
        }
        fn monotonic(&self) -> std::time::Instant {
            self.0
        }
    }
    fn studio(address: String, cert_sha256: String) -> Record {
        Record {
            profile: crate::profiles::HostProfile {
                profile_id: "p".into(),
                host_id: protocol::HostId::new(),
                name: "studio".into(),
                addresses: vec![address],
                cert_sha256,
                paired_at: 1,
                device_id: protocol::DeviceId::new(),
                key_protection: "keystore".into(),
            },
            key: crate::keys::ProtectedKey::Keystore,
        }
    }
    /// A control link to the given address and pinned certificate, with
    /// states reported in order.
    async fn control_link(
        address: String,
        cert_sha256: String,
    ) -> (Links, u32, mpsc::UnboundedReceiver<LinkState>) {
        let record = studio(address, cert_sha256);
        let links = Links::new(
            Arc::new(NoKeys),
            Arc::new(NoAudio),
            Arc::new(Stopped(std::time::Instant::now())),
        );
        let (seen, states) = mpsc::unbounded_channel();
        let id = links
            .open(
                links.page(),
                record,
                ConnectionKind::Control,
                Arc::new(States(seen)),
            )
            .await
            .unwrap();
        (links, id, states)
    }
    /// Nothing listens here. A port only just given up may be another test's
    /// a moment later.
    const NOWHERE: &str = "127.0.0.1:9";
    #[tokio::test]
    async fn trying_again_now_ends_the_wait_before_the_next_attempt() {
        // Nothing listens at this address, so each attempt fails at once.
        let (links, id, mut states) = control_link(NOWHERE.into(), "ab".repeat(32)).await;
        links.connect(id, backoff::Ask::Page).await.unwrap();
        assert!(matches!(
            states.recv().await,
            Some(LinkState::Connecting { attempt: 1 })
        ));
        assert!(matches!(
            states.recv().await,
            Some(LinkState::Offline {
                retry_at: Some(_),
                ..
            })
        ));
        // The person asks to try again while the link waits.
        links.connect(id, backoff::Ask::Person).await.unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), states.recv()).await;
        assert!(
            matches!(next, Ok(Some(LinkState::Connecting { attempt: 2 }))),
            "{next:?}"
        );
        links.close(id).await;
    }
    /// From a problem report: the phone cycled offline, connecting and connected
    /// dozens of times a second. A page that asks to try again every time
    /// the link goes offline gets one attempt at once, then waits its turn.
    #[tokio::test]
    async fn asking_again_on_every_failure_does_not_make_a_storm() {
        let links = Links::new(
            Arc::new(NoKeys),
            Arc::new(NoAudio),
            Arc::new(ports::SystemClock),
        );
        let (seen, mut states) = mpsc::unbounded_channel();
        let id = links
            .open(
                links.page(),
                studio(NOWHERE.into(), "ab".repeat(32)),
                ConnectionKind::Control,
                Arc::new(States(seen)),
            )
            .await
            .unwrap();
        links.connect(id, backoff::Ask::Page).await.unwrap();
        let mut attempts = 0;
        let watching = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(Some(state)) = tokio::time::timeout_at(watching, states.recv()).await {
            match state {
                LinkState::Connecting { .. } => attempts += 1,
                // Nothing listens there, so each attempt fails at once, and
                // the page asks again each time.
                LinkState::Offline { .. } => links.connect(id, backoff::Ask::Page).await.unwrap(),
                _ => {}
            }
        }
        links.close(id).await;
        // At once, after half a second, and after one and two more.
        assert!((2..=4).contains(&attempts), "{attempts} attempts in 3 s");
    }
    /// Hands the page each state but an offline one, as a webview that
    /// failed to take it.
    struct Dropping(mpsc::UnboundedSender<LinkState>);
    impl Events for Dropping {
        fn event(&self, event: LinkEvent) -> Result<()> {
            let LinkEvent::State { state } = event else {
                return Ok(());
            };
            if matches!(state, LinkState::Offline { .. }) {
                return Err(Error::Closed);
            }
            let _ = self.0.send(state);
            Ok(())
        }
        fn binary(&self, _: Vec<u8>) -> Result<()> {
            Ok(())
        }
    }
    #[tokio::test]
    async fn the_page_can_tell_it_missed_a_message() {
        let links = Links::new(
            Arc::new(NoKeys),
            Arc::new(NoAudio),
            Arc::new(Stopped(std::time::Instant::now())),
        );
        let (seen, mut states) = mpsc::unbounded_channel();
        let record = studio(NOWHERE.into(), "ab".repeat(32));
        let id = links
            .open(
                links.page(),
                record,
                ConnectionKind::Control,
                Arc::new(Dropping(seen)),
            )
            .await
            .unwrap();
        assert_eq!(links.sent(id).await.unwrap(), 0);
        links.connect(id, backoff::Ask::Page).await.unwrap();
        assert!(matches!(
            states.recv().await,
            Some(LinkState::Connecting { attempt: 1 })
        ));
        assert!(matches!(states.recv().await, Some(LinkState::Idle)));
        // The page received two; the offline state between them counts too.
        assert_eq!(links.sent(id).await.unwrap(), 3);
        links.close(id).await;
        assert!(matches!(links.sent(id).await, Err(Error::Closed)));
    }
    #[tokio::test]
    async fn a_failed_link_tries_again_when_the_person_asks() {
        // The paired computer answers but has removed this phone, so the
        // link stops. A wrong certificate would not do: that keeps trying.
        let computer = rcgen::generate_simple_self_signed(vec!["computer".into()]).unwrap();
        let pin = crate::network::fingerprint(computer.cert.der());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![computer.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(computer.signing_key.serialize_der())
                .into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    continue;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(tls).await else {
                    continue;
                };
                let _ = ws.next().await;
                let removed = protocol::ServerFrame::Fatal(protocol::ProtocolError::new(
                    protocol::ErrorCode::Unauthenticated,
                    "This device was removed.",
                ));
                let text = serde_json::to_string(&removed).unwrap();
                let _ = ws.send(Message::Text(text.into())).await;
            }
        });
        let (links, id, mut states) = control_link(address, pin).await;
        links.connect(id, backoff::Ask::Page).await.unwrap();
        assert!(matches!(
            states.recv().await,
            Some(LinkState::Connecting { .. })
        ));
        assert!(matches!(
            states.recv().await,
            Some(LinkState::Authenticating)
        ));
        let failed = states.recv().await;
        assert!(
            matches!(
                failed,
                Some(LinkState::Failed {
                    reason: "revoked",
                    ..
                })
            ),
            "{failed:?}"
        );
        // An open preview closes with it.
        let profile = links.handles.lock().await[&id]
            .record
            .profile
            .profile_id
            .clone();
        assert!(!links.control_kept(&profile).await);
        // Nothing happens by itself; Retry connection is the person acting.
        assert!(
            tokio::time::timeout(Duration::from_millis(300), states.recv())
                .await
                .is_err()
        );
        links.connect(id, backoff::Ask::Page).await.unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), states.recv()).await;
        assert!(
            matches!(next, Ok(Some(LinkState::Connecting { .. }))),
            "{next:?}"
        );
        assert!(links.control_kept(&profile).await);
        links.close(id).await;
    }
    /// A frame the shell refuses asks for the live session to end, so the
    /// page's offline state is followed by a fresh sign-in. Refused while no
    /// session was live, it must not end the next one as it begins.
    #[tokio::test]
    async fn a_frame_refused_while_offline_does_not_end_the_next_session() {
        let (links, id, _states) = control_link("127.0.0.1:9".into(), "ab".repeat(32)).await;
        let refused = Message::Text(r#"{"type":"hello"}"#.into());
        assert!(links.send(id, refused.clone()).await.is_err());
        let handle = links.handles.lock().await.get(&id).cloned().unwrap();
        begin_session(&handle, 1);
        assert!(handle.reset.notified().now_or_never().is_none());
        // Once the session is live, a refusal still ends it.
        assert!(links.send(id, refused).await.is_err());
        assert!(handle.reset.notified().now_or_never().is_some());
        links.close(id).await;
    }
    #[tokio::test]
    async fn a_reloaded_page_opens_its_links_again() {
        let address = "127.0.0.1:9".to_owned();
        let pin = "ab".repeat(32);
        let (links, earlier, _old) = control_link(address.clone(), pin.clone()).await;
        // The page reloads. Its script is gone, and it never closed its link.
        // The new page opens its own before the earlier one's have ended.
        links.page_started();
        let (seen, _new) = mpsc::unbounded_channel();
        let id = links
            .open(
                links.page(),
                studio(address, pin),
                ConnectionKind::Control,
                Arc::new(States(seen)),
            )
            .await
            .unwrap();
        assert!(matches!(
            links.connect(earlier, backoff::Ask::Page).await,
            Err(Error::Closed)
        ));
        // A link the new page opened is never the earlier page's to end.
        links.end_earlier_pages().await;
        assert!(links.connect(id, backoff::Ask::Page).await.is_ok());
        links.close(id).await;
    }
    /// From a report: a chat with two pictures loaded one, and said the
    /// connection was busy where the other belonged.
    #[tokio::test]
    async fn several_files_move_at_once_but_only_one_control_link_does() {
        let (address, pin) = (NOWHERE.to_owned(), "ab".repeat(32));
        let (links, control, _states) = control_link(address.clone(), pin.clone()).await;
        let record = studio(address, pin);
        let (seen, _files) = mpsc::unbounded_channel();
        let events: Arc<dyn Events> = Arc::new(States(seen));
        let open = |kind| links.open(links.page(), record.clone(), kind, events.clone());
        let mut files = Vec::new();
        for _ in 0..links_per_computer(ConnectionKind::Transfer) {
            files.push(open(ConnectionKind::Transfer).await.unwrap());
        }
        assert_eq!(files.len(), 4);
        assert!(matches!(
            open(ConnectionKind::Transfer).await,
            Err(Error::Busy)
        ));
        assert!(matches!(
            open(ConnectionKind::Control).await,
            Err(Error::Busy)
        ));
        // One that closes makes room for the next at once.
        links.close(files[0]).await;
        files[0] = open(ConnectionKind::Transfer).await.unwrap();
        for id in files.into_iter().chain([control]) {
            links.close(id).await;
        }
    }
    #[tokio::test]
    async fn an_open_the_earlier_page_asked_for_is_refused_after_a_reload() {
        let address = "127.0.0.1:9".to_owned();
        let pin = "ab".repeat(32);
        let links = Arc::new(Links::new(
            Arc::new(NoKeys),
            Arc::new(NoAudio),
            Arc::new(Stopped(std::time::Instant::now())),
        ));
        let (seen, _states) = mpsc::unbounded_channel();
        let events: Arc<dyn Events> = Arc::new(States(seen));
        // The earlier page asked for a link, which waits behind another
        // operation while the page reloads and the earlier page's links end.
        let earlier = links.page();
        links.page_started();
        let ending = tokio::spawn({
            let links = links.clone();
            async move { links.end_earlier_pages().await }
        });
        let stale = links
            .open(
                earlier,
                studio(address.clone(), pin.clone()),
                ConnectionKind::Control,
                events.clone(),
            )
            .await;
        assert!(matches!(stale, Err(Error::Closed)), "{stale:?}");
        ending.await.unwrap();
        // Nothing holds the computer, so the new page's own open is not busy.
        let id = links
            .open(
                links.page(),
                studio(address, pin),
                ConnectionKind::Control,
                events,
            )
            .await
            .unwrap();
        assert!(links.connect(id, backoff::Ask::Page).await.is_ok());
        links.close(id).await;
    }
    #[test]
    fn terminal_output_keeps_its_offset_for_the_app() {
        let frame = protocol::terminal::output_frame(42, b"ok\r\n");
        assert_eq!(
            validate_incoming(ConnectionKind::Terminal, &frame).unwrap(),
            frame
        );
        assert!(validate_incoming(ConnectionKind::Terminal, &[0; 3]).is_err());
        assert!(validate_incoming(ConnectionKind::Control, &frame).is_err());
    }
}
