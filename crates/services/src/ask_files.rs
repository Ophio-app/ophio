// SPDX-License-Identifier: Apache-2.0
//! Recordings, videos and pictures an agent sends with a question to another
//! agent, so that one judges the thing itself. Each is copied as a file the
//! person attaches is, and an agent whose model takes it is given it.
//!
//! Only sound, video and pictures go, by what they hold. The agent asked
//! reads the project itself, and anything else belongs in the question.
use crate::{
    CompanionHub,
    attached::{amount, display_name},
    error, internal, media,
    shown::{Folder, shown_relative, sniff},
    transfers::{open_project_file, open_scratch_file},
};
use ports::MediaKind;
use protocol::{
    ErrorCode, ProtocolError,
    annotation::{
        AnnotationBundle, AttachedFile, MAX_ATTACHED_FILE_BYTES, MAX_ATTACHED_FILES,
        MAX_MESSAGE_FILE_BYTES,
    },
    capability::{HarnessInfo, ModelOption},
    event::Event,
    ids::AnnotationBundleId,
    model::{Project, Task},
};
use std::{
    fs::File,
    io::{Read, Seek},
};

/// A file to send, open and known to be one that may go.
pub(crate) struct Sending {
    file: File,
    name: String,
    media_type: &'static str,
    /// Sound or video, or none for a picture.
    kind: Option<MediaKind>,
    size: u64,
}

/// What a model takes besides text, in the words agents and people use.
/// Empty when its agent doesn't say.
pub(crate) fn takes(model: &ModelOption) -> Vec<&'static str> {
    ["image", "audio", "video"]
        .into_iter()
        .filter(|kind| model.input_modalities.iter().any(|m| m == kind))
        .map(|kind| match kind {
            "image" => "pictures",
            "audio" => "sound",
            _ => "video",
        })
        .collect()
}

/// What the asking agent should know when the model it asked can't take a
/// kind of file it sent: the files went all the same, and who does take it.
pub(crate) fn untaken(
    catalog: &[HarnessInfo],
    asked: (protocol::capability::HarnessKind, Option<&str>),
    sent: &[Sending],
) -> String {
    let Some(model) = (catalog.iter().find(|h| h.kind == asked.0)).and_then(|h| {
        (h.models.iter()).find(|m| match asked.1 {
            Some(id) => m.id == id,
            None => m.is_default,
        })
    }) else {
        return String::new();
    };
    let mut out = String::new();
    for (kind, word) in [(MediaKind::Sound, "sound"), (MediaKind::Video, "video")] {
        if !sent.iter().any(|s| s.kind == Some(kind)) || takes(model).contains(&word) {
            continue;
        }
        let others: Vec<String> = (catalog
            .iter()
            .filter(|h| crate::work_tools::ready(h).is_ok()))
        .flat_map(|h| h.models.iter())
        .filter(|m| takes(m).contains(&word))
        .map(|m| format!("\"{}\"", m.id))
        .collect();
        out.push_str(&format!(
            " {} doesn't take {word} itself, so it only knows where the file is.",
            model.label
        ));
        if !others.is_empty() {
            out.push_str(&format!(" These do: {}.", others.join(", ")));
        }
    }
    out
}

/// The files as the message to the agent asked carries them.
pub(crate) fn bundle(files: Vec<AttachedFile>) -> Option<Box<AnnotationBundle>> {
    (!files.is_empty()).then(|| {
        Box::new(AnnotationBundle {
            bundle_id: AnnotationBundleId::new(),
            revision: 1,
            sources: vec![],
            marks: vec![],
            comments: vec![],
            steps: vec![],
            general_note: None,
            speech: None,
            files,
            feedback: None,
        })
    })
}

