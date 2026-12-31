// SPDX-License-Identifier: Apache-2.0
//! A link and a computer over real local sockets.
use crate::{
    backoff::Ask,
    fake_computer::{Computer, Greeting, Key, Later, NoAudio, Page, Phone, Way, dead_address},
    links::Links,
    opening::Opening,
};
use futures_util::StreamExt;
use protocol::{BootEpoch, ProtocolError, ServerFrame, fast_load::DEFLATE_TAG};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

fn query() -> Value {
    json!({"type": "query", "query_id": protocol::QueryId::new(), "query": {"kind": "snapshot"}})
}
fn subscribe() -> Value {
    json!({"type": "subscribe", "after_seq": 4})
}
async fn open_with(links: &Links, id: u32, number: u32, boot: BootEpoch) {
    let opening = Opening::new(number, boot, vec![query(), subscribe()]).unwrap();
    links.opening(id, Some(opening)).await.unwrap();
}
fn deflated(text: &str) -> Message {
    use std::io::Write as _;
    let mut frame = vec![DEFLATE_TAG];
    let mut encoder = flate2::write::DeflateEncoder::new(&mut frame, flate2::Compression::fast());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap();
    Message::Binary(frame.into())
}
fn plain(text: &str) -> Message {
    Message::Text(text.to_owned().into())
}
/// A signed-in link and the phone as the computer sees it.
async fn online(computer: &Computer, addresses: Vec<String>) -> (Arc<Links>, u32, Page, Phone) {
    let ((links, id, mut page), phone) = tokio::join!(computer.link(addresses), computer.sign_in());
    page.until("authenticated").await;
    (links, id, page, phone)
}

#[tokio::test]
async fn a_short_switch_keeps_the_socket_and_held_work_defers_parking() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, mut phone) = online(&computer, vec![computer.address.clone()]).await;
    links.parkable(id, 1, true).await.unwrap();
    links.background();
    assert!(page.during(Duration::from_millis(100)).await.is_empty());
    links.foreground();
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);

    links.parkable(id, 3, false).await.unwrap();
    links.parkable(id, 2, true).await.unwrap(); // crossed the newer hold
    links.background();
    assert!(page.during(Duration::from_millis(5200)).await.is_empty());
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);

    links.parkable(id, 4, true).await.unwrap();
    let (_, parked) = page.until("parked").await;
    assert_eq!(parked["state"]["state"], "parked");
    let close = tokio::time::timeout(Duration::from_secs(1), phone.ws.next()).await;
    assert!(matches!(close, Ok(Some(Ok(Message::Close(_))))));
    links.connect(id, Ask::Person).await.unwrap();
    assert!(page.during(Duration::from_millis(150)).await.is_empty());
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);

    links.foreground();
    let (again, _) = tokio::join!(computer.sign_in(), page.until("authenticated"));
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 2);
    links.close(id).await;
    drop(again);
}

#[tokio::test]
async fn an_android_page_parks_only_while_the_watcher_covers_it_and_reopens_for_new_work() {
    use crate::alerts::{ParkingCoverage, Status};
    use tokio::sync::watch;

    let computer = Computer::new(Greeting::Headers).await;
    let addresses = vec![computer.address.clone()];
    let profile_id = computer.record(addresses.clone()).profile.profile_id;
    let (coverage, updates) = watch::channel(ParkingCoverage::default());
    let mut links = Links::new(
        Arc::new(Key),
        Arc::new(NoAudio),
        Arc::new(ports::SystemClock),
    );
    links.alert_coverage = Some(updates);
    let ((links, id, mut page), first) =
        tokio::join!(computer.link_on(links, addresses), computer.sign_in());
    page.until("authenticated").await;
    links.parkable(id, 1, true).await.unwrap();
    links.background();
    // Even an activity-only watcher with a known computer is insufficient.
    coverage.send_modify(|state| {
        state.update(&profile_id, Status::Watching);
    });
    assert!(page.during(Duration::from_millis(5200)).await.is_empty());
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);

    coverage.send_modify(|state| {
        state.enabled = true;
        state.service = true;
    });
    page.until("parked").await;
    // A service that is retrying still takes responsibility for this computer.
    coverage.send_modify(|state| {
        assert!(!state.update(&profile_id, Status::Unreachable));
    });
    assert!(page.during(Duration::from_millis(150)).await.is_empty());

    coverage.send_modify(|state| {
        state.service = false;
    });
    let (second, _) = tokio::join!(computer.sign_in(), page.until("authenticated"));
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 2);
    assert!(page.during(Duration::from_millis(150)).await.is_empty());

    coverage.send_modify(|state| {
        state.service = true;
    });
    page.until("parked").await;
    links.parkable(id, 2, false).await.unwrap();
    let (third, _) = tokio::join!(computer.sign_in(), page.until("authenticated"));
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 3);
    assert!(page.during(Duration::from_millis(150)).await.is_empty());
    links.parkable(id, 3, true).await.unwrap();
    page.until("parked").await;
    assert!(page.during(Duration::from_millis(150)).await.is_empty());
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 3);
    links.close(id).await;
    drop((first, second, third));
}

