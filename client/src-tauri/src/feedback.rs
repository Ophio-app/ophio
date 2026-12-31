// SPDX-License-Identifier: Apache-2.0
//! A recording is an opaque handle, not a path. Only the packaged app can ask
//! Android to show its native confirmation or read a bounded piece for sending.
use crate::{
    error::{Error, Result},
    ipc::AppCore,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use protocol::transfer::MAX_CHUNK_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{State, ipc::Response};

#[tauri::command]
pub async fn feedback_record(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("feedbackRecord", json!({})).await
}

#[tauri::command]
pub async fn feedback_stop(core: State<'_, AppCore>) -> Result<()> {
    core.device.call("feedbackStop", json!({})).await
}

#[tauri::command]
pub async fn feedback_play(core: State<'_, AppCore>, id: String) -> Result<()> {
    core.device.call("feedbackPlay", json!({"id": id})).await
}

#[tauri::command]
pub async fn feedback_discard(core: State<'_, AppCore>, id: String) -> Result<()> {
    core.device.call("feedbackDiscard", json!({"id": id})).await
}

fn check_read(part: &Value, offset: u64, length: usize) -> Result<()> {
    let valid = matches!(part.as_str(), Some("video" | "voice"))
        || part.as_u64().is_some_and(|index| index < 24);
    if !valid || offset >= 90_000_000 || !(1..=MAX_CHUNK_BYTES).contains(&length) {
        return Err(Error::Invalid("Invalid recording range."));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Chunk {
    bytes: String,
}

impl Chunk {
    fn decode(self, length: usize) -> Result<Vec<u8>> {
        let invalid = || Error::Invalid("The recording could not be read.");
        if self.bytes.is_empty() || self.bytes.len() > (length * 4).div_ceil(3) {
            return Err(invalid());
        }
        URL_SAFE_NO_PAD.decode(self.bytes).map_err(|_| invalid())
    }
}

#[tauri::command]
pub async fn feedback_read(
    core: State<'_, AppCore>,
    id: String,
    part: Value,
    offset: u64,
    length: usize,
) -> Result<Response> {
    check_read(&part, offset, length)?;
    let chunk: Chunk = core
        .device
        .call(
            "feedbackRead",
            json!({"id": id, "part": part, "offset": offset, "length": length}),
        )
        .await?;
    Ok(Response::new(chunk.decode(length)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_accepts_only_known_parts_and_bounded_ranges() {
        for part in [json!("video"), json!("voice"), json!(0), json!(23)] {
            assert!(check_read(&part, 0, 256 * 1024).is_ok());
            assert!(check_read(&part, 0, 256 * 1024 + 1).is_err());
            assert!(check_read(&part, 0, 0).is_err());
            assert!(check_read(&part, u64::MAX, 1).is_err());
        }
        for part in [
            json!("../video"),
            json!("4"),
            json!(-1),
            json!(24),
            json!(0.5),
        ] {
            assert!(check_read(&part, 0, 1).is_err());
        }
    }

    #[test]
    fn rejects_empty_oversized_or_malformed_native_replies() {
        for length in [1, 2, 3, 4, MAX_CHUNK_BYTES] {
            let bytes = vec![255; length];
            let encoded = || Chunk {
                bytes: URL_SAFE_NO_PAD.encode(&bytes),
            };
            assert_eq!(encoded().decode(length).unwrap(), bytes);
            assert!(encoded().decode(length - 1).is_err());
        }
        for bad in ["", "**"] {
            assert!(Chunk { bytes: bad.into() }.decode(3).is_err());
        }
    }
}
