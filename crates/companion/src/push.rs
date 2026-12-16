// SPDX-License-Identifier: Apache-2.0
//! Pushing alerts to a phone that can't reach the computer.
//!
//! Øphio runs no push service of its own. A person who wants alerts while
//! the phone can't reach the computer installs a UnifiedPush push app (a
//! "distributor", such as ntfy) on the phone, using a public push server or
//! one they run themselves. The phone asks it for an address for each
//! computer, and registers that on its alerts connection
//! ([`AlertClientFrame::Push`]): the Web Push address (RFC 8030) and the
//! keys alerts are locked for (RFC 8291). The computer checks the address,
//! then answers with its own push signing key, or says why it can't push
//! ([`AlertServerFrame::PushStopped`]), so the phone never counts on pushes
//! that won't come.
//!
//! The computer sends only to a public https address: the host is looked up
//! and every address it has must be public, and the one checked is the one
//! connected to, so a name that later points inside the owner's network
//! doesn't make the computer send there. Redirects aren't followed. The
//! owner can narrow this to named push servers ([`SERVERS_VAR`]); a server
//! named there may also be on the owner's own network.
//!
//! From then on a dispatcher follows that device's alerts much as its alerts
//! connection does. The phone confirms each alert that reaches it over the
//! connection ([`AlertClientFrame::Received`]). One it hasn't confirmed a few
//! seconds after it was raised is sealed for the phone (see the `push` crate)
//! and posted to the push address, signed for the push server with the
//! computer's VAPID key (RFC 8292), so a phone that has quietly lost its
//! network still hears within seconds, not after the connection's
//! four-minute keepalive notices. A send that fails is tried again, less and
//! less often, until the push server would have dropped it anyway. An alert
//! pushed, or confirmed and then answered while the phone has no
//! connection, is pushed again as a clear, so the notification goes.
//!
//! When pushing stops working (the push server no longer knows the address,
//! keeps refusing, can't be reached for as long as an alert is worth
//! pushing, or the address now points somewhere the computer won't send),
//! the computer stops, remembers why, and tells the phone: on its connection
//! if it has one, or when it next offers that address.
//!
//! Only alerts the phone would raise are pushed: not quiet ones, not those
//! held for the morning digest. The phone applies its own rules (quiet
//! hours, its own choices, what it already shows) to each, as it does to one
//! from the connection.
//!
//! [`AlertClientFrame::Push`]: protocol::alerts::AlertClientFrame::Push
//! [`AlertClientFrame::Received`]: protocol::alerts::AlertClientFrame::Received
use crate::{Error, Result, identity::SecretStore, server::ServerDeps};
use protocol::{
    AttentionId, DeviceId,
    alerts::{Alert, AlertServerFrame, MAX_PUSH_ENDPOINT, PushRegistration, PushStop},
    auth::Principal,
    event::Event,
};
use reqwest::Url;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use services::api::{Caller, Outbound};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// Narrows which push servers this computer sends alerts to: unset, any
/// public https server; `off`, none (pushing is off); otherwise a
/// comma-separated list of host names, the only ones it sends to.
pub const SERVERS_VAR: &str = "OPHIO_PUSH_SERVERS";
/// How long a phone has to confirm an alert before it is pushed.
pub const WAIT: Duration = Duration::from_secs(5);
/// How long an alert is worth pushing: the push server keeps it this long
/// for a phone that is off, and a failed send is tried again until then.
const TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// How many phones may register.
const MAX_DEVICES: usize = 32;
/// How many confirmed alerts are remembered for each phone.
const MAX_RECEIVED: usize = 1024;
/// How many pushed alerts are remembered for each phone, to clear.
const MAX_PUSHED: usize = 256;
/// How often a dispatcher checks that its device is still paired.
const RECHECK: Duration = Duration::from_secs(5);
/// How long a dispatcher waits after the hub refused it.
const BACKOFF: Duration = Duration::from_secs(30);
/// An alert raised this long before its dispatcher began reached the phone
/// some other way, or was pushed before the computer restarted.
const RECENT_MS: i64 = 60_000;
/// How long a push server's address may take to look up.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one send may take.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long after a failed send it is tried again, doubling each time up
/// to [`RETRY_MOST`].
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(10 * 60);
/// The longest wait a push server's Retry-After is followed for.
const RETRY_AFTER_MOST: Duration = Duration::from_secs(60 * 60);
/// How many sends in a row the push server may refuse before the phone is
/// told pushing stopped: a wrong clock or a stale address doesn't mend.
const REFUSALS: u32 = 3;
/// How far beyond the last sequence number given out the saved file
/// reaches, so it is saved now and then rather than at every push.
const RESERVE_MS: u64 = 10 * 60 * 1000;

/// What is saved, protected like the computer's identity.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    /// The push signing key's seed, base64url.
    signer: String,
    /// The VAPID key, PKCS #8, base64url; made when missing.
    #[serde(default)]
    vapid: Option<String>,
    #[serde(default)]
    devices: BTreeMap<DeviceId, Entry>,
    /// No push has had, nor will have, a sequence number at or below this:
    /// a clock set back doesn't make the phone take new pushes for stale.
    #[serde(default)]
    seq: u64,
}

/// What a build that pushed through a relay saved: only its signing key is
/// kept.
#[derive(Deserialize)]
struct Relayed {
    signer: String,
}

/// One phone's registration, and why pushing to it stopped, if it did.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    push: PushRegistration,
    /// Pushing to this address stopped, and the phone is told so when it
    /// offers it again.
    #[serde(default)]
    trouble: Option<PushStop>,
}

/// Which push servers this computer sends to, while pushing is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Servers {
    /// Any public https server.
    Any,
    /// Only these hosts, lower case: they may also be on the owner's own
    /// network.
    Only(Vec<String>),
}