#[tokio::test]
async fn hello_goes_with_the_request_and_each_connection_has_its_own() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, first) = online(&computer, vec![computer.address.clone()]).await;
    assert!(first.early && first.hello.deflate);
    let nonce = first.hello.client_nonce.clone();
    drop(first);
    let second = computer.sign_in().await;
    assert!(second.early);
    assert_ne!(second.hello.client_nonce, nonce);
    page.until("authenticated").await;
    links.close(id).await;
}

#[tokio::test]
async fn a_computer_that_ignores_the_header_gets_hello_as_a_frame() {
    let computer = Computer::new(Greeting::Frames).await;
    let (links, id, _page, phone) = online(&computer, vec![computer.address.clone()]).await;
    assert!(!phone.early);
    links.close(id).await;
}

#[tokio::test]
async fn a_challenge_header_that_makes_no_sense_ends_the_attempt() {
    let computer = Computer::new(Greeting::Garbled).await;
    let ((links, id, mut page), mut phone) = tokio::join!(
        computer.link(vec![computer.address.clone()]),
        computer.greet()
    );
    let (_, failed) = page.until("failed").await;
    assert_eq!(failed["state"]["reason"], "unauthenticated");
    assert_eq!(phone.frame().await, None, "nothing was signed");
    links.close(id).await;
}

#[tokio::test]
async fn an_opening_leaves_with_the_signature_and_its_answers_follow_the_sign_in() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page) = computer.link(vec![computer.address.clone()]).await;
    open_with(&links, id, 3, computer.boot).await;
    let mut phone = computer.greet().await;
    // They are here before the computer has said the signature is good.
    assert_eq!(phone.frame().await.unwrap()["type"], "query");
    assert_eq!(phone.frame().await.unwrap()["type"], "subscribe");
    computer.accept(&mut phone).await;
    phone.send(plain(r#"{"type":"answer"}"#)).await;
    assert_eq!(page.next().await.1["state"]["state"], "connecting");
    assert_eq!(page.next().await.1["state"]["state"], "authenticating");
    let (_, signed_in) = page.next().await;
    assert_eq!(signed_in["type"], "authenticated");
    assert_eq!(signed_in["opened"], 3);
    assert_eq!(page.next().await.1["text"], r#"{"type":"answer"}"#);
    // Too late for this connection, so it is not kept for the next.
    open_with(&links, id, 4, computer.boot).await;
    drop(phone);
    let mut phone = computer.sign_in().await;
    let (_, signed_in) = page.until("authenticated").await;
    assert_eq!(signed_in.get("opened"), None);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), phone.frame())
            .await
            .is_err()
    );
    links.close(id).await;
}

#[tokio::test]
async fn an_opening_for_another_boot_is_not_sent() {
    for greeting in [Greeting::Headers, Greeting::Frames] {
        let computer = Computer::new(greeting).await;
        let (links, id, mut page) = computer.link(vec![computer.address.clone()]).await;
        open_with(&links, id, 1, BootEpoch::new()).await;
        let mut phone = computer.sign_in().await;
        let (_, signed_in) = page.until("authenticated").await;
        assert_eq!(signed_in.get("opened"), None);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), phone.frame())
                .await
                .is_err()
        );
        links.close(id).await;
    }
}

