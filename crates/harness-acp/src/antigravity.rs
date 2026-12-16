// SPDX-License-Identifier: Apache-2.0
//! Google's Antigravity CLI, `agy`, driven through `agy acp`.
pub mod account;
mod adapter;
mod approval;
mod catalog;
mod disabled;
mod guard;
mod limits;
mod protect;
mod results;
mod run;
pub use adapter::AntigravityAdapter;
pub use disabled::{terminal_arguments, terminal_arguments_at};

use std::path::{Path, PathBuf};

/// The program's name on PATH.
pub const PROGRAM: &str = "agy";
/// Turns off agy's own background self-update; Ophio updates its copy.
/// agy 1.5.13 checks for the exact string `true`, not `1`.
pub const NO_SELF_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// The computer's own agy, found where setup and sign-in find it.
pub fn installed() -> Option<PathBuf> {
    crate::io::locate(&None, PROGRAM)
}

/// agy's own folder for settings, sign-in fallbacks and history:
/// `~/.gemini`.
pub fn gemini_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| Path::new(&home).join(".gemini"))
}

#[cfg(test)]
mod tests;