/// The push servers named by [`SERVERS_VAR`]: None when it says `off`.
pub fn servers_from_env() -> Option<Servers> {
    servers(std::env::var(SERVERS_VAR).ok().as_deref())
}
fn servers(var: Option<&str>) -> Option<Servers> {
    match var.map(str::trim) {
        None | Some("") => Some(Servers::Any),
        Some(off) if off.eq_ignore_ascii_case("off") => None,
        Some(list) => Some(Servers::Only(
            list.split(',')
                .filter_map(|entry| {
                    let entry = entry.trim();
                    // An address is taken for its host.
                    let host = match Url::parse(entry) {
                        Ok(url) if entry.contains("://") => url.host_str()?.to_string(),
                        _ => entry.to_string(),
                    };
                    let host = host.trim_end_matches('.').to_ascii_lowercase();
                    (!host.is_empty()).then_some(host)
                })
                .collect(),
        )),
    }
}

/// How this computer pushes alerts.
#[derive(Debug, Clone)]
pub struct Options {
    pub servers: Servers,
    /// How long a phone has to confirm an alert before it is pushed.
    pub wait: Duration,
    /// Tests only: plain http to this computer's own loopback address is
    /// allowed. Never set from the environment.
    #[doc(hidden)]
    pub local_test: bool,
}
impl Options {
    pub fn new(servers: Servers) -> Self {
        Self {
            servers,
            wait: WAIT,
            local_test: false,
        }
    }
}

/// Where an address may be reached from this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Public,
    /// The owner's own network: only for a push server they named.
    Private,
    /// Never: this computer, link-local, multicast, reserved.
    Never,
}

fn reach(ip: IpAddr) -> Reach {
    match ip {
        IpAddr::V4(ip) => reach_v4(ip),
        IpAddr::V6(ip) => reach_v6(ip),
    }
}

fn reach_v4(ip: Ipv4Addr) -> Reach {
    let [a, b, c, _] = ip.octets();
    let never = a == 0
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || a >= 240
        || (a, b, c) == (192, 0, 0)
        || (a, b, c) == (192, 0, 2)
        || (a, b, c) == (198, 51, 100)
        || (a, b, c) == (203, 0, 113)
        || (a, b, c) == (192, 88, 99)
        || (a == 198 && (b & 0xfe) == 18);
    if never {
        Reach::Never
    } else if ip.is_private() || (a == 100 && (b & 0xc0) == 64) {
        Reach::Private
    } else {
        Reach::Public
    }
}

fn reach_v6(ip: Ipv6Addr) -> Reach {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return reach_v4(v4);
    }
    let s = ip.segments();
    let embedded = |hi: u16, lo: u16| {
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        reach_v4(Ipv4Addr::new(a, b, c, d))
    };
    match s {
        // NAT64 and 6to4 reach the IPv4 address inside.
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => embedded(hi, lo),
        [0x2002, hi, lo, ..] => embedded(hi, lo),
        // A translator on this network may reach a private IPv4 address
        // from these: local-use NAT64 (RFC 8215), whose layout the network
        // chooses, and IPv4-translated addresses (RFC 2765).
        [0x64, 0xff9b, 1, ..] => Reach::Private,
        [0, 0, 0, 0, 0xffff, 0, hi, lo] => match embedded(hi, lo) {
            Reach::Public => Reach::Private,
            reach => reach,
        },
        // IPv4-compatible (deprecated), unspecified and loopback.
        [0, 0, 0, 0, 0, 0, _, _] => Reach::Never,
        // Discard-only, Teredo, documentation.
        [0x100, 0, 0, 0, ..] => Reach::Never,
        [0x2001, 0, ..] | [0x2001, 0xdb8, ..] => Reach::Never,
        [first, ..] if first & 0xff00 == 0xff00 => Reach::Never,
        [first, ..] if first & 0xffc0 == 0xfe80 => Reach::Never,
        [first, ..] if first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfec0 => Reach::Private,
        _ => Reach::Public,
    }
}

/// A push address checked for sending: where to connect for its host.
struct Target {
    url: Url,
    host: String,
    /// Every address the host had, all checked: the connection tries them
    /// in turn, as it would for a name it looked up itself.
    addrs: Vec<SocketAddr>,
}

/// Alerts remembered for one device, the oldest forgotten first.
#[derive(Default)]
struct Tracked {
    order: VecDeque<AttentionId>,
    ids: HashSet<AttentionId>,
}
impl Tracked {
    fn add(&mut self, id: AttentionId, most: usize) {
        if self.ids.insert(id) {
            self.order.push_back(id);
            if self.order.len() > most
                && let Some(old) = self.order.pop_front()
            {
                self.ids.remove(&old);
            }
        }
    }
    /// Forgets `id`, saying whether it was remembered.
    fn take(&mut self, id: &AttentionId) -> bool {
        let had = self.ids.remove(id);
        if had {
            self.order.retain(|o| o != id);
        }
        had
    }
}

#[derive(Default)]
struct State {
    devices: BTreeMap<DeviceId, Entry>,
    /// Alerts each device confirmed.
    received: HashMap<DeviceId, Tracked>,
    /// Alerts pushed to each device, to clear.
    pushed: HashMap<DeviceId, Tracked>,
    /// Each device's dispatcher: which run, and how to stop it.
    running: HashMap<DeviceId, (u64, CancellationToken)>,
    runs: u64,
    /// How many alerts connections each device has open.
    connected: HashMap<DeviceId, usize>,
    /// The last sequence number given out.
    seq: u64,
    /// The sequence number saved: none given out goes past it unsaved.
    reserved: u64,
    /// The server's dependencies and shutdown, once started.
    started: Option<(ServerDeps, CancellationToken)>,
}
impl State {
    /// `device`'s registration, while pushing to it works.
    fn working(&self, device: &DeviceId) -> Option<&PushRegistration> {
        (self.devices.get(device)).and_then(|e| e.trouble.is_none().then_some(&e.push))
    }
}

/// How a send went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Accepted,
    /// The push server no longer knows the address.
    Gone,
    /// The push server refused this send.
    Refused,
    /// The address now leads somewhere this computer won't send.
    NotAllowed,
    /// Worth trying again, no sooner than the push server asked.
    Retry(Option<Duration>),
    /// This one can't go.
    Dropped,
}

/// A phone's alerts connection, open while this lives: an alert it
/// confirmed and that is answered meanwhile reaches it there.
pub(crate) struct Present {
    pusher: Arc<Pusher>,
    device: DeviceId,
}
impl Drop for Present {
    fn drop(&mut self) {
        let mut state = self.pusher.state();
        if let Some(count) = state.connected.get_mut(&self.device) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.connected.remove(&self.device);
            }
        }
    }
}

