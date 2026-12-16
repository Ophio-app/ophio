// SPDX-License-Identifier: Apache-2.0
//! Typed errors. Codes preserve actionable cause: offline versus stale view,
//! missing permission versus unsupported backend, native failure versus an
//! uncertain outcome. Messages are human-readable and must never contain
//! secrets.

use serde::{Deserialize, Serialize};

use crate::capability::HarnessKind;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ErrorCode {
    /// Malformed frame or schema violation.
    InvalidRequest,
    /// Peer protocol major version is not supported.
    IncompatibleVersion,
    /// Not authenticated, or the device/channel credential was revoked.
    Unauthenticated,
    /// Authenticated but the grant for this operation is missing.
    PermissionDenied,
    /// Referenced entity does not exist (or is not visible to this principal).
    NotFound,
    /// Expected revision/generation no longer current.
    StaleRevision,
    /// Device permissions changed since the editor loaded its baseline.
    DeviceGrantsChanged,
    /// Removing this manager would strand other paired devices.
    LastManager,
    /// Approval/lease/request already resolved or expired.
    AlreadyResolved,
    Expired,
    /// The host backend does not implement this capability.
    Unsupported,
    /// Capability exists but OS permission is missing or was denied.
    OsPermissionMissing,
    /// Capability temporarily unavailable (session locked, backend busy…).
    TemporarilyUnavailable,
    /// Another owner currently holds the resource (writer, input lease).
    Conflict,
    /// A native harness/tool reported failure.
    NativeFailure,
    /// The effect may or may not have happened; reconciliation required.
    OutcomeUnknown,
    /// Harness account not signed in / quota state blocks the request.
    AccountNotReady,
    /// Path escapes an authorized root, is a symlink/reparse point to outside,
    /// or is otherwise not permitted.
    PathNotAllowed,
    /// Size or rate limit exceeded.
    LimitExceeded,
    /// Internal failure in Ophio on the computer; details are in the host log.
    Internal,
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
    thiserror::Error,
)]
#[error("{code:?}: {message}")]
#[ts(export)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
    /// Optional structured detail for the UI (e.g. the current revision).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub detail: Option<serde_json::Value>,
    /// Set when the refusal goes away once something is updated, so the
    /// error can offer a way to that update. Older peers leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update: Option<UpdateNeeded>,
}

/// What has to be updated before a refused request can work. Each names a
/// screen where the update happens: an agent's tool on the computer, Øphio on
/// the computer, or the app on the device that asked.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(tag = "of", rename_all = "snake_case")]
#[ts(export)]
pub enum UpdateNeeded {
    /// The agent's own command-line tool on the computer is too old.
    Agent { harness: HarnessKind },
    /// Øphio on the computer is too old for the request.
    Computer,
    /// The app on the device that asked is too old for the computer.
    App,
}

impl ProtocolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            update: None,
        }
    }

    pub fn with_detail(mut self, detail: serde_json::Value) -> Self {
        self.detail = Some(detail);
        self
    }

    /// Say what update would let the request through.
    pub fn with_update(mut self, update: Option<UpdateNeeded>) -> Self {
        self.update = update;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_is_optional_on_the_wire_both_ways() {
        // An older peer's error, without the field, still reads.
        let old: ProtocolError =
            serde_json::from_str(r#"{"code":"unsupported","message":"No."}"#).unwrap();
        assert_eq!(old.update, None);
        // An error without one is written as before.
        let plain =
            serde_json::to_value(ProtocolError::new(ErrorCode::Unsupported, "No.")).unwrap();
        assert_eq!(
            plain,
            serde_json::json!({"code": "unsupported", "message": "No."})
        );
        let agent = ProtocolError::new(ErrorCode::Unsupported, "Update Codex.").with_update(Some(
            UpdateNeeded::Agent {
                harness: HarnessKind::Codex,
            },
        ));
        let wire = serde_json::to_value(&agent).unwrap();
        assert_eq!(
            wire["update"],
            serde_json::json!({"of": "agent", "harness": "codex"})
        );
        assert_eq!(
            serde_json::from_value::<ProtocolError>(wire).unwrap(),
            agent
        );
        assert_eq!(
            serde_json::to_value(UpdateNeeded::Computer).unwrap(),
            serde_json::json!({"of": "computer"})
        );
    }
}
