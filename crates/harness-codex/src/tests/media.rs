// SPDX-License-Identifier: Apache-2.0
//! Files of sound and video in a message, for a model that takes them.
use super::*;
use ports::{MediaInput, MediaKind};
use std::fs;

const RUNS: &str = "actual-native-model";

fn catalog(dir: &Path, inputs: &[&str]) {
    let rows = json!([{
        "model":RUNS, "displayName":"Example", "inputModalities":inputs,
        "hidden":false, "isDefault":true, "defaultReasoningEffort":"low",
        "supportedReasoningEfforts":[{"reasoningEffort":"low"}]
    }]);
    fs::write(dir.join("model-list.json"), rows.to_string()).unwrap();
}
/// A program that carries sound and has the video viewer, or not.
fn installed(inputs: &[&str], viewer: bool) -> (tempfile::TempDir, CodexAdapter, RunSpec) {
    let (dir, adapter, mut spec) = fixture();
    catalog(dir.path(), inputs);
    fs::write(dir.path().join("audio-input"), "").unwrap();
    if viewer {
        fs::write(dir.path().join("video-viewer"), "").unwrap();
    }
    spec.model = Some(RUNS.into());
    spec.prompt.text = "complete".into();
    (dir, adapter, spec)
}
fn files(dir: &Path) -> Vec<MediaInput> {
    [
        (MediaKind::Sound, "voice.mp3", "audio/mpeg"),
        (MediaKind::Video, "clip.mp4", "video/mp4"),
    ]
    .into_iter()
    .map(|(kind, name, media_type)| {
        let path = dir.join(name);
        fs::write(&path, name).unwrap();
        MediaInput {
            kind,
            path,
            name: name.into(),
            media_type: media_type.into(),
            size: name.len() as u64,
        }
    })
    .collect()
}
async fn completes(run: &mut RunStarted) {
    loop {
        if let HarnessEvent::Exited { exit, .. } = event(&mut run.events).await {
            assert_eq!(exit, RunExit::Completed);
            return;
        }
    }
}
fn sent(dir: &Path, method: &str) -> Vec<Value> {
    fs::read_to_string(dir.join("stdin.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|value| value["method"] == method)
        .unwrap()["params"]["input"]
        .as_array()
        .unwrap()
        .clone()
}
fn launched_with(dir: &Path, setting: &str) -> bool {
    let args: Vec<String> =
        serde_json::from_slice(&fs::read(dir.join("argv.json")).unwrap()).unwrap();
    args.iter().any(|arg| arg == setting)
}

#[tokio::test]
async fn video_is_listed_only_with_a_viewer_to_watch_it_with() {
    let (dir, adapter, _) = installed(&["text", "image", "audio"], false);
    let inputs = async || adapter.probe().await.models[0].input_modalities.clone();
    assert_eq!(inputs().await, ["text", "image", "audio"]);
    fs::write(dir.path().join("video-viewer"), "").unwrap();
    assert_eq!(inputs().await, ["text", "image", "audio", "video"]);
    // One check that couldn't tell keeps what the last one found.
    fs::write(dir.path().join("viewer-check-fails"), "").unwrap();
    assert_eq!(inputs().await, ["text", "image", "audio", "video"]);
    // The viewer returns pictures and sound: it needs a model that takes both,
    // or one Codex itself lists video for.
    fs::remove_file(dir.path().join("viewer-check-fails")).unwrap();
    catalog(dir.path(), &["text", "image"]);
    assert_eq!(inputs().await, ["text", "image"]);
    catalog(dir.path(), &["text", "video"]);
    assert_eq!(inputs().await, ["text", "video"]);
    fs::remove_file(dir.path().join("video-viewer")).unwrap();
    assert_eq!(inputs().await, ["text"]);
}

#[tokio::test]
async fn a_model_that_takes_them_is_given_the_files_themselves() {
    let (dir, adapter, mut spec) = installed(&["text", "image", "audio"], true);
    spec.prompt.media = files(dir.path());
    let mut run = adapter.start_run(spec).await.unwrap();
    completes(&mut run).await;
    let input = sent(dir.path(), "turn/start");
    assert_eq!(input[0]["text"], "complete");
    assert!(input[1]["text"].as_str().unwrap().contains("voice.mp3"));
    assert_eq!(
        input[2],
        json!({"type":"localAudio","path":dir.path().join("voice.mp3")})
    );
    let watch = input[3]["text"].as_str().unwrap();
    assert!(watch.contains("video_view"), "{watch}");
    assert!(
        watch.contains(dir.path().join("clip.mp4").to_str().unwrap()),
        "{watch}"
    );
    assert_eq!(input.len(), 4);
}

#[tokio::test]
async fn a_model_that_takes_neither_gets_the_message_as_it_was() {
    let (dir, adapter, mut spec) = installed(&["text", "image"], true);
    spec.prompt.media = files(dir.path());
    let mut run = adapter.start_run(spec).await.unwrap();
    completes(&mut run).await;
    let input = sent(dir.path(), "turn/start");
    assert_eq!(input.len(), 1, "{input:?}");
}

#[tokio::test]
async fn a_file_sent_into_a_turn_reaches_the_model_too() {
    let (dir, adapter, mut spec) = installed(&["text", "image", "audio"], true);
    spec.prompt.text = "await-steer".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    while !matches!(event(&mut run.events).await, HarnessEvent::TurnStarted) {}
    let delivered = run
        .control
        .send_message(
            MessageRef(protocol::CommandId::new()),
            PromptInput {
                feedback: None,
                text: "and this".into(),
                images: vec![],
                media: files(dir.path()),
            },
            MessageDelivery::Steer,
        )
        .await
        .unwrap();
    assert_eq!(delivered, DeliveryState::NativeDelivered);
    completes(&mut run).await;
    let input = sent(dir.path(), "turn/steer");
    assert_eq!(input[2]["type"], "localAudio");
    assert!(input[3]["text"].as_str().unwrap().contains("video_view"));
}

/// The person's message can't wait on a check for longer than it has to be
/// delivered: past that nobody could say whether the agent got it.
#[tokio::test]
async fn a_file_sent_into_a_turn_goes_without_waiting_out_a_slow_check() {
    let (dir, adapter, mut spec) = installed(&["text", "image", "audio"], true);
    let waits = dir.path().join("model-list-waits");
    fs::write(&waits, "").unwrap();
    spec.prompt.text = "await-steer".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    while !matches!(event(&mut run.events).await, HarnessEvent::TurnStarted) {}
    let send = |text: &str| {
        run.control.send_message(
            MessageRef(protocol::CommandId::new()),
            PromptInput {
                feedback: None,
                text: text.into(),
                images: vec![],
                media: files(dir.path()),
            },
            MessageDelivery::Steer,
        )
    };
    let asked = std::time::Instant::now();
    assert_eq!(send("this").await.unwrap(), DeliveryState::NativeDelivered);
    assert!(asked.elapsed() < Duration::from_secs(5));
    let input = sent(dir.path(), "turn/steer");
    assert_eq!(input.len(), 1, "{input:?}");
    completes(&mut run).await;
    // The same check goes on, and what it finds is there for the next one.
    fs::remove_file(&waits).unwrap();
    let audio = RunAudio::new(&adapter, &dir.path().join("fake-codex"));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !audio.takes(Some(RUNS)).sound {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

/// Slow to say whether it has the viewer, a computer still has its models.
#[tokio::test]
async fn a_viewer_check_that_hangs_leaves_the_models_as_they_were_read() {
    let (dir, adapter, _) = installed(&["text", "image", "audio", "video"], true);
    fs::write(dir.path().join("viewer-check-hangs"), "").unwrap();
    let info = adapter.probe().await;
    assert_eq!(info.models[0].id, RUNS);
    assert_eq!(info.models[0].input_modalities, ["text", "image", "audio"]);
}

#[tokio::test]
async fn a_read_only_run_keeps_the_viewer_when_its_model_can_use_it() {
    let nothing = "apps={_default={enabled=false}}";
    for (inputs, viewer, kept) in [
        (&["text", "image", "audio"][..], true, true),
        (&["text", "image", "audio"][..], false, false),
        (&["text", "image"][..], true, false),
    ] {
        let (dir, adapter, mut spec) = installed(inputs, viewer);
        spec.mode = TaskMode::Ask;
        fs::write(dir.path().join("read-only-work-response"), "").unwrap();
        // The model list says what the run's model takes.
        let _ = adapter.probe().await;
        let mut run = adapter.start_run(spec).await.unwrap();
        completes(&mut run).await;
        assert_eq!(
            launched_with(dir.path(), crate::media::ONLY_VIEWER),
            kept,
            "{inputs:?} {viewer}"
        );
        assert_eq!(launched_with(dir.path(), nothing), !kept);
        // Either way, nothing else of the person's own comes along.
        assert!(launched_with(dir.path(), "features.plugins=false"));
    }
}

#[tokio::test]
async fn a_limited_run_never_has_the_viewer() {
    let (_dir, _adapter, mut spec) = installed(&["text", "image", "audio"], true);
    spec.mode = TaskMode::Ask;
    assert!(crate::may_watch(&spec));
    spec.bridge.as_mut().unwrap().computer_use = true;
    assert!(!crate::may_watch(&spec));
}