/// Pushes alerts to registered phones.
pub struct Pusher {
    store: Box<dyn SecretStore>,
    seed: Zeroizing<String>,
    vapid_pkcs8: Zeroizing<String>,
    signer: push::Signer,
    signer_public: String,
    vapid: push::Vapid,
    vapid_public: String,
    options: Options,
    random: SystemRandom,
    state: Mutex<State>,
    /// Phones this computer stopped pushing to, and why.
    stops: broadcast::Sender<(DeviceId, PushStop)>,
}
impl std::fmt::Debug for Pusher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pusher")
            .field("servers", &self.options.servers)
            .finish_non_exhaustive()
    }
}

impl Pusher {
    /// Reads the saved registrations and keys, making the keys the first
    /// time. A saved address the owner's list no longer allows stops, and
    /// the phone is told when it next offers it.
    pub fn open(store: Box<dyn SecretStore>, options: Options) -> Result<Arc<Self>> {
        let random = SystemRandom::new();
        let (saved, mut changed) = match store.load()? {
            Some(bytes) => match serde_json::from_slice::<Saved>(&bytes) {
                Ok(saved) => (saved, false),
                // Saved by a build that pushed through a relay: its signing
                // key stays, and phones offer their addresses again.
                Err(_) => {
                    let Relayed { signer } =
                        serde_json::from_slice(&bytes).map_err(|_| Error::Identity)?;
                    let saved = Saved {
                        signer,
                        vapid: None,
                        devices: BTreeMap::new(),
                        seq: 0,
                    };
                    (saved, true)
                }
            },
            None => {
                let mut seed = Zeroizing::new([0u8; 32]);
                random.fill(seed.as_mut()).map_err(|_| Error::Identity)?;
                let saved = Saved {
                    signer: push::encode(seed.as_ref()),
                    vapid: None,
                    devices: BTreeMap::new(),
                    seq: 0,
                };
                (saved, true)
            }
        };
        let Saved {
            signer: seed_text,
            vapid: vapid_text,
            mut devices,
            seq,
        } = saved;
        let seed_text = Zeroizing::new(seed_text);
        let seed = Zeroizing::new(push::decode(&seed_text).map_err(|_| Error::Identity)?);
        let seed: &[u8; 32] = seed.as_slice().try_into().map_err(|_| Error::Identity)?;
        let signer = push::Signer::from_seed(seed).map_err(|_| Error::Identity)?;
        let signer_public = push::encode(&signer.public());
        let vapid_pkcs8 = match vapid_text {
            Some(text) => Zeroizing::new(text),
            None => {
                changed = true;
                let pkcs8 = push::Vapid::generate(&random).map_err(|_| Error::Identity)?;
                Zeroizing::new(push::encode(&pkcs8))
            }
        };
        let vapid = {
            let pkcs8 = Zeroizing::new(push::decode(&vapid_pkcs8).map_err(|_| Error::Identity)?);
            push::Vapid::from_pkcs8(&pkcs8, &random).map_err(|_| Error::Identity)?
        };
        let vapid_public = vapid.public_base64();
        let pusher = Arc::new(Self {
            store,
            seed: seed_text,
            vapid_pkcs8,
            signer,
            signer_public,
            vapid,
            vapid_public,
            options,
            random,
            state: Mutex::new(State::default()),
            stops: broadcast::channel(16).0,
        });
        // The owner changed which push servers this computer uses.
        for entry in devices.values_mut() {
            if entry.trouble.is_none() && pusher.allowed(&entry.push.endpoint).is_err() {
                entry.trouble = Some(PushStop::NotAllowed);
                changed = true;
            }
        }
        {
            let mut state = pusher.state();
            state.devices = devices;
            state.seq = seq;
            state.reserved = seq;
            if changed {
                pusher.save(&state)?;
            }
        }
        Ok(pusher)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, state: &State) -> Result<()> {
        let saved = Saved {
            signer: self.seed.to_string(),
            vapid: Some(self.vapid_pkcs8.to_string()),
            devices: state.devices.clone(),
            seq: state.reserved,
        };
        let bytes = Zeroizing::new(serde_json::to_vec(&saved).map_err(|_| Error::Identity)?);
        // The copies in `saved` are cleared as they go.
        let Saved { signer, vapid, .. } = saved;
        drop(Zeroizing::new(signer));
        drop(vapid.map(Zeroizing::new));
        self.store.save(&bytes, true)
    }

    /// The public key the phone checks pushed alerts with, base64url.
    pub fn signer(&self) -> &str {
        &self.signer_public
    }

    /// The VAPID public key the phone gives its push app, base64url.
    pub fn vapid_public(&self) -> &str {
        &self.vapid_public
    }

    /// Hears of each phone this computer stops pushing to, and why.
    pub(crate) fn stops(&self) -> broadcast::Receiver<(DeviceId, PushStop)> {
        self.stops.subscribe()
    }

    /// `device` has an alerts connection open until the result goes.
    pub(crate) fn present(self: &Arc<Self>, device: DeviceId) -> Present {
        *self.state().connected.entry(device).or_default() += 1;
        Present {
            pusher: self.clone(),
            device,
        }
    }

    /// The computer listed open alerts at `now_ms`, by its clock: every
    /// later push is numbered above it, as the phone ignores one that isn't.
    pub(crate) fn listed(&self, now_ms: i64) {
        self.advance(u64::try_from(now_ms).unwrap_or(0), false);
    }

    /// Starts a dispatcher for each phone pushing works for, and for each
    /// that registers later, until `shutdown`.
    pub fn start(self: &Arc<Self>, deps: ServerDeps, shutdown: CancellationToken) {
        let devices: Vec<DeviceId> = {
            let mut state = self.state();
            state.started = Some((deps, shutdown.clone()));
            (state.devices.iter())
                .filter(|(_, entry)| entry.trouble.is_none())
                .map(|(device, _)| *device)
                .collect()
        };
        // The dependencies hold this pusher: let them go at shutdown.
        let pusher = self.clone();
        tokio::spawn(async move {
            shutdown.cancelled().await;
            let mut state = pusher.state();
            state.started = None;
            state.running.clear();
        });
        for device in devices {
            self.run(device);
        }
        let pusher = self.clone();
        tokio::spawn(async move {
            if let Err(error) = pusher.prune().await {
                tracing::warn!(%error, "push: registrations of unpaired phones couldn't be dropped");
            }
        });
    }

