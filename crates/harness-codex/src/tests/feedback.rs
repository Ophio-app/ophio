// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::fs;

fn catalog(dir: &Path, model: &str, inputs: &[&str]) {
    let rows = json!([{
        "model":model, "displayName":"Example", "inputModalities":inputs,
        "hidden":false, "isDefault":true, "defaultReasoningEffort":"low",
        "supportedReasoningEfforts":[{"reasoningEffort":"low"}]
    }]);
    fs::write(dir.join("model-list.json"), rows.to_string()).unwrap();
}

fn recording(dir: &Path) -> PromptInput {
    let path = dir.join("Voice.wav");
    // One mono PCM16 sample at 16 kHz, with a canonical 44-byte header.
    let wav = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    fs::write(&path, wav).unwrap();
    let images = [1, 2]
        .into_iter()
        .map(|i| {
            let path = dir.join(format!("{i}.jpg"));
            fs::write(&path, [i]).unwrap();
            ImageInput {
                path,
                media_type: "image/jpeg".into(),
            }
        })
        .collect();
    PromptInput {
        text: "complete".into(),
        images,
        feedback: Some(FeedbackInput {
            live_playback: false,
            audio: Some(path),
            frame_times_ms: vec![0, 2000],
            transcript: vec![(1000, "in between".into())],
        }),
        media: vec![],
    }
}

async fn exit(run: &mut RunStarted) -> RunExit {
    loop {
        if let HarnessEvent::Exited { exit, .. } = event(&mut run.events).await {
            return exit;
        }
    }
}