#[tokio::test]
async fn a_refused_signature_ends_the_same_with_an_opening() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page) = computer.link(vec![computer.address.clone()]).await;
    open_with(&links, id, 1, computer.boot).await;
    let mut phone = computer.greet().await;
    let removed = ServerFrame::Fatal(ProtocolError::new(
        protocol::ErrorCode::Unauthenticated,
        "This device was removed.",
    ));
    phone
        .send(plain(&serde_json::to_string(&removed).unwrap()))
        .await;
    phone.stay().await;
    let mut seen = Vec::new();
    loop {
        let (_, event) = page.next().await;
        assert_eq!(event["type"], "state", "{event}");
        let state = event["state"].clone();
        seen.push(state["state"].as_str().unwrap().to_owned());
        if state["state"] == "failed" {
            assert_eq!(state["reason"], "revoked");
            break;
        }
    }
    assert_eq!(seen, ["connecting", "authenticating", "failed"]);
    links.close(id).await;
}

#[tokio::test]
async fn a_compressed_frame_reaches_the_page_like_a_plain_one() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, mut phone) = online(&computer, vec![computer.address.clone()]).await;
    let text = json!({"type": "event", "text": "größer ".repeat(5000)}).to_string();
    phone.send(plain(&text)).await;
    phone.send(deflated(&text)).await;
    let first = page.next().await.1;
    assert_eq!(first["text"], text);
    assert_eq!(page.next().await.1, first);
    // One that expands past the limit ends the session.
    phone.send(deflated(&"a".repeat(8 * 1024 * 1024))).await;
    let (_, offline) = page.until("offline").await;
    assert!(
        offline["state"]["reason"]
            .as_str()
            .unwrap()
            .contains("oversized")
    );
    // What the computer says in one is read as in any other.
    let mut phone = computer.sign_in().await;
    page.until("authenticated").await;
    let refusal = ServerFrame::Fatal(ProtocolError::new(
        protocol::ErrorCode::Unauthenticated,
        "x".repeat(2000),
    ));
    phone
        .send(deflated(&serde_json::to_string(&refusal).unwrap()))
        .await;
    page.until("failed").await;
    links.close(id).await;
}

#[tokio::test]
async fn a_link_that_was_stable_dials_again_at_once() {
    let computer = Computer::new(Greeting::Headers).await;
    let clock = Arc::new(Later::default());
    let (links, id, mut page) = computer
        .link_by(vec![computer.address.clone()], clock.clone())
        .await;
    let phone = computer.sign_in().await;
    page.until("authenticated").await;
    clock.by(Duration::from_secs(11));
    drop(phone);
    let dropped = Instant::now();
    let phone = computer.sign_in().await;
    let (at, _) = page.until("authenticated").await;
    let took = at - dropped;
    eprintln!("signed in again after a stable link dropped: {took:?}");
    assert!(took < Duration::from_millis(400), "{took:?}");
    drop(phone);
    links.close(id).await;
}

#[tokio::test]
async fn links_that_do_not_last_are_no_storm_however_often_the_page_asks() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page) = computer.link(vec![computer.address.clone()]).await;
    let mut attempts = Vec::new();
    for _ in 0..5 {
        drop(computer.sign_in().await);
        page.until("offline").await;
        links.check(id).await.unwrap();
        links.connect(id, Ask::Page).await.unwrap();
        attempts.push(page.until("connecting").await.0);
    }
    links.close(id).await;
    // One may start at once, as asked, but not the next one too.
    assert!(
        attempts
            .windows(3)
            .all(|a| a[2] - a[0] >= Duration::from_millis(750)),
        "{attempts:?}"
    );
}

#[tokio::test]
async fn a_check_ends_the_wait_between_attempts() {
    let computer = Computer::new(Greeting::Headers).await;
    let way = Way::to("127.0.0.1:9".into()).await;
    let (links, id, mut page) = computer.link(vec![way.address.clone()]).await;
    // Far enough in for the waits to be long.
    for _ in 0..4 {
        page.until("offline").await;
    }
    let asked = Instant::now();
    links.check_all().await;
    let (at, _) = page.until("connecting").await;
    assert!(at - asked < Duration::from_millis(300), "{:?}", at - asked);
    links.close(id).await;
}

