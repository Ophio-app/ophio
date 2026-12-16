// SPDX-License-Identifier: Apache-2.0
// Cooperative cancellation shared by terminal children and login-service jobs.
//
// A record alone is not evidence of a running updater. Only the updater
// holds the lifetime lock, and it publishes its own record under the separate
// state lock. That lock also serializes cancellation with the transition into
// applying. Neither command needs to guess which process or service to kill.

use super::{LOCK_WAIT, Layout, valid_id};
use crate::{
    Error, Result,
    identity::{atomic_write, private_dir, private_open, protected_read},
};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::ErrorKind, time::Duration};

// Keep updater bookkeeping in the same namespace as update.lock and update.log.
const JOB_RECORD: &str = "update.job.json";
const STATE_LOCK: &str = "update.job-state.lock";
const LIFETIME_LOCK: &str = "update.job-live.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Waiting,
    Cancelling,
    Applying,
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    phase: Phase,
}

impl Record {
    fn read(layout: &Layout) -> Result<Self> {
        let bytes = protected_read(&layout.opt.join(JOB_RECORD))?;
        let record: Self = serde_json::from_slice(&bytes).map_err(|_| invalid_record())?;
        if !valid_id(&record.id) {
            return Err(invalid_record());
        }
        Ok(record)
    }

    fn write(&self, layout: &Layout) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid_record())?;
        atomic_write(&layout.opt.join(JOB_RECORD), &bytes, true)
    }
}

fn invalid_record() -> Error {
    Error::Ended("Couldn't read the running update's state safely.".into())
}

fn lock_state(file: File) -> Result<File> {
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Error::Ended(
                    "Couldn't check the running update; try again.".into(),
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn state_lock(layout: &Layout) -> Result<File> {
    lock_state(private_open(&layout.opt.join(STATE_LOCK))?)
}

fn lifetime_file(layout: &Layout) -> Result<File> {
    private_open(&layout.opt.join(LIFETIME_LOCK))
}

pub(super) struct Job {
    id: String,
    _lifetime: File,
}

impl Job {
    /// Called only by the applying process, under the install's update lock.
    pub(super) fn start(layout: &Layout, id: &str, now: bool) -> Result<Self> {
        let _state = state_lock(layout)?;
        let lifetime = lifetime_file(layout)?;
        match lifetime.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Error::Ended("Another update is already running.".into()));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
        let record = Record {
            id: id.to_owned(),
            phase: if now { Phase::Applying } else { Phase::Waiting },
        };
        record.write(layout)?;
        Ok(Self {
            id: record.id,
            _lifetime: lifetime,
        })
    }

    fn record(&self, layout: &Layout) -> Result<Record> {
        let record = Record::read(layout)?;
        if record.id != self.id {
            return Err(invalid_record());
        }
        Ok(record)
    }

    pub(super) async fn wait_for_cancel(&self, layout: &Layout) {
        loop {
            // Writes rename the complete record atomically. The final check
            // before applying also validates it under the state lock.
            if self
                .record(layout)
                .is_ok_and(|record| record.phase == Phase::Cancelling)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Last gate before stopping the companion or replacing its programs.
    pub(super) fn begin_applying(&self, layout: &Layout) -> Result<bool> {
        let _state = state_lock(layout)?;
        let mut record = self.record(layout)?;
        match record.phase {
            Phase::Cancelling => return Ok(false),
            Phase::Waiting => {
                record.phase = Phase::Applying;
                record.write(layout)?;
            }
            Phase::Applying => {}
        }
        Ok(true)
    }
}

/// Read the live job, optionally requesting cancellation if it is still waiting.
/// Never create state or act on an old record if no updater has its lifetime lock.
pub(super) fn inspect(layout: &Layout, cancel: bool) -> Result<Option<Phase>> {
    match std::fs::symlink_metadata(layout.opt.join(STATE_LOCK)) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    private_dir(&layout.opt)?;
    let _state = state_lock(layout)?;
    match lifetime_file(layout)?.try_lock() {
        Ok(()) => return Ok(None),
        Err(std::fs::TryLockError::WouldBlock) => {}
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let mut record = Record::read(layout)?;
    if cancel && record.phase == Phase::Waiting {
        record.phase = Phase::Cancelling;
        record.write(layout)?;
    }
    Ok(Some(record.phase))
}
