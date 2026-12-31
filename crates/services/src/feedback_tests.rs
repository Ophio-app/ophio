// SPDX-License-Identifier: Apache-2.0
//! The movie is not needed to dispatch a recording, and an unrelated
//! attachment (even one with identical bytes) does not count as its upload.
use super::conversation_access::{Backend, allow_ask, create};
use super::watch_tests::{ended, task, until, working};
use super::*;
use protocol::annotation::{
    AnnotationBundle, AnnotationSource, AttachedFile, Derivation, RecordedFeedback, SourceOrigin,
    SpeechSegment, SpeechTrack,
};
use protocol::ids::{AnnotationBundleId, SpeechSessionId};

const MOVIE: &[u8] = b"synthetic test movie";

async fn review(f: &Fixture) -> Box<AnnotationBundle> {
    review_from(f, &Caller::local_owner()).await
}

async fn review_from(f: &Fixture, sender: &Caller) -> Box<AnnotationBundle> {
    let receipt = f
        .hub
        .submit(
            sender,
            CommandEnvelope::new(Command::CreateUpload {
                evidence: None,
                name: "Feedback.mp4".into(),
                size: MOVIE.len() as u64,
                sha256: hash(MOVIE),
                destination: TransferDestination::Artifact,
            }),
        )
        .await;
    let Some(CommandResult::Transfer { transfer }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let mut sources = vec![];
    for (i, at_ms) in [0, 725, 1999].into_iter().enumerate() {
        let mut image = vec![];
        jpeg_encoder::Encoder::new(&mut image, 90)
            .encode(&[25 * (i as u8); 12], 2, 2, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        let artifact = f
            .hub
            .put_artifact(&image, "image/jpeg", None, sender.principal)
            .await
            .unwrap();
        sources.push(AnnotationSource {
            key: format!("S{}", i + 1),
            artifact_id: artifact.artifact_id,
            sha256: artifact.sha256,
            media_type: artifact.media_type,
            width: 2,
            height: 2,
            captured_at: Timestamp(123),
            derived_from: None,
            origin: SourceOrigin::Clip {
                duration_ms: 2000,
                target_id: None,
            },
            derivation: Some(Derivation::FrameFromClip { at_ms }),
        });
    }
    Box::new(AnnotationBundle {
        bundle_id: AnnotationBundleId::new(),
        revision: 1,
        sources,
        files: vec![],
        marks: vec![],
        steps: vec![],
        comments: vec![],
        general_note: None,
        feedback: Some(RecordedFeedback {
            video_transfer: transfer.transfer_id,
            duration_ms: 2000,
            has_voice: true,
        }),
        speech: Some(SpeechTrack {
            session_id: SpeechSessionId::new(),
            audio_artifact: None,
            transcript_revision: 1,
            segments: vec![SpeechSegment {
                segment_id: "line".into(),
                text: "Pause here".into(),
                start_ms: 500,
                end_ms: 700,
                revision: 2,
                is_final: true,
            }],
        }),
    })
}

async fn submit(
    f: &Fixture,
    task_id: TaskId,
    bundle: Box<AnnotationBundle>,
    waiting: bool,
) -> CommandReceipt {
    let envelope = if waiting {
        CommandEnvelope::new(Command::SendMessage {
            task_id,
            text: "Look here".into(),
            bundle: Some(bundle),
            delivery: MessageDelivery::NextTurn,
            harness: None,
            model: None,
            effort: None,
        })
    } else {
        edit(
            Command::ResumeTask {
                task_id,
                text: Some("Look here".into()),
                bundle: Some(bundle),
                harness: None,
                model: None,
                effort: None,
                mode: None,
                carried_plan: None,
                observed_reply: None,
                read_only: false,
            },
            task(f, task_id).revision,
        )
    };
    f.hub.submit(&Caller::local_owner(), envelope).await
}

#[tokio::test]
async fn feedback_dispatches_before_the_video_and_verified_retry_places_one_read_only_copy() {
    for chat in [true, false] {
        let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
        let owner = Caller::local_owner();
        let project = f.project().await;
        let task_id = if chat {
            allow_ask(&f);
            let receipt = f
                .hub
                .submit(
                    &owner,
                    create(
                        project,
                        protocol::access::ConversationAccess {
                            read: vec![project],
                            ..Default::default()
                        },
                    ),
                )
                .await;
            let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
                panic!("{receipt:?}")
            };
            task_id
        } else {
            f.task(project, TaskPlacement::StartNow, &owner, false)
                .await
                .0
        };
        let run = run_started(&f, task_id).await;
        working(&f, run).await;
        if !chat {
            ended(&f, run, ports::RunExit::Completed).await;
        }
        let bundle = review(&f).await;
        let id = bundle.feedback.as_ref().unwrap().video_transfer;
        let path = f
            .hub
            .attached_dir(task_id)
            .join(format!("Feedback-{id}.mp4"));
        let receipt = submit(&f, task_id, bundle, chat).await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        let held = f
            .hub
            .read(|r| crate::attached::records(r, Some(task_id)))
            .unwrap();
        assert_eq!(
            held.len(),
            1,
            "even a held chat message must reserve its upload"
        );
        assert!(held[0].placed.is_none() && !path.exists());
        if chat {
            ended(&f, run, ports::RunExit::Completed).await;
        }
        until("received recorded feedback", || {
            f.harness.specs.lock().unwrap().len() > 1
        })
        .await;
        let spec = f.harness.specs.lock().unwrap().last().unwrap().clone();
        assert!(spec.prompt.text.contains(&format!("Feedback-{id}.mp4")));
        assert!(spec.prompt.text.contains("timed transcript"));
        assert_eq!(spec.prompt.images.len(), 3);
        assert!(spec.prompt.images.iter().all(|img| img.path.is_file()));
        let timeline = spec.prompt.feedback.unwrap();
        assert_eq!(timeline.frame_times_ms, [0, 725, 1999]);
        assert_eq!(timeline.transcript, [(500, "Pause here".into())]);
        assert!(timeline.audio.is_none());
        assert!(
            spec.attached.is_some(),
            "the agent must be able to open the promised path"
        );
        assert!(!path.exists());
        let mut upload = f.hub.upload(&owner, id).await.unwrap();
        upload.write(&MOVIE[..4]).await.unwrap();
        drop(upload);
        tokio::task::yield_now().await;
        let mut upload = f.hub.upload(&owner, id).await.unwrap();
        assert_eq!(upload.resume_at(), 4);
        upload.write(&MOVIE[4..]).await.unwrap();
        assert!(!path.exists());
        let result = upload.finish().await.unwrap();
        assert_eq!(result.artifact_id, Some(held[0].artifact_id));
        assert_eq!(std::fs::read(&path).unwrap(), MOVIE);
        assert!(path.metadata().unwrap().permissions().readonly());
        let retry = f.hub.upload(&owner, id).await.unwrap();
        assert_eq!(retry.resume_at(), MOVIE.len() as u64);
        // Two receipt replays both need to put a missing copy back. Neither
        // should invent another name for the same reviewed attachment.
        std::fs::rename(
            &path,
            path.parent().unwrap().parent().unwrap().join("old.mp4"),
        )
        .unwrap();
        let other = f.hub.upload(&owner, id).await.unwrap();
        let (first, second) = tokio::join!(retry.finish(), other.finish());
        assert_eq!(first.unwrap().artifact_id, result.artifact_id);
        assert_eq!(second.unwrap().artifact_id, result.artifact_id);
        assert_eq!(std::fs::read(&path).unwrap(), MOVIE);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        f.close().await;
    }
}

#[tokio::test]
async fn feedback_rejects_wrong_principal_stale_timing_oversize_and_unsupported_voice() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let other = f.device().await;
    let mut b = review(&f).await;
    f.hub.validate_bundle_for(&owner, &b).unwrap();
    assert_eq!(
        f.hub.validate_bundle_for(&other, &b).unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    let id = b.feedback.as_ref().unwrap().video_transfer;
    f.hub
        .write(|tx| tx.put("transfer_owner", id, &other.principal))
        .unwrap();
    assert_eq!(
        f.hub.validate_bundle_for(&other, &b).unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    f.hub
        .write(|tx| tx.put("transfer_owner", id, &owner.principal))
        .unwrap();
    let mut invalid = b.clone();
    invalid.sources[1].derivation = Some(Derivation::FrameFromClip { at_ms: 0 });
    assert!(f.hub.validate_bundle(&invalid).is_err());
    invalid = b.clone();
    invalid.speech.as_mut().unwrap().segments[0].is_final = false;
    assert!(f.hub.validate_bundle(&invalid).is_err());
    invalid = b.clone();
    invalid.feedback.as_mut().unwrap().duration_ms = 300_001;
    assert!(f.hub.validate_bundle(&invalid).is_err());
    invalid = b.clone();
    let large = f
        .hub
        .put_artifact(
            &vec![0; 180 * 1024 + 1],
            "image/jpeg",
            None,
            owner.principal,
        )
        .await
        .unwrap();
    invalid.sources[0].artifact_id = large.artifact_id;
    invalid.sources[0].sha256 = large.sha256;
    assert_eq!(
        f.hub.validate_bundle(&invalid).unwrap_err().code,
        ErrorCode::LimitExceeded
    );
    let voice = f
        .hub
        .put_artifact(&[0; 50], "audio/wav", None, owner.principal)
        .await
        .unwrap();
    b.files.push(AttachedFile {
        artifact_id: voice.artifact_id,
        sha256: voice.sha256,
        name: "Voice.wav".into(),
        media_type: voice.media_type,
        size: voice.size,
    });
    assert!(f.hub.validate_bundle(&b).is_err());
    b.speech.as_mut().unwrap().audio_artifact = Some(voice.artifact_id);
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let receipt = submit(&f, task_id, b, true).await;
    assert_eq!(receipt.error.unwrap().code, ErrorCode::Unsupported);
    f.close().await;
}

#[tokio::test]
async fn feedback_cancel_or_bad_hash_releases_the_reservation_without_exposing_bytes() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    for cancel in [true, false] {
        let b = review(&f).await;
        let id = b.feedback.as_ref().unwrap().video_transfer;
        let receipt = submit(&f, task_id, b.clone(), true).await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        if cancel {
            f.hub.cancel_transfer(&owner, id).await.unwrap();
        } else {
            let mut upload = f.hub.upload(&owner, id).await.unwrap();
            upload.write(&[0; MOVIE.len()]).await.unwrap();
            assert_eq!(upload.finish().await.unwrap_err().code, ErrorCode::Conflict);
        }
        assert!(
            f.hub
                .read(|r| crate::attached::records(r, Some(task_id)))
                .unwrap()
                .is_empty()
        );
        assert!(
            !f.hub
                .attached_dir(task_id)
                .join(format!("Feedback-{id}.mp4"))
                .exists()
        );
        assert!(matches!(f.hub.upload(&owner, id).await, Err(e) if e.code == ErrorCode::Conflict));
        let prompt = f
            .hub
            .feedback_prompt(
                task_id,
                "Look here",
                &b,
                b.feedback.as_ref().unwrap(),
                &Default::default(),
            )
            .unwrap();
        assert!(!prompt.text.contains("is being saved"), "{}", prompt.text);
        assert!(prompt.text.contains("was not saved"));
    }
    f.close().await;
}

#[tokio::test]
async fn feedback_movie_only_accepts_its_senders_upload_and_receipt_retry() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let other = f.device().await;
    assert!(other.grants.admin && other.grants.transfers);
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let b = review(&f).await;
    let id = b.feedback.as_ref().unwrap().video_transfer;
    let receipt = submit(&f, task_id, b, true).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    assert!(
        matches!(f.hub.upload(&other, id).await, Err(e) if e.code == ErrorCode::PermissionDenied)
    );
    let mut upload = f.hub.upload(&owner, id).await.unwrap();
    upload.write(MOVIE).await.unwrap();
    upload.finish().await.unwrap();
    assert!(
        matches!(f.hub.upload(&other, id).await, Err(e) if e.code == ErrorCode::PermissionDenied)
    );
    f.hub
        .upload(&owner, id)
        .await
        .unwrap()
        .finish()
        .await
        .unwrap();
    f.close().await;
}

