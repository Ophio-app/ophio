// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
use async_trait::async_trait;
use computer_mcp::serve::serve_bridge;
use ports::bridge::*;
use protocol::ids::{RunId, TargetId};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{Notify, oneshot},
};

struct Handler {
    computer: bool,
    answers: bool,
    checks: bool,
    read_only: bool,
    unbound: AtomicUsize,
    called: Notify,
    block: bool,
    requests: Mutex<Vec<BridgeRequest>>,
    replies: Mutex<VecDeque<BridgeResponse>>,
}
#[async_trait]
impl BridgeHandler for Handler {
    async fn bind(&self, token: &str) -> Option<BridgeBinding> {
        (token == "fixture-token").then(|| BridgeBinding {
            helper_exposure: Default::default(),
            proposal_exposure: Default::default(),
            run_id: RunId::new(),
            target_id: Some(TargetId::new()),
            computer_use: self.computer,
            browser: false,
            github: false,
            checks: self.checks,
            checklist_answers: self.answers,
            read_only: self.read_only,
        })
    }
    async fn handle(&self, _: &BridgeBinding, request: BridgeRequest) -> BridgeResponse {
        self.requests.lock().unwrap().push(request.clone());
        if let Some(reply) = self.replies.lock().unwrap().pop_front() {
            return reply;
        }
        if self.block {
            self.called.notify_one();
            std::future::pending::<()>().await;
        }
        match request {
            BridgeRequest::ObserveTarget { .. } => BridgeResponse::Observation {
                image_base64: "aW1hZ2U=".into(),
                media_type: "image/png".into(),
                width: 100,
                height: 50,
                geometry_revision: 4,
            },
            BridgeRequest::Pointer {
                at,
                observation_revision,
                ..
            } => {
                assert_eq!((at.x, at.y), (0.5, 0.5));
                assert_eq!(observation_revision, 4);
                BridgeResponse::Refused {
                    reason: "stale observation: broker geometry advanced".into(),
                }
            }
            BridgeRequest::PermissionPrompt {
                input,
                native_request_id,
                ..
            } => {
                assert_eq!(native_request_id.as_deref(), Some("6"));
                BridgeResponse::Permission {
                    decision: json!({"behavior":"allow","updatedInput":input}),
                }
            }
            BridgeRequest::Checks { .. } => BridgeResponse::ChecksResult {
                text: "approved checks or draft saved".into(),
            },
            BridgeRequest::Person { .. } => BridgeResponse::PersonResult {
                text: "shown".into(),
            },
            BridgeRequest::Key { .. } => BridgeResponse::Resumed {
                text: "Not sent: you were paused".into(),
                image_base64: "bm93".into(),
                media_type: "image/png".into(),
                width: 200,
                height: 100,
                geometry_revision: 7,
            },
            _ => BridgeResponse::Done,
        }
    }
    async fn unbound(&self, _: &BridgeBinding) {
        self.unbound.fetch_add(1, Ordering::SeqCst);
    }
}
struct Fixture {
    child: Child,
    input: ChildStdin,
    output: tokio::io::Lines<BufReader<ChildStdout>>,
    stop: Option<oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<Result<(), computer_mcp::BridgeError>>,
    _dir: tempfile::TempDir,
    handler: Arc<Handler>,
    path: PathBuf,
    tool_calls: u64,
}
impl Fixture {
    async fn new(computer: bool, token: &str, block: bool) -> Self {
        Self::with(computer, token, block, false).await
    }
    async fn with(computer: bool, token: &str, block: bool, answers: bool) -> Self {
        Self::with_checks(computer, token, block, answers, false, false).await
    }
    async fn with_checks(
        computer: bool,
        token: &str,
        block: bool,
        answers: bool,
        checks: bool,
        read_only: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private").join("bridge.sock");
        let handler = Arc::new(Handler {
            computer,
            answers,
            checks,
            read_only,
            unbound: AtomicUsize::new(0),
            called: Notify::new(),
            block,
            requests: Mutex::default(),
            replies: Mutex::default(),
        });
        let (tx, rx) = oneshot::channel();
        let server_path = path.clone();
        let h = handler.clone();
        let server = tokio::spawn(async move {
            serve_bridge(server_path, h, async {
                let _ = rx.await;
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_computer-mcp"))
            .env(RUN_TOKEN_ENV, token)
            .env(SOCKET_ENV, &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            output,
            stop: Some(tx),
            server,
            _dir: dir,
            handler,
            path,
            tool_calls: 0,
        }
    }
    fn replies(&self, replies: impl IntoIterator<Item = BridgeResponse>) {
        self.handler.replies.lock().unwrap().extend(replies);
    }
    fn requests(&self) -> Vec<BridgeRequest> {
        self.handler.requests.lock().unwrap().clone()
    }
    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let id = self.tool_calls + 10;
        let response = self
            .call(id, "tools/call", json!({"name":name,"arguments":arguments}))
            .await;
        assert_eq!(response["id"], id);
        response["result"].clone()
    }
    async fn send(&mut self, value: Value) {
        if value["method"] == "tools/call" {
            self.tool_calls += 1;
        }
        self.input
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn read(&mut self) -> Value {
        serde_json::from_str(
            &tokio::time::timeout(Duration::from_secs(3), self.output.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    }
    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        self.read().await
    }
    async fn init(&mut self) {
        let result=self.call(1,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}})).await;
        assert_eq!(result["result"]["protocolVersion"], "2025-11-25");
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
    }
    async fn stop(mut self) {
        drop(self.input);
        let status = tokio::time::timeout(Duration::from_secs(3), self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.server.await.unwrap().unwrap();
        assert_eq!(self.handler.unbound.load(Ordering::SeqCst), 1);
    }
}
#[tokio::test]
async fn end_to_end_observation_fencing_and_permissions() {
    let mut f = Fixture::new(true, "fixture-token", false).await;
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&f.path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    f.init().await;
    assert_eq!(
        f.call(2, "tools/list", json!({})).await["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    let result = f
        .call(
            3,
            "tools/call",
            json!({"name":"observe_target","arguments":{}}),
        )
        .await;
    assert_eq!(result["result"]["content"][0]["type"], "image");
    assert_eq!(result["result"]["content"][0]["data"], "aW1hZ2U=");
    let result=f.call(4,"tools/call",json!({"name":"pointer_action","arguments":{"action":{"kind":"click","button":"left","count":1},"x":50,"y":25,"observation_revision":4}})).await;
    assert_eq!(result["result"]["isError"], true);
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("broker geometry")
    );
    let result=f.call(5,"tools/call",json!({"name":"pointer_action","arguments":{"action":{"kind":"move"},"x":50,"y":25,"observation_revision":3}})).await;
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("stale observation_revision")
    );
    let result=f.call(6,"tools/call",json!({"name":"permission_prompt","arguments":{"tool_name":"Bash","input":{"command":"pwd"}}})).await;
    assert_eq!(result["result"]["isError"], true);
    f.stop().await;
}
fn click(revision: u64) -> Value {
    json!({"action":{"kind":"click","button":"left","count":1},"x":50,"y":25,"observation_revision":revision})
}

fn next_screen() -> BridgeResponse {
    BridgeResponse::Observation {
        image_base64: "bm93".into(),
        media_type: "image/png".into(),
        width: 200,
        height: 100,
        geometry_revision: 7,
    }
}

#[tokio::test]
async fn observe_after_saves_one_stdio_call_not_a_broker_check() {
    let mut counts = Vec::new();
    let mut traces = Vec::new();
    for combined in [false, true] {
        let mut f = Fixture::new(true, "fixture-token", false).await;
        f.init().await;
        let before = f.tool("observe_target", json!({})).await;
        assert_eq!(before["content"][0]["data"], "aW1hZ2U=");
        f.replies([BridgeResponse::Done, next_screen()]);
        let start = f.tool_calls;
        let mut args = click(4);
        if combined {
            args["observe_after"] = json!(true);
        }
        let result = f.tool("pointer_action", args).await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["content"][0]["text"], "Done");
        let picture = if combined {
            result["content"].as_array().unwrap()[1..].to_vec()
        } else {
            assert_eq!(result["content"].as_array().unwrap().len(), 1);
            assert_eq!(f.requests().len(), 2);
            f.tool("observe_target", json!({})).await["content"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert_eq!(picture.len(), 2);
        assert_eq!(
            picture[0],
            json!({"type":"image","data":"bm93","mimeType":"image/png"})
        );
        assert!(
            picture[1]["text"]
                .as_str()
                .unwrap()
                .contains("200 x 100; observation_revision: 7")
        );
        counts.push(f.tool_calls - start);
        traces.push(f.requests());

        // The new frame replaces the old geometry, exactly like a separate observe.
        let stale = f.tool("pointer_action", click(4)).await;
        assert!(
            stale["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("stale observation_revision")
        );
        assert_eq!(f.requests().len(), 3);
        f.replies([BridgeResponse::Done]);
        let mut args = click(7);
        args["observe_after"] = json!(false);
        assert_eq!(f.tool("pointer_action", args).await["isError"], false);
        let trace = f.requests();
        assert_eq!(trace.len(), 4);
        assert!(
            matches!(&trace[3], BridgeRequest::Pointer { at, observation_revision: 7, .. } if (at.x,at.y) == (0.25,0.25))
        );
        f.stop().await;
    }
    assert_eq!(counts, [2, 1]);
    assert_eq!(traces[0], traces[1]);
    assert!(matches!(traces[0].as_slice(), [
        BridgeRequest::ObserveTarget { .. },
        BridgeRequest::Pointer { action: BridgePointer::Click { count: 1, .. }, at, observation_revision: 4 },
        BridgeRequest::ObserveTarget { max_dim: None }
    ] if (at.x,at.y) == (0.5,0.5)));
    eprintln!(
        "MCP calls from click to fresh image: separate {}, observe_after {}; both sent one click and one observation to the broker.",
        counts[0], counts[1]
    );
}

#[tokio::test]
async fn observe_after_is_optional_and_limited_to_single_desktop_actions() {
    let mut f = Fixture::new(true, "fixture-token", false).await;
    f.init().await;
    let list = f.call(2, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    for tool in tools {
        let schema = &tool["inputSchema"];
        let flag = &schema["properties"]["observe_after"];
        match tool["name"].as_str().unwrap() {
            "pointer_action" | "key_action" | "type_text" | "scroll" | "open_app" => {
                assert_eq!(flag["type"], "boolean");
                assert_eq!(flag["default"], false);
                assert!(
                    !schema["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("observe_after"))
                );
            }
            _ => assert!(flag.is_null()),
        }
    }
    f.tool("observe_target", json!({})).await;
    for (name, args) in [
        ("type_text", json!({"text":"test","observe_after":"true"})),
        ("type_text", json!({"text":"test","observe_after":null})),
        (
            "key_action",
            json!({"keys":["Enter"],"observe_after":true,"target_id":"other"}),
        ),
        ("observe_target", json!({"observe_after":true})),
        (
            "request_human",
            json!({"reason":"Sign in", "observe_after":true}),
        ),
        (
            "pointer_action",
            json!({"action":{"kind":"down","button":"left"},"x":50,"y":25,"observation_revision":4,"observe_after":true}),
        ),
        (
            "scroll",
            json!({"x":50,"y":25,"dx":0,"dy":1,"observation_revision":3,"observe_after":true}),
        ),
    ] {
        assert_eq!(f.tool(name, args).await["isError"], true, "{name}");
    }
    assert_eq!(f.requests().len(), 1);
    for (name, args) in [
        (
            "scroll",
            json!({"x":50,"y":25,"dx":0,"dy":1,"observation_revision":4,"observe_after":true}),
        ),
        ("type_text", json!({"text":"test","observe_after":true})),
        ("key_action", json!({"keys":["Enter"],"observe_after":true})),
        (
            "open_app",
            json!({"name":"Calculator","observe_after":true}),
        ),
    ] {
        let (reply, expected) = if name == "open_app" {
            let text = "Asked the desktop to open Calculator.";
            (BridgeResponse::AppOpened { text: text.into() }, text)
        } else {
            (BridgeResponse::Done, "Done")
        };
        // Even if the geometry stays the same, this must be a new capture.
        f.replies([reply, next_screen()]);
        let result = f.tool(name, args).await;
        assert_eq!(result["isError"], false, "{name}: {result}");
        assert_eq!(result["content"][0]["text"], expected);
        assert_eq!(result["content"][1]["data"], "bm93");
    }
    assert!(matches!(
        f.requests().as_slice(),
        [
            BridgeRequest::ObserveTarget { .. },
            BridgeRequest::Scroll {
                observation_revision: 4,
                ..
            },
            BridgeRequest::ObserveTarget { .. },
            BridgeRequest::TypeText { .. },
            BridgeRequest::ObserveTarget { .. },
            BridgeRequest::Key { .. },
            BridgeRequest::ObserveTarget { .. },
            BridgeRequest::OpenApp { .. },
            BridgeRequest::ObserveTarget { .. }
        ]
    ));
    f.stop().await;
    let mut f = Fixture::new(false, "fixture-token", false).await;
    f.init().await;
    let result = f
        .tool("type_text", json!({"text":"test","observe_after":true}))
        .await;
    assert_eq!(result["isError"], true);
    assert!(f.requests().is_empty());
    f.stop().await;
}

#[tokio::test]
async fn an_action_the_person_paused_comes_back_with_the_screen_to_act_again_from() {
    let mut f = Fixture::new(true, "fixture-token", false).await;
    f.init().await;
    f.call(
        2,
        "tools/call",
        json!({"name":"observe_target","arguments":{}}),
    )
    .await;
    let result = f
        .call(
            3,
            "tools/call",
            json!({"name":"key_action","arguments":{"keys":["CTRL","ALT","T"]}}),
        )
        .await;
    assert_eq!(result["result"]["isError"], false);
    let content = &result["result"]["content"];
    assert_eq!(content[0]["text"], "Not sent: you were paused");
    assert_eq!(content[1]["data"], "bm93");
    assert!(
        content[2]["text"]
            .as_str()
            .unwrap()
            .contains("observation_revision: 7")
    );
    // What it acts on next is placed on the screen it was just shown.
    let result=f.call(4,"tools/call",json!({"name":"pointer_action","arguments":{"action":{"kind":"move"},"x":50,"y":25,"observation_revision":4}})).await;
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("stale observation_revision")
    );
    f.stop().await;
}
#[tokio::test]
async fn observe_after_never_follows_a_refusal_or_a_handback_with_another_request() {
    let mut f = Fixture::new(true, "fixture-token", false).await;
    f.init().await;
    f.tool("observe_target", json!({})).await;
    let mut args = click(4);
    args["observe_after"] = json!(true);
    let stale = f.tool("pointer_action", args).await;
    assert_eq!(stale["isError"], true);
    assert!(
        stale["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("broker geometry")
    );
    let resumed = f
        .tool("key_action", json!({"keys":["Tab"],"observe_after":true}))
        .await;
    assert_eq!(resumed["isError"], false);
    assert_eq!(resumed["content"][0]["text"], "Not sent: you were paused");
    assert_eq!(resumed["content"][1]["data"], "bm93");
    f.replies([BridgeResponse::Refused {
        reason: "Input delivery was not acknowledged".into(),
    }]);
    let mut args = click(7);
    args["observe_after"] = json!(true);
    let uncertain = f.tool("pointer_action", args).await;
    let text = uncertain["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not acknowledged") && text.contains("Do not repeat"));
    assert_eq!(f.tool("pointer_action", click(7)).await["isError"], true);
    assert!(matches!(
        f.requests().as_slice(),
        [
            BridgeRequest::ObserveTarget { .. },
            BridgeRequest::Pointer { .. },
            BridgeRequest::Key { .. },
            BridgeRequest::Pointer {
                observation_revision: 7,
                ..
            }
        ]
    ));
    f.stop().await;
}

#[tokio::test]
async fn a_failed_separate_refresh_also_disables_the_previous_coordinates() {
    let mut f = Fixture::new(true, "fixture-token", false).await;
    f.init().await;
    assert_eq!(f.tool("observe_target", json!({})).await["isError"], false);
    f.replies([BridgeResponse::Error {
        message: "Capture unavailable".into(),
    }]);
    assert_eq!(f.tool("observe_target", json!({})).await["isError"], true);
    assert_eq!(f.tool("pointer_action", click(4)).await["isError"], true);
    assert_eq!(f.requests().len(), 2, "the old click reached the computer");
    assert_eq!(f.tool("observe_target", json!({})).await["isError"], false);
    f.replies([BridgeResponse::Done]);
    assert_eq!(f.tool("pointer_action", click(4)).await["isError"], false);
    f.stop().await;
}

#[tokio::test]
async fn observe_after_denied_or_unavailable_keeps_the_acknowledgement_not_old_coordinates() {
    for (reply, reason) in [
        (
            BridgeResponse::Refused {
                reason: "Model observation withdrawn".into(),
            },
            "withdrawn",
        ),
        (
            BridgeResponse::Error {
                message: "Capture unavailable".into(),
            },
            "unavailable",
        ),
    ] {
        let mut f = Fixture::new(true, "fixture-token", false).await;
        f.init().await;
        f.tool("observe_target", json!({})).await;
        f.replies([BridgeResponse::Done, reply]);
        let result = f
            .tool("type_text", json!({"text":"once","observe_after":true}))
            .await;
        assert_eq!(result["isError"], false, "{result}");
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text = content[0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("Done") && text.contains(reason) && text.contains("Do not repeat"),
            "{text}"
        );
        assert_eq!(f.tool("pointer_action", click(4)).await["isError"], true);
        assert!(matches!(f.requests().as_slice(), [
            BridgeRequest::ObserveTarget { .. }, BridgeRequest::TypeText { text }, BridgeRequest::ObserveTarget { .. }
        ] if text == "once"));
        // Only a new explicit observation after access returns restores coordinates.
        f.replies([next_screen(), BridgeResponse::Done]);
        assert_eq!(f.tool("observe_target", json!({})).await["isError"], false);
        assert_eq!(f.tool("pointer_action", click(7)).await["isError"], false);
        assert_eq!(f.requests().len(), 5);
        f.stop().await;
    }
}

#[tokio::test]
async fn observe_after_distinguishes_lost_action_ack_from_lost_screenshot() {
    for acknowledged in [false, true] {
        let mut f = Fixture::new(true, "fixture-token", true).await;
        f.init().await;
        if acknowledged {
            f.replies([BridgeResponse::AppOpened {
                text: "Asked the desktop to open Calculator.".into(),
            }]);
        }
        f.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"open_app","arguments":{"name":"Calculator","observe_after":true}}})).await;
        tokio::time::timeout(Duration::from_secs(3), f.handler.called.notified())
            .await
            .unwrap();
        f.stop.take().unwrap().send(()).unwrap();
        let result = f.read().await;
        let text = result["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(result["result"]["isError"], !acknowledged, "{result}");
        assert!(text.contains("Do not repeat"), "{text}");
        if acknowledged {
            assert!(
                text.starts_with("Asked the desktop to open Calculator.")
                    && text.contains("screenshot"),
                "{text}"
            );
        } else {
            assert!(text.contains("unknown"), "{text}");
        }
        assert_eq!(f.tool("observe_target", json!({})).await["isError"], true);
        let mut expected = vec![BridgeRequest::OpenApp {
            name: "Calculator".into(),
        }];
        if acknowledged {
            expected.push(BridgeRequest::ObserveTarget { max_dim: None });
        }
        assert_eq!(f.requests(), expected);
        f.stop().await;
    }
}

#[tokio::test]
async fn observe_after_rejects_a_malformed_picture_without_losing_the_action_result() {
    let mut invalid = next_screen();
    if let BridgeResponse::Observation { width, .. } = &mut invalid {
        *width = 0;
    }
    for bad_response in [invalid, BridgeResponse::Done] {
        let mut f = Fixture::new(true, "fixture-token", false).await;
        f.init().await;
        f.replies([BridgeResponse::Done, bad_response]);
        let result = f
            .tool("type_text", json!({"text":"once","observe_after":true}))
            .await;
        assert_eq!(result["isError"], false);
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("Done") && text.contains("unexpected bridge response"));
        assert_eq!(f.tool("observe_target", json!({})).await["isError"], true);
        assert_eq!(f.requests().len(), 2);
        f.stop().await;
    }
}

#[tokio::test]
async fn observe_after_does_not_wait_for_a_stalled_capture_or_reuse_the_socket() {
    let mut f = Fixture::new(true, "fixture-token", true).await;
    f.init().await;
    f.replies([BridgeResponse::Done]);
    let result = f
        .tool("type_text", json!({"text":"once","observe_after":true}))
        .await;
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("Done") && text.contains("timed out"),
        "{text}"
    );
    assert_eq!(f.tool("observe_target", json!({})).await["isError"], true);
    assert_eq!(f.requests().len(), 2);
    // The blocked broker call is cancelled even while stdin remains open.
    tokio::time::timeout(Duration::from_secs(3), async {
        while f.handler.unbound.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.stop().await;
}

#[tokio::test]
async fn permission_only_and_modern_negotiation() {
    let mut f = Fixture::new(false, "fixture-token", false).await;
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
    let result = f.call(1, "server/discover", json!({"_meta":meta})).await;
    // Every field a 2026-07-28 client requires of discovery. Codex 0.177
    // refused a reply without the cache hints and ran with none of the tools.
    assert_eq!(result["result"]["resultType"], "complete");
    assert_eq!(result["result"]["supportedVersions"][0], "2026-07-28");
    assert!(result["result"]["capabilities"]["tools"].is_object());
    assert!(result["result"]["ttlMs"].as_u64().is_some());
    assert_eq!(result["result"]["cacheScope"], "private");
    assert_eq!(
        result["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "computer-mcp"
    );
    let result = f.call(2, "tools/list", json!({"_meta":meta})).await;
    // A 2026-07-28 client rejects a list without its cache hints, and then
    // has none of the tools, the permission prompt included.
    assert!(result["result"]["ttlMs"].as_u64().is_some());
    assert_eq!(result["result"]["cacheScope"], "private");
    let names: Vec<_> = result["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    let mut want = vec![
        computer_mcp::PERMISSION_TOOL.to_owned(),
        ports::bridge::ACCESS_TOOL.to_owned(),
    ];
    want.extend(PERSON_TOOLS.iter().map(|t| t.to_string()));
    want.extend(
        WORK_TOOLS
            .iter()
            .filter(|&&t| t != PROPOSE_TOOL)
            .map(|t| t.to_string()),
    );
    assert_eq!(names, want);
    let result = f
        .call(
            3,
            "tools/call",
            json!({"_meta":meta,"name":"observe_target"}),
        )
        .await;
    assert_eq!(result["result"]["isError"], true);
    // A coding task's run reaches Ophio when it shows the person something.
    let shown = f.call(5,"tools/call",json!({"_meta":meta,"name":"show_preview","arguments":{"url":"http://127.0.0.1:5194/","label":"Site"}})).await;
    assert_eq!(shown["result"]["isError"], false);
    assert_eq!(shown["result"]["content"][0]["text"], "shown");
    let permission = f.call(6,"tools/call",json!({"_meta":meta,"name":"permission_prompt","arguments":{"tool_name":"Bash","input":{"command":"pwd"}}})).await;
    let decision: Value =
        serde_json::from_str(permission["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(decision["behavior"], "allow");
    let result = f
        .call(
            4,
            "tools/list",
            json!({"_meta":{"io.modelcontextprotocol/protocolVersion":"2099-01-01"}}),
        )
        .await;
    assert_eq!(result["error"]["code"], -32022);
    f.stop().await;
}
#[tokio::test]
async fn invalid_token_exits_without_echoing_secret() {
    let f = Fixture::new(false, "fixture-bad-token", false).await;
    drop(f.input);
    let output = f.child.wait_with_output().await.unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("authentication rejected"));
    assert!(!stderr.contains("fixture-bad-token"));
    f.stop.unwrap().send(()).unwrap();
    f.server.await.unwrap().unwrap();
    assert_eq!(f.handler.unbound.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn socket_loss_during_call_is_explicit_and_not_retried() {
    let mut f = Fixture::new(true, "fixture-token", true).await;
    f.init().await;
    f.send(
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"observe_target"}}),
    )
    .await;
    f.handler.called.notified().await;
    f.stop.take().unwrap().send(()).unwrap();
    let result = f.read().await;
    assert_eq!(result["result"]["isError"], true);
    let next = f
        .call(10, "tools/call", json!({"name":"observe_target"}))
        .await;
    assert!(
        next["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("connection closed")
    );
    f.stop().await;
}

#[tokio::test]
async fn a_turn_answering_on_the_checklist_sees_and_calls_its_two_tools_alone() {
    let mut f = Fixture::with(false, "fixture-token", false, true).await;
    f.init().await;
    let result = f.call(2, "tools/list", json!({})).await;
    let names: Vec<_> = result["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ANSWER_TOOLS);
    let read = f
        .call(
            3,
            "tools/call",
            json!({"name":"checklist_read","arguments":{}}),
        )
        .await;
    assert_eq!(read["result"]["isError"], false);
    for (id, name, arguments) in [
        (4, "checklist_add", json!({"items":[]})),
        (5, "show_preview", json!({"url":"http://127.0.0.1:5194/"})),
        (
            6,
            "permission_prompt",
            json!({"tool_name":"Bash","input":{"command":"pwd"}}),
        ),
    ] {
        let refused = f
            .call(id, "tools/call", json!({"name":name,"arguments":arguments}))
            .await;
        assert_eq!(refused["result"]["isError"], true, "{name}");
        assert!(
            refused["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("this turn only reads the checklist"),
            "{refused}"
        );
    }
    f.stop().await;
}

#[tokio::test]
async fn project_checks_cross_the_real_stdio_bridge_and_read_only_never_proposes() {
    for read_only in [false, true] {
        let mut f =
            Fixture::with_checks(false, "fixture-token", false, false, true, read_only).await;
        f.init().await;
        let result = f.call(2, "tools/list", json!({})).await;
        let names: Vec<_> = result["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&CHECKS_READ_TOOL));
        assert_eq!(names.contains(&CHECKS_PROPOSE_TOOL), !read_only);
        let read = f
            .call(
                3,
                "tools/call",
                json!({"name":CHECKS_READ_TOOL,"arguments":{}}),
            )
            .await;
        assert_eq!(read["result"]["isError"], false);
        assert_eq!(
            read["result"]["content"][0]["text"],
            "approved checks or draft saved"
        );
        let propose = f
            .call(
                4,
                "tools/call",
                json!({"name":CHECKS_PROPOSE_TOOL,"arguments":{"base_version":0,"items":[]}}),
            )
            .await;
        assert_eq!(propose["result"]["isError"], read_only);
        f.stop().await;
    }
}

/// Codex updates itself, and a release that can't load this server runs every
/// chat without Ophio's tools (Codex 0.177.1 did). To check a Codex against
/// this build:
/// `OPHIO_LIVE_CODEX=/path/to/codex cargo test -p computer-mcp --test stdio -- --ignored live_codex`
#[tokio::test]
#[ignore = "needs a real Codex binary in OPHIO_LIVE_CODEX"]
async fn live_codex_loads_the_tools() {
    let codex = std::env::var("OPHIO_LIVE_CODEX").expect("OPHIO_LIVE_CODEX");
    let f = Fixture::new(false, "fixture-token", false).await;
    let home = tempfile::tempdir().unwrap();
    let quote = |s: &str| serde_json::to_string(s).unwrap();
    let server = format!(
        "mcp_servers.computer={{command={},args=[],env={{{}={},{}={}}},startup_timeout_sec=10}}",
        quote(env!("CARGO_BIN_EXE_computer-mcp")),
        RUN_TOKEN_ENV,
        quote("fixture-token"),
        SOCKET_ENV,
        quote(&f.path.to_string_lossy()),
    );
    let mut child = Command::new(codex)
        .args(["app-server", "-c", &server])
        .env("CODEX_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = async |value: Value| {
        input
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    };
    send(
        json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"live","version":"0"}}}),
    )
    .await;
    send(json!({"method":"initialized"})).await;
    send(json!({"id":2,"method":"thread/start","params":{"cwd":home.path()}})).await;
    let mut asked = false;
    let tools = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = output.next_line().await.unwrap().expect("codex exited");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "mcpServer/startupStatus/updated"
                && message["params"]["name"] == "computer"
            {
                let status = &message["params"]["status"];
                assert_ne!(status, "failed", "{}", message["params"]["error"]);
                if status == "ready" && !asked {
                    asked = true;
                    send(json!({"id":3,"method":"mcpServerStatus/list","params":{}})).await;
                }
            }
            if message["id"] == 3 {
                break message["result"]["data"][0]["tools"].clone();
            }
        }
    })
    .await
    .expect("Codex never reported the server ready");
    for name in PERSON_TOOLS {
        assert!(tools.get(*name).is_some(), "{name} missing: {tools}");
    }
}