impl CompanionHub {
    /// Opens what `task`'s agent named: files in its project, its scratch
    /// folder, or among those attached to its own conversation.
    pub(crate) async fn open_to_send(
        &self,
        task: &Task,
        paths: Vec<String>,
    ) -> Result<Vec<Sending>, ProtocolError> {
        if paths.is_empty() {
            return Ok(vec![]);
        }
        if paths.len() > MAX_ATTACHED_FILES {
            return Err(error(
                ErrorCode::LimitExceeded,
                format!("You can send up to {MAX_ATTACHED_FILES} files with a question"),
            ));
        }
        let project: Project = self.read(|r| r.require("project", task.project_id))?;
        // A chat kept from its project's files can't send them either.
        let reads = crate::access::held(task).is_none_or(|a| {
            a.whole_read || a.read.contains(&task.project_id) || a.write.contains(&task.project_id)
        });
        let scratch = self.scratch_dir(task.task_id);
        let attached = self.attached_dir(task.task_id);
        tokio::task::spawn_blocking(move || {
            let mut total = 0u64;
            let mut out = Vec::new();
            for path in &paths {
                let refuse = |code, why: String| error(code, format!("{path}: {why}"));
                let missing = || {
                    refuse(
                        ErrorCode::PathNotAllowed,
                        "no such file you can send. Send one in this project's folder, your scratch folder or this conversation's attached files; copy it there first if it's elsewhere".into(),
                    )
                };
                let (own, (folder, inside)) = [&attached, &scratch]
                    .into_iter()
                    .find_map(|own| Some((own, shown_relative(&project, own, path).ok()?)))
                    .ok_or_else(missing)?;
                let mut file = match folder {
                    Folder::Project if !reads => return Err(missing()),
                    Folder::Project => open_project_file(&project, &inside),
                    Folder::Scratch => open_scratch_file(own, &inside),
                }
                .map_err(|_| missing())?;
                let size = file.metadata().map_err(internal)?.len();
                if size > MAX_ATTACHED_FILE_BYTES {
                    return Err(refuse(
                        ErrorCode::LimitExceeded,
                        format!(
                            "it is {}, and a file can be up to {}. Send a smaller copy",
                            amount(size),
                            amount(MAX_ATTACHED_FILE_BYTES)
                        ),
                    ));
                }
                total = total.saturating_add(size);
                let mut head = Vec::new();
                (&mut file)
                    .take(64)
                    .read_to_end(&mut head)
                    .map_err(internal)?;
                let sort = media::identify(&mut file).map_err(internal)?;
                file.rewind().map_err(internal)?;
                let picture = sniff(&head).filter(|m| m.starts_with("image/"));
                let (media_type, kind) = match (sort, picture) {
                    (Some(sort), _) => (sort.media_type, Some(sort.kind)),
                    (None, Some(picture)) => (picture, None),
                    (None, None) => {
                        return Err(refuse(
                            ErrorCode::InvalidRequest,
                            "only sound, video and pictures (PNG, JPEG, WebP or GIF) can be sent. The agent you ask reads the project's other files itself; put anything else it needs in prompt".into(),
                        ));
                    }
                };
                out.push(Sending {
                    file,
                    name: display_name(inside.rsplit('/').next().unwrap_or(&inside)),
                    media_type,
                    kind,
                    size,
                });
            }
            if total > MAX_MESSAGE_FILE_BYTES {
                return Err(error(
                    ErrorCode::LimitExceeded,
                    format!(
                        "These files come to {}, and one question can carry up to {}",
                        amount(total),
                        amount(MAX_MESSAGE_FILE_BYTES)
                    ),
                ));
            }
            Ok(out)
        })
        .await
        .map_err(|_| internal("Reading the files stopped"))?
    }

    /// Keeps a copy of each file for the message that carries it, as the
    /// person whose conversation asks. None is kept when one can't be.
    pub(crate) async fn keep_sent(
        &self,
        task: &Task,
        sending: &mut [Sending],
    ) -> Result<Vec<AttachedFile>, ProtocolError> {
        let mut kept = Vec::new();
        for sent in sending {
            match self.keep_one(task, sent).await {
                Ok(file) => kept.push(file),
                Err(e) => {
                    self.forget_sent(&kept);
                    return Err(e);
                }
            }
        }
        Ok(kept)
    }

    async fn keep_one(
        &self,
        task: &Task,
        sent: &mut Sending,
    ) -> Result<AttachedFile, ProtocolError> {
        let file = sent.file.try_clone().map_err(internal)?;
        let bytes = tokio::task::spawn_blocking(move || {
            let mut bytes = Vec::new();
            file.take(MAX_ATTACHED_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
        .await
        .map_err(|_| internal("Reading a file stopped"))?
        .map_err(internal)?;
        // Still being written: what would arrive isn't what was named.
        if bytes.len() as u64 != sent.size {
            return Err(error(
                ErrorCode::Conflict,
                format!(
                    "{} changed while it was being sent. Ask again once it's finished",
                    sent.name
                ),
            ));
        }
        let meta = self
            .store_artifact(
                &bytes,
                sent.media_type,
                None,
                task.created_by,
                None,
                Some(sent.name.clone()),
            )
            .await?;
        Ok(AttachedFile {
            artifact_id: meta.artifact_id,
            sha256: meta.sha256,
            name: sent.name.clone(),
            media_type: sent.media_type.into(),
            size: meta.size,
        })
    }

    /// Forgets files whose question was never asked.
    pub(crate) fn forget_sent(&self, files: &[AttachedFile]) {
        if files.is_empty() {
            return;
        }
        let forgotten = self.write(|tx| {
            for file in files {
                tx.delete("artifact", file.artifact_id)?;
                tx.delete("artifact_creator", file.artifact_id)?;
                tx.emit(Event::ArtifactDeleted {
                    artifact_id: file.artifact_id,
                })?;
            }
            Ok(())
        });
        if let Err(e) = forgotten {
            tracing::warn!(code = ?e.code, "files of a question never asked couldn't be removed");
        }
    }
}
