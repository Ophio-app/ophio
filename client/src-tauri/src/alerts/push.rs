// SPDX-License-Identifier: Apache-2.0
//! Alerts pushed through the person's own push app while the phone can't
//! reach a computer.
//!
//! With "Alerts when away" on, the watcher asks the phone's UnifiedPush
//! distributor (a push app such as ntfy) for an address for each computer
//! that offers push, one per computer, and gives the computer that address
//! and the keys that go with it. The computer locks each alert the phone
//! doesn't confirm within a few seconds for those keys (RFC 8291), signs it,
//! and posts it to the address as standard Web Push. The push server and
//! the push app carry it without being able to read it; the push library
//! unlocks it on the phone.
//!
//! Here it is checked and given to the watcher's own book, as if it had
//! come over the watcher's connection: the person's choices for each type,
//! folding by project and the rule that nothing shows twice all apply. A
//! push older than the computer's last full list, one already taken, or one
//! raising an alert already answered changes nothing.
use super::{Book, Changes, Computer, Shade, lock};
use crate::{error::Result, profiles::Profiles};
use protocol::{
    AttentionId,
    alerts::{AlertClientFrame, AlertServerFrame, PushRegistration, PushStop},
    time::Timestamp,
};
use push::Window;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};

/// How many answered alerts are remembered for each computer, so a push
/// raising one that arrives late is ignored.
const MAX_CLEARED: usize = 256;
/// An uncompressed P-256 public key, as the push library gives it.
const PUBLIC_KEY_LEN: usize = 65;

/// What the push app gave for one computer, as the phone's push code saved
/// it. The address and keys are secrets: anyone with them can wake the
/// phone, so they never reach a log.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Registration {
    /// An address, and the keys alerts are locked for.
    Ready {
        endpoint: String,
        key: String,
        auth: String,
        /// The computer's VAPID key it was asked for.
        vapid: String,
    },
    /// The push app couldn't give one: `network`, `action_required`,
    /// `vapid_required`, `internal_error` or `other`.
    Failed { failed: String, vapid: String },
}
impl Registration {
    fn vapid(&self) -> &str {
        match self {
            Self::Ready { vapid, .. } | Self::Failed { vapid, .. } => vapid,
        }
    }
}
impl std::fmt::Debug for Registration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready { .. } => f.write_str("Registration::Ready(..)"),
            Self::Failed { failed, .. } => write!(f, "Registration::Failed({failed})"),
        }
    }
}

/// The phone's UnifiedPush connector, one registration ("instance") for
/// each computer, by profile id. Every call may block briefly; none waits
/// for the push app, which answers later and then nudges the watcher.
pub trait PushVault: Send + Sync {
    /// Whether a push app is installed and chosen, so registering can work.
    fn available(&self) -> bool;
    /// What the push app gave for `id`. None until it answers.
    fn registration(&self, id: &str) -> Option<Registration>;
    /// Asks the push app for an address for `id`, to be pushed to with the
    /// computer's VAPID key `vapid`. Replaces any earlier one.
    fn register(&self, id: &str, vapid: &str);
    /// Drops `id`'s registration, here and in the push app.
    fn forget(&self, id: &str);
    /// "Alerts when away" was turned off: every registration goes.
    fn off(&self);
}

static VAULT: Mutex<Option<Arc<dyn PushVault>>> = Mutex::new(None);

/// The phone's push connector, from the watcher's start on.
pub fn use_vault(vault: Arc<dyn PushVault>) {
    *lock(&VAULT) = Some(vault);
}
pub(super) fn vault() -> Option<Arc<dyn PushVault>> {
    lock(&VAULT).clone()
}

/// What a computer's latest list said of push, since the watcher started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Offered {
    /// It doesn't push: it needs an update.
    TooOld,
    /// It could, but pushing is off there.
    Off,
    /// It pushes, with this VAPID key.
    Key(String),
}

/// How alerts while away are doing for one computer, as Settings shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PushStatus {
    /// The computer took the phone's address: its alerts come while away.
    Working,
    /// The push app or the computer hasn't answered yet.
    Waiting,
    /// The computer needs an update to push.
    TooOld,
    /// Pushing is off on that computer.
    Off,
    /// The computer won't send to this push server.
    NotAllowed,
    /// The push server refused the computer's alerts.
    Refused,
    /// The computer couldn't reach the push server.
    Unreachable,
    /// The push app couldn't give an address for this computer.
    Failed,
    /// A reason from a newer computer.
    Other,
}

