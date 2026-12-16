// SPDX-License-Identifier: Apache-2.0
//! Read-only cleanup proposals for registered Git projects.

use protocol::health_facts::CleanupCandidate;
use std::{path::PathBuf, time::SystemTime};

#[cfg(target_os = "linux")]
#[path = "project_cleanup/linux.rs"]
mod linux;

#[cfg(target_os = "linux")]
pub(super) use linux::build_basis;

pub(super) fn project_candidates(
    project_roots: Vec<PathBuf>,
    now: SystemTime,
) -> Vec<CleanupCandidate> {
    #[cfg(target_os = "linux")]
    return linux::scan(project_roots, now);

    #[cfg(not(target_os = "linux"))]
    {
        // No equivalent process and build-lock evidence on this platform yet.
        let _ = (project_roots, now);
        Vec::new()
    }
}

pub(super) fn report_scan(
    project_roots: Vec<PathBuf>,
    now: SystemTime,
) -> (Vec<CleanupCandidate>, Vec<PathBuf>) {
    #[cfg(target_os = "linux")]
    return linux::scan_with_staging(project_roots, now, true);

    #[cfg(not(target_os = "linux"))]
    return (project_candidates(project_roots, now), Vec::new());
}
