// SPDX-License-Identifier: Apache-2.0
use super::*;
use crate::{
    alerts::{
        Settings, configure,
        tests::{FakeShade, ON, alert, current_watcher, ledger, saved},
        with_book,
    },
    keys::ProtectedKey,
    profiles::{HostProfile, Record},
};
use protocol::{DeviceId, HostId, model::AttentionKind};
use push::{Message, Receiver, Signer};
use ring::rand::SystemRandom;
use std::sync::{
    MutexGuard,
    atomic::{AtomicBool, Ordering},
};

const VAPID: &str = "BVapidKeyOfTheComputer";

/// The phone's push connector, with what the push app answered set by
/// each test.
#[derive(Default)]
struct FakeVault {
    unavailable: AtomicBool,
    registrations: Mutex<BTreeMap<String, Registration>>,
    registered: Mutex<Vec<(String, String)>>,
    forgotten: Mutex<Vec<String>>,
    off: AtomicBool,
}
impl FakeVault {
    fn answer(&self, id: &str, registration: Registration) {
        lock(&self.registrations).insert(id.into(), registration);
    }
}
impl PushVault for FakeVault {
    fn available(&self) -> bool {
        !self.unavailable.load(Ordering::SeqCst)
    }
    fn registration(&self, id: &str) -> Option<Registration> {
        lock(&self.registrations).get(id).cloned()
    }
    fn register(&self, id: &str, vapid: &str) {
        lock(&self.registered).push((id.into(), vapid.into()));
    }
    fn forget(&self, id: &str) {
        lock(&self.registrations).remove(id);
        lock(&self.forgotten).push(id.to_owned());
    }
    fn off(&self) {
        lock(&self.registrations).clear();
        self.off.store(true, Ordering::SeqCst);
    }
}

fn ready(receiver: &Receiver, vapid: &str) -> Registration {
    Registration::Ready {
        endpoint: "https://push.example.test/up/abc".into(),
        key: receiver.public_base64(),
        auth: receiver.auth_base64(),
        vapid: vapid.into(),
    }
}

/// A phone paired with one computer, "p1", which took its address.
struct Phone {
    dir: tempfile::TempDir,
    device: DeviceId,
    receiver: Receiver,
    signer: Signer,
    shade: FakeShade,
    _one: MutexGuard<'static, ()>,
}
impl Phone {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let one = ledger(dir.path());
        let device = DeviceId::new();
        let mut profiles = Profiles::open(dir.path().to_owned()).unwrap();
        profiles
            .insert(
                Record {
                    profile: HostProfile {
                        profile_id: "p1".into(),
                        host_id: HostId::new(),
                        name: "Studio".into(),
                        addresses: vec!["127.0.0.1:47100".into()],
                        cert_sha256: "ab".repeat(32),
                        paired_at: 1,
                        device_id: device,
                        key_protection: "keystore".into(),
                    },
                    key: ProtectedKey::Keystore,
                },
                false,
            )
            .unwrap();
        configure(ON).unwrap();
        let (receiver, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        let signer = Signer::from_seed(&[3; 32]).unwrap();
        with_book(|book| {
            book.push.on = true;
            book.push.giving("p1", &receiver.public_base64());
            book.push.accepted("p1", &push::encode(&signer.public()));
        })
        .unwrap();
        Phone {
            dir,
            device,
            receiver,
            signer,
            shade: FakeShade::default(),
            _one: one,
        }
    }
    /// What the push library hands the app: the alert sealed for this
    /// phone, unlocked again.
    fn seal(&self, frame: AlertServerFrame, seq: u64) -> Vec<u8> {
        let message = Message { seq, frame };
        let sealed = push::seal(
            &message,
            &self.device,
            &self.receiver.recipient(),
            &self.signer,
            &SystemRandom::new(),
        )
        .unwrap();
        push::decrypt(&sealed, &self.receiver).unwrap().to_vec()
    }
    fn pushed(&self, content: &[u8]) -> bool {
        pushed(self.dir.path(), "p1", content, &self.shade).unwrap()
    }
}