#[tokio::test]
async fn checks_leave_a_live_link_alone() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, mut phone) = online(&computer, vec![computer.address.clone()]).await;
    let pings = tokio::spawn(async move {
        let mut pings = 0;
        while let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_secs(3), phone.ws.next()).await
        {
            pings += usize::from(matches!(message, Message::Ping(_)));
        }
        pings
    });
    for _ in 0..40 {
        links.check(id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let told = page.during(Duration::from_millis(2500)).await;
    assert_eq!(told, [""; 0]);
    let pings = pings.await.unwrap();
    assert!((1..=4).contains(&pings), "{pings} pings for 40 checks");
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);
    links.close(id).await;
}

/// From a problem report: with the app out of sight, Android stops the page's
/// timers and its pings with them, and the computer hung up every 30 seconds.
#[tokio::test]
async fn a_page_that_has_gone_quiet_keeps_its_link() {
    let computer = Computer::new(Greeting::Headers).await;
    let mut quiet = Links::new(
        Arc::new(Key),
        Arc::new(NoAudio),
        Arc::new(ports::SystemClock),
    );
    quiet.keep_alive = Duration::from_millis(200);
    quiet.foreground.store(false, Ordering::SeqCst);
    let ((links, id, mut page), mut phone) = tokio::join!(
        computer.link_on(quiet, vec![computer.address.clone()]),
        computer.sign_in()
    );
    page.until("authenticated").await;
    // Hangs up as a computer does, on a phone it hears nothing from.
    let heard = tokio::spawn(async move {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            match tokio::time::timeout(Duration::from_millis(900), phone.ws.next()).await {
                Ok(Some(Ok(_))) => {}
                other => return Err(format!("{other:?}")),
            }
        }
        Ok(())
    });
    assert_eq!(page.during(Duration::from_millis(2500)).await, [""; 0]);
    heard.await.unwrap().unwrap();
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 1);
    links.close(id).await;
}

#[tokio::test]
async fn a_check_replaces_a_dead_link_with_one_drop() {
    let computer = Computer::new(Greeting::Headers).await;
    let way = Way::to(computer.address.clone()).await;
    let (links, id, mut page, phone) = online(&computer, vec![way.address.clone()]).await;
    let _dead = tokio::spawn(phone.stay());
    way.die();
    let asked = Instant::now();
    links.check(id).await.unwrap();
    let phone = computer.sign_in().await;
    let _live = tokio::spawn(phone.stay());
    let mut told = Vec::new();
    let at = loop {
        let (at, event) = page.next().await;
        let name = event["state"]["state"].as_str().or(event["type"].as_str());
        told.push(name.unwrap().to_owned());
        if event["type"] == "authenticated" {
            break at;
        }
    };
    assert_eq!(
        told,
        ["offline", "connecting", "authenticating", "authenticated"]
    );
    let took = at - asked;
    eprintln!("a dead link replaced: {took:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
    // The new one is live, and only one is.
    links.check(id).await.unwrap();
    assert_eq!(page.during(Duration::from_secs(2)).await, [""; 0]);
    assert_eq!(computer.accepted.load(Ordering::SeqCst), 2);
    links.close(id).await;
}

#[tokio::test]
async fn a_dead_link_with_nothing_to_replace_it_goes_offline_and_keeps_trying() {
    let computer = Computer::new(Greeting::Headers).await;
    let way = Way::to(computer.address.clone()).await;
    let (links, id, mut page, phone) = online(&computer, vec![way.address.clone()]).await;
    let dead = tokio::spawn(phone.stay());
    way.die();
    let asked = Instant::now();
    links.check(id).await.unwrap();
    // The computer accepts nothing for a while, so the attempt hangs.
    let (at, _) = page.until("offline").await;
    let took = at - asked;
    assert!(
        took >= Duration::from_secs(1) && took < Duration::from_secs(6),
        "{took:?}"
    );
    // Once the computer accepts again, that attempt or the next gets there.
    let phone = computer.sign_in().await;
    page.until("authenticated").await;
    drop((phone, dead));
    links.close(id).await;
}

#[tokio::test]
async fn a_slow_answer_keeps_the_link_while_another_is_being_made() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, mut phone) = online(&computer, vec![computer.address.clone()]).await;
    links.check(id).await.unwrap();
    // Past the time to answer, and before the replacement gets anywhere.
    tokio::time::sleep(Duration::from_millis(1800)).await;
    phone.send(plain(r#"{"type":"answer"}"#)).await;
    let (_, event) = page.next().await;
    assert_eq!(event["text"], r#"{"type":"answer"}"#);
    let _live = tokio::spawn(phone.stay());
    assert_eq!(page.during(Duration::from_secs(4)).await, [""; 0]);
    links.close(id).await;
}

#[tokio::test]
async fn a_check_starts_an_old_attempt_over() {
    let computer = Computer::new(Greeting::Headers).await;
    // The computer is reached, and then the way there goes silent.
    let way = Way::to(computer.address.clone()).await;
    let (links, id, mut page) = computer
        .link(vec![way.address.clone(), dead_address().await])
        .await;
    page.until("connecting").await;
    tokio::time::sleep(Duration::from_millis(3200)).await;
    way.die();
    let asked = Instant::now();
    links.check(id).await.unwrap();
    let phone = computer.sign_in().await;
    let (at, _) = page.until("authenticated").await;
    assert!(at - asked < Duration::from_secs(3), "{:?}", at - asked);
    assert_eq!(page.during(Duration::from_millis(100)).await, [""; 0]);
    drop(phone);
    links.close(id).await;
}

#[tokio::test]
async fn an_attempt_started_over_does_not_claim_the_opening_of_the_first() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page) = computer.link(vec![computer.address.clone()]).await;
    open_with(&links, id, 1, computer.boot).await;
    // Sent to a computer that then says nothing more.
    let mut first = computer.greet().await;
    assert_eq!(first.frame().await.unwrap()["type"], "query");
    tokio::time::sleep(Duration::from_millis(3200)).await;
    links.check(id).await.unwrap();
    let _phone = computer.sign_in().await;
    let (_, signed_in) = page.until("authenticated").await;
    assert_eq!(signed_in.get("opened"), None);
    links.close(id).await;
}