    /// Starts `device`'s dispatcher, replacing any running.
    fn run(self: &Arc<Self>, device: DeviceId) {
        let mut state = self.state();
        let Some((deps, shutdown)) = state.started.clone() else {
            return;
        };
        state.runs += 1;
        let run = state.runs;
        let stop = shutdown.child_token();
        if let Some((_, old)) = state.running.insert(device, (run, stop.clone())) {
            old.cancel();
        }
        drop(state);
        let pusher = self.clone();
        tokio::spawn(async move { dispatch(pusher, deps, device, run, stop).await });
    }

    /// Whether `endpoint` is an address this computer may send to, before
    /// its host is looked up: https, short enough, no user name, and on the
    /// owner's list if there is one.
    fn allowed(&self, endpoint: &str) -> std::result::Result<Url, PushStop> {
        if endpoint.len() > MAX_PUSH_ENDPOINT {
            return Err(PushStop::NotAllowed);
        }
        let url = Url::parse(endpoint).map_err(|_| PushStop::NotAllowed)?;
        let scheme_ok =
            url.scheme() == "https" || (self.options.local_test && url.scheme() == "http");
        if !scheme_ok
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(PushStop::NotAllowed);
        }
        let host = url.host_str().ok_or(PushStop::NotAllowed)?;
        if let Servers::Only(hosts) = &self.options.servers {
            let host = host.trim_end_matches('.');
            if !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
                return Err(PushStop::NotAllowed);
            }
        }
        Ok(url)
    }

    /// Checks `endpoint` and looks up its host: where to connect, or why
    /// this computer won't (`NotAllowed`) or can't (`Unreachable`).
    async fn target(&self, endpoint: &str) -> std::result::Result<Target, PushStop> {
        let url = self.allowed(endpoint)?;
        let port = url.port_or_known_default().ok_or(PushStop::NotAllowed)?;
        let host = url.host_str().ok_or(PushStop::NotAllowed)?.to_string();
        let literal = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>();
        let addrs: Vec<SocketAddr> = match literal {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => {
                let found = tokio::time::timeout(
                    LOOKUP_TIMEOUT,
                    tokio::net::lookup_host((host.as_str(), port)),
                )
                .await;
                match found {
                    Ok(Ok(addrs)) => addrs.collect(),
                    _ => return Err(PushStop::Unreachable),
                }
            }
        };
        if addrs.is_empty() {
            return Err(PushStop::Unreachable);
        }
        // Plain http, for tests, only ever reaches this computer.
        if url.scheme() == "http" && !addrs.iter().all(|addr| addr.ip().is_loopback()) {
            return Err(PushStop::NotAllowed);
        }
        let listed = matches!(self.options.servers, Servers::Only(_));
        let ok = |addr: &SocketAddr| match reach(addr.ip()) {
            Reach::Public => true,
            Reach::Private => listed,
            Reach::Never => self.options.local_test && addr.ip().is_loopback(),
        };
        // Every address must pass: which one a connection would use isn't
        // up to this computer.
        if !addrs.iter().all(ok) {
            return Err(PushStop::NotAllowed);
        }
        Ok(Target { url, host, addrs })
    }

    /// Registers `device` to be pushed to, replacing any earlier
    /// registration, and returns the answer for the phone: the signing key,
    /// or why this computer won't push to it. None, changing nothing, for
    /// malformed keys.
    pub(crate) async fn register(
        self: &Arc<Self>,
        device: DeviceId,
        push: PushRegistration,
    ) -> Result<Option<AlertServerFrame>> {
        let stopped = |reason| Ok(Some(AlertServerFrame::PushStopped { reason }));
        if push::Recipient::from_base64(&push.key, &push.auth).is_err() {
            return Ok(None);
        }
        {
            let mut state = self.state();
            if let Some(entry) = state.devices.get(&device)
                && entry.push == push
            {
                match entry.trouble {
                    // Unchanged and working: nothing to check again.
                    None if state.running.contains_key(&device) || state.started.is_none() => {
                        return Ok(Some(AlertServerFrame::Push {
                            signer: self.signer_public.clone(),
                        }));
                    }
                    None => {}
                    // This address won't work again: the phone needs a new one.
                    Some(reason @ (PushStop::Gone | PushStop::Refused)) => return stopped(reason),
                    // Told once; offered again, it is checked afresh.
                    Some(reason) => {
                        state.devices.remove(&device);
                        self.save(&state)?;
                        return stopped(reason);
                    }
                }
            }
        }
        if let Err(reason) = self.target(&push.endpoint).await {
            // Pushes don't go to the address the phone named before either.
            self.forget(&device)?;
            return stopped(reason);
        }
        let full = {
            let state = self.state();
            !state.devices.contains_key(&device) && state.devices.len() >= MAX_DEVICES
        };
        if full {
            self.prune().await?;
        }
        {
            let mut state = self.state();
            if !state.devices.contains_key(&device) && state.devices.len() >= MAX_DEVICES {
                return stopped(PushStop::Off);
            }
            state.received.remove(&device);
            state.pushed.remove(&device);
            let entry = Entry {
                push,
                trouble: None,
            };
            if state.devices.get(&device) != Some(&entry) {
                state.devices.insert(device, entry);
                self.save(&state)?;
            }
        }
        self.run(device);
        Ok(Some(AlertServerFrame::Push {
            signer: self.signer_public.clone(),
        }))
    }

    /// Forgets the registrations of devices no longer paired, so they don't
    /// count toward [`MAX_DEVICES`]. A dispatcher forgets its own device's
    /// once it is unpaired; this also covers those pushing stopped for.
    async fn prune(&self) -> Result<()> {
        let (deps, devices) = {
            let state = self.state();
            let Some((deps, _)) = state.started.clone() else {
                return Ok(());
            };
            (deps, state.devices.keys().copied().collect::<Vec<_>>())
        };
        let mut unpaired = Vec::new();
        for device in devices {
            if caller(&deps, &device).await.is_none() {
                unpaired.push(device);
            }
        }
        for device in &unpaired {
            self.forget(device)?;
        }
        Ok(())
    }

    /// Stops pushing to `device` and forgets its registration.
    pub(crate) fn unregister(&self, device: &DeviceId) -> Result<()> {
        self.forget(device)
    }

    fn forget(&self, device: &DeviceId) -> Result<()> {
        let mut state = self.state();
        if let Some((_, stop)) = state.running.remove(device) {
            stop.cancel();
        }
        state.received.remove(device);
        state.pushed.remove(device);
        if state.devices.remove(device).is_some() {
            self.save(&state)?;
        }
        Ok(())
    }

    /// The dispatcher `run` stops pushing to `device`: it remembers `why`
    /// and tells the phone, or, with no reason (the device was unpaired),
    /// forgets the registration. Nothing changes if, meanwhile, the phone
    /// registered another address (`endpoint` is no longer its own) or
    /// another dispatcher took over: an answer to an old send says nothing
    /// of the new registration.
    fn finish(&self, device: &DeviceId, run: u64, endpoint: Option<&str>, why: Option<PushStop>) {
        {
            let mut state = self.state();
            let ours = state.running.get(device).is_some_and(|(r, _)| *r == run);
            let same = match endpoint {
                Some(endpoint) => state
                    .working(device)
                    .is_some_and(|p| p.endpoint == endpoint),
                None => true,
            };
            if !ours || !same {
                return;
            }
            if let Some((_, stop)) = state.running.remove(device) {
                stop.cancel();
            }
            state.received.remove(device);
            state.pushed.remove(device);
            let changed = match why {
                Some(why) => state.devices.get_mut(device).is_some_and(|entry| {
                    entry.trouble = Some(why);
                    true
                }),
                None => state.devices.remove(device).is_some(),
            };
            if changed && let Err(error) = self.save(&state) {
                tracing::warn!(%error, "push: a phone's registration couldn't be saved");
            }
        }
        if let Some(why) = why {
            tracing::info!(?why, "push: pushing to a phone stopped");
            let _ = self.stops.send((*device, why));
        }
    }

    /// `device` confirmed these alerts reached it.
    pub(crate) fn received(&self, device: &DeviceId, ids: &[AttentionId]) {
        let mut state = self.state();
        if state.working(device).is_none() {
            return;
        }
        let received = state.received.entry(*device).or_default();
        for id in ids {
            received.add(*id, MAX_RECEIVED);
        }
    }

    fn was_received(&self, device: &DeviceId, id: &AttentionId) -> bool {
        (self.state().received.get(device)).is_some_and(|r| r.ids.contains(id))
    }

    fn was_pushed(&self, device: &DeviceId, id: &AttentionId) -> bool {
        (self.state().pushed.get(device)).is_some_and(|r| r.ids.contains(id))
    }

    fn pushed(&self, device: &DeviceId, id: AttentionId) {
        let mut state = self.state();
        state.pushed.entry(*device).or_default().add(id, MAX_PUSHED);
    }

    /// `id` was answered or handled: whether to push a clear, as it was
    /// pushed, or the phone confirmed it and has no connection now to hear
    /// of the answer on. Either way it is forgotten.
    fn clearing(&self, device: &DeviceId, id: &AttentionId) -> bool {
        let mut state = self.state();
        let pushed = state.pushed.get_mut(device).is_some_and(|p| p.take(id));
        let received = state.received.get_mut(device).is_some_and(|r| r.take(id));
        let away = !state.connected.contains_key(device);
        pushed || (received && away)
    }

    fn registration(&self, device: &DeviceId) -> Option<PushRegistration> {
        self.state().working(device).cloned()
    }

    /// The next sequence number: the clock in milliseconds, or one past the
    /// last, whichever is more.
    fn next_seq(&self, now_ms: i64) -> u64 {
        self.advance(u64::try_from(now_ms).unwrap_or(0), true)
    }

    /// Moves the sequence number to at least `floor`, past the last if
    /// `step`, saving a new reserve when it goes beyond the saved one.
    fn advance(&self, floor: u64, step: bool) -> u64 {
        let mut state = self.state();
        let last = if step { state.seq + 1 } else { state.seq };
        state.seq = last.max(floor);
        if state.seq > state.reserved {
            state.reserved = state.seq + RESERVE_MS;
            if let Err(error) = self.save(&state) {
                tracing::warn!(%error, "push: the push sequence couldn't be saved");
            }
        }
        state.seq
    }

    /// Seals `frame` for `device` and posts it to its push address, for the
    /// push server to keep at most `ttl`.
    async fn send(
        &self,
        device: &DeviceId,
        push: &PushRegistration,
        frame: AlertServerFrame,
        urgent: bool,
        ttl: Duration,
    ) -> Sent {
        let Ok(recipient) = push::Recipient::from_base64(&push.key, &push.auth) else {
            return Sent::Gone;
        };
        // Looked up afresh each time: a host that now points inside the
        // owner's network isn't sent to.
        let target = match self.target(&push.endpoint).await {
            Ok(target) => target,
            Err(PushStop::NotAllowed) => return Sent::NotAllowed,
            Err(_) => return Sent::Retry(None),
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let message = push::Message {
            seq: self.next_seq(i64::try_from(now.as_millis()).unwrap_or(i64::MAX)),
            frame,
        };
        let sealed = match push::seal(&message, device, &recipient, &self.signer, &self.random) {
            Ok(sealed) => sealed,
            Err(error) => {
                tracing::warn!(%error, "push: an alert couldn't be sealed");
                return Sent::Dropped;
            }
        };
        let origin = target.url.origin().ascii_serialization();
        let Ok(authorization) = self
            .vapid
            .authorization(&origin, now.as_secs(), &self.random)
        else {
            return Sent::Dropped;
        };
        // One connection, to the address just checked, never redirected
        // and never through a proxy that would look the host up again.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(SEND_TIMEOUT)
            .https_only(!self.options.local_test)
            .resolve_to_addrs(&target.host, &target.addrs)
            .build();
        let Ok(client) = client else {
            return Sent::Retry(None);
        };
        let ttl = ttl.as_secs().clamp(1, TTL.as_secs());
        let request = (client.post(target.url))
            .header("ttl", ttl.to_string())
            .header("content-encoding", "aes128gcm")
            .header("content-type", "application/octet-stream")
            .header("urgency", if urgent { "high" } else { "normal" })
            .header("authorization", authorization)
            .body(sealed);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(error = %error.without_url(), "push: the push server couldn't be reached");
                return Sent::Retry(None);
            }
        };
        let after = (response.headers().get("retry-after"))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_after(v, now.as_secs()))
            .map(|after| after.min(RETRY_AFTER_MOST));
        match response.status().as_u16() {
            200..=299 => Sent::Accepted,
            404 | 410 => Sent::Gone,
            status @ (408 | 429 | 500..=599) => {
                tracing::warn!(status, "push: the push server couldn't take an alert now");
                Sent::Retry(after)
            }
            status => {
                tracing::warn!(status, "push: the push server refused an alert");
                Sent::Refused
            }
        }
    }
}

