// SPDX-License-Identifier: Apache-2.0
//! A person's photos reach an agent as copies sized for its model, made
//! once, kept beside the photo and removed with it.
use super::*;
use protocol::annotation::{AnnotationBundle, AnnotationSource, SourceOrigin};
use protocol::ids::AnnotationBundleId;

/// The most one message to Codex may take, as its adapter counts it.
const CODEX_MESSAGE: usize = 32 * 1024 * 1024 - 64 * 1024;

/// A grainy 4000x3000 JPEG stored sideways, tagged to be turned 90°
/// clockwise to view, as a phone saves a portrait photo: about 4 MB, like
/// the real thing.
fn phone_photo() -> Vec<u8> {
    let (width, height) = (4000u16, 3000u16);
    let mut seed = 0x9e37_79b9_u32;
    let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
    for y in 0..u32::from(height) {
        for x in 0..u32::from(width) {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let grain = (seed % 40) as u8;
            pixels.extend_from_slice(&[
                (x / 16 % 200) as u8 + grain,
                (y / 12 % 200) as u8 + grain / 2,
                120 + grain,
            ]);
        }
    }
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    exif.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 92);
    encoder.add_app_segment(1, &exif).unwrap();
    encoder
        .encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

/// `photo` with a comment naming `n`, so each copy is its own artifact.
fn numbered(photo: &[u8], n: u8) -> Vec<u8> {
    let note = [b'#', n];
    let mut out = photo[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xFE, 0, 4]);
    out.extend_from_slice(&note);
    out.extend_from_slice(&photo[2..]);
    out
}

fn upright_size(jpeg: &[u8]) -> (u16, u16) {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    decoder.read_info().unwrap();
    let info = decoder.info().unwrap();
    (info.width, info.height)
}

async fn photo_artifact(f: &Fixture, bytes: &[u8]) -> ArtifactMeta {
    f.hub
        .put_artifact(bytes, "image/jpeg", None, Principal::LocalOwner)
        .await
        .unwrap()
}

fn source(n: usize, artifact: ArtifactMeta) -> AnnotationSource {
    AnnotationSource {
        key: format!("S{n}"),
        artifact_id: artifact.artifact_id,
        sha256: artifact.sha256,
        media_type: artifact.media_type,
        // As the phone records it: upright.
        width: 3000,
        height: 4000,
        origin: SourceOrigin::PhoneImport {
            original_name: None,
        },
        captured_at: Timestamp(123),
        derived_from: None,
        derivation: None,
    }
}

