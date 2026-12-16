// SPDX-License-Identifier: Apache-2.0
//! The pause between failed accepts in the sandbox's listeners: short at
//! first, doubling to about a second while accepts keep failing, and short
//! again after the next connection is taken.
use std::time::Duration;

#[derive(Debug, Default)]
pub(crate) struct Backoff(u32);

impl Backoff {
    const FIRST: Duration = Duration::from_millis(10);
    const LONGEST: Duration = Duration::from_secs(1);

    /// A connection was taken, so the next failure waits the shortest time.
    pub(crate) fn succeeded(&mut self) {
        self.0 = 0;
    }

    fn next(&mut self) -> Duration {
        let wait = Self::FIRST
            .saturating_mul(1 << self.0.min(7))
            .min(Self::LONGEST);
        self.0 = self.0.saturating_add(1);
        wait
    }

    pub(crate) async fn failed(&mut self) {
        tokio::time::sleep(self.next()).await;
    }
}

/// For tests that run a listener out of descriptors: such a test runs again
/// in a process of its own with a low descriptor limit, so the rest of the
/// suite keeps its descriptors.
#[cfg(test)]
pub(crate) mod exhaustion {
    const ALONE: &str = "SANDBOX_DESCRIPTOR_TEST";

    /// True in the process of its own, where the test goes on. Elsewhere it
    /// runs `test` (its full path, such as `shim::tests::name`) there and
    /// checks it passed.
    pub(crate) fn alone(test: &str) -> bool {
        if std::env::var_os(ALONE).is_some() {
            return true;
        }
        // A lower descriptor limit, set by the shell for that process alone.
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", "ulimit -n 256 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", test, "--test-threads=1"])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && report.contains("1 passed"),
            "{report}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    /// Holds every descriptor the process has left until dropped.
    pub(crate) fn every_descriptor() -> Vec<std::fs::File> {
        let mut filler = Vec::new();
        while let Ok(file) = std::fs::File::open("/dev/null") {
            filler.push(file);
        }
        filler
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_to_a_second_and_start_again_after_a_success() {
        let mut backoff = Backoff::default();
        let waits: Vec<u64> = (0..10).map(|_| backoff.next().as_millis() as u64).collect();
        assert_eq!(waits, [10, 20, 40, 80, 160, 320, 640, 1000, 1000, 1000]);
        backoff.succeeded();
        assert_eq!(backoff.next(), Duration::from_millis(10));
    }
}
