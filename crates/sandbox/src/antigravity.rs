// SPDX-License-Identifier: Apache-2.0
//! Antigravity's host settings root and the adapter's sandbox launch contract.
use std::path::Path;

pub(crate) const HOME_DIR: &str = ".gemini";

/// The ACP adapter consumes this entry from `Wrapped::env` only and moves it
/// into `agy acp --gemini-dir <path>`. agy does not honor the similarly named
/// `ANTIGRAVITY_GEMINI_DIR` environment variable for the ACP entry point.
pub(crate) const GEMINI_DIR: &str = "OPHIO_AGY_SANDBOX_GEMINI_DIR";

/// Where the folder agy is given as its settings folder really is, on this
/// computer, when that isn't the path agy is told (Linux mounts the
/// conversation's own over the person's). The adapter consumes this entry
/// too, and checks the settings agy left there before each run, as it checks
/// the person's: a setting agy saved in one run is read by the next.
#[cfg(target_os = "linux")]
pub(crate) const GEMINI_STATE: &str = "OPHIO_AGY_SANDBOX_GEMINI_STATE";

pub(crate) fn is_skill(relative: &Path) -> bool {
    relative.starts_with("config/skills")
}