/// How long a push server asked to wait, by `Retry-After` in seconds or as
/// an HTTP date, measured from `now` in Unix seconds.
fn retry_after(value: &str, now: u64) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at =
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc2822).ok()?;
    let at = u64::try_from(at.unix_timestamp()).ok()?;
    Some(Duration::from_secs(at.saturating_sub(now)))
}

/// Whether the phone would raise this alert, and so it is worth a push.
fn pushes(alert: &Alert) -> bool {
    alert.kind.alerts() && !alert.quiet && !alert.schedule_digest_held
}

/// The device's caller as it is now, or None once it is unpaired.
async fn caller(deps: &ServerDeps, device: &DeviceId) -> Option<Caller> {
    let record = deps.hub.device_credential(device).await?;
    (!record.revoked && record.device_id == *device).then_some(Caller {
        principal: Principal::Device { device_id: *device },
        grants: record.grants,
    })
}

/// What a dispatcher has yet to send for one alert.
struct Job {
    /// The clear to send; None to push the alert itself, if it is still
    /// open and unconfirmed then.
    clear: Option<AlertServerFrame>,
    due: Instant,
    tries: u32,
    /// When it is no longer worth sending.
    until: Instant,
}
impl Job {
    fn new(clear: Option<AlertServerFrame>, due: Instant) -> Self {
        Self {
            clear,
            due,
            tries: 0,
            until: due + TTL,
        }
    }
    /// Due again after a failed send, unless it is no longer worth it.
    fn again(mut self, after: Option<Duration>, now: Instant) -> Option<Self> {
        self.tries += 1;
        let exponent = self.tries.saturating_sub(1).min(16);
        let backoff = (RETRY_FIRST * 2u32.pow(exponent)).min(RETRY_MOST);
        self.due = now + backoff.max(after.unwrap_or_default());
        (self.due < self.until).then_some(self)
    }
}

