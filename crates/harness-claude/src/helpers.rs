// SPDX-License-Identifier: Apache-2.0
//! Host-selected policy for Claude Code's built-in delegation surfaces.
use ports::{HarnessError, RunSpec};
use protocol::{
    capability::{Availability, HelperSupport},
    model::{LaunchPolicy, TaskMode},
};
use std::process::Output;

const UNPINNED: &str =
    "Claude Code lets the parent override a helper’s selected model and effort. Nothing was sent.";
const NO_MANAGED_CONTROLS: &str = "This version of Claude Code cannot enforce Ophio’s managed helper limits. Update Claude Code on the computer. Nothing was sent.";
const NO_CONTROLS: &str = "This version of Claude Code does not expose the controls needed to turn off native helpers. Update Claude Code on the computer. Nothing was sent.";

/// `--allowedTools Agent(name)` is not a type allowlist. A custom main agent
/// can enforce named types, but in Claude Code 2.1.329 the tool's own `model`
/// and `effort` override the named definition, including in restricted mode.
/// Do not offer model or effort selection on that authority.
pub(super) fn support(version: Option<&str>, help: Option<&Output>) -> HelperSupport {
    HelperSupport {
        availability: Availability::Unsupported {
            reason: if version.is_none() {
                "Claude Code’s installed version could not be checked.".into()
            } else if !can_disable(help) {
                "This version of Claude Code does not expose the native helper controls.".into()
            } else {
                "Claude Code lets the parent override a helper’s selected model and effort.".into()
            },
        },
        disable: if can_disable(help) {
            Availability::Available
        } else {
            Availability::Unsupported {
                reason: NO_CONTROLS.into(),
            }
        },
        per_helper_effort: false,
        managed_target: (!can_manage(help)).then(|| Availability::Unsupported {
            reason: NO_MANAGED_CONTROLS.into(),
        }),
    }
}

/// A managed child never falls through to the parent’s normal tool profile.
/// Check the sandbox’s actual project mount, not just the requested run mode.
pub(super) fn managed(spec: &RunSpec) -> Result<bool, HarnessError> {
    let Some(sandbox) = spec
        .sandbox
        .as_ref()
        .filter(|sandbox| sandbox.is_managed_helper())
    else {
        return Ok(false);
    };
    let expected = if sandbox.managed_helper_writes() {
        (TaskMode::Work, Some(LaunchPolicy::AcceptEdits))
    } else {
        (TaskMode::Ask, None)
    };
    if (spec.mode, spec.launch_policy) != expected
        || !spec.cwd.is_absolute()
        || !spec.helper_policy.as_ref().is_some_and(Vec::is_empty)
        || spec.bridge.is_some()
        || spec.resume_session.is_some()
        || spec.fork_from.is_some()
        || spec.resume_from_mode.is_some()
        || spec.mission.is_some()
        || spec.branch.is_some()
        || spec.start.is_some()
        || spec.project_settings
        || spec.github.is_some()
        || spec.scratch.is_some()
        || spec.attached.is_some()
        || !spec.prompt.images.is_empty()
        || spec.prompt.feedback.is_some()
        || !spec.env.0.is_empty()
        || spec.questions
        || spec.web
        || sandbox.relay().is_some()
    {
        return Err(HarnessError::Unsupported(
            "Claude helpers need a fresh project-only sandbox, with no extra tools or approvals. Nothing was sent.".into(),
        ));
    }
    Ok(true)
}

pub(super) fn check_managed(help: Option<&Output>) -> Result<(), HarnessError> {
    if can_manage(help) {
        Ok(())
    } else {
        Err(HarnessError::agent_outdated(
            protocol::capability::HarnessKind::ClaudeCode,
            NO_MANAGED_CONTROLS,
        ))
    }
}

fn can_manage(help: Option<&Output>) -> bool {
    has_flags(
        help,
        &[
            "--append-system-prompt",
            "--no-chrome",
            "--permission-mode",
            "--permission-prompts",
            "--restricted",
            "--safe-mode",
            "--strict-mcp-config",
            "--mcp-config",
            "--tools",
            "--settings",
            "--system-prompt-snapshot",
        ],
    )
}

pub(super) fn disable_requested(spec: &RunSpec) -> Result<bool, HarnessError> {
    let Some(helpers) = &spec.helper_policy else {
        // The computer supervisor owns its isolated specialist, not this policy.
        return Ok(false);
    };
    if spec
        .bridge
        .as_ref()
        .is_some_and(|bridge| bridge.computer_use)
    {
        return Err(HarnessError::Unsupported(
            "Computer use needs its dedicated specialist and cannot use a custom helper policy. Nothing was sent."
                .into(),
        ));
    }
    if !helpers.is_empty() {
        return Err(HarnessError::Unsupported(UNPINNED.into()));
    }
    Ok(true)
}

pub(super) fn check_disable(help: Option<&Output>) -> Result<(), HarnessError> {
    if can_disable(help) {
        Ok(())
    } else {
        Err(HarnessError::agent_outdated(
            protocol::capability::HarnessKind::ClaudeCode,
            NO_CONTROLS,
        ))
    }
}

fn can_disable(help: Option<&Output>) -> bool {
    has_flags(help, &["--disallowedTools", "--disable-slash-commands"])
}

fn has_flags(help: Option<&Output>, flags: &[&str]) -> bool {
    help.filter(|output| output.status.success())
        .is_some_and(|output| {
            let help = String::from_utf8_lossy(&output.stdout);
            flags.iter().all(|flag| {
                help.split_whitespace()
                    .any(|word| word.trim_end_matches(',') == *flag)
            })
        })
}

pub(super) fn disable(args: &mut Vec<String>) {
    // Include the old names in case the installed version still uses them
    // as the actual tool names. Messaging can resume a previous child, and
    // workflows and forked skills can dispatch without an Agent tool call.
    const DENIED: &str = concat!(
        "Agent,Task,Workflow,Skill,ListAgents,ListPeers,SendMessage,",
        "TeamCreate,TeamDelete,SuggestBackgroundPR,AutofixPr"
    );
    deny(args, DENIED);
    // Native slash commands can dispatch forked skills before a model tool
    // call, so tool denies alone are not enough. Preserve existing settings
    // sources: dropping those would drop workspace denial rules as well.
    args.push("--disable-slash-commands".into());
}

/// Add new denies without dropping the bridge’s internal permission-prompt
/// deny or Ask’s ExitPlanMode deny. The CLI flag is variadic; keep one value.
pub(super) fn deny(args: &mut Vec<String>, tools: &str) {
    if let Some(index) = args.iter().position(|arg| arg == "--disallowedTools") {
        args[index + 1].push(',');
        args[index + 1].push_str(tools);
    } else {
        args.extend(["--disallowedTools".into(), tools.into()]);
    }
}
