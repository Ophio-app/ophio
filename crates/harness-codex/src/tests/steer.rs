// SPDX-License-Identifier: Apache-2.0
//! A steer, a message sent into a turn already under way, that Codex is slow
//! to confirm.
use super::*;
use tokio::{io::AsyncWriteExt, net::UnixListener};

/// A run whose app-server holds each steer at `steer.sock`, doing `then`
/// before it answers. The run is in its turn, waiting on the person.
async fn holding_steers(then: &str) -> (tempfile::TempDir, RunStarted, UnixListener) {
    let (dir, _, spec) = fixture();
    let binary = dir.path().join("slow-codex");
    let script = include_str!("../../tests/fake_codex.py").replace(
        "elif method == \"turn/steer\":",
        &format!("elif method == \"turn/steer\":\n        gate(\"steer.sock\")\n{then}"),
    );
    test_support::executable(&binary, script).unwrap();
    let listener = UnixListener::bind(dir.path().join("steer.sock")).unwrap();
    let mut run = CodexAdapter::with_binary(binary)
        .start_run(spec)
        .await
        .unwrap();
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::ApprovalRequested(_)
    ) {}
    (dir, run, listener)
}

fn steer(
    run: &RunStarted,
    message: MessageRef,
) -> tokio::task::JoinHandle<Result<DeliveryState, HarnessError>> {
    let control = run.control.clone();
    tokio::spawn(async move {
        control
            .send_message(
                message,
                PromptInput {
                    feedback: None,
                    text: "also check the tests".into(),
                    images: vec![],
                    media: vec![],
                },
                MessageDelivery::Steer,
            )
            .await
    })
}

async fn advance(by: Duration) {
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_slow_steer_does_not_end_a_run_codex_is_still_working_on() {
    let (_dir, mut run, listener) = holding_steers(
        "        notification(\"item/agentMessage/delta\", {\"turnId\": turn_id, \"itemId\": \"msg\", \"delta\": \" still\"})\n        gate(\"steer.sock\")",
    )
    .await;
    let message = MessageRef(protocol::CommandId::new());
    let send = steer(&run, message);
    let mut held = boundary::gate(&listener).await;
    advance(Duration::from_secs(10)).await;
    // Codex carries on with the turn while the steer waits.
    held.write_all(b"x").await.unwrap();
    let mut held = boundary::gate(&listener).await;
    loop {
        match event(&mut run.events).await {
            HarnessEvent::AgentTextDelta { text, .. } if text == " still" => break,
            HarnessEvent::Exited { exit, .. } => panic!("the run ended: {exit:?}"),
            _ => {}
        }
    }
    advance(Duration::from_secs(6)).await;
    // Unconfirmed past the limit: said so, and the run goes on.
    loop {
        match event(&mut run.events).await {
            HarnessEvent::MessageDelivery { message_ref, state } if message_ref == message => {
                assert_eq!(state, DeliveryState::Unknown);
                break;
            }
            HarnessEvent::Exited { exit, .. } => panic!("the run ended: {exit:?}"),
            _ => {}
        }
    }
    assert!(send.await.unwrap().is_err());
    // Codex's late answer still settles the message, and the turn finishes.
    held.write_all(b"x").await.unwrap();
    let mut updates = Vec::new();
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::MessageDelivery { message_ref, state } => {
                updates.push((message_ref, state))
            }
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert_eq!(updates, vec![(message, DeliveryState::NativeDelivered)]);
    assert_eq!(exit, RunExit::Completed);
}

#[tokio::test]
async fn a_steer_a_silent_app_server_never_answers_still_ends_the_run() {
    let (_dir, mut run, listener) = holding_steers("        gate(\"steer.sock\")").await;
    let message = MessageRef(protocol::CommandId::new());
    let send = steer(&run, message);
    let _held = boundary::gate(&listener).await;
    advance(Duration::from_secs(16)).await;
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::MessageDelivery { message_ref, .. } if message_ref == message => {
                panic!("a stuck app-server's steer was treated as only slow")
            }
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(
        matches!(&exit, RunExit::Failed { reason } if reason.contains("timed out")),
        "{exit:?}"
    );
    assert!(send.await.unwrap().is_err());
}

#[tokio::test]
async fn an_app_server_that_dies_while_a_steer_waits_ends_the_run_at_once() {
    let (dir, _, spec) = fixture();
    let binary = dir.path().join("dying-codex");
    let script = include_str!("../../tests/fake_codex.py").replace(
        "elif method == \"turn/steer\":",
        "elif method == \"turn/steer\":\n        sys.exit(9)",
    );
    test_support::executable(&binary, script).unwrap();
    let mut run = CodexAdapter::with_binary(binary)
        .start_run(spec)
        .await
        .unwrap();
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::ApprovalRequested(_)
    ) {}
    let send = steer(&run, MessageRef(protocol::CommandId::new()));
    // Well inside the request limit: the exit alone ends the run.
    let exit = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let HarnessEvent::Exited { exit, .. } = run.events.recv().await.unwrap() {
                return exit;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(exit, RunExit::Failed { .. }), "{exit:?}");
    assert!(send.await.unwrap().is_err());
}