/// After the dispatcher fell behind and followed the alerts again: those
/// raised since it began that the phone neither confirmed nor was pushed
/// are pushed now, as their events may have been missed.
async fn catch_up(
    pusher: &Pusher,
    deps: &ServerDeps,
    caller: &Caller,
    device: &DeviceId,
    began: i64,
    pending: &mut HashMap<AttentionId, Job>,
) {
    let Ok((alerts, _)) = deps.hub.open_alerts_with_digest(caller, true, true).await else {
        return;
    };
    let due = Instant::now() + pusher.options.wait;
    for alert in alerts {
        let id = alert.attention_id;
        if !pushes(&alert)
            || alert.created_at.millis() < began - RECENT_MS
            || pending.contains_key(&id)
            || pusher.was_received(device, &id)
            || pusher.was_pushed(device, &id)
        {
            continue;
        }
        pending.insert(id, Job::new(None, due));
    }
}

/// Follows one device's alerts and pushes each it doesn't confirm in time.
async fn dispatch(
    pusher: Arc<Pusher>,
    deps: ServerDeps,
    device: DeviceId,
    run: u64,
    stop: CancellationToken,
) {
    // Alerts to push, or clears, and when.
    let mut pending: HashMap<AttentionId, Job> = HashMap::new();
    let began = deps.clock.now().millis();
    let mut refusals = 0u32;
    // Since when no send has reached the push server.
    let mut failing: Option<Instant> = None;
    let mut first = true;
    loop {
        let Some(caller) = caller(&deps, &device).await else {
            // Unpaired: its registration goes with it.
            pusher.finish(&device, run, None, None);
            return;
        };
        let mut live = match deps.hub.subscribe(&caller, None).await {
            Ok(subscription) => subscription.live,
            Err(_) => {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(BACKOFF) => continue,
                }
            }
        };
        if !std::mem::take(&mut first) {
            catch_up(&pusher, &deps, &caller, &device, began, &mut pending).await;
        }
        let mut recheck = tokio::time::interval(RECHECK);
        recheck.reset();
        'live: loop {
            let next = pending.values().map(|job| job.due).min();
            tokio::select! {
                biased;
                _ = stop.cancelled() => return,
                _ = recheck.tick() => {
                    match crate::push::caller(&deps, &device).await {
                        Some(now) if now.grants == caller.grants => {}
                        // Grants changed: follow again with the new ones.
                        _ => break 'live,
                    }
                }
                () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                    let now = Instant::now();
                    let mut due: Vec<(AttentionId, Instant)> = (pending.iter())
                        .filter(|(_, job)| job.due <= now)
                        .map(|(id, job)| (*id, job.due))
                        .collect();
                    due.sort_by_key(|(_, at)| *at);
                    for (id, _) in due {
                        // A clear may have taken its place during a send.
                        let Some(job) = pending.remove(&id) else { continue };
                        let Some(push) = pusher.registration(&device) else { return };
                        let ttl = job.until.saturating_duration_since(Instant::now());
                        let (frame, urgent) = match &job.clear {
                            Some(clear) => (clear.clone(), false),
                            None => {
                                if pusher.was_received(&device, &id) {
                                    continue;
                                }
                                let alert = deps.hub.alert_with_digest(&caller, id, true, true).await;
                                let Ok(Some(alert)) = alert else { continue };
                                if !pushes(&alert) || alert.created_at.millis() < began - RECENT_MS {
                                    continue;
                                }
                                (AlertServerFrame::Raised { alert: Box::new(alert) }, true)
                            }
                        };
                        let sent = pusher.send(&device, &push, frame, urgent, ttl).await;
                        let stop_with = |why| pusher.finish(&device, run, Some(&push.endpoint), Some(why));
                        let again = match sent {
                            Sent::Accepted => {
                                refusals = 0;
                                failing = None;
                                if job.clear.is_none() {
                                    pusher.pushed(&device, id);
                                }
                                None
                            }
                            Sent::Dropped => None,
                            Sent::Gone => {
                                stop_with(PushStop::Gone);
                                return;
                            }
                            Sent::NotAllowed => {
                                stop_with(PushStop::NotAllowed);
                                return;
                            }
                            Sent::Refused => {
                                refusals += 1;
                                if refusals >= REFUSALS {
                                    stop_with(PushStop::Refused);
                                    return;
                                }
                                job.again(None, Instant::now())
                            }
                            Sent::Retry(after) => {
                                let since = *failing.get_or_insert_with(Instant::now);
                                if since.elapsed() >= TTL {
                                    stop_with(PushStop::Unreachable);
                                    return;
                                }
                                job.again(after, Instant::now())
                            }
                        };
                        // Unless answered meanwhile, which queued its clear.
                        if let Some(job) = again {
                            pending.entry(id).or_insert(job);
                        }
                    }
                }
                received = live.recv() => match received {
                    Ok(Outbound::Event(envelope)) => {
                        let (id, clear) = match &envelope.event {
                            Event::AttentionUpserted { item } if item.alert_handled_at.is_some() && item.resolved_at.is_none() => {
                                (item.attention_id, Some(AlertServerFrame::Handled { attention_id: item.attention_id }))
                            }
                            Event::AttentionUpserted { item } if item.resolved_at.is_some() => {
                                (item.attention_id, Some(AlertServerFrame::Resolved { attention_id: item.attention_id }))
                            }
                            Event::AttentionUpserted { item } => (item.attention_id, None),
                            Event::AttentionResolved { attention_id } => {
                                (*attention_id, Some(AlertServerFrame::Resolved { attention_id: *attention_id }))
                            }
                            _ => continue,
                        };
                        match clear {
                            Some(frame) => {
                                // Not yet pushed: nothing to clear.
                                pending.remove(&id);
                                if pusher.clearing(&device, &id) {
                                    pending.insert(id, Job::new(Some(frame), Instant::now()));
                                }
                            }
                            None if !pusher.was_pushed(&device, &id) => {
                                pending.entry(id).or_insert_with(|| Job::new(None, Instant::now() + pusher.options.wait));
                            }
                            None => {}
                        }
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => break 'live,
                    Err(RecvError::Closed) => {
                        tokio::select! {
                            _ = stop.cancelled() => return,
                            _ = tokio::time::sleep(BACKOFF) => break 'live,
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_names_push_servers_or_turns_pushing_off() {
        assert_eq!(servers(None), Some(Servers::Any));
        assert_eq!(servers(Some(" ")), Some(Servers::Any));
        assert_eq!(servers(Some("off")), None);
        assert_eq!(servers(Some("OFF")), None);
        assert_eq!(
            servers(Some(
                "ntfy.sh, https://Push.Example.TEST/path ,push.home.arpa., "
            )),
            Some(Servers::Only(vec![
                "ntfy.sh".into(),
                "push.example.test".into(),
                "push.home.arpa".into()
            ]))
        );
    }

    #[test]
    fn only_public_addresses_are_sent_to_unless_the_owner_named_the_server() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        for public in [
            "1.1.1.1",
            "93.184.215.14",
            "2606:4700::1111",
            "64:ff9b::808:808",
        ] {
            assert_eq!(reach(ip(public)), Reach::Public, "{public}");
        }
        for private in [
            "10.0.0.1",
            "172.16.4.4",
            "192.168.1.10",
            "100.100.1.1",
            "fd7a:115c:a1e0::1",
            "::ffff:192.168.1.1",
            "2002:c0a8:0101::1",
            "64:ff9b:1::808:808",
            "64:ff9b:1:c0a8:101::",
            "::ffff:0:808:808",
            "::ffff:0:c0a8:101",
        ] {
            assert_eq!(reach(ip(private)), Reach::Private, "{private}");
        }
        for never in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "2001:0:4136:e378::1",
            "::127.0.0.1",
            "::ffff:0:7f00:1",
        ] {
            assert_eq!(reach(ip(never)), Reach::Never, "{never}");
        }
    }

    #[test]
    fn a_push_server_may_ask_to_wait_in_seconds_or_until_a_date() {
        let now = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT
        assert_eq!(retry_after(" 120 ", now), Some(Duration::from_secs(120)));
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:51:37 GMT", now),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:00:00 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after("soon", now), None);
    }

    #[test]
    fn a_push_file_from_the_relay_build_keeps_its_key_and_drops_its_phones() {
        let memory = Memory::default();
        let first = Pusher::open(Box::new(memory.clone()), Options::new(Servers::Any)).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&memory.0.lock().unwrap().clone().unwrap()).unwrap();
        let signer = saved["signer"].clone();
        // The relay build saved only its key and each phone's relay entry.
        saved = serde_json::json!({
            "signer": signer,
            "devices": { DeviceId::new().to_string(): { "relay": "https://relay.example", "token": "t" } },
        });
        *memory.0.lock().unwrap() = Some(serde_json::to_vec(&saved).unwrap());
        let again = Pusher::open(Box::new(memory.clone()), Options::new(Servers::Any)).unwrap();
        assert_eq!(again.signer(), first.signer());
        let saved: serde_json::Value =
            serde_json::from_slice(&memory.0.lock().unwrap().clone().unwrap()).unwrap();
        assert!(saved["devices"].as_object().is_none_or(|d| d.is_empty()));
        assert!(saved["vapid"].is_string());
        // Anything else unreadable still is.
        *memory.0.lock().unwrap() = Some(b"{\"devices\": {}}".to_vec());
        assert!(Pusher::open(Box::new(memory.clone()), Options::new(Servers::Any)).is_err());
    }

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Option<Vec<u8>>>>);
    impl SecretStore for Memory {
        fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
            Ok(self.0.lock().unwrap().clone().map(Zeroizing::new))
        }
        fn save(&self, bytes: &[u8], _replace: bool) -> Result<()> {
            *self.0.lock().unwrap() = Some(bytes.to_vec());
            Ok(())
        }
    }

    fn pusher(servers: Servers) -> Arc<Pusher> {
        Pusher::open(Box::<Memory>::default(), Options::new(servers)).unwrap()
    }

    fn registration(endpoint: &str) -> PushRegistration {
        let (receiver, _) = push::Receiver::generate(&SystemRandom::new()).unwrap();
        PushRegistration {
            endpoint: endpoint.into(),
            key: receiver.public_base64(),
            auth: receiver.auth_base64(),
        }
    }

    #[tokio::test]
    async fn a_reason_given_once_is_checked_afresh_unless_the_address_is_dead() {
        let memory = Memory::default();
        let device = DeviceId::new();
        let push = registration("https://1.1.1.1/up/abc");
        let pusher = Pusher::open(Box::new(memory.clone()), Options::new(Servers::Any)).unwrap();
        let accepted = pusher.register(device, push.clone()).await.unwrap();
        assert!(matches!(accepted, Some(AlertServerFrame::Push { .. })));
        drop(pusher);
        // The owner now names only another push server: the saved address
        // stops, and the phone hears why when it next offers it.
        let only = Servers::Only(vec!["push.example.test".into()]);
        drop(Pusher::open(Box::new(memory.clone()), Options::new(only)).unwrap());
        let pusher = Pusher::open(Box::new(memory.clone()), Options::new(Servers::Any)).unwrap();
        let stopped = |reason| Some(AlertServerFrame::PushStopped { reason });
        assert_eq!(
            pusher.registration(&device),
            None,
            "nothing goes to a stopped address"
        );
        assert_eq!(
            pusher.register(device, push.clone()).await.unwrap(),
            stopped(PushStop::NotAllowed)
        );
        // Told once; offered again, it is checked afresh.
        let again = pusher.register(device, push.clone()).await.unwrap();
        assert!(matches!(again, Some(AlertServerFrame::Push { .. })));

        // An address the push server no longer knows stays refused until
        // the phone brings a new one.
        pusher.state().devices.get_mut(&device).unwrap().trouble = Some(PushStop::Gone);
        for _ in 0..2 {
            assert_eq!(
                pusher.register(device, push.clone()).await.unwrap(),
                stopped(PushStop::Gone)
            );
        }
        let renewed = registration("https://1.1.1.1/up/new");
        let taken = pusher.register(device, renewed.clone()).await.unwrap();
        assert!(matches!(taken, Some(AlertServerFrame::Push { .. })));
        assert_eq!(pusher.registration(&device), Some(renewed));
    }

    #[tokio::test]
    async fn push_addresses_are_https_public_and_on_the_owner_list() {
        let any = pusher(Servers::Any);
        let refused = |p: &Pusher, url: &str| p.allowed(url).err();
        assert_eq!(refused(&any, "https://push.example.test/up/abc"), None);
        for bad in [
            "http://push.example.test/up",
            "https://user:pw@push.example.test/up",
            "https://push.example.test/up#x",
            "ftp://push.example.test/up",
            "not a url",
        ] {
            assert_eq!(refused(&any, bad), Some(PushStop::NotAllowed), "{bad}");
        }
        let long = format!(
            "https://push.example.test/{}",
            "a".repeat(MAX_PUSH_ENDPOINT)
        );
        assert_eq!(refused(&any, &long), Some(PushStop::NotAllowed));
        // Literal addresses are checked without a lookup.
        for never in [
            "https://127.0.0.1/up",
            "https://[::1]/up",
            "https://169.254.169.254/x",
        ] {
            assert!(
                matches!(any.target(never).await, Err(PushStop::NotAllowed)),
                "{never}"
            );
        }
        assert!(matches!(
            any.target("https://192.168.1.5/up").await,
            Err(PushStop::NotAllowed)
        ));
        assert!(any.target("https://1.1.1.1/up").await.is_ok());

        let only = pusher(Servers::Only(vec![
            "192.168.1.5".into(),
            "push.example.test".into(),
        ]));
        assert_eq!(
            refused(&only, "https://ntfy.sh/up"),
            Some(PushStop::NotAllowed)
        );
        assert_eq!(refused(&only, "https://PUSH.example.test./up"), None);
        // A server the owner named may be on their own network, never on
        // this computer.
        assert!(only.target("https://192.168.1.5/up").await.is_ok());
        let loopback = pusher(Servers::Only(vec!["127.0.0.1".into()]));
        assert!(matches!(
            loopback.target("https://127.0.0.1/up").await,
            Err(PushStop::NotAllowed)
        ));
    }

    #[test]
    fn confirmed_alerts_are_remembered_within_bounds() {
        let mut received = Tracked::default();
        let first = AttentionId::new();
        received.add(first, MAX_RECEIVED);
        received.add(first, MAX_RECEIVED);
        assert_eq!(received.order.len(), 1);
        for _ in 0..MAX_RECEIVED {
            received.add(AttentionId::new(), MAX_RECEIVED);
        }
        assert_eq!(received.order.len(), MAX_RECEIVED);
        assert!(!received.ids.contains(&first));
        let last = *received.order.back().unwrap();
        assert!(received.take(&last));
        assert!(!received.take(&last));
        assert_eq!(received.order.len(), MAX_RECEIVED - 1);
    }

    #[test]
    fn a_failed_send_waits_longer_each_time_until_not_worth_it() {
        let now = Instant::now();
        let job = Job::new(None, now);
        let job = job.again(None, now).unwrap();
        assert_eq!(job.due, now + RETRY_FIRST);
        let job = job.again(None, now).unwrap();
        assert_eq!(job.due, now + RETRY_FIRST * 2);
        // The push server's own wait, when longer, is kept.
        let job = job.again(Some(Duration::from_secs(120)), now).unwrap();
        assert_eq!(job.due, now + Duration::from_secs(120));
        let mut job = job;
        for _ in 0..20 {
            job = job.again(None, now).unwrap();
        }
        assert_eq!(job.due, now + RETRY_MOST);
        // Past the alert's lifetime, it goes.
        assert!(job.again(None, now + TTL).is_none());
    }
}
