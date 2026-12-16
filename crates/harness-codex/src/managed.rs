// SPDX-License-Identifier: Apache-2.0
//! The native policy for an Ophio-managed helper inside its project-only sandbox.
use crate::{helpers, toml_string};
use ports::{HarnessError, RunSpec};
use protocol::model::{LaunchPolicy, TaskMode};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn active(spec: &RunSpec) -> bool {
    spec.sandbox
        .as_ref()
        .is_some_and(|sandbox| sandbox.is_managed_helper())
}

pub(crate) fn writable(spec: &RunSpec) -> bool {
    active(spec) && spec.mode == TaskMode::Work
}

pub(crate) fn validate(spec: &RunSpec) -> Result<(), HarnessError> {
    if !active(spec) {
        return Ok(());
    }
    if !matches!(
        (spec.mode, spec.launch_policy),
        (TaskMode::Ask, None) | (TaskMode::Work, Some(LaunchPolicy::Sandboxed))
    ) || !helpers::disabled(spec)
        || !spec
            .model
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty())
        || !spec.cwd.is_absolute()
        || spec.bridge.is_some()
        || spec.project_settings
        || spec.resume_session.is_some()
        || spec.fork_from.is_some()
        || spec.resume_from_mode.is_some()
        || spec.start.is_some()
        || !spec.env.0.is_empty()
        || crate::launch::relay(spec).is_some()
    {
        return Err(HarnessError::Unsupported(
            "Codex needs a fresh, isolated helper with its own selected model, no native delegation, and no approval requests. Nothing was sent.".into(),
        ));
    }
    Ok(())
}

pub(crate) fn arguments(spec: &RunSpec, args: &mut Vec<String>) -> Result<(), HarnessError> {
    let cwd = spec.cwd.to_str().ok_or_else(unconfirmed)?;
    for setting in [
        format!(
            "projects={{{}={{trust_level=\"untrusted\"}}}}",
            toml_string(cwd)
        ),
        "project_doc_max_bytes=0".into(),
        "approval_policy=\"never\"".into(),
        format!("sandbox_mode=\"{}\"", sandbox_mode(spec)),
    ] {
        args.extend(["-c".into(), setting]);
    }
    for feature in [
        "apps",
        "remote_plugin",
        "browser_use",
        "browser_use_external",
        "browser_use_full_cdp_access",
        "in_app_browser",
        "computer_use",
        "image_generation",
        "skill_mcp_dependency_install",
        "skill_search",
        "memories",
    ] {
        args.extend(["-c".into(), format!("features.{feature}=false")]);
    }
    Ok(())
}

fn sandbox_mode(spec: &RunSpec) -> &'static str {
    if writable(spec) {
        "workspace-write"
    } else {
        "read-only"
    }
}

pub(crate) fn thread(spec: &RunSpec, params: &mut Value) {
    params["sandbox"] = json!(sandbox_mode(spec));
    params["approvalPolicy"] = json!("never");
    params["approvalsReviewer"] = json!("user");
    params["ephemeral"] = json!(true);
}

pub(crate) fn sandbox_policy(spec: &RunSpec) -> Value {
    if writable(spec) {
        json!({"type":"workspaceWrite", "writableRoots":[spec.cwd], "networkAccess":false,
            "excludeTmpdirEnvVar":true, "excludeSlashTmp":true})
    } else {
        json!({"type":"readOnly", "networkAccess":false})
    }
}

pub(crate) fn turn(spec: &RunSpec, params: &mut Value) {
    params["sandboxPolicy"] = sandbox_policy(spec);
    params["approvalPolicy"] = json!("never");
    params["approvalsReviewer"] = json!("user");
}

pub(crate) fn confirms(spec: &RunSpec, result: &Value) -> bool {
    let expected = if writable(spec) {
        "workspaceWrite"
    } else {
        "readOnly"
    };
    let sandbox = &result["sandbox"];
    result["cwd"].as_str().map(Path::new) == Some(spec.cwd.as_path())
        && result["model"].as_str() == spec.model.as_deref()
        && result["modelProvider"] == crate::launch::provider(spec)
        && spec
            .effort
            .as_deref()
            .is_none_or(|effort| result["reasoningEffort"] == effort)
        && result["approvalPolicy"] == "never"
        && result["approvalsReviewer"] == "user"
        && sandbox["type"] == expected
        && sandbox["networkAccess"].as_bool() == Some(false)
        && (!writable(spec)
            || sandbox["writableRoots"].as_array().is_some_and(|roots| {
                roots
                    .iter()
                    .all(|root| root.as_str().map(Path::new) == Some(spec.cwd.as_path()))
            }))
        && result
            .get("instructionSources")
            .is_none_or(|sources| sources.as_array().is_some_and(Vec::is_empty))
}

pub(crate) fn unconfirmed() -> HarnessError {
    HarnessError::Unsupported(
        "Codex didn’t confirm the helper’s selected model, reasoning or project permissions. Nothing was sent.".into(),
    )
}

/// Run a fixed, side-effect-free command using the exact workspace policy
/// the turn will use. A host that can't nest Codex's Linux command sandbox
/// must refuse the child rather than fall back to broader access.
pub(crate) fn preflight(spec: &RunSpec) -> Value {
    json!({"command":["/usr/bin/true"], "cwd":spec.cwd, "timeoutMs":5000,
        "outputBytesCap":1024, "sandboxPolicy":sandbox_policy(spec)})
}

pub(crate) fn preflight_failed() -> HarnessError {
    HarnessError::Unsupported(
        "Codex couldn’t start its command sandbox inside the isolated helper. Nothing was sent."
            .into(),
    )
}
