// SPDX-License-Identifier: Apache-2.0
use protocol::voice::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use voice_control::{Authority, Driver, Error};
/// Authority that allows once, then has ended.
#[derive(Default)]
struct Once(std::sync::atomic::AtomicBool);
impl Authority for Once {
    fn check(&self) -> Result<(), Error> {
        if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
            Err(Error::Stopped)
        } else {
            Ok(())
        }
    }
}
/// Authority that always allows, for the driver under test.
struct Allowed;
impl Authority for Allowed {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn private_pipe_snapshot_click_type_stale_sensitive_picture_and_detach() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut request = [0u8; 8192];
                let _ = socket.read(&mut request).await;
                let body = r#"<!doctype html><title>Fixture</title><button type="button" onclick="this.textContent='Clicked'">Click me</button><input aria-label="Search" oninput="document.getElementById('result').textContent=this.value"><button type="button" id="result">Result</button><input type="password" aria-label="Password" value="must-never-leave"><iframe srcdoc="<button type='button'>Inside frame</button>"></iframe>"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let executable = crate::discover().expect("a Chromium-based browser is installed");
    let browser = crate::Browser::launch(&executable, dir.path(), true)
        .await
        .unwrap();
    let result: Result<(), Error> = async {
        let initial = browser.snapshot().await?;
        let action = VoiceAction {
            kind: VoiceActionKind::Navigate,
            target: None,
            literal: Some(format!("http://{address}")),
            scroll_y: 0,
            previous_tab: false,
            app: None,
            window_id: None,
        };
        browser
            .act(&action, &initial, std::sync::Arc::new(Allowed))
            .await?;
        let mut snapshot = browser.snapshot().await?;
        for _ in 0..100 {
            if snapshot.elements.iter().any(|e| e.name == "Inside frame") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            snapshot = browser.snapshot().await?;
        }
        assert!(snapshot.elements.iter().any(|e| e.name == "Inside frame"));
        assert!(!format!("{snapshot:?}").contains("must-never-leave"));
        let target = snapshot
            .elements
            .iter()
            .find(|e| e.name == "Click me")
            .cloned()
            .unwrap();
        let click = VoiceAction {
            kind: VoiceActionKind::Click,
            target: Some(target),
            literal: None,
            scroll_y: 0,
            previous_tab: false,
            app: None,
            window_id: None,
        };
        browser
            .act(&click, &snapshot, std::sync::Arc::new(Allowed))
            .await?;
        assert!(matches!(
            browser
                .act(&click, &snapshot, std::sync::Arc::new(Allowed))
                .await,
            Err(Error::StaleTarget)
        ));
        let snapshot = browser.snapshot().await?;
        assert!(snapshot.elements.iter().any(|e| e.name == "Clicked"));
        let target = snapshot
            .elements
            .iter()
            .find(|e| e.name == "Search")
            .cloned()
            .unwrap();
        let mut typing = VoiceAction {
            kind: VoiceActionKind::Type,
            target: Some(target),
            literal: Some("Verbatim words".into()),
            scroll_y: 0,
            previous_tab: false,
            app: None,
            window_id: None,
        };
        // Authority withdrawn after the first check (while focusing runs the
        // page's handlers): nothing may be typed.
        let mut withdrawn = typing.clone();
        withdrawn.literal = Some("Withdrawn words".into());
        assert!(
            browser
                .act(&withdrawn, &snapshot, std::sync::Arc::new(Once::default()))
                .await
                .is_err()
        );
        let snapshot = browser.snapshot().await?;
        assert!(
            !snapshot
                .elements
                .iter()
                .any(|e| e.name.contains("Withdrawn"))
        );
        browser
            .act(&typing, &snapshot, std::sync::Arc::new(Allowed))
            .await?;
        let snapshot = browser.snapshot().await?;
        assert!(snapshot.elements.iter().any(|e| e.name == "Verbatim words"));
        typing.target = snapshot.elements.iter().find(|e| e.sensitive).cloned();
        assert!(
            browser
                .act(&typing, &snapshot, std::sync::Arc::new(Allowed))
                .await
                .is_err()
        );
        assert!(
            browser
                .picture()
                .await?
                .is_some_and(|s| s.starts_with("iVBOR"))
        );
        browser.barrier().await?;
        browser.detach().await?;
        let detached = browser
            .pipe
            .call(None, "Target.getTargets", serde_json::json!({}))
            .await?;
        assert!(
            detached["targetInfos"]
                .as_array()
                .is_some_and(|targets| targets.iter().any(|target| target["type"] == "page"))
        );
        assert!(matches!(browser.snapshot().await, Err(Error::Stopped)));
        Ok(())
    }
    .await;
    let closed_while_open = browser.is_closed();
    browser.close_for_test().await;
    fixture.abort();
    let _ = fixture.await;
    result.unwrap();
    assert!(!closed_while_open);
    // The window's cookies and history leave the disk once Chromium and its
    // helpers have exited, and then the window counts as closed.
    for _ in 0..400 {
        if browser.is_closed() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(browser.is_closed());
    let profiles = crate::profile::directory(dir.path());
    assert_eq!(std::fs::read_dir(&profiles).unwrap().count(), 0);
}

/// Opening an address waits for the site's first answer, so a site slower
/// than a moment (or a busy computer) must not make the outcome unknown. A
/// stand-in browser that answers late keeps this independent of load.
#[cfg(unix)]
#[tokio::test]
async fn an_address_slower_than_a_moment_to_answer_still_opens() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("late-browser");
    // It answers an address 4 seconds after it was asked for: longer than an
    // ordinary call may wait, well within the time voice control gives
    // opening an address. It reads requests on descriptor 3 and answers on 4,
    // as a browser started with --remote-debugging-pipe does.
    std::fs::write(
        &executable,
        r#"#!/usr/bin/env python3
import json, os, time
answers = {
    "Target.getTargets": {"targetInfos": [{"type": "page", "targetId": "page"}]},
    "Target.attachToTarget": {"sessionId": "session"},
    "Page.getFrameTree": {"frameTree": {"frame": {"id": "frame"}}},
    "Page.createIsolatedWorld": {"executionContextId": 1},
    "Runtime.evaluate": {"result": {"value": {"elements": [], "context": "late"}}},
    "Page.navigate": {"frameId": "frame", "loaderId": "loader"},
}
pending = b""
while True:
    read = os.read(3, 65536)
    if not read:
        break
    pending += read
    while b"\0" in pending:
        frame, pending = pending.split(b"\0", 1)
        call = json.loads(frame)
        if call["method"] == "Page.navigate":
            time.sleep(4)
        reply = {"id": call["id"], "result": answers.get(call["method"], {})}
        os.write(4, json.dumps(reply).encode() + b"\0")
        if call["method"] == "Browser.close":
            raise SystemExit
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let browser = crate::Browser::launch(&executable, dir.path(), true)
        .await
        .unwrap();
    let opened: Result<(), Error> = async {
        let initial = browser.snapshot().await?;
        let action = VoiceAction {
            kind: VoiceActionKind::Navigate,
            target: None,
            literal: Some("https://slow.example/".into()),
            scroll_y: 0,
            previous_tab: false,
            app: None,
            window_id: None,
        };
        browser
            .act(&action, &initial, std::sync::Arc::new(Allowed))
            .await
    }
    .await;
    browser.close_for_test().await;
    opened.unwrap();
}

#[tokio::test]
async fn a_browser_that_cannot_start_leaves_no_profile() {
    let dir = tempfile::tempdir().unwrap();
    let launched = crate::Browser::launch(
        std::path::Path::new("/nonexistent/chromium"),
        dir.path(),
        true,
    )
    .await;
    assert!(launched.is_err());
    let profiles = crate::profile::directory(dir.path());
    for _ in 0..100 {
        if std::fs::read_dir(&profiles).unwrap().next().is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(std::fs::read_dir(&profiles).unwrap().count(), 0);
}