/// A mono 16 kHz PCM16 WAV with one silent sample.
const VOICE: &[u8] = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x02\0\0\0\0\0";

/// Sends a reviewed recording with its voice to an agent of `kind`, whose
/// default model says it takes sound.
async fn send_voice(kind: HarnessKind) -> (Fixture, TaskId, CommandReceipt) {
    use protocol::capability::{Availability, CatalogObservation, HarnessInfo, ModelOption};
    let f = Fixture::with_agent(kind, |builder| builder).await;
    let owner = Caller::local_owner();
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    ended(&f, run, ports::RunExit::Completed).await;
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            let h = infos.iter_mut().find(|h| h.kind == f.harness.kind).unwrap();
            h.models.push(ModelOption {
                id: "speaker".into(),
                label: "Speaker".into(),
                is_default: false,
                input_modalities: vec!["image".into(), "audio".into()],
                suggested_for_computer_use: false,
                details: None,
            });
            h.catalog = Some(CatalogObservation {
                checked_at: Timestamp(1),
                source: "test".into(),
                availability: Availability::Available,
                default_model: Some("speaker".into()),
                default_effort: None,
            });
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    let mut b = review(&f).await;
    // Use the very same upload destination and name as the phone, not a
    // pre-placed attachment.
    let receipt = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::CreateUpload {
                evidence: None,
                name: "Voice.wav".into(),
                size: VOICE.len() as u64,
                sha256: hash(VOICE),
                destination: TransferDestination::Artifact,
            }),
        )
        .await;
    let Some(CommandResult::Transfer { transfer }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let mut upload = f.hub.upload(&owner, transfer.transfer_id).await.unwrap();
    upload.write(VOICE).await.unwrap();
    let id = upload.finish().await.unwrap().artifact_id.unwrap();
    b.files.push(AttachedFile {
        artifact_id: id,
        name: "Voice.wav".into(),
        media_type: "audio/wav".into(),
        size: VOICE.len() as u64,
        sha256: hash(VOICE),
    });
    b.speech.as_mut().unwrap().audio_artifact = Some(id);
    // An earlier attachment whose copy and original are both gone. The
    // normal placement pass in prompt_for must still warn the agent.
    let missing = AttachedFile {
        artifact_id: ArtifactId::new(),
        name: "earlier.txt".into(),
        media_type: "text/plain".into(),
        size: 3,
        sha256: hash(b"old"),
    };
    f.hub
        .write(|tx| crate::attached::record(tx, task_id, &[missing]))
        .unwrap();
    let receipt = submit(&f, task_id, b, false).await;
    (f, task_id, receipt)
}

