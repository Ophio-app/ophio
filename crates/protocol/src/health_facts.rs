// SPDX-License-Identifier: Apache-2.0
//! Computer-wide, read-only observations for Health check and Clean-up.

use crate::{PreviewId, ProjectId, TaskId, time::Timestamp};
use serde::{Deserialize, Serialize};

pub const FEATURE: &str = "health_facts_v1";
pub const CLEANUP_ACTIONS_FEATURE: &str = "cleanup_actions_v1";

/// Details written by Ophio itself on a Clean-up receipt, visible only with Manage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct CleanupRunReview {
    pub candidates: Vec<CleanupReviewItem>,
    pub results: Vec<CleanupActionResult>,
}

/// The identifier is opaque, unique to this run and item, and never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct CleanupReviewItem {
    pub id: Option<String>,
    pub kind: CleanupKind,
    pub class: CleanupClass,
    pub location: String,
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub bytes: Option<u64>,
    pub reason: String,
}

/// The size is an estimate, not a guarantee of immediately reclaimable space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct CleanupActionResult {
    pub id: String,
    pub status: CleanupActionStatus,
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub bytes: Option<u64>,
    pub reason: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CleanupActionStatus {
    Removed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct HealthFactsReport {
    pub checked_at: Timestamp,
    pub health: Vec<HealthFact>,
    pub cleanup: Vec<CleanupCandidate>,
    /// Filesystem candidates need host-specific process and lock checks.
    pub filesystem_cleanup_supported: bool,
    /// There were more findings than fit in one report.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct HealthFact {
    pub kind: HealthKind,
    pub severity: HealthSeverity,
    pub line: String,
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    /// Present only on the weekly Receipt roll-up, never on an individual run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub weekly_struggle: Option<WeeklyStruggle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct WeeklyStruggle {
    pub runs: u32,
    pub failed_calls: u32,
    pub groups: Vec<StruggleGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct StruggleGroup {
    pub cause: StruggleCause,
    pub failed_calls: u32,
}

/// Coarse categories based on the tools recorded in the Receipt, not a
/// diagnosis of why any individual tool failed.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StruggleCause {
    Command,
    FileTool,
    Web,
    Image,
    Helper,
    OtherTool,
    NotListedInReceipt,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HealthKind {
    AgentSignIn,
    AgentReadiness,
    AgentUpdate,
    OphioUpdate,
    DiskSpace,
    TaskWaiting,
    TaskReconciliation,
    ProjectChecks,
    UsageLimit,
    StrugglingRuns,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HealthSeverity {
    Fine,
    WorthALook,
    NeedsYou,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct CleanupCandidate {
    pub kind: CleanupKind,
    pub class: CleanupClass,
    pub location: String,
    /// On-disk estimate. Alternatives may refer to the same storage.
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub bytes: Option<u64>,
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub idle_seconds: u64,
    pub reason: String,
    pub evidence: CleanupEvidence,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CleanupKind {
    TaskScratch,
    TransferStaging,
    SandboxFolder,
    CredentialCopy,
    FinishedPreview,
    RunFolder,
    GitWorktree,
    BuildFolder,
    MergedLocalBranch,
    LeftoverProcess,
    OldWaitingTask,
    UncommittedWork,
    UnpushedWork,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CleanupClass {
    OphioLeftover,
    ProjectApproval,
    WarnOnly,
}

/// Observations, not permission to act. A later action must validate the
/// identity and repeat the observations rather than trust an earlier report.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[ts(export)]
pub struct CleanupEvidence {
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub clean: Option<bool>,
    pub cargo_locks_clear: Option<bool>,
    pub processes_clear: Option<bool>,
    pub saved_ref: Option<String>,
    pub pid: Option<u32>,
    pub preview: Option<PreviewId>,
    pub task: Option<TaskId>,
}