#[tokio::test]
async fn a_screen_question_keeps_native_ask_and_the_reviewed_capture_inside_project_limits() {
    use super::conversation_access::{allow_ask, create, dispatched};
    use protocol::access::ConversationAccess;

    let backend = Arc::new(FakeSandboxes::default());
    let f = Fixture::with(|b| {
        b.sandboxes(backend.clone())
            .media(Arc::new(::media::TileEncoder))
    })
    .await;
    let project = f.project().await;
    allow_ask(&f);
    let caller = f.device().await;
    let target_id = f.desktop.target.lock().unwrap().target_id;
    let Some(CommandResult::ArtifactCaptured { artifact }) = f
        .hub
        .control_command(
            &caller,
            &Command::CaptureTarget {
                target_id,
                evidence: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("missing screenshot")
    };
    let capture = artifact.capture.as_ref().unwrap();
    let reviewed = AnnotationSource {
        key: "S1".into(),
        artifact_id: artifact.artifact_id,
        sha256: artifact.sha256.clone(),
        media_type: artifact.media_type.clone(),
        width: capture.geometry.width,
        height: capture.geometry.height,
        origin: SourceOrigin::HostCapture {
            target_id,
            geometry_revision: capture.geometry.revision,
        },
        captured_at: capture.captured_at,
        derived_from: None,
        derivation: None,
    };
    let mut ask = create(
        project,
        ConversationAccess {
            read: vec![project],
            internet: false,
            ..Default::default()
        },
    );
    let Command::CreateTask {
        conversation,
        browser,
        prompt,
        title,
        bundle,
        agent_chosen,
        ..
    } = &mut ask.body
    else {
        unreachable!()
    };
    *conversation = None;
    *browser = Some(false);
    *agent_chosen = Some(true);
    *title = Some("Show me: Where is the clock?".into());
    *prompt = "Where is the clock?".into();
    *bundle = Some(Box::new(AnnotationBundle {
        feedback: None,
        bundle_id: AnnotationBundleId::new(),
        revision: 1,
        sources: vec![reviewed],
        marks: vec![],
        comments: vec![],
        steps: vec![],
        general_note: None,
        speech: None,
        files: vec![],
    }));
    let receipt = f.hub.submit(&caller, ask).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let spec = dispatched(&f, task_id).await;
    let task = f.hub.read(|r| r.require::<Task>("task", task_id)).unwrap();
    assert_eq!(task.target_id, None);
    assert!(!task.browser && !task.conversation);
    assert!(spec.sandbox.is_some() && !spec.web);
    assert!(
        spec.bridge
            .as_ref()
            .is_some_and(|b| b.read_only && !b.computer_use && !b.browser && !b.github)
    );
    {
        let limits = backend.specs.lock().unwrap();
        assert_eq!(limits.len(), 1);
        let reach = &limits[0].reach;
        assert_eq!(reach.read.len(), 1);
        assert_eq!(
            reach.read[0].canonicalize().unwrap(),
            f.project_dir().canonicalize().unwrap()
        );
        assert!(!reach.writes() && !reach.whole_read && !reach.internet && !reach.local_network);
    }
    assert!(spec.prompt.text.contains("Where is the clock?"));
    assert_eq!(spec.prompt.images.len(), 1);
    let picture = &spec.prompt.images[0];
    assert_eq!(picture.media_type, "image/png");
    let bytes = std::fs::read(&picture.path).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(
        ::media::agent_image::for_agent(&bytes, "image/png").unwrap(),
        None
    );
    // This capture is small enough that preparing it preserves every byte.
    assert_eq!(
        format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes)),
        artifact.sha256
    );
    assert_eq!(spec.mode, TaskMode::Ask);
    assert_eq!(spec.launch_policy, None);
    f.close().await;
}

#[tokio::test]
async fn nine_full_size_phone_photos_reach_the_agent_in_one_message() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let photo = phone_photo();
    let mut sources = Vec::new();
    let mut originals = 0;
    for n in 0..9u8 {
        let bytes = numbered(&photo, n);
        originals += bytes.len().div_ceil(3) * 4;
        sources.push(source(n.into(), photo_artifact(&f, &bytes).await));
    }
    // Sent as they are, they would not fit: the message that failed.
    assert!(originals > CODEX_MESSAGE, "{originals}");
    let bundle = AnnotationBundle {
        feedback: None,
        bundle_id: AnnotationBundleId::new(),
        revision: 1,
        sources,
        marks: vec![],
        comments: vec![],
        steps: vec![],
        general_note: Some("What do you make of these?".into()),
        speech: None,
        files: vec![],
    };
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::CreateTask {
                goal: false,
                origin: None,
                from_chat: None,
                github: None,
                agent_chosen: None,
                mode: None,
                project_id: project,
                kind: TaskKind::Coding,
                title: Some("Photos".into()),
                prompt: "Look at these".into(),
                bundle: Some(Box::new(bundle)),
                harness: HarnessKind::ClaudeCode,
                model: None,
                effort: None,
                launch_policy: None,
                branch: None,
                mission: None,
                target_id: None,
                placement: TaskPlacement::StartNow,
                start: None,
                place: None,
                browser: None,
                conversation: None,
                continue_outside: None,
                access: None,
                review: None,
            }),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    // Unoptimised test builds take a while over nine photos.
    let spec = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            let found = (f.harness.specs.lock().unwrap().iter())
                .find(|s| s.task_id == task_id)
                .cloned();
            if let Some(spec) = found {
                return spec;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(spec.prompt.images.len(), 9);
    let mut message = spec.prompt.text.len();
    for image in &spec.prompt.images {
        assert_eq!(image.media_type, "image/jpeg");
        let bytes = std::fs::read(&image.path).unwrap();
        // Upright, as the person saw it and drew on it.
        assert_eq!(upright_size(&bytes), (1500, 2000));
        message += "data:image/jpeg;base64,".len() + bytes.len().div_ceil(3) * 4 + 64;
    }
    assert!(
        message < CODEX_MESSAGE / 2,
        "{message} bytes of {CODEX_MESSAGE}"
    );
    f.close().await;
}