/// The person's choice, and what the phone keeps for each computer.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Pushes {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) on: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    computers: BTreeMap<String, Pushed>,
    /// What each computer's latest list said of push.
    #[serde(skip)]
    offers: BTreeMap<String, Offered>,
    /// Computers the push app couldn't give an address for.
    #[serde(skip)]
    failed: BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Pushed {
    /// The public key, base64url, the computer was last given: pushes are
    /// signed over it.
    key: String,
    /// The computer's signing key, base64url, once it took the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signer: Option<String>,
    /// Why the computer said it can't push, until it takes an address again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<PushStop>,
    /// The computer's time, in milliseconds, of its last full list: a push
    /// it sent before then says nothing the list didn't.
    #[serde(default)]
    listed: u64,
    /// The pushes already taken.
    #[serde(default)]
    window: Window,
    /// Alerts answered lately, newest last.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    cleared: VecDeque<AttentionId>,
}

impl Pushes {
    pub(super) fn is_empty(&self) -> bool {
        !self.on && self.computers.is_empty()
    }
    /// By profile, how alerts while away are doing for each computer heard
    /// from since the watcher started, or that said it stopped. Empty while
    /// they are off. `ready` gives the public key of the address the push
    /// app holds for a computer now, as [`ready`] does: one the computer
    /// took counts as working only while the push app still holds it.
    pub(super) fn statuses(
        &self,
        ready: &dyn Fn(&str) -> Option<String>,
    ) -> BTreeMap<String, PushStatus> {
        if !self.on {
            return BTreeMap::new();
        }
        let ids: BTreeSet<&String> = self.offers.keys().chain(self.computers.keys()).collect();
        (ids.into_iter())
            .filter_map(|id| {
                let status = match self.status(id)? {
                    // The push app dropped it: the next connection asks
                    // for a new one.
                    PushStatus::Working
                        if ready(id).as_deref()
                            != self.computers.get(id).map(|p| p.key.as_str()) =>
                    {
                        PushStatus::Waiting
                    }
                    status => status,
                };
                Some((id.clone(), status))
            })
            .collect()
    }
    fn status(&self, id: &str) -> Option<PushStatus> {
        match self.offers.get(id) {
            Some(Offered::TooOld) => return Some(PushStatus::TooOld),
            Some(Offered::Off) => return Some(PushStatus::Off),
            _ if self.failed.contains(id) => return Some(PushStatus::Failed),
            _ => {}
        }
        let pushed = self.computers.get(id);
        let status = match pushed.and_then(|p| p.stopped) {
            // The phone asks its push app for a new address by itself.
            Some(PushStop::Gone) => PushStatus::Waiting,
            Some(PushStop::Refused) => PushStatus::Refused,
            Some(PushStop::Unreachable) => PushStatus::Unreachable,
            Some(PushStop::NotAllowed) => PushStatus::NotAllowed,
            Some(PushStop::Off) => PushStatus::Off,
            Some(PushStop::Other) => PushStatus::Other,
            None if pushed.is_some_and(|p| p.signer.is_some()) => PushStatus::Working,
            None if self.offers.contains_key(id) => PushStatus::Waiting,
            None => return None,
        };
        Some(status)
    }
    /// Whether alerts from `profile_id` come while away, so the shade
    /// needn't say they are paused while it can't be reached. `ready` is
    /// the public key of the address the push app holds for it now, as
    /// [`ready`] gives: the computer's acceptance counts only for that
    /// address, since the push app can go or drop it without a word.
    pub(super) fn covers(&self, profile_id: &str, ready: Option<&str>) -> bool {
        self.on
            && !self.failed.contains(profile_id)
            && !matches!(
                self.offers.get(profile_id),
                Some(Offered::TooOld | Offered::Off)
            )
            && (self.computers.get(profile_id)).is_some_and(|p| {
                p.signer.is_some() && p.stopped.is_none() && ready == Some(p.key.as_str())
            })
    }
    /// What the computer's latest list said of push.
    fn offered(&mut self, profile_id: &str, offered: Offered) {
        if matches!(offered, Offered::TooOld | Offered::Off)
            && let Some(pushed) = self.computers.get_mut(profile_id)
        {
            // It no longer pushes: it takes the address again once it can.
            pushed.signer = None;
        }
        self.offers.insert(profile_id.to_owned(), offered);
    }
    /// The phone has no address to give the computer, and tells it pushing
    /// is off: what it accepted no longer counts.
    fn dropped(&mut self, profile_id: &str) {
        if let Some(pushed) = self.computers.get_mut(profile_id) {
            pushed.signer = None;
        }
    }
    /// The phone is about to give the computer this key.
    fn giving(&mut self, profile_id: &str, key: &str) {
        self.failed.remove(profile_id);
        let pushed = self.computers.entry(profile_id.to_owned()).or_default();
        if pushed.key != key {
            pushed.key = key.to_owned();
            pushed.signer = None;
        }
    }
    /// The computer took the phone's address, and signs with `signer`.
    pub(super) fn accepted(&mut self, profile_id: &str, signer: &str) {
        let valid = push::decode(signer).is_ok_and(|s| s.len() == 32);
        let Some(pushed) = self.computers.get_mut(profile_id) else {
            return;
        };
        if !valid {
            return;
        }
        // Another key: the computer was set up again, and numbers afresh.
        if pushed.signer.as_deref().is_some_and(|s| s != signer) {
            pushed.window = Window::default();
        }
        pushed.signer = Some(signer.to_owned());
        pushed.stopped = None;
    }
    /// The computer can't push to the phone, for `reason`.
    pub(super) fn stopped(&mut self, profile_id: &str, reason: PushStop) {
        if let Some(pushed) = self.computers.get_mut(profile_id) {
            pushed.stopped = Some(reason);
        }
    }
    /// The computer listed every open alert at `now`, by its clock.
    pub(super) fn listed(&mut self, profile_id: &str, now: Timestamp) {
        if let Some(pushed) = self.computers.get_mut(profile_id) {
            pushed.listed = pushed.listed.max(u64::try_from(now.millis()).unwrap_or(0));
        }
    }
    /// These alerts were answered or went.
    pub(super) fn cleared(&mut self, profile_id: &str, ids: &[AttentionId]) {
        let Some(pushed) = self.computers.get_mut(profile_id) else {
            return;
        };
        for id in ids {
            if !pushed.cleared.contains(id) {
                pushed.cleared.push_back(*id);
            }
        }
        while pushed.cleared.len() > MAX_CLEARED {
            pushed.cleared.pop_front();
        }
    }
    /// Drops what is kept for computers no longer paired, returning whose
    /// registrations to drop from the push app.
    pub(super) fn keep(&mut self, paired: &BTreeSet<String>) -> Vec<String> {
        let gone: BTreeSet<String> = (self.computers.keys())
            .chain(self.offers.keys())
            .filter(|id| !paired.contains(*id))
            .cloned()
            .collect();
        self.computers.retain(|id, _| paired.contains(id));
        self.offers.retain(|id, _| paired.contains(id));
        self.failed.retain(|id| paired.contains(id));
        gone.into_iter().collect()
    }
    /// Turns alerts while away on or off. Off, what is kept for every
    /// computer goes.
    pub(super) fn turn(&mut self, on: bool) {
        self.on = on;
        if !on {
            self.computers.clear();
            self.failed.clear();
        }
    }
    /// The person asked to try again for one computer: its registration is
    /// to be dropped, and a new one given at its next connection.
    pub(super) fn again(&mut self, profile_id: &str) {
        self.failed.remove(profile_id);
        if let Some(pushed) = self.computers.get_mut(profile_id) {
            pushed.signer = None;
            pushed.stopped = None;
        }
    }
}