/// The page asks everything at once when it connects, one question for each
/// project among them. That is no reason to drop the connection.
#[tokio::test]
async fn a_page_may_ask_many_things_at_once() {
    let computer = Computer::new(Greeting::Headers).await;
    let (links, id, mut page, mut phone) = online(&computer, vec![computer.address.clone()]).await;
    let sent = futures_util::future::join_all(
        (0..120).map(|_| links.send(id, Message::Text(query().to_string().into()))),
    );
    let (sent, ()) = tokio::join!(sent, async {
        for _ in 0..120 {
            assert_eq!(phone.frame().await.unwrap()["type"], "query");
        }
    });
    assert!(sent.into_iter().all(|sent| sent.unwrap()));
    assert!(
        !page
            .during(Duration::from_millis(50))
            .await
            .contains(&"offline".to_owned())
    );
    links.close(id).await;
}

#[cfg(ophio_personal_signing)]
#[tokio::test]
async fn optional_batches_are_checked_again_on_each_native_socket() {
    let computer = Computer::new(Greeting::Headers).await;
    let ((links, id, mut page), mut first) = tokio::join!(
        computer.link(vec![computer.address.clone()]),
        computer.greet()
    );
    computer
        .accept_with_features(&mut first, vec!["trouble_log_v1".into()])
        .await;
    page.until("authenticated").await;
    let batch = json!({"type": "trouble_batch", "lines": []});
    assert!(links.send(id, plain(&batch.to_string())).await.unwrap());
    assert_eq!(first.frame().await, Some(batch.clone()));
    drop(first);
    let mut second = computer.sign_in().await;
    page.until("authenticated").await;
    // A delayed WebView send from the old session must not reach a new
    // socket without the extension, or trigger an unnecessary reconnect.
    assert!(!links.send(id, plain(&batch.to_string())).await.unwrap());
    assert!(
        links
            .send(id, plain(&subscribe().to_string()))
            .await
            .unwrap()
    );
    assert_eq!(second.frame().await, Some(subscribe()));
    links.close(id).await;
}
