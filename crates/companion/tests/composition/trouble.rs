// SPDX-License-Identifier: Apache-2.0
use super::*;
use serde_json::{Value, json};
use std::fs;

fn batch() -> Value {
    json!({
        "type": "trouble_batch", "id": QueryId::new(),
        "lines": [{
            "v": 1, "at": 123, "app": "1.0.0+123", "session": QueryId::new(),
            "seq": 7, "route": "/chat", "kind": "tap_repeated", "control": "Send",
            "count": 3, "within_ms": 650
        }]
    })
}

fn advertised(auth: &Authenticated) -> bool {
    auth.capabilities
        .features
        .iter()
        .any(|s| s == "trouble_log_v1")
}

#[tokio::test]
async fn only_a_paired_control_connection_on_a_personal_build_can_record() {
    let mut rig = Rig::new(false).await;
    let dir = rig.paths.data.join("trouble");
    let batch = batch();
    let mut unpaired = rig.connect(ConnectionKind::Control).await;
    unpaired.send(&batch).await;
    assert!(matches!(unpaired.receive().await, ServerFrame::Fatal(_)));
    drop(unpaired);

    let mut owner = tokio::net::UnixStream::connect(rig.paths.socket())
        .await
        .unwrap();
    owner
        .write_all(format!("{batch}\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), owner.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        serde_json::from_str(&response).unwrap(),
        ServerFrame::Fatal(_)
    ));

    rig.pair().await;
    let (_, auth) = rig.signed_in(ConnectionKind::Transfer).await;
    assert!(!advertised(&auth));
    assert!(!dir.exists());
    let (mut phone, auth) = rig.signed_in(ConnectionKind::Control).await;
    assert_eq!(advertised(&auth), cfg!(ophio_personal_signing));
    if cfg!(ophio_personal_signing) {
        let mut spoof = batch.clone();
        spoof["lines"][0]["device"] = json!(DeviceId::new());
        spoof["lines"][0]["received_at"] = json!(456);
        phone.send(&spoof).await;
        let mut oversized = batch.clone();
        oversized["lines"][0]["control"] = json!("x".repeat(64 * 1024));
        phone.send(&oversized).await;
        phone.send(&ClientFrame::Ping { nonce: 4 }).await;
        assert!(matches!(
            phone.receive().await,
            ServerFrame::Pong { nonce: 4 }
        ));
        phone.send(&batch).await;
        assert_eq!(
            phone.receive::<Value>().await,
            json!({"type":"trouble_saved", "id":batch["id"]})
        );
        let files: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        let received = rig.options.clock.now().millis();
        let utc = ::time::OffsetDateTime::from_unix_timestamp(received / 1000).unwrap();
        let date = utc
            .to_offset(::time::UtcOffset::local_offset_at(utc).unwrap())
            .date();
        assert_eq!(files, [dir.join(format!("{date}.jsonl"))]);
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, 0o700);
        assert_eq!(fs::metadata(&files[0]).unwrap().mode() & 0o7777, 0o600);
        let text = fs::read_to_string(&files[0]).unwrap();
        let mut expected = batch["lines"][0].clone();
        expected["device"] = json!(rig.device.unwrap());
        expected["received_at"] = json!(received);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
        assert!(text.ends_with('\n'));

        let revoked = rig
            .runtime
            .hub
            .submit(
                &services::api::Caller::local_owner(),
                CommandEnvelope::new(Command::RevokeDevice {
                    device_id: auth.device_id,
                }),
            )
            .await;
        assert_eq!(revoked.status, ReceiptStatus::Accepted);
        phone.send(&batch).await;
        assert!(
            matches!(phone.receive().await, ServerFrame::Fatal(error) if error.code == ErrorCode::Unauthenticated)
        );
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), text);
    } else {
        phone.send(&batch).await;
        assert!(matches!(phone.receive().await, ServerFrame::Fatal(_)));
        assert!(!dir.exists());
    }
    drop(phone);
    rig.shutdown().await;
}

/// The whole way: a run's own bridge lists the tool, the harness may call it
/// unasked, and the note lands in the log with the run it came from.
#[tokio::test]
async fn an_agent_can_note_trouble_only_on_a_personal_build() {
    let mut rig = Rig::new(true).await;
    rig.pair().await;
    let mut phone = Phone::new(&rig).await;
    let dir = rig.project_dir("notes");
    fs::write(
        dir.join("added-call.json"),
        json!({"name": "note_trouble", "arguments": {
            "about": "blocked", "what": "The build tool\nrefused twice.", "idea": "Say why it refuses."
        }})
        .to_string(),
    )
    .unwrap();
    let project = phone.project(&dir).await;
    let task = phone
        .task(project, HarnessKind::ClaudeCode, "bridge-permission")
        .await;
    let Event::ApprovalUpserted { approval } = phone
        .event(|e| matches!(e, Event::ApprovalUpserted { approval } if approval.task_id == task && approval.state == ApprovalState::Pending))
        .await
    else {
        panic!()
    };
    let result: Value =
        serde_json::from_slice(&fs::read(dir.join("added-result.json")).unwrap()).unwrap();
    let listed = (result["listed"].as_array().unwrap().iter()).any(|t| t["name"] == "note_trouble");
    let args = result["args"].to_string();
    let log = rig.paths.data.join("trouble");
    assert_eq!(listed, cfg!(ophio_personal_signing));
    assert_eq!(result["answer"]["isError"], !cfg!(ophio_personal_signing));
    if cfg!(ophio_personal_signing) {
        assert!(args.contains("mcp__computer__note_trouble"));
        assert!(args.contains("Call note_trouble once when something gets in your way"));
        assert_eq!(result["answer"]["content"][0]["text"], "Noted. Carry on.");
        let files: Vec<_> = fs::read_dir(&log)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let mut line: Value =
            serde_json::from_str(&fs::read_to_string(&files[0]).unwrap()).unwrap();
        // Its model is whatever the fixture reports.
        line.as_object_mut().unwrap().remove("model");
        let now = rig.options.clock.now().millis();
        assert_eq!(
            line,
            json!({
                "v": 1, "at": now, "received_at": now, "kind": "agent_note",
                "run_id": approval.run_id, "task_id": task, "project_id": project,
                "harness": "claude_code", "chat": false, "about": "blocked",
                "what": "The build tool refused twice.", "idea": "Say why it refuses."
            })
        );
    } else {
        assert!(!args.contains("note_trouble"));
        assert!(!log.exists());
    }
    drop(phone);
    rig.shutdown().await;
}
