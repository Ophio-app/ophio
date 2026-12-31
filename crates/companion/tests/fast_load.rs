// SPDX-License-Identifier: Apache-2.0
//! What makes a phone's screen useful sooner: a sign-in that saves a round
//! trip, questions answered side by side, short steps and compressed frames.
mod support;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use companion::server::Limits;
use protocol::{
    ClientFrame, Command, CommandEnvelope, ErrorCode, Event, ProtocolVersion, Query, QueryData,
    QueryEnvelope, QueryId, ServerFrame, Subscribe,
    auth::*,
    fast_load::{self, DEFLATE_MIN_BYTES, DEFLATE_TAG},
    model::{ActivityStatus, TimelineBody, TimelineItem},
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use support::*;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

fn hello(fixture: &Fixture, deflate: bool) -> Hello {
    Hello {
        supported: vec![ProtocolVersion::CURRENT],
        device_id: fixture.hub.device,
        client_nonce: URL_SAFE_NO_PAD.encode([3u8; 32]),
        client_version: "test".into(),
        channel: ConnectionKind::Control,
        deflate,
    }
}
fn encoded(hello: &Hello) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(hello).unwrap())
}

/// Connects with each of `headers` as a hello, and returns the challenge the
/// answer carried.
async fn connect_saying(
    fixture: &Fixture,
    channel: &str,
    headers: &[String],
) -> (Client, Option<Challenge>) {
    let tls = (fixture.tls(&fixture.deps.identity.fingerprint()).await).unwrap();
    let exporter = (tls.get_ref().1)
        .export_keying_material([0u8; 32], TLS_EXPORTER_LABEL, None)
        .unwrap();
    let mut request = format!("wss://localhost/v1/{channel}")
        .into_client_request()
        .unwrap();
    for header in headers {
        (request.headers_mut()).append(fast_load::HELLO_HEADER, header.parse().unwrap());
    }
    let (socket, response) = tokio_tungstenite::client_async(request, tls).await.unwrap();
    let challenge = (response.headers().get(fast_load::CHALLENGE_HEADER)).map(|header| {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header.as_bytes()).unwrap()).unwrap()
    });
    let kind = match channel {
        "media" => ConnectionKind::Media,
        "alerts" => ConnectionKind::Alerts,
        _ => ConnectionKind::Control,
    };
    let client = Client {
        socket,
        exporter,
        kind,
        nonce: [3; 32],
    };
    (client, challenge)
}

/// A signed-in control connection that reads compressed frames.
async fn deflating(fixture: &Fixture) -> Client {
    let hello = encoded(&hello(fixture, true));
    let (mut client, challenge) = connect_saying(fixture, "control", &[hello]).await;
    let proof = client.proof(&challenge.unwrap(), &fixture.hub.key, fixture.hub.device);
    client.send(&ClientFrame::Authenticate(proof)).await;
    assert!(matches!(
        client.receive::<ServerFrame>().await,
        ServerFrame::Authenticated(_)
    ));
    client
}

/// The next frame, with whether it came compressed and its size on the wire.
async fn frame(client: &mut Client) -> (ServerFrame, bool, usize) {
    use std::io::Read;
    match client.message().await {
        Message::Text(text) => (serde_json::from_str(&text).unwrap(), false, text.len()),
        Message::Binary(bytes) => {
            assert_eq!(bytes[0], DEFLATE_TAG);
            let mut json = String::new();
            flate2::read::DeflateDecoder::new(&bytes[1..])
                .read_to_string(&mut json)
                .unwrap();
            assert!(json.len() >= DEFLATE_MIN_BYTES);
            (serde_json::from_str(&json).unwrap(), true, bytes.len())
        }
        other => panic!("expected a frame, got {other:?}"),
    }
}