fn now() -> u64 {
    u64::try_from(Timestamp::now().millis()).unwrap()
}

fn raised(alert: &protocol::alerts::Alert) -> AlertServerFrame {
    AlertServerFrame::Raised {
        alert: Box::new(alert.clone()),
    }
}

fn tag(alert: &protocol::alerts::Alert) -> String {
    super::super::tag("p1", &alert.attention_id)
}

fn statuses() -> BTreeMap<String, PushStatus> {
    crate::alerts::push_state().unwrap().1
}

#[test]
fn a_pushed_alert_shows_once() {
    let phone = Phone::new();
    let question = alert(AttentionKind::Question, 1);
    let first = now();
    let content = phone.seal(raised(&question), first);
    assert!(phone.pushed(&content));
    assert_eq!(phone.shade.shown(), vec![tag(&question)]);
    assert_eq!(phone.shade.sounded(), 1);
    // The same push again, as a replay: refused.
    assert!(!phone.pushed(&content));
    // The same alert pushed again, or then arriving directly: shown once.
    assert!(phone.pushed(&phone.seal(raised(&question), first + 1)));
    let at = Timestamp::now();
    let came = super::super::settle(
        &phone.shade,
        |book, shown| {
            super::super::receive(
                book,
                &super::super::tests::computer(),
                raised(&question),
                false,
                shown,
                at,
            )
        },
        |_| (),
    );
    assert!(came.is_some());
    assert_eq!(phone.shade.shown(), vec![tag(&question)]);
    assert_eq!(phone.shade.sounded(), 1);
    // What was taken is remembered across a restart.
    let book = saved(phone.dir.path());
    assert!(!(book.push.computers["p1"].window.clone()).accept(first, Timestamp::now().millis()));
    // A push for another computer's registration isn't this one's.
    let other = pushed(
        phone.dir.path(),
        "p2",
        &phone.seal(raised(&question), first + 2),
        &phone.shade,
    )
    .unwrap();
    assert!(!other);
}

