// SPDX-License-Identifier: Apache-2.0
//! The last good answer to a check, kept so one slow or failed check doesn't
//! block chats until the next one.
//!
//! The checks start Codex's app-server and wait for it; on a busy computer it
//! sometimes misses the deadline while nothing is wrong. A failure right after
//! a success, for the same program and version, reuses the success a few times
//! before it is believed.
use std::path::{Path, PathBuf};

/// How many checks in a row may reuse an earlier answer. With a check every
/// five minutes, a real failure shows within fifteen.
pub(crate) const REPEATS: u32 = 2;

#[derive(Debug)]
pub(crate) struct Remembered<T> {
    program: PathBuf,
    version: Option<String>,
    value: T,
    repeated: u32,
}

/// Keeps a good answer, replacing any earlier one.
pub(crate) fn keep<T>(
    slot: &mut Option<Remembered<T>>,
    program: &Path,
    version: Option<&str>,
    value: T,
) {
    *slot = Some(Remembered {
        program: program.to_owned(),
        version: version.map(str::to_owned),
        value,
        repeated: 0,
    });
}

/// Read a verified answer without treating this use as another failed probe.
pub(crate) fn current<'a, T>(
    slot: &'a Option<Remembered<T>>,
    program: &Path,
    version: Option<&str>,
) -> Option<&'a T> {
    let kept = slot.as_ref()?;
    (version.is_some() && kept.program == program && kept.version.as_deref() == version)
        .then_some(&kept.value)
}

/// The answer kept for the same program and version, unless it has already
/// stood in for [`REPEATS`] failed checks in a row. Anything else forgets it.
pub(crate) fn recall<T: Clone>(
    slot: &mut Option<Remembered<T>>,
    program: &Path,
    version: Option<&str>,
) -> Option<T> {
    let usable = current(slot, program, version).is_some()
        && slot.as_ref().is_some_and(|kept| kept.repeated < REPEATS);
    if !usable {
        *slot = None;
        return None;
    }
    let kept = slot.as_mut()?;
    kept.repeated += 1;
    Some(kept.value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_reuses_the_last_answer_a_few_times_then_shows() {
        let program = Path::new("/opt/codex");
        let mut slot = None;
        assert_eq!(recall::<u8>(&mut slot, program, Some("0.177.1")), None);
        keep(&mut slot, program, Some("0.177.1"), 7u8);
        for _ in 0..REPEATS {
            assert_eq!(recall(&mut slot, program, Some("0.177.1")), Some(7));
        }
        assert_eq!(recall(&mut slot, program, Some("0.177.1")), None);
        // Once used up it stays forgotten until a check succeeds again.
        assert_eq!(recall(&mut slot, program, Some("0.177.1")), None);
        keep(&mut slot, program, Some("0.177.1"), 8u8);
        assert_eq!(recall(&mut slot, program, Some("0.177.1")), Some(8));
        // A success in between starts the count again.
        keep(&mut slot, program, Some("0.177.1"), 9u8);
        for _ in 0..REPEATS {
            assert_eq!(recall(&mut slot, program, Some("0.177.1")), Some(9));
        }
    }

    #[test]
    fn another_program_or_version_never_borrows_an_answer() {
        let program = Path::new("/opt/codex");
        let mut slot = None;
        keep(&mut slot, program, Some("0.177.1"), 1u8);
        assert_eq!(recall(&mut slot, program, Some("0.178.0")), None);
        assert!(slot.is_none());
        keep(&mut slot, program, Some("0.177.1"), 1u8);
        assert_eq!(
            recall(&mut slot, Path::new("/usr/bin/codex"), Some("0.177.1")),
            None
        );
        keep(&mut slot, program, Some("0.177.1"), 1u8);
        // Without a version the program may have been swapped underneath.
        assert_eq!(recall(&mut slot, program, None), None);
    }
}