fn asked(query: Query) -> (QueryId, ClientFrame) {
    let query_id = QueryId::new();
    (
        query_id,
        ClientFrame::Query(QueryEnvelope { query_id, query }),
    )
}
/// Waits at the fake hub's gate.
fn slow() -> (QueryId, ClientFrame) {
    asked(Query::LibraryRead {
        root_id: protocol::LibraryRootId::new(),
        path: "slow.md".into(),
    })
}
fn draft(task: &str) -> (QueryId, ClientFrame) {
    asked(Query::ReusableDraft {
        task_id: task.parse().unwrap(),
    })
}
fn command(body: Command) -> (protocol::CommandId, ClientFrame) {
    let command = CommandEnvelope::new(body);
    (command.command_id, ClientFrame::Command(Box::new(command)))
}
fn subscribe(after: u64, brief: bool) -> ClientFrame {
    ClientFrame::Subscribe(Subscribe {
        after_seq: Some(after),
        account_items: false,
        schedule_digest: false,
        brief,
    })
}
fn step(detail: String) -> Event {
    Event::TimelineAppended {
        task_id: protocol::TaskId::new(),
        item: TimelineItem {
            seq: 0,
            at: protocol::time::Timestamp(0),
            run_id: None,
            item: TimelineBody::Activity {
                tool: "Bash".into(),
                summary: "Ran a command".into(),
                status: ActivityStatus::Succeeded,
                detail: Some(detail),
                detail_bytes: None,
                key: None,
                not_run: None,
                call: None,
            },
        },
    }
}
/// The detail of the step in `frame`, and how long it says the whole one is.
fn detail(frame: ServerFrame) -> (Option<String>, Option<u32>) {
    match frame {
        ServerFrame::Event(event) => match event.event {
            Event::TimelineAppended {
                item:
                    TimelineItem {
                        item:
                            TimelineBody::Activity {
                                detail,
                                detail_bytes,
                                ..
                            },
                        ..
                    },
                ..
            } => (detail, detail_bytes),
            other => panic!("expected a step, got {other:?}"),
        },
        other => panic!("expected an event, got {other:?}"),
    }
}
async fn held(fixture: &Fixture) -> Arc<RequestGate> {
    let gate = Arc::new(RequestGate::default());
    *fixture.hub.slow_request.lock().unwrap() = Some(gate.clone());
    gate
}
async fn entered(gate: &RequestGate, times: u32) {
    tokio::time::timeout(Duration::from_secs(5), gate.entered.acquire_many(times))
        .await
        .unwrap()
        .unwrap()
        .forget();
}

#[tokio::test]
async fn a_hello_with_the_upgrade_is_answered_with_it() {
    let fixture = Fixture::new().await;
    let hello = encoded(&hello(&fixture, false));
    let (mut client, challenge) = connect_saying(&fixture, "control", &[hello]).await;
    let proof = client.proof(&challenge.unwrap(), &fixture.hub.key, fixture.hub.device);
    // Everything the phone wants goes out behind the proof, unanswered yet.
    let (command_id, run) = command(Command::RunReadinessCheck);
    let (query_id, devices) = asked(Query::Devices);
    client.send(&ClientFrame::Authenticate(proof)).await;
    client.send(&run).await;
    client.send(&devices).await;
    assert!(matches!(
        client.receive::<ServerFrame>().await,
        ServerFrame::Authenticated(_)
    ));
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Receipt(receipt) if receipt.command_id == command_id));
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::QueryResult(answer) if answer.query_id == query_id && answer.result.is_ok()));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn a_client_without_the_header_is_asked_for_its_hello_as_before() {
    let fixture = Fixture::new().await;
    let (client, challenge) = connect_saying(&fixture, "control", &[]).await;
    assert!(challenge.is_none());
    fixture.authenticate(client).await;
    fixture.stop().await;
}

#[tokio::test]
async fn nothing_behind_a_wrong_proof_is_ever_carried_out() {
    let fixture = Fixture::new().await;
    let hello = encoded(&hello(&fixture, false));
    let stranger = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
    let (mut client, challenge) = connect_saying(&fixture, "control", &[hello]).await;
    let proof = client.proof(&challenge.unwrap(), &stranger, fixture.hub.device);
    client.send(&ClientFrame::Authenticate(proof)).await;
    client.send(&command(Command::RunReadinessCheck).1).await;
    client.send(&asked(Query::Devices).1).await;
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Fatal(error) if error.code == ErrorCode::Unauthenticated));
    let hub = fixture.hub.clone();
    drop(client);
    fixture.stop().await;
    assert!(hub.commands.lock().unwrap().is_empty());
    assert_eq!(hub.queries.load(Ordering::SeqCst), 0);
}