#[tokio::test]
async fn a_recorded_voice_is_refused_for_an_agent_that_is_never_given_the_sound() {
    for kind in [HarnessKind::Antigravity, HarnessKind::ClaudeCode] {
        let (f, _, receipt) = send_voice(kind).await;
        assert_eq!(
            receipt.status,
            ReceiptStatus::Rejected,
            "{kind:?}: {receipt:?}"
        );
        let error = receipt.error.unwrap();
        assert_eq!(error.code, ErrorCode::Unsupported, "{kind:?}: {error:?}");
        assert!(
            error.message.contains("can’t hear the recording"),
            "{kind:?}: {error:?}"
        );
        assert_eq!(f.harness.specs.lock().unwrap().len(), 1);
        f.close().await;
    }
}

#[tokio::test]
async fn feedback_uses_the_catalog_default_and_places_only_its_reviewed_voice_for_the_agent() {
    let (f, task_id, receipt) = send_voice(HarnessKind::Codex).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    until("received native voice", || {
        f.harness.specs.lock().unwrap().len() > 1
    })
    .await;
    let spec = f.harness.specs.lock().unwrap().last().unwrap().clone();
    assert!(spec.prompt.text.contains("can't be read now"));
    assert!(spec.prompt.text.contains("\n- \"earlier.txt\""));
    assert!(!spec.prompt.text.contains("Voice.wav"));
    let feedback = spec.prompt.feedback.unwrap();
    let path = feedback.audio.unwrap();
    assert_eq!(path, f.hub.attached_dir(task_id).join("Voice.wav"));
    assert_eq!(std::fs::read(&path).unwrap(), VOICE);
    assert!(path.metadata().unwrap().permissions().readonly());
    assert_eq!(feedback.transcript, [(500, "Pause here".to_string())]);
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    f.close().await;
}