#[test]
fn a_pushed_clear_takes_the_alert_away_and_keeps_it_away() {
    let phone = Phone::new();
    let question = alert(AttentionKind::Question, 1);
    let first = now();
    let raise = phone.seal(raised(&question), first);
    let clear = phone.seal(
        AlertServerFrame::Resolved {
            attention_id: question.attention_id,
        },
        first + 1,
    );
    assert!(phone.pushed(&raise));
    assert!(phone.pushed(&clear));
    assert!(phone.shade.shown().is_empty());
    // Delivered out of order: the clear first, then the alert it clears.
    let late = alert(AttentionKind::Approval, 1);
    let late_raise = phone.seal(raised(&late), first + 2);
    let late_clear = phone.seal(
        AlertServerFrame::Handled {
            attention_id: late.attention_id,
        },
        first + 3,
    );
    assert!(phone.pushed(&late_clear));
    assert!(!phone.pushed(&late_raise));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn a_push_older_than_the_computers_last_list_is_ignored() {
    let phone = Phone::new();
    let question = alert(AttentionKind::Question, 1);
    let sent = now();
    let content = phone.seal(raised(&question), sent);
    // The phone reached the computer after the push was sent, and the list
    // no longer names the alert: it was answered meanwhile.
    let listed = AlertServerFrame::Open {
        alerts: vec![],
        now: Timestamp(i64::try_from(sent).unwrap() + 10),
        gone: vec![],
        handled: true,
        features: vec![],
        push_key: None,
    };
    let at = Timestamp::now();
    super::super::settle(
        &phone.shade,
        |book, shown| {
            super::super::receive(
                book,
                &super::super::tests::computer(),
                listed,
                false,
                shown,
                at,
            )
        },
        |_| (),
    );
    assert!(!phone.pushed(&content));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn a_tampered_push_is_refused() {
    let phone = Phone::new();
    let content = phone.seal(raised(&alert(AttentionKind::Question, 1)), now());
    let mut bytes = content.clone();
    bytes[content.len() / 2] ^= 1;
    assert!(!phone.pushed(&bytes));
    // Cut short, or not a push at all.
    assert!(!phone.pushed(&content[..content.len() - 4]));
    assert!(!phone.pushed(b"not a push"));
    assert!(!phone.pushed(&[]));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn a_push_sealed_for_another_phone_or_signed_by_another_computer_is_refused() {
    let phone = Phone::new();
    let question = raised(&alert(AttentionKind::Question, 1));
    let message = Message {
        seq: now(),
        frame: question,
    };
    // Locked for another phone's key: signed over that key, not this one's.
    let (other, _) = Receiver::generate(&SystemRandom::new()).unwrap();
    let theirs = push::seal(
        &message,
        &phone.device,
        &other.recipient(),
        &phone.signer,
        &SystemRandom::new(),
    )
    .unwrap();
    assert!(!phone.pushed(&push::decrypt(&theirs, &other).unwrap()));
    // Locked for this phone, but named for another pairing.
    let elsewhere = push::seal(
        &message,
        &DeviceId::new(),
        &phone.receiver.recipient(),
        &phone.signer,
        &SystemRandom::new(),
    )
    .unwrap();
    assert!(!phone.pushed(&push::decrypt(&elsewhere, &phone.receiver).unwrap()));
    // Locked for this phone by someone who learned its address and keys,
    // not the computer: the signature doesn't check.
    let forged = push::seal(
        &message,
        &phone.device,
        &phone.receiver.recipient(),
        &Signer::from_seed(&[9; 32]).unwrap(),
        &SystemRandom::new(),
    )
    .unwrap();
    assert!(!phone.pushed(&push::decrypt(&forged, &phone.receiver).unwrap()));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn nothing_is_taken_with_push_or_alerts_off() {
    let phone = Phone::new();
    let question = alert(AttentionKind::Question, 1);
    configure(Settings {
        enabled: false,
        ..ON
    })
    .unwrap();
    assert!(!phone.pushed(&phone.seal(raised(&question), now())));
    configure(ON).unwrap();
    with_book(|book| book.push.on = false).unwrap();
    assert!(!phone.pushed(&phone.seal(raised(&question), now() + 1)));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn a_push_for_a_computer_no_longer_paired_is_refused() {
    let phone = Phone::new();
    let mut profiles = Profiles::open(phone.dir.path().to_owned()).unwrap();
    profiles.remove("p1").unwrap();
    assert!(!phone.pushed(&phone.seal(raised(&alert(AttentionKind::Question, 1)), now())));
    assert!(phone.shade.shown().is_empty());
}

#[test]
fn a_push_after_the_computer_stopped_or_the_key_changed_is_still_checked() {
    let phone = Phone::new();
    let question = alert(AttentionKind::Question, 1);
    // A computer that said it stopped still signs what it sent before.
    with_book(|book| book.push.stopped("p1", PushStop::Refused)).unwrap();
    assert!(phone.pushed(&phone.seal(raised(&question), now())));
    // The push app gave a new key: a push signed over the old one is not
    // taken, as the computer hasn't taken the new one yet.
    let (newer, _) = Receiver::generate(&SystemRandom::new()).unwrap();
    with_book(|book| book.push.giving("p1", &newer.public_base64())).unwrap();
    let other = alert(AttentionKind::Approval, 1);
    assert!(!phone.pushed(&phone.seal(raised(&other), now() + 1)));
}

/// Runs `f` on a watcher of its own, in a phone with alerts on.
fn watching(f: impl AsyncFnOnce(u64, Arc<FakeVault>)) {
    let dir = tempfile::tempdir().unwrap();
    // Held outside the async block: it keeps other tests off the ledger.
    let _one = ledger(dir.path());
    configure(ON).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let vault = Arc::new(FakeVault::default());
    use_vault(vault.clone());
    runtime.block_on(async {
        f(current_watcher(), vault).await;
    });
    *lock(&VAULT) = None;
}

fn key() -> Offered {
    Offered::Key(VAPID.into())
}

#[test]
fn the_phone_offers_the_push_apps_address_for_each_computer() {
    watching(async |watcher, vault| {
        let dyn_vault = || Some(vault.clone() as Arc<dyn PushVault>);
        // Off: a computer that pushes is told so; one that can't isn't.
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(
            offer("p2", Offered::TooOld, watcher, dyn_vault()).await,
            None
        );
        // Nothing shows while off.
        assert!(statuses().is_empty());
        crate::alerts::set_push(true).unwrap();
        // On: the push app is asked for an address with the computer's
        // VAPID key, and the computer is told pushing is off until it
        // answers.
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(
            *lock(&vault.registered),
            vec![("p1".to_owned(), VAPID.to_owned())]
        );
        assert_eq!(
            statuses(),
            BTreeMap::from([
                ("p1".into(), PushStatus::Waiting),
                ("p2".into(), PushStatus::TooOld)
            ])
        );
        // It answered: the address and keys go to the computer.
        let (receiver, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        vault.answer("p1", ready(&receiver, VAPID));
        let Some(AlertClientFrame::Push { push: given }) =
            offer("p1", key(), watcher, dyn_vault()).await
        else {
            panic!("the push app's address")
        };
        assert_eq!(given.endpoint, "https://push.example.test/up/abc");
        assert_eq!(given.key, receiver.public_base64());
        assert!(push::Recipient::from_base64(&given.key, &given.auth).is_ok());
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        // The computer took it.
        let signer = push::encode(&[1; 32]);
        with_book(|book| book.push.accepted("p1", &signer)).unwrap();
        assert_eq!(statuses()["p1"], PushStatus::Working);
        let key_now = receiver.public_base64();
        assert!(with_book(|book| book.push.covers("p1", Some(&key_now))).unwrap());
        // The computer's VAPID key changed: the push app is asked again,
        // and what the computer took no longer counts.
        let rekeyed = Offered::Key("BAnotherKey".into());
        assert_eq!(
            offer("p1", rekeyed, watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(lock(&vault.registered).len(), 2);
        assert!(!with_book(|book| book.push.covers("p1", Some(&key_now))).unwrap());
        // The push app couldn't give one.
        vault.answer(
            "p3",
            Registration::Failed {
                failed: "network".into(),
                vapid: VAPID.into(),
            },
        );
        assert_eq!(
            offer("p3", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(statuses()["p3"], PushStatus::Failed);
        // A computer with pushing off says so.
        assert_eq!(offer("p4", Offered::Off, watcher, dyn_vault()).await, None);
        assert_eq!(statuses()["p4"], PushStatus::Off);
        // With no push app, or no connector, nothing is asked, and the
        // computer is told pushing is off.
        let before = lock(&vault.registered).len();
        let unavailable: Arc<dyn PushVault> = Arc::new(FakeVault {
            unavailable: AtomicBool::new(true),
            ..FakeVault::default()
        });
        assert_eq!(
            offer("p5", key(), watcher, Some(unavailable)).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(
            offer("p5", key(), watcher, None).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(lock(&vault.registered).len(), before);
        // With alerts off, the computer is told not to push.
        configure(Settings {
            enabled: false,
            ..ON
        })
        .unwrap();
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
    });
}

#[test]
fn a_computer_that_stops_pushing_is_no_longer_counted_on() {
    watching(async |watcher, vault| {
        let dyn_vault = || Some(vault.clone() as Arc<dyn PushVault>);
        crate::alerts::set_push(true).unwrap();
        let (receiver, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        vault.answer("p1", ready(&receiver, VAPID));
        assert!(offer("p1", key(), watcher, dyn_vault()).await.is_some());
        let signer = push::encode(&[1; 32]);
        with_book(|book| book.push.accepted("p1", &signer)).unwrap();
        let held = receiver.public_base64();
        let covers = || with_book(|book| book.push.covers("p1", Some(&held))).unwrap();
        // Each reason the computer gives shows, and the computer's alerts
        // are said to be paused again while it can't be reached.
        for (reason, status) in [
            (PushStop::Refused, PushStatus::Refused),
            (PushStop::Unreachable, PushStatus::Unreachable),
            (PushStop::NotAllowed, PushStatus::NotAllowed),
            (PushStop::Off, PushStatus::Off),
            (PushStop::Other, PushStatus::Other),
        ] {
            with_book(|book| book.push.stopped("p1", reason)).unwrap();
            assert_eq!(statuses()["p1"], status);
            assert!(!covers());
            // Taking an address again counts once more.
            with_book(|book| book.push.accepted("p1", &signer)).unwrap();
            assert!(covers());
        }
        // Gone: the push app is asked for a new address.
        with_book(|book| book.push.stopped("p1", PushStop::Gone)).unwrap();
        stopped("p1", PushStop::Gone, dyn_vault()).await;
        assert_eq!(*lock(&vault.forgotten), vec!["p1".to_owned()]);
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(lock(&vault.registered).len(), 1);
        // Other reasons keep the address: the computer may take it again.
        stopped("p1", PushStop::Refused, dyn_vault()).await;
        assert_eq!(lock(&vault.forgotten).len(), 1);
        // A computer whose newest list offers no push isn't counted on.
        with_book(|book| book.push.accepted("p1", &signer)).unwrap();
        assert!(
            offer("p1", Offered::TooOld, watcher, dyn_vault())
                .await
                .is_none()
        );
        assert!(!covers());
    });
}

#[test]
fn a_push_app_that_drops_the_address_after_the_computer_took_it_is_not_counted_on() {
    watching(async |watcher, vault| {
        let dyn_vault = || Some(vault.clone() as Arc<dyn PushVault>);
        crate::alerts::set_push(true).unwrap();
        let (receiver, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        let signer = push::encode(&[1; 32]);
        // Offers the push app's address and has the computer take it.
        let take = async || {
            let given = offer("p1", key(), watcher, dyn_vault()).await;
            assert!(matches!(given, Some(AlertClientFrame::Push { .. })));
            with_book(|book| book.push.accepted("p1", &signer)).unwrap();
        };
        let covered = async || {
            let held = super::ready("p1", dyn_vault()).await;
            with_book(|book| book.push.covers("p1", held.as_deref())).unwrap()
        };
        vault.answer("p1", ready(&receiver, VAPID));
        take().await;
        assert!(covered().await);
        assert_eq!(statuses()["p1"], PushStatus::Working);

        // The push app dropped it, as when UnifiedPush is turned off in it:
        // the shade says alerts are paused, and Settings no longer says it
        // works.
        lock(&vault.registrations).remove("p1");
        assert!(!covered().await);
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        // The next connection asks for a new one and tells the computer to
        // stop meanwhile.
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(lock(&vault.registered).len(), 1);
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        // Answered and taken again, it counts once more.
        vault.answer("p1", ready(&receiver, VAPID));
        take().await;
        assert!(covered().await);

        // The push app went: uninstalled.
        vault.unavailable.store(true, Ordering::SeqCst);
        assert!(!covered().await);
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert!(
            !with_book(|book| book.push.covers("p1", Some(&receiver.public_base64()))).unwrap()
        );
        vault.unavailable.store(false, Ordering::SeqCst);

        // Another push app gave a new address the computer hasn't taken.
        take().await;
        let (other, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        vault.answer("p1", ready(&other, VAPID));
        assert!(!covered().await);
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        take().await;
        assert!(covered().await);

        // The push app couldn't renew it.
        vault.answer(
            "p1",
            Registration::Failed {
                failed: "network".into(),
                vapid: VAPID.into(),
            },
        );
        assert!(!covered().await);
        assert_eq!(
            offer("p1", key(), watcher, dyn_vault()).await,
            Some(AlertClientFrame::PushOff)
        );
        assert_eq!(statuses()["p1"], PushStatus::Failed);
        // Failed, it isn't counted on even with the old address back.
        with_book(|book| book.push.accepted("p1", &signer)).unwrap();
        assert!(!with_book(|book| book.push.covers("p1", Some(&other.public_base64()))).unwrap());
    });
}

#[test]
fn trying_again_asks_for_a_new_address_and_turning_off_forgets_everything() {
    watching(async |watcher, vault| {
        let dyn_vault = || Some(vault.clone() as Arc<dyn PushVault>);
        crate::alerts::set_push(true).unwrap();
        let (receiver, _) = Receiver::generate(&SystemRandom::new()).unwrap();
        vault.answer("p1", ready(&receiver, VAPID));
        assert!(offer("p1", key(), watcher, dyn_vault()).await.is_some());
        with_book(|book| {
            book.push.accepted("p1", &push::encode(&[1; 32]));
            book.push.stopped("p1", PushStop::Refused);
        })
        .unwrap();
        crate::alerts::retry_push("p1").unwrap();
        assert_eq!(*lock(&vault.forgotten), vec!["p1".to_owned()]);
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        // A signer that isn't a key is not kept.
        with_book(|book| book.push.accepted("p1", "short")).unwrap();
        assert_eq!(statuses()["p1"], PushStatus::Waiting);
        crate::alerts::set_push(false).unwrap();
        assert!(vault.off.load(Ordering::SeqCst));
        let (on, computers) = crate::alerts::push_state().unwrap();
        assert!(!on);
        assert!(computers.is_empty());
        assert!(with_book(|book| book.push.is_empty()).unwrap());
    });
}

#[test]
fn an_unpaired_computers_registration_goes() {
    let mut pushes = Pushes {
        on: true,
        ..Pushes::default()
    };
    for id in ["p1", "p2"] {
        pushes.giving(id, "key");
    }
    // One the push app is still answering for goes too.
    pushes.offered("p3", key());
    let gone = pushes.keep(&BTreeSet::from(["p2".to_owned()]));
    assert_eq!(gone, vec!["p1".to_owned(), "p3".to_owned()]);
    pushes.accepted("p2", &push::encode(&[1; 32]));
    let holds = |_: &str| Some("key".to_owned());
    assert_eq!(
        pushes.statuses(&holds),
        BTreeMap::from([("p2".into(), PushStatus::Working)])
    );
    // Only with alerts when away on are a computer's alerts not said to be
    // paused while it can't be reached.
    assert!(pushes.covers("p2", Some("key")));
    pushes.on = false;
    assert!(!pushes.covers("p2", Some("key")));
    assert!(pushes.statuses(&holds).is_empty());
    // Answered alerts are remembered, the newest few hundred.
    let ids: Vec<AttentionId> = (0..MAX_CLEARED + 5).map(|_| AttentionId::new()).collect();
    pushes.cleared("p2", &ids);
    let kept = &pushes.computers["p2"].cleared;
    assert_eq!(kept.len(), MAX_CLEARED);
    assert_eq!(kept.back(), ids.last());
    assert!(!kept.contains(&ids[0]));
}

#[test]
fn the_push_apps_answer_is_read_and_never_logged() {
    let ready: Registration = serde_json::from_str(
        r#"{"endpoint":"https://push.example.test/up/x","key":"k","auth":"a","vapid":"v","temporary":false}"#,
    )
    .unwrap();
    assert!(matches!(ready, Registration::Ready { .. }));
    assert!(!format!("{ready:?}").contains("example"));
    let failed: Registration =
        serde_json::from_str(r#"{"failed":"action_required","vapid":"v"}"#).unwrap();
    assert_eq!(
        failed,
        Registration::Failed {
            failed: "action_required".into(),
            vapid: "v".into()
        }
    );
    assert!(serde_json::from_str::<Registration>(r#"{"vapid":"v"}"#).is_err());
}