fn enabled(book: &Book) -> bool {
    book.push.on && book.settings.is_some_and(|s| s.enabled)
}

/// What to tell a computer, once it has listed its alerts, given what its
/// list said of push: with alerts while away on, the address the push app
/// gave for it; otherwise that they are off, as while the push app is gone
/// or hasn't answered, so the computer stops sending to an address that
/// may be dead. The push app nudges the watcher once it answers, and the
/// next connection offers the address. None when the computer doesn't push.
pub(super) async fn offer(
    profile_id: &str,
    offered: Offered,
    watcher: u64,
    vault: Option<Arc<dyn PushVault>>,
) -> Option<AlertClientFrame> {
    let on = super::with_watched_book(watcher, |book| {
        book.push.offered(profile_id, offered.clone());
        enabled(book)
    })?;
    let Offered::Key(vapid) = offered else {
        return None;
    };
    if !on {
        return Some(AlertClientFrame::PushOff);
    }
    // No address to give: the computer is told pushing is off for now.
    let off = |failed: bool| {
        super::with_watched_book(watcher, |book| {
            book.push.dropped(profile_id);
            if failed {
                book.push.failed.insert(profile_id.to_owned());
            }
        })
        .map(|()| AlertClientFrame::PushOff)
    };
    let Some(vault) = vault else {
        return off(false);
    };
    let id = profile_id.to_owned();
    let registration = tokio::task::spawn_blocking(move || {
        if !vault.available() {
            return None;
        }
        match vault.registration(&id) {
            Some(registration) if registration.vapid() == vapid => Some(registration),
            // None yet, or for another of the computer's keys.
            _ => {
                vault.register(&id, &vapid);
                None
            }
        }
    })
    .await
    .ok()
    .flatten();
    let push = match registration {
        Some(Registration::Ready {
            endpoint,
            key,
            auth,
            ..
        }) if push::decode(&key).is_ok_and(|k| k.len() == PUBLIC_KEY_LEN) => PushRegistration {
            endpoint,
            key,
            auth,
        },
        None => return off(false),
        Some(Registration::Ready { .. } | Registration::Failed { .. }) => return off(true),
    };
    // Turned off meanwhile: nothing is kept, and the computer is told so.
    let kept = super::with_watched_book(watcher, |book| {
        let on = enabled(book);
        if on {
            book.push.giving(profile_id, &push.key);
        }
        on
    })?;
    Some(if kept {
        AlertClientFrame::Push { push }
    } else {
        AlertClientFrame::PushOff
    })
}