#[tokio::test]
async fn feedback_prompt_includes_quoted_missing_files_from_earlier_messages() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let b = review(&f).await;
    let receipt = submit(&f, task_id, b.clone(), true).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let attached = crate::attached::Attached {
        missing: vec!["a \"missing\" file.txt".into()],
        ..Default::default()
    };
    let prompt = f
        .hub
        .feedback_prompt(
            task_id,
            "Look here",
            &b,
            b.feedback.as_ref().unwrap(),
            &attached,
        )
        .unwrap();
    assert!(
        prompt.text.contains(&crate::attached::note(&attached)),
        "{}",
        prompt.text
    );
    assert!(prompt.text.contains("can't be read now"));
    f.close().await;
}

fn retry_movie(original: TransferId) -> CommandEnvelope {
    CommandEnvelope::new(Command::RetryFeedbackVideo {
        video_transfer: original,
        size: MOVIE.len() as u64,
        sha256: hash(MOVIE),
    })
}

async fn current_upload(f: &Fixture, id: TransferId) -> TransferRecord {
    let receipt = f.hub.submit(&Caller::local_owner(), retry_movie(id)).await;
    let Some(CommandResult::Transfer { transfer }) = receipt.result else {
        panic!("{receipt:?}")
    };
    transfer
}

#[tokio::test]
async fn feedback_retry_replaces_only_terminal_uploads_and_preserves_one_reviewed_attachment() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let other = f.device().await;
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let b = review(&f).await;
    let original = b.feedback.as_ref().unwrap().video_transfer;
    // A declaration alone isn't a reviewed message.
    assert_eq!(
        f.hub.submit(&owner, retry_movie(original)).await.status,
        ReceiptStatus::Rejected
    );
    let receipt = submit(&f, task_id, b.clone(), true).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let held = || {
        f.hub
            .read(|r| crate::attached::records(r, Some(task_id)))
            .unwrap()
    };
    let file = held().remove(0);
    assert_eq!(current_upload(&f, original).await.transfer_id, original);
    f.hub.cancel_transfer(&owner, original).await.unwrap();
    assert_eq!(
        f.hub
            .submit(&other, retry_movie(original))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::PermissionDenied
    );
    for (size, sha256) in [
        (file.size + 1, file.sha256.clone()),
        (file.size, hash(b"different movie")),
    ] {
        let envelope = CommandEnvelope::new(Command::RetryFeedbackVideo {
            video_transfer: original,
            size,
            sha256,
        });
        assert_eq!(
            f.hub.submit(&owner, envelope).await.error.unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    assert!(held().is_empty());
    let first = current_upload(&f, original).await.transfer_id;
    assert_ne!(first, original);
    // The retry receipt may have been lost. A new command still finds it.
    assert_eq!(current_upload(&f, original).await.transfer_id, first);
    f.hub.cancel_transfer(&owner, original).await.unwrap();
    assert_eq!(held(), std::slice::from_ref(&file));
    // An admitted replacement cannot double as another recording's upload.
    let mut unrelated = b.clone();
    unrelated.bundle_id = AnnotationBundleId::new();
    unrelated.feedback.as_mut().unwrap().video_transfer = first;
    assert_eq!(
        submit(&f, task_id, unrelated, true).await.status,
        ReceiptStatus::Rejected
    );
    assert!(
        matches!(f.hub.upload(&other, first).await, Err(e) if e.code == ErrorCode::PermissionDenied)
    );
    let mut upload = f.hub.upload(&owner, first).await.unwrap();
    upload.write(&[0; MOVIE.len()]).await.unwrap();
    assert_eq!(upload.finish().await.unwrap_err().code, ErrorCode::Conflict);
    assert!(held().is_empty());
    let prompt = || {
        f.hub
            .feedback_prompt(
                task_id,
                "Review",
                &b,
                b.feedback.as_ref().unwrap(),
                &Default::default(),
            )
            .unwrap()
            .text
    };
    assert!(prompt().contains("was not saved"));
    // A failed database commit must not remove the old stage or leave a
    // second pending reservation. The next request should still succeed.
    *f.hub.inner.fail_write_if.lock().unwrap() = Some(Box::new(move |r| {
        r.get::<TransferRecord>("transfer", first)
            .unwrap()
            .is_some_and(|t| t.state == TransferState::Cancelled)
    }));
    assert_eq!(
        f.hub.submit(&owner, retry_movie(original)).await.status,
        ReceiptStatus::Rejected
    );
    assert!(f.path.join("staging").join(first.to_string()).exists());
    assert!(held().is_empty());
    let fresh = current_upload(&f, original).await.transfer_id;
    assert_ne!(fresh, first);
    assert_ne!(fresh, original);
    assert_eq!(
        f.hub
            .read(|r| r.require::<TransferRecord>("transfer", first))
            .unwrap()
            .state,
        TransferState::Cancelled
    );
    assert!(!f.path.join("staging").join(first.to_string()).exists());
    assert!(prompt().contains(&file.name));
    f.hub.cancel_transfer(&owner, first).await.unwrap();
    assert_eq!(held(), std::slice::from_ref(&file));
    let mut upload = f.hub.upload(&owner, fresh).await.unwrap();
    assert_eq!(upload.resume_at(), 0);
    upload.write(&MOVIE[..4]).await.unwrap();
    drop(upload);
    // The disconnected writer releases its guard on the runtime.
    tokio::task::yield_now().await;
    assert_eq!(current_upload(&f, original).await.transfer_id, fresh);
    let mut upload = f.hub.upload(&owner, fresh).await.unwrap();
    assert_eq!(upload.resume_at(), 4);
    upload.write(&MOVIE[4..]).await.unwrap();
    let done = upload.finish().await.unwrap();
    assert_eq!(done.artifact_id, Some(file.artifact_id));
    let again = current_upload(&f, original).await;
    assert_eq!(again.state, TransferState::Completed);
    assert_eq!(again.transfer_id, fresh);
    assert_eq!(
        f.hub
            .upload(&owner, fresh)
            .await
            .unwrap()
            .finish()
            .await
            .unwrap()
            .artifact_id,
        done.artifact_id
    );
    assert_eq!(held().len(), 1);
    let path = f
        .hub
        .attached_dir(task_id)
        .join(format!("Feedback-{original}.mp4"));
    assert_eq!(std::fs::read(&path).unwrap(), MOVIE);
    assert!(path.metadata().unwrap().permissions().readonly());
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    assert!(prompt().contains(&file.name));
    assert!(!prompt().contains("is being saved"));
    f.close().await;
}

#[tokio::test]
async fn feedback_retry_does_not_replace_an_unconfirmed_publication() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let b = review(&f).await;
    let original = b.feedback.as_ref().unwrap().video_transfer;
    let receipt = submit(&f, task_id, b, true).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    f.hub
        .write(|tx| {
            let mut transfer: TransferRecord = tx.read().require("transfer", original)?;
            transfer.state = TransferState::ReconciliationRequired {
                reason: "Check publication".into(),
            };
            tx.put("transfer", original, &transfer)
        })
        .unwrap();
    assert_eq!(
        f.hub
            .submit(&owner, retry_movie(original))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::OutcomeUnknown
    );
    f.close().await;
}