#[tokio::test]
async fn audio_requires_both_the_catalog_and_the_local_audio_schema() {
    let (dir, adapter, _) = fixture();
    catalog(
        dir.path(),
        "arbitrary-name",
        &["video", "audio", "image", "text", "audio", "other"],
    );
    assert_eq!(
        adapter.probe().await.models[0].input_modalities,
        ["text", "image"]
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    assert_eq!(
        adapter.probe().await.models[0].input_modalities,
        ["text", "image", "audio"]
    );
    catalog(dir.path(), "arbitrary-name", &["text"]);
    assert_eq!(adapter.probe().await.models[0].input_modalities, ["text"]);
}

#[tokio::test]
async fn confirmed_model_gets_native_audio_and_timed_frames_in_order() {
    check_initial_audio(true).await;
}

#[tokio::test]
async fn first_audio_after_restart_checks_the_installed_program_before_dispatch() {
    check_initial_audio(false).await;
}

async fn check_initial_audio(warm: bool) {
    let (dir, adapter, mut spec) = fixture();
    catalog(
        dir.path(),
        "actual-native-model",
        &["text", "image", "audio"],
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    let _ = adapter.probe().await;
    // The service may still have the catalog while a new adapter has no checks yet.
    let adapter = if warm {
        adapter
    } else {
        CodexAdapter::with_binary(dir.path().join("fake-codex"))
    };
    spec.prompt = recording(dir.path());
    spec.attached = Some(dir.path().to_owned());
    let mut run = adapter.start_run(spec).await.unwrap();
    assert_eq!(exit(&mut run).await, RunExit::Completed);
    let wire = fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
    let start = wire
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["method"] == "turn/start")
        .unwrap();
    assert_eq!(
        start["params"]["input"],
        json!([
            {"type":"text", "text":"complete", "text_elements":[]},
            {"type":"localAudio", "path":dir.path().join("Voice.wav")},
            {"type":"text", "text":"[00:00.000] Frame 1:", "text_elements":[]},
            {"type":"image", "url":"data:image/jpeg;base64,AQ=="},
            {"type":"text", "text":"[00:01.000] Speech: in between", "text_elements":[]},
            {"type":"text", "text":"[00:02.000] Frame 2:", "text_elements":[]},
            {"type":"image", "url":"data:image/jpeg;base64,Ag=="}
        ])
    );
}

#[tokio::test]
async fn a_verified_running_model_can_take_recorded_feedback() {
    check_running_audio(true).await;
}

#[tokio::test]
async fn first_audio_after_restart_can_steer_a_run_started_with_text() {
    check_running_audio(false).await;
}

async fn check_running_audio(warm: bool) {
    let (dir, adapter, mut spec) = fixture();
    catalog(
        dir.path(),
        "actual-native-model",
        &["text", "image", "audio"],
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    if warm {
        let _ = adapter.probe().await;
    }
    spec.prompt.text = "await-steer".into();
    spec.attached = Some(dir.path().to_owned());
    let mut run = adapter.start_run(spec).await.unwrap();
    while !matches!(event(&mut run.events).await, HarnessEvent::TurnStarted) {}
    if !warm {
        assert!(
            adapter.last_checks.lock().unwrap().catalog.is_none(),
            "text runs need no extra check"
        );
    }
    let delivered = run
        .control
        .send_message(
            MessageRef(protocol::CommandId::new()),
            recording(dir.path()),
            MessageDelivery::Steer,
        )
        .await
        .unwrap();
    assert_eq!(delivered, DeliveryState::NativeDelivered);
    assert_eq!(exit(&mut run).await, RunExit::Completed);
    let wire = fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
    let steer = wire
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["method"] == "turn/steer")
        .unwrap();
    assert_eq!(
        steer["params"]["input"][1],
        json!({"type":"localAudio", "path":dir.path().join("Voice.wav")})
    );
}

#[tokio::test]
async fn live_requires_the_confirmed_model_even_without_audio_and_never_falls_back() {
    let (dir, adapter, mut spec) = fixture();
    spec.started_by = ports::RunStarter::Person;
    let mut overridden = spec.clone();
    overridden
        .env
        .0
        .push(("openai_api_key".into(), "synthetic".into()));
    assert!(matches!(
        adapter.start_live_run(overridden).await,
        Err(HarnessError::AccountNotReady(_))
    ));
    let mut run = adapter.start_live_run(spec).await.unwrap();
    assert!(matches!(exit(&mut run).await, RunExit::Failed { .. }));
    assert!(
        !fs::read_to_string(dir.path().join("stdin.jsonl"))
            .unwrap()
            .contains("turn/start")
    );
}

#[tokio::test]
async fn live_playback_does_not_invent_a_movie_or_frame_timestamps() {
    let (dir, adapter, mut spec) = fixture();
    catalog(
        dir.path(),
        "actual-native-model",
        &["text", "image", "audio"],
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    spec.started_by = ports::RunStarter::Person;
    spec.model = Some("actual-native-model".into());
    spec.attached = Some(dir.path().to_owned());
    spec.prompt = recording(dir.path());
    let audio = spec.prompt.feedback.as_mut().unwrap();
    audio.live_playback = true;
    audio.transcript.clear();
    audio.frame_times_ms.clear();
    let mut run = adapter.start_live_run(spec).await.unwrap();
    assert_eq!(exit(&mut run).await, RunExit::Completed);
    let wire = fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
    let start = wire
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["method"] == "turn/start")
        .unwrap();
    let inputs = start["params"]["input"].as_array().unwrap();
    assert_eq!(
        inputs
            .iter()
            .map(|part| part["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["text", "localAudio", "image", "image"]
    );
}

#[tokio::test]
async fn a_different_actual_model_cannot_receive_audio_initially_or_while_running() {
    for initial in [true, false] {
        let (dir, adapter, mut spec) = fixture();
        catalog(dir.path(), "requested-model", &["text", "image", "audio"]);
        fs::write(dir.path().join("audio-input"), "").unwrap();
        let _ = adapter.probe().await;
        let input = recording(dir.path());
        spec.attached = Some(dir.path().to_owned());
        if initial {
            spec.prompt = input.clone();
        } else {
            spec.prompt.text = "await-steer".into();
        }
        let mut run = adapter.start_run(spec).await.unwrap();
        if initial {
            assert!(matches!(exit(&mut run).await, RunExit::Failed { .. }));
        } else {
            while !matches!(event(&mut run.events).await, HarnessEvent::TurnStarted) {}
            let delivery = run
                .control
                .send_message(
                    MessageRef(protocol::CommandId::new()),
                    input,
                    MessageDelivery::Steer,
                )
                .await;
            assert!(matches!(delivery, Err(HarnessError::Unsupported(_))));
            run.control.interrupt().await.unwrap();
            assert_eq!(exit(&mut run).await, RunExit::Interrupted);
        }
        let wire = fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
        assert!(!wire.contains("localAudio"));
        assert!(!wire.contains("Voice.wav"));
        assert_eq!(wire.contains("turn/start"), !initial);
    }
}

#[tokio::test]
async fn a_recording_waits_for_startup_instead_of_starting_a_second_check() {
    let (dir, adapter, _) = fixture();
    let program = dir.path().join("fake-codex");
    let script = fs::read_to_string(&program).unwrap().replace(
        "elif method == \"model/list\":",
        "elif method == \"model/list\":\n        with Path(__file__).with_name('checks').open('a') as log: log.write('checked\\n')",
    );
    fs::write(&program, script).unwrap();
    catalog(
        dir.path(),
        "actual-native-model",
        &["text", "image", "audio"],
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    let audio = RunAudio::new(&adapter, &program);
    let input = Message {
        input: prepare(&recording(dir.path()), dir.path()).await.unwrap(),
        media: vec![],
    };
    tokio::join!(biased; adapter.probe(), audio.ensure_checked(&input, APP_SERVER_CHECK));
    assert!(audio.takes(Some("actual-native-model")).sound);
    assert_eq!(
        fs::read_to_string(dir.path().join("checks")).unwrap(),
        "checked\n"
    );
}

#[tokio::test]
async fn a_known_negative_or_an_unchecked_replacement_never_receives_audio() {
    for replaced in [false, true] {
        let (dir, adapter, mut spec) = fixture();
        catalog(
            dir.path(),
            "actual-native-model",
            &["text", "image", "audio"],
        );
        let schema = dir.path().join("audio-input");
        if replaced {
            fs::write(&schema, "").unwrap();
        }
        let _ = adapter.probe().await;
        if replaced {
            // Same reported version at the same path, but a changed executable
            // whose catalog isn't available. No old positive answer may stand in.
            let program = dir.path().join("fake-codex");
            let mut script = fs::read_to_string(&program).unwrap();
            script.push_str("\n# replaced\n");
            fs::write(&program, script).unwrap();
            fs::write(dir.path().join("model-list.json"), "[]").unwrap();
        } else {
            // A verified catalog with no audio is not an absent startup check.
            fs::write(&schema, "").unwrap();
        }
        spec.prompt = recording(dir.path());
        spec.attached = Some(dir.path().to_owned());
        let mut run = adapter.start_run(spec).await.unwrap();
        assert!(matches!(exit(&mut run).await, RunExit::Failed { .. }));
        let wire = fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
        assert!(!wire.contains("turn/start"));
        assert!(!wire.contains("Voice.wav"));
    }
}

#[tokio::test]
async fn an_unchecked_or_replaced_program_cannot_borrow_audio_support() {
    let (dir, adapter, _) = fixture();
    let program = dir.path().join("fake-codex");
    let audio = RunAudio::new(&adapter, &program);
    catalog(
        dir.path(),
        "actual-native-model",
        &["text", "image", "audio"],
    );
    fs::write(dir.path().join("audio-input"), "").unwrap();
    assert!(audio.models(|_| ()).is_none());
    let _ = adapter.probe().await;
    assert!(audio.takes(Some("actual-native-model")).sound);
    fs::write(&program, "replaced binary").unwrap();
    assert!(audio.models(|_| ()).is_none());
}

#[tokio::test]
async fn wav_must_match_the_capture_format_and_actual_sample_length() {
    let dir = tempfile::tempdir().unwrap();
    let input = recording(dir.path());
    let path = dir.path().join("Voice.wav");
    let bytes = fs::read(&path).unwrap();
    for offset in [0, 4, 8, 20, 22, 24, 28, 32, 34, 36, 40] {
        let mut malformed = bytes.clone();
        malformed[offset] ^= 1;
        fs::write(&path, malformed).unwrap();
        assert!(prepare(&input, dir.path()).await.is_err(), "byte {offset}");
    }
    let mut header = bytes[..44].to_vec();
    for size in [0_u32, 1, 9_600_000, 9_600_002] {
        header[4..8].copy_from_slice(&(size + 36).to_le_bytes());
        header[40..44].copy_from_slice(&size.to_le_bytes());
        fs::write(&path, &header).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(44 + u64::from(size))
            .unwrap();
        assert_eq!(prepare(&input, dir.path()).await.is_ok(), size == 9_600_000);
    }
}

#[tokio::test]
async fn oversized_or_replaced_wav_is_never_dispatched() {
    let dir = tempfile::tempdir().unwrap();
    let input = recording(dir.path());
    let path = dir.path().join("Voice.wav");
    fs::copy(&path, dir.path().join("other.wav")).unwrap();
    fs::File::create(&path)
        .unwrap()
        .set_len(10_000_000)
        .unwrap();
    assert!(prepare(&input, dir.path()).await.is_err());
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(dir.path().join("other.wav"), path).unwrap();
    assert!(prepare(&input, dir.path()).await.is_err());
}