/// A refused phone may still be sending what it put behind its proof. Closing
/// on that would reset the connection and could lose the refusal.
#[tokio::test]
async fn a_refusal_outlasts_what_was_sent_behind_the_proof() {
    use futures_util::{SinkExt, StreamExt};
    let fixture = Fixture::new().await;
    let stranger = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
    let refused = async || {
        let hello = encoded(&hello(&fixture, false));
        let (mut client, challenge) = connect_saying(&fixture, "control", &[hello]).await;
        let proof = client.proof(&challenge.unwrap(), &stranger, fixture.hub.device);
        client.send(&ClientFrame::Authenticate(proof)).await;
        client
    };
    let mut client = refused().await;
    client.send(&asked(Query::Devices).1).await;
    for _ in 0..4 {
        // The refusal is out before each of these is sent.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let filler = Message::text(" ".repeat(60 * 1024));
        client.socket.send(filler).await.unwrap();
    }
    client.send(&command(Command::RunReadinessCheck).1).await;
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Fatal(error) if error.code == ErrorCode::Unauthenticated));
    assert!(client.message().await.is_close());
    let end = tokio::time::timeout(Duration::from_secs(2), client.socket.next()).await;
    let end = end.expect("the connection ends once both sides closed");
    // An ordinary end, not a reset.
    use tokio_tungstenite::tungstenite::Error::Io;
    assert!(
        (end.as_ref()).is_none_or(
            |end| matches!(end, Err(Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof)
        ),
        "{end:?}"
    );

    // It listens to no more than a phone would have sent.
    let mut client = refused().await;
    let endless = async {
        while (client.socket)
            .send(Message::binary(vec![0; 64 * 1024]))
            .await
            .is_ok()
        {}
    };
    tokio::time::timeout(Duration::from_secs(20), endless)
        .await
        .expect("a refused connection is cut off");
    let hub = fixture.hub.clone();
    fixture.stop().await;
    assert!(hub.commands.lock().unwrap().is_empty());
    assert_eq!(hub.queries.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_hello_header_is_refused_as_the_frame_is() {
    let fixture = Fixture::new().await;
    let good = hello(&fixture, false);
    let changed = |change: fn(&mut Hello)| {
        let mut hello = good.clone();
        change(&mut hello);
        vec![encoded(&hello)]
    };
    let twice = vec![encoded(&good); 2];
    for (headers, code) in [
        (vec!["not base64!".into()], ErrorCode::InvalidRequest),
        (
            vec![URL_SAFE_NO_PAD.encode("{}")],
            ErrorCode::InvalidRequest,
        ),
        (
            vec![URL_SAFE_NO_PAD.encode(" ".repeat(5000))],
            ErrorCode::LimitExceeded,
        ),
        (twice, ErrorCode::Unauthenticated),
        (
            changed(|h| h.device_id = protocol::DeviceId::new()),
            ErrorCode::Unauthenticated,
        ),
        (
            changed(|h| h.channel = ConnectionKind::Media),
            ErrorCode::Unauthenticated,
        ),
        (
            changed(|h| h.client_nonce = "AAAA".into()),
            ErrorCode::Unauthenticated,
        ),
        (
            changed(|h| h.supported[0].major += 1),
            ErrorCode::IncompatibleVersion,
        ),
    ] {
        let (mut client, challenge) = connect_saying(&fixture, "control", &headers).await;
        assert!(challenge.is_none(), "{headers:?}");
        match client.receive::<ServerFrame>().await {
            ServerFrame::Fatal(error) => assert_eq!(error.code, code, "{headers:?}"),
            other => panic!("expected a refusal of {headers:?}, got {other:?}"),
        }
    }
    fixture.hub.revoked.store(true, Ordering::SeqCst);
    let (mut client, challenge) = connect_saying(&fixture, "control", &[encoded(&good)]).await;
    assert!(challenge.is_none());
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Fatal(error) if error.code == ErrorCode::Unauthenticated));
    assert_eq!(fixture.hub.seen.load(Ordering::SeqCst), 0);
    fixture.stop().await;
}

#[tokio::test]
async fn access_revoked_after_the_challenge_still_refuses_the_proof() {
    let fixture = Fixture::new().await;
    let hello = encoded(&hello(&fixture, false));
    let (mut client, challenge) = connect_saying(&fixture, "control", &[hello]).await;
    fixture.hub.revoked.store(true, Ordering::SeqCst);
    let proof = client.proof(&challenge.unwrap(), &fixture.hub.key, fixture.hub.device);
    client.send(&ClientFrame::Authenticate(proof)).await;
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Fatal(error) if error.code == ErrorCode::Unauthenticated));
    fixture.stop().await;
}