#[tokio::test]
async fn feedback_retry_waits_for_revoked_permission_without_starting_publication() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let phone = f.device().await;
    let Principal::Device { device_id } = phone.principal else {
        unreachable!()
    };
    let permission = |allowed| {
        CommandEnvelope::new(Command::ChangeDeviceGrants {
            device_id,
            mask: Grants {
                tasks: true,
                ..Grants::default()
            },
            allowed,
        })
    };
    let project = f.project().await;
    let (task_id, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, task_id).await;
    working(&f, run).await;
    let b = review_from(&f, &phone).await;
    let id = b.feedback.as_ref().unwrap().video_transfer;
    let submit = CommandEnvelope::new(Command::SendMessage {
        task_id,
        text: "Look here".into(),
        bundle: Some(b),
        delivery: MessageDelivery::NextTurn,
        harness: None,
        model: None,
        effort: None,
    });
    let receipt = f.hub.submit(&phone, submit).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let mut upload = f.hub.upload(&phone, id).await.unwrap();
    upload.write(MOVIE).await.unwrap();
    let receipt = f.hub.submit(&owner, permission(false)).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    assert_eq!(
        upload.finish().await.unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    assert!(!f.hub.artifact_path(&hash(MOVIE)).unwrap().exists());
    assert_eq!(
        f.hub
            .submit(&phone, retry_movie(id))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::PermissionDenied
    );
    let receipt = f.hub.submit(&owner, permission(true)).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let receipt = f.hub.submit(&phone, retry_movie(id)).await;
    let Some(CommandResult::Transfer { transfer }) = receipt.result else {
        panic!("{receipt:?}")
    };
    assert_ne!(transfer.transfer_id, id);
    let mut upload = f.hub.upload(&phone, transfer.transfer_id).await.unwrap();
    upload.write(MOVIE).await.unwrap();
    upload.finish().await.unwrap();
    f.close().await;
}
