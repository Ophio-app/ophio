// SPDX-License-Identifier: Apache-2.0
//! Authoritative companion application services.

// Every probe lists Antigravity, even when it isn't installed. Keep this
// regenerable cache out of the slot that 0.3 reads strictly at startup.
const CATALOG: &str = "agent-catalog-v2";

mod access;
mod accounts;
mod agent_browser;
mod agent_files;
mod agent_images;
mod agent_logins;
mod agent_preferences;
mod agent_updates;
mod alerts;
pub mod api;
mod app_start;
mod approval_rule;
mod ask_files;
mod asking;
mod attached;
pub mod bridge;
mod calm;
mod carry_on;
mod catch_up;
mod chat_news;
mod chat_report;
mod chat_schedules;
mod check_execution;
mod check_lifecycle;
mod checklist;
mod checks;
mod checks_bridge;
#[cfg(test)]
mod checks_bridge_tests;
mod checks_tasks;
mod children;
mod commands;
mod computer_name;
mod contribution;
mod control;
mod cut_off;
mod desktop_lock;
mod diagnostics;
mod disabled;
mod drawn;
mod expiry;
mod feedback;
mod findings;
mod follow_up;
mod followups;
mod found_previews;
mod git;
mod github;
mod github_access;
mod github_after;
mod github_billing;
mod github_dupes;
mod github_evidence;
mod github_run;
mod github_runner;
mod github_stack;
mod github_together;
mod github_tools;
mod github_train;
mod github_watch;
mod glance;
mod goal;
mod hand_back;
pub mod health_facts;
mod history;
mod html_references;
mod hub;
mod identity;
pub mod inbox;
mod launch_recheck;
mod launchers;
mod library_workflows;
mod live_turn;
mod media;
mod model_helper_run;
mod model_helpers;
mod model_tools;
mod more_access;
mod native_text;
mod notifications;
mod observed;
mod outside;
mod outside_metadata;
mod partial_reply;
mod plumbing;
mod pr_notices;
pub mod preview;
pub mod preview_forward;
mod preview_server;
mod progress;
mod proposals;
mod queue_commands;
mod release_check;
mod repeat_requests;
pub mod report_fixes;
pub mod report_inbox;
mod report_task;
mod reported;
pub mod reports;
mod results;
mod review_gate;
mod review_loop;
mod review_rules;
mod run_struggle;
mod runs;
mod runtime;
mod schedule_digest;
mod schedule_templates;
mod schedule_timing;
mod scheduled_git;
mod scheduled_reply;
mod schedules;
mod scratch;
mod setup_agents;
mod shown;
mod sign_in_watch;
mod star_prompt;
mod switch_work;
mod system;
mod template_facts;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod transfer_collisions;
mod transfers;
mod turned_from_chat;
mod usage_limits;
mod waiting;
mod wake_retry;
mod watchdog;
mod watching;
mod work_card_binding;
mod work_tools;

pub use accounts::AntigravityAuth;
pub use api::{Caller, Hub};
pub use checklist::Additions as ChecklistAdditions;
pub use hub::{CompanionHub, HubBuilder};
pub use launchers::LauncherDirs;
pub use release_check::ReleaseCheck;

use protocol::{ErrorCode, ProtocolError};
fn error(code: ErrorCode, message: impl Into<String>) -> ProtocolError {
    ProtocolError::new(code, message)
}
fn internal(cause: impl diagnostics::SafeCause) -> ProtocolError {
    let cause = cause.safe_cause();
    tracing::error!(error = %cause, "Storage operation failed");
    error(
        ErrorCode::Internal,
        format!("Øphio's storage on the computer failed: {cause}"),
    )
}
fn stored(e: store::Error) -> ProtocolError {
    match e {
        store::Error::Rule(e) => e,
        other => internal(other),
    }
}
fn unsupported(feature: &str) -> ProtocolError {
    error(
        ErrorCode::Unsupported,
        format!("{feature} is not configured"),
    )
}

#[cfg(test)]
mod tests;

pub mod voice;
mod windows;

pub mod device_activity;
mod project_folders;
mod project_stage;
mod questions;

#[cfg(all(test, target_os = "linux"))]
mod force_stop_tests;

#[cfg(test)]
mod inbox_tests;

#[cfg(test)]
mod flush_tests;

#[cfg(test)]
#[test]
fn antigravity_sign_in_and_runs_use_the_same_updater_setting() {
    assert_eq!(
        ::accounts::antigravity::NO_SELF_UPDATE,
        harness_acp::antigravity::NO_SELF_UPDATE,
    );
}