#[tokio::test]
async fn a_slow_question_holds_up_nothing_else() {
    let fixture = Fixture::new().await;
    let gate = held(&fixture).await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    client.send(&subscribe(0, false)).await;
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::CaughtUp { head: 0 }
    );
    let (slow_id, question) = slow();
    client.send(&question).await;
    entered(&gate, 1).await;
    let (query_id, devices) = asked(Query::Devices);
    client.send(&devices).await;
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::QueryResult(answer) if answer.query_id == query_id));
    let (command_id, run) = command(Command::RunReadinessCheck);
    client.send(&run).await;
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Receipt(receipt) if receipt.command_id == command_id));
    fixture.hub.emit(1);
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Event(event) if event.seq == 1));
    client.send(&ClientFrame::Ping { nonce: 4 }).await;
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::Pong { nonce: 4 }
    );
    gate.release.close();
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::QueryResult(answer) if answer.query_id == slow_id));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn only_a_few_questions_of_a_connection_are_worked_on_at_once() {
    let fixture = Fixture::new().await;
    let gate = held(&fixture).await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    for _ in 0..12 {
        client.send(&slow().1).await;
    }
    entered(&gate, 8).await;
    client.send(&ClientFrame::Ping { nonce: 1 }).await;
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::Pong { nonce: 1 }
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fixture.hub.queries.load(Ordering::SeqCst), 8);
    gate.release.close();
    for _ in 0..12 {
        assert!(matches!(
            client.receive::<ServerFrame>().await,
            ServerFrame::QueryResult(_)
        ));
    }
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn a_question_waits_for_the_commands_before_it() {
    let fixture = Fixture::new().await;
    let gate = held(&fixture).await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    let (command_id, download) = command(Command::CreateDownload {
        source: protocol::command::DownloadSource::ProjectFile {
            project_id: protocol::ProjectId::new(),
            path: "large.bin".into(),
        },
        shown_in_task: None,
    });
    client.send(&download).await;
    entered(&gate, 1).await;
    let (query_id, devices) = asked(Query::Devices);
    client.send(&devices).await;
    client.send(&ClientFrame::Ping { nonce: 1 }).await;
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::Pong { nonce: 1 }
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fixture.hub.queries.load(Ordering::SeqCst), 0);
    gate.release.close();
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::Receipt(receipt) if receipt.command_id == command_id));
    assert!(matches!(client.receive::<ServerFrame>().await,
        ServerFrame::QueryResult(answer) if answer.query_id == query_id));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn a_question_is_never_answered_from_before_the_lists_asked_for_first() {
    for lists in [
        Query::Snapshot {
            reads_withheld: None,
            account_items: false,
            schedule_digest: false,
        },
        Query::Resume {
            boot_epoch: protocol::BootEpoch::new(),
            seq: 1,
            account_items: false,
            schedule_digest: false,
        },
    ] {
        let fixture = Fixture::new().await;
        let gate = held(&fixture).await;
        let mut client = fixture.authenticated(ConnectionKind::Control).await;
        let (lists_id, lists) = asked(lists);
        client.send(&lists).await;
        entered(&gate, 1).await;
        let (page_id, page) = asked(Query::Devices);
        client.send(&page).await;
        client.send(&ClientFrame::Ping { nonce: 1 }).await;
        assert_eq!(
            client.receive::<ServerFrame>().await,
            ServerFrame::Pong { nonce: 1 }
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(fixture.hub.queries.load(Ordering::SeqCst), 1);
        // Refused here, which lets what waits behind it through as well.
        gate.release.close();
        let mut answered = vec![];
        for _ in 0..2 {
            let ServerFrame::QueryResult(answer) = client.receive().await else {
                panic!("expected an answer")
            };
            answered.push(answer.query_id);
        }
        answered.sort();
        let mut expected = vec![lists_id, page_id];
        expected.sort();
        assert_eq!(answered, expected);
        drop(client);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn a_short_answer_goes_ahead_of_long_ones() {
    let fixture = Fixture::new().await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    // More than the connection's buffers hold while nothing is read.
    for _ in 0..7 {
        client.send(&draft(HUGE).1).await;
    }
    while fixture.hub.queries.load(Ordering::SeqCst) < 7 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (query_id, devices) = asked(Query::Devices);
    client.send(&devices).await;
    while fixture.hub.queries.load(Ordering::SeqCst) < 8 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut order = vec![];
    for _ in 0..8 {
        match client.receive::<ServerFrame>().await {
            ServerFrame::QueryResult(answer) => order.push(answer.query_id == query_id),
            other => panic!("expected an answer, got {other:?}"),
        }
    }
    assert!(!order[7], "the short answer came last: {order:?}");
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn long_answers_and_events_arrive_compressed_and_nothing_else_does() {
    let fixture = Fixture::new().await;
    let mut client = deflating(&fixture).await;
    let (_, question) = draft(FITS);
    client.send(&question).await;
    let (answer, compressed, size) = frame(&mut client).await;
    assert!(compressed && size < 20 * 1024, "{size}");
    assert!(
        matches!(answer, ServerFrame::QueryResult(answer) if matches!(&answer.result,
        Ok(QueryData::ReusableDraft { text }) if *text == "a".repeat(200 * 1024)))
    );
    // Too short to gain by it.
    client.send(&asked(Query::Devices).1).await;
    let (answer, compressed, _) = frame(&mut client).await;
    assert!(!compressed && matches!(answer, ServerFrame::QueryResult(_)));

    client.send(&subscribe(0, false)).await;
    let (caught_up, compressed, _) = frame(&mut client).await;
    assert!(!compressed && matches!(caught_up, ServerFrame::CaughtUp { .. }));
    let long = "b".repeat(4096);
    fixture.hub.publish(step(long.clone()));
    let (event, compressed, _) = frame(&mut client).await;
    assert!(compressed);
    assert_eq!(detail(event), (Some(long), None));
    fixture.hub.emit(2);
    let (event, compressed, _) = frame(&mut client).await;
    assert!(!compressed && matches!(event, ServerFrame::Event(_)));

    let (_, run) = command(Command::RunReadinessCheck);
    client.send(&run).await;
    let (receipt, compressed, _) = frame(&mut client).await;
    assert!(!compressed && matches!(receipt, ServerFrame::Receipt(_)));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn a_client_that_did_not_ask_gets_only_text() {
    let fixture = Fixture::new().await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    client.send(&draft(FITS).1).await;
    assert!(matches!(
        client.receive::<ServerFrame>().await,
        ServerFrame::QueryResult(_)
    ));
    let long = "b".repeat(4096);
    fixture.hub.publish(step(long.clone()));
    client.send(&subscribe(0, false)).await;
    assert_eq!(detail(client.receive().await), (Some(long), None));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn brief_subscribers_get_short_steps_from_the_past_and_live() {
    let fixture = Fixture::new().await;
    fixture.hub.publish(step("c".repeat(4096)));
    fixture.hub.publish(step("short".into()));
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    client.send(&subscribe(0, true)).await;
    assert_eq!(detail(client.receive().await), (None, Some(4096)));
    assert_eq!(detail(client.receive().await), (Some("short".into()), None));
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::CaughtUp { head: 2 }
    );
    fixture.hub.publish(step("d".repeat(5000)));
    assert_eq!(detail(client.receive().await), (None, Some(5000)));
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn a_brief_subscriber_that_reads_slowly_is_caught_up_instead_of_closed() {
    const EVENTS: u64 = 120;
    let fixture = Fixture::with_limits(Limits {
        event_queue: 2,
        ..Limits::default()
    })
    .await;
    let mut client = fixture.authenticated(ConnectionKind::Control).await;
    client.send(&subscribe(0, true)).await;
    assert_eq!(
        client.receive::<ServerFrame>().await,
        ServerFrame::CaughtUp { head: 0 }
    );
    // Far more than the buffers and the hub's live queue hold, unread.
    for _ in 0..EVENTS {
        // A plan, which is never shortened.
        let mut plan = step("e".repeat(100 * 1024));
        if let Event::TimelineAppended { item, .. } = &mut plan
            && let TimelineBody::Activity { tool, .. } = &mut item.item
        {
            *tool = "ExitPlanMode".into();
        }
        fixture.hub.publish(plan);
        tokio::task::yield_now().await;
    }
    let mut last = 0;
    while last < EVENTS {
        match client.receive::<ServerFrame>().await {
            ServerFrame::Event(event) => {
                assert_eq!(event.seq, last + 1);
                last = event.seq;
            }
            ServerFrame::CaughtUp { head } => assert!(head >= last),
            other => panic!("expected an event, got {other:?}"),
        }
    }
    drop(client);
    fixture.stop().await;
}
