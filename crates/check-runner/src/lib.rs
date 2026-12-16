// SPDX-License-Identifier: Apache-2.0
//! Project snapshots and independently run checks.
#[cfg(target_os = "macos")]
mod macos_process;
pub mod runner;
pub mod snapshot;
pub mod toolchains;

/// Removes the folders checks that never finished left in `dir`, the folder
/// every check's state is kept in. Only for start-up, before any check.
pub fn sweep_leftovers(dir: &std::path::Path) {
    sandbox::sweep_leftovers(dir);
}
