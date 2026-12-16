// SPDX-License-Identifier: Apache-2.0
//! Folders a sandboxed run or check makes for itself and removes when it
//! ends: the network proxy's and the model relay's socket folders, the copy of
//! the agent's own settings a relayed or offline run is given, and a check's
//! scratch folder. A companion that dies mid-run leaves them behind.

use std::path::Path;

/// What each of those folders is named, before [`tempfile`]'s six random
/// letters and digits.
const PREFIXES: [&str; 4] = ["proxy-", "relay-", "relay-native-", "check-"];

/// Removes the folders runs left in each sandbox state folder under
/// `states`, as [`ports::sandbox::Sandboxes::sweep`] is asked to.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn sweep_states(states: &Path) {
    let Ok(entries) = std::fs::read_dir(states) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            sweep_leftovers(&entry.path());
        }
    }
}

/// Removes the folders runs or checks left in `dir`, a sandbox's or the
/// checks' state folder. Only for start-up, under the data folder's lock and
/// before any run or check starts, so none of them is in use. Only folders
/// named exactly as one of them is are removed; a link is never followed.
pub fn sweep_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let left = name.to_str().is_some_and(|name| {
            PREFIXES.iter().any(|prefix| {
                name.strip_prefix(prefix).is_some_and(|rest| {
                    rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
                })
            })
        });
        if !left || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(err) = std::fs::remove_dir_all(entry.path()) {
            tracing::warn!(?name, %err, "could not remove a run's leftover folder");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sweep_leftovers;
    use std::path::Path;

    fn sweep(data: &Path) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        super::sweep_states(&data.join("sandboxes"));
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        for state in std::fs::read_dir(data.join("sandboxes")).unwrap() {
            sweep_leftovers(&state.unwrap().path());
        }
        sweep_leftovers(&data.join("checks"));
    }

    #[test]
    fn only_folders_named_as_a_run_s_own_are_removed() {
        let data = tempfile::tempdir().unwrap();
        let state = data
            .path()
            .join("sandboxes/0190c0de-0000-7000-8000-000000000001");
        let checks = data.path().join("checks");
        let outside = data.path().join("outside");
        for dir in [&state, &checks, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(outside.join("kept"), "kept").unwrap();
        let gone = [
            state.join("proxy-a1B2c3"),
            state.join("relay-Zz9yY8"),
            state.join("relay-native-q0W9e8"),
            checks.join("check-x7Y6z5"),
            checks.join("proxy-m4N3b2"),
        ];
        for dir in &gone {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("connect.sock"), "").unwrap();
        }
        let kept = [
            state.join("native"),
            state.join("proxy-a1B2c"),
            state.join("proxy-a1B2c3d"),
            state.join("relay-ab-cd1"),
            data.path().join("sandboxes/proxy-a1B2c3"),
        ];
        for dir in &kept {
            std::fs::create_dir(dir).unwrap();
        }
        let file = state.join("relay-f1L3s0");
        std::fs::write(&file, "a file, not a run's folder").unwrap();
        #[cfg(unix)]
        let link = {
            let link = state.join("proxy-l1Nk00");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            link
        };

        sweep(data.path());

        for dir in &gone {
            assert!(!dir.exists(), "{dir:?}");
        }
        for dir in &kept {
            assert!(dir.is_dir(), "{dir:?}");
        }
        assert!(file.is_file());
        #[cfg(unix)]
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(outside.join("kept").is_file());
    }

    #[test]
    fn a_data_folder_without_runs_is_left_alone() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir(data.path().join("sandboxes")).unwrap();
        sweep(data.path());
        sweep_leftovers(&data.path().join("missing"));
        assert!(data.path().is_dir());
    }
}
