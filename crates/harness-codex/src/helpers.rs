// SPDX-License-Identifier: Apache-2.0
//! Per-run native helper policy for Codex's legacy and current multi-agent modes.

use ports::{HarnessError, RunSpec};
use protocol::capability::{Availability, HelperSupport};
use serde_json::{Value, json};

const FLAGS: [&str; 2] = ["multi_agent", "multi_agent_v2"];
// The oldest locally checked release with both flags and per-thread readback
// on fresh and resumed threads. Older versions still work with no policy.
const MINIMUM: (u64, u64, u64) = (0, 160, 1);
const UPDATE: &str = "Update Codex to 0.160.1 or later to turn off its native helpers.";
const PINNING: &str =
    "Codex can’t restrict its native helpers to the models or reasoning settings you chose.";

fn can_disable(version: Option<&str>) -> bool {
    version
        .and_then(crate::readiness::version_number)
        .is_some_and(|v| v >= MINIMUM)
}

pub(crate) fn support(version: Option<&str>) -> HelperSupport {
    HelperSupport {
        availability: Availability::Unsupported {
            reason: PINNING.into(),
        },
        disable: if can_disable(version) {
            Availability::Available
        } else {
            Availability::Unsupported {
                reason: UPDATE.into(),
            }
        },
        per_helper_effort: false,
        managed_target: None,
    }
}

pub(crate) async fn validate(binary: &std::path::Path, spec: &RunSpec) -> Result<(), HarnessError> {
    match &spec.helper_policy {
        None => Ok(()),
        Some(helpers) if !helpers.is_empty() => Err(HarnessError::Unsupported(PINNING.into())),
        Some(_) if can_disable(crate::version(binary).await.as_deref()) => Ok(()),
        Some(_) => Err(HarnessError::agent_outdated(
            protocol::capability::HarnessKind::Codex,
            UPDATE,
        )),
    }
}

pub(crate) fn disabled(spec: &RunSpec) -> bool {
    spec.helper_policy.as_ref().is_some_and(Vec::is_empty)
}

pub(crate) fn arguments(args: &mut Vec<String>) {
    for flag in FLAGS {
        args.extend(["-c".into(), format!("features.{flag}=false")]);
    }
}

pub(crate) fn thread(params: &mut Value) {
    for flag in FLAGS {
        params["config"]["features"][flag] = json!(false);
    }
}

/// The process flags alone aren't proof about a resumed or project-local
/// thread. Require a readback from that exact thread before sending the prompt.
pub(crate) fn confirms(result: &Value) -> bool {
    result["data"].as_array().is_some_and(|features| {
        FLAGS.iter().all(|flag| {
            let mut rows = features.iter().filter(|f| f["name"] == *flag);
            rows.next()
                .is_some_and(|f| f["enabled"].as_bool() == Some(false))
                && rows.next().is_none()
        })
    })
}

pub(crate) fn unconfirmed() -> HarnessError {
    HarnessError::Unsupported(
        "Codex didn’t confirm its native helpers were turned off, so no task turn was started."
            .into(),
    )
}