/// The public key of the address the push app holds for `profile_id` now,
/// if it has a ready one: asked as a computer goes out of reach, since the
/// push app can be removed, or drop the address, without a word.
pub(super) async fn ready(profile_id: &str, vault: Option<Arc<dyn PushVault>>) -> Option<String> {
    let vault = vault?;
    let id = profile_id.to_owned();
    tokio::task::spawn_blocking(move || ready_now(vault.as_ref(), &id))
        .await
        .ok()
        .flatten()
}

/// [`ready`], asked here: it calls into the push library, so not on an
/// async task.
pub(super) fn ready_now(vault: &dyn PushVault, profile_id: &str) -> Option<String> {
    if !vault.available() {
        return None;
    }
    match vault.registration(profile_id)? {
        Registration::Ready { key, .. } => Some(key),
        Registration::Failed { .. } => None,
    }
}

/// The computer said it can't push to the phone. Gone, the push server no
/// longer knows the address: the phone asks its push app for a new one,
/// which it offers once the push app answers.
pub(super) async fn stopped(profile_id: &str, reason: PushStop, vault: Option<Arc<dyn PushVault>>) {
    if reason != PushStop::Gone {
        return;
    }
    let Some(vault) = vault else { return };
    let id = profile_id.to_owned();
    let _ = tokio::task::spawn_blocking(move || vault.forget(&id)).await;
}

/// An alert pushed for the computer `instance` came, unlocked by the push
/// library: `content` is the record without its padding. It is checked and
/// raised or cleared as if it had come over the watcher's connection. True
/// if it was for this phone, and new.
pub fn pushed(data: &Path, instance: &str, content: &[u8], shade: &dyn Shade) -> Result<bool> {
    super::init(data);
    let pushed = super::with_book(|book| {
        if !enabled(book) {
            return None;
        }
        (book.push.computers.get(instance))
            .filter(|p| p.signer.is_some())
            .map(|p| (p.key.clone(), p.signer.clone()))
    })?;
    let Some((key, Some(signer))) = pushed else {
        return Ok(false);
    };
    let profiles = Profiles::open(data.to_path_buf())?;
    let Ok(record) = profiles.get(instance) else {
        return Ok(false);
    };
    let (Ok(public), Ok(signing)) = (push::decode(&key), push::decode(&signer)) else {
        return Ok(false);
    };
    let Ok(signing) = <[u8; 32]>::try_from(signing.as_slice()) else {
        return Ok(false);
    };
    let Ok(message) = push::verify(content, &record.profile.device_id, &public, &signing) else {
        return Ok(false);
    };
    let computer = Computer {
        profile_id: instance.to_owned(),
        name: record.profile.name,
    };
    let mut taken = false;
    let changes = |book: &mut Book, shown: &[String]| {
        let Some(changes) = take(book, &computer, &key, &signer, message, shown) else {
            return Changes::default();
        };
        taken = true;
        changes
    };
    super::settle(shade, changes, |_| ());
    Ok(taken)
}

/// What a checked push changes, unless alerts while away were turned off,
/// the computer's key or the phone's changed, or the push is stale or
/// already taken.
fn take(
    book: &mut Book,
    computer: &Computer,
    key: &str,
    signer: &str,
    message: push::Message,
    shown: &[String],
) -> Option<Changes> {
    if !enabled(book) {
        return None;
    }
    let pushed = book.push.computers.get_mut(&computer.profile_id)?;
    if pushed.signer.as_deref() != Some(signer) || pushed.key != key {
        return None;
    }
    let now = Timestamp::now();
    if !pushed.window.accept(message.seq, now.millis()) {
        return None;
    }
    match &message.frame {
        AlertServerFrame::Raised { alert } => {
            if message.seq <= pushed.listed || pushed.cleared.contains(&alert.attention_id) {
                return None;
            }
        }
        AlertServerFrame::Resolved { .. } | AlertServerFrame::Handled { .. } => {}
        // Never pushed.
        _ => return None,
    }
    Some(super::receive(
        book,
        computer,
        message.frame,
        false,
        shown,
        now,
    ))
}

#[cfg(test)]
mod tests;
