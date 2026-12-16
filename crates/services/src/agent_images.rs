// SPDX-License-Identifier: Apache-2.0
//! The pictures an agent is given with a person's message: a copy of each
//! sized for its vision model (`media::agent_image`), made once and kept
//! beside the picture's artifact, or the artifact itself when it is already
//! as good. A dozen full-size phone photos no longer fit in one message to
//! an agent; their copies do, and the model sees no difference.
//!
//! A copy is named after its artifact, `<sha256>.agent<version>.<jpg|png>`,
//! in the artifact's own folder. Blob collection keeps it exactly as long as
//! the artifact is named, so deleting a picture deletes its copy too, and a
//! copy made by an earlier version is removed. Sandboxed agents read it the
//! way they read the artifact: the adapters make every prompt image's path
//! visible to the run.

use crate::{CompanionHub, internal};
use media::agent_image::{self, AgentImage};
use ports::ImageInput;
use protocol::ProtocolError;
use std::path::Path;
use tokio::io::AsyncWriteExt;

/// Larger pictures are sent as they are, without being read here; the
/// adapters refuse anything over 20 MiB in any case.
const MAX_ORIGINAL: u64 = 64 * 1024 * 1024;

/// The kinds of copy, by file extension.
const COPIES: [(&str, &str); 2] = [("jpg", "image/jpeg"), ("png", "image/png")];

/// The copy of the artifact `sha` named for this version, with extension `ext`.
fn copy_name(sha: &str, ext: &str) -> String {
    format!("{sha}.agent{}.{ext}", agent_image::VERSION)
}

/// The artifact a current copy named `name` was made from.
pub(crate) fn copy_of(name: &str) -> Option<&str> {
    let (sha, rest) = name.split_once('.')?;
    COPIES
        .iter()
        .any(|(ext, _)| rest == format!("agent{}.{ext}", agent_image::VERSION))
        .then_some(sha)
}

impl CompanionHub {
    /// What an agent is given for the picture artifact `sha` of
    /// `media_type`. Never fails over the copy: a picture that can't be
    /// copied is sent as it is, and the adapters' own size checks remain.
    pub(crate) async fn agent_image(
        &self,
        sha: &str,
        media_type: &str,
    ) -> Result<ImageInput, ProtocolError> {
        let original = self.artifact_path(sha)?;
        let as_it_is = ImageInput {
            path: original.clone(),
            media_type: media_type.into(),
        };
        if !matches!(media_type, "image/jpeg" | "image/png") {
            return Ok(as_it_is);
        }
        let folder = original.parent().ok_or_else(|| internal("artifact"))?;
        for (ext, kind) in COPIES {
            let path = folder.join(copy_name(sha, ext));
            if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|m| m.is_file() && m.len() > 0)
            {
                return Ok(ImageInput {
                    path,
                    media_type: kind.into(),
                });
            }
        }
        match self.make_agent_copy(&original, media_type).await {
            Ok(Some(copy)) => match self.keep_agent_copy(folder, sha, &copy).await {
                Ok(input) => Ok(input),
                Err(e) => {
                    tracing::warn!(error = %e, "couldn't keep a picture's copy for the agent; sending the original");
                    Ok(as_it_is)
                }
            },
            Ok(None) => Ok(as_it_is),
            Err(reason) => {
                tracing::debug!(%reason, "sending a picture to the agent as it is");
                Ok(as_it_is)
            }
        }
    }

    /// The copy of the picture at `original`, made off the async runtime:
    /// a large photo takes a moment to decode.
    async fn make_agent_copy(
        &self,
        original: &Path,
        media_type: &str,
    ) -> Result<Option<AgentImage>, String> {
        let size = tokio::fs::metadata(original)
            .await
            .map_err(|e| e.to_string())?
            .len();
        if size > MAX_ORIGINAL {
            return Err(format!("{size} bytes is too large to copy"));
        }
        let bytes = tokio::fs::read(original).await.map_err(|e| e.to_string())?;
        let media_type = media_type.to_owned();
        tokio::task::spawn_blocking(move || agent_image::for_agent(&bytes, &media_type))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// Writes `copy` of the artifact `sha` into `folder` whole, then names
    /// it, so a copy that is found is always complete.
    async fn keep_agent_copy(
        &self,
        folder: &Path,
        sha: &str,
        copy: &AgentImage,
    ) -> Result<ImageInput, ProtocolError> {
        let ext = COPIES
            .iter()
            .find(|(_, kind)| *kind == copy.media_type)
            .map(|(ext, _)| *ext)
            .ok_or_else(|| internal("agent copy kind"))?;
        let path = folder.join(copy_name(sha, ext));
        let partial = folder.join(format!(
            "{}.{}.partial",
            copy_name(sha, ext),
            uuid::Uuid::now_v7()
        ));
        // Collection removes the unnamed partial file; hold it off until the
        // copy has its name, which it keeps while the artifact does.
        let _publishing = self.inner.blobs.read().await;
        let written = async {
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&partial)
                .await?;
            file.write_all(&copy.bytes).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&partial, &path).await
        }
        .await;
        if let Err(e) = written {
            let _ = tokio::fs::remove_file(&partial).await;
            // Another run may have named the same copy first.
            if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
                return Err(internal(e));
            }
        }
        Ok(ImageInput {
            path,
            media_type: copy.media_type.into(),
        })
    }
}