#[tokio::test]
async fn an_agent_copy_is_made_once_and_goes_with_its_photo() {
    let f = Fixture::new().await;
    let photo = photo_artifact(&f, &phone_photo()).await;
    let copy = f
        .hub
        .agent_image(&photo.sha256, "image/jpeg")
        .await
        .unwrap();
    let original = f.hub.artifact_path(&photo.sha256).unwrap();
    assert_ne!(copy.path, original);
    assert_eq!(copy.path.parent(), original.parent());
    assert_eq!(
        upright_size(&std::fs::read(&copy.path).unwrap()),
        (1500, 2000)
    );

    // Found again, not made again.
    std::fs::write(&copy.path, b"kept").unwrap();
    let again = f
        .hub
        .agent_image(&photo.sha256, "image/jpeg")
        .await
        .unwrap();
    assert_eq!(again.path, copy.path);
    assert_eq!(std::fs::read(&again.path).unwrap(), b"kept");

    // Collection keeps it while the photo is kept, and removes a copy made
    // by an earlier version, a copy whose photo is gone and an unfinished one.
    let folder = original.parent().unwrap();
    let stale = folder.join(format!("{}.agent0.jpg", photo.sha256));
    let orphan = folder.join(format!("{}.agent1.jpg", "ab".repeat(32)));
    let partial = copy.path.with_extension("jpg.0190.partial");
    for path in [&stale, &orphan, &partial] {
        std::fs::write(path, b"x").unwrap();
    }
    f.hub.collect_blobs().await.unwrap();
    assert!(copy.path.exists());
    assert!(original.exists());
    assert!(!stale.exists() && !orphan.exists() && !partial.exists());

    f.hub
        .write(|tx| tx.delete("artifact", photo.artifact_id))
        .unwrap();
    f.hub.collect_blobs().await.unwrap();
    assert!(!original.exists());
    assert!(!copy.path.exists(), "the copy goes with its photo");
    f.close().await;
}

#[tokio::test]
async fn small_unreadable_and_animated_pictures_are_sent_as_they_are() {
    let f = Fixture::new().await;
    for (bytes, kind) in [
        (b"synthetic-image".as_slice(), "image/jpeg"),
        (b"synthetic-image".as_slice(), "image/png"),
        (b"GIF89a\x01\0\x01\0\0\0\0;".as_slice(), "image/gif"),
        (b"RIFF\0\0\0\0WEBPVP8 ".as_slice(), "image/webp"),
    ] {
        let artifact = f
            .hub
            .put_artifact(bytes, kind, None, Principal::LocalOwner)
            .await
            .unwrap();
        let given = f.hub.agent_image(&artifact.sha256, kind).await.unwrap();
        assert_eq!(given.path, f.hub.artifact_path(&artifact.sha256).unwrap());
        assert_eq!(given.media_type, kind);
        assert_eq!(std::fs::read(&given.path).unwrap(), bytes);
    }
    let folder = f.path.join("artifacts");
    let copies = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .flat_map(|shard| std::fs::read_dir(shard.path()).unwrap().flatten())
        .filter(|blob| blob.file_name().to_string_lossy().contains(".agent"))
        .count();
    assert_eq!(copies, 0, "nothing is copied for them");
    f.close().await;
}
