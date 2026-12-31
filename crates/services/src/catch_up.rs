// SPDX-License-Identifier: Apache-2.0
//! What changed while a phone was away. Since Ophio started, each commit
//! notes which events carried which task and run, so a phone coming back can
//! be told "the same as you have" (`Query::Resume`) and can be replayed each
//! record's first and latest change instead of every one.
//!
//! Kept in memory only. What it can't vouch for, anything before this start
//! or for a device whose access changed since, is sent whole.
use crate::{api::Caller, hub::CompanionHub, internal};
use protocol::{
    DeviceId, ProtocolError,
    auth::{Grants, Principal},
    fast_load::Resumed,
    model::Snapshot,
};
use std::collections::{HashMap, HashSet, VecDeque};
use store::{RecordChange, RecordId};

/// As many events as the journal keeps.
const KEPT: usize = 100_000;
/// Journal entries read at a time when a replay starts before Ophio did.
const PAGE: u64 = 128;

#[derive(Clone, Copy)]
enum Last {
    /// The latest event to carry the record, which holds what is stored.
    Told(u64),
    /// Stored since without an event that says so: every phone's copy may be
    /// out of date, whatever it applied.
    Untold,
}

pub(crate) struct Changes {
    /// The journal's head when this began.
    since: u64,
    last: HashMap<RecordId, Last>,
    /// Which record each event after `noted_after` carried, oldest first.
    noted: VecDeque<(u64, RecordId)>,
    noted_after: u64,
    /// Each paired device's access, as last committed.
    access: HashMap<DeviceId, Grants>,
    /// Devices whose access changed. What such a phone kept was chosen under
    /// other rules, even what it applied since: a connection carries on from
    /// where it was. So these are sent everything until Ophio restarts.
    regranted: HashSet<DeviceId>,
}

fn access(r: &store::Read<'_>) -> store::Result<HashMap<DeviceId, Grants>> {
    Ok(r.list::<crate::identity::Device>("device")?
        .into_iter()
        .filter(|d| d.record.revoked_at.is_none())
        .map(|d| (d.record.device_id, d.record.grants))
        .collect())
}

impl Changes {
    pub(crate) fn begin(r: &store::Read<'_>) -> store::Result<Self> {
        let head = r.head()?;
        Ok(Self {
            since: head,
            last: HashMap::new(),
            noted: VecDeque::new(),
            noted_after: head,
            access: access(r)?,
            regranted: HashSet::new(),
        })
    }
    pub(crate) fn note(&mut self, records: Vec<RecordChange>) {
        let from = self.noted.len();
        for change in records {
            (self.noted).extend(change.events.iter().map(|seq| (*seq, change.record)));
            let last = match change.events.last() {
                Some(seq) if change.told => Last::Told(*seq),
                _ => Last::Untold,
            };
            self.last.insert(change.record, last);
        }
        if self.noted.len() - from > 1 {
            let mut together = self.noted.split_off(from);
            together.make_contiguous().sort_unstable_by_key(|n| n.0);
            self.noted.append(&mut together);
        }
        while self.noted.len() > KEPT {
            if let Some((seq, _)) = self.noted.pop_front() {
                self.noted_after = seq;
            }
        }
    }
    /// After a commit that changed a device.
    pub(crate) fn note_access(&mut self, r: &store::Read<'_>) -> store::Result<()> {
        let now = access(r)?;
        for (device, before) in &self.access {
            if now.get(device) != Some(before) {
                self.regranted.insert(*device);
            }
        }
        self.access = now;
        Ok(())
    }
    /// When the devices' access couldn't be read: vouches for none of them.
    pub(crate) fn distrust(&mut self) {
        self.regranted.extend(self.access.keys());
    }
    fn same(&self, record: RecordId, seq: u64) -> bool {
        match self.last.get(&record) {
            None => true,
            Some(Last::Told(at)) => *at <= seq,
            Some(Last::Untold) => false,
        }
    }
    /// `snapshot` for a caller that applied everything up to `seq`, in this
    /// start of Ophio: without the tasks and runs it holds already, which are
    /// named instead. Read while the store is held, as `snapshot` was.
    pub(crate) fn resume(&self, caller: &Caller, seq: u64, snapshot: Snapshot) -> Resumed {
        let mut resumed = whole(snapshot);
        let Principal::Device { device_id } = caller.principal else {
            return resumed;
        };
        if seq < self.since
            || seq > resumed.snapshot.journal_head
            || !self.access.contains_key(&device_id)
            || self.regranted.contains(&device_id)
        {
            return resumed;
        }
        let Resumed {
            snapshot,
            same_tasks,
            same_runs,
        } = &mut resumed;
        snapshot.tasks.retain(|task| {
            let same = self.same(RecordId::Task(task.task_id), seq);
            if same {
                same_tasks.push(task.task_id);
            }
            !same
        });
        snapshot.runs.retain(|run| {
            let same = self.same(RecordId::Run(run.run_id), seq);
            if same {
                same_runs.push(run.run_id);
            }
            !same
        });
        resumed
    }
}

/// Everything, whatever the phone kept.
pub(crate) fn whole(snapshot: Snapshot) -> Resumed {
    Resumed {
        snapshot,
        same_tasks: Vec::new(),
        same_runs: Vec::new(),
    }
}

/// Finds the events between each record's first and latest.
#[derive(Default)]
struct Between {
    /// Each record's first event, and its latest once it has another.
    ends: HashMap<RecordId, (u64, Option<u64>)>,
    skipped: HashSet<u64>,
}
impl Between {
    fn next(&mut self, seq: u64, record: RecordId) {
        match self.ends.entry(record) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert((seq, None));
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if let Some(superseded) = entry.get_mut().1.replace(seq) {
                    self.skipped.insert(superseded);
                }
            }
        }
    }
}

impl CompanionHub {
    /// The events after `after`, up to `head`, that a brief replay leaves
    /// out: those carrying a task or run that carry neither its first nor
    /// its latest record in that range.
    pub(crate) async fn superseded(
        &self,
        after: u64,
        head: u64,
    ) -> Result<HashSet<u64>, ProtocolError> {
        let mut between = Between::default();
        // Nothing is replayed from before what the journal still holds.
        let oldest = self.read(|r| Ok(r.journal_page(after, 0)?.oldest_retained))?;
        if after < oldest.saturating_sub(1) {
            return Ok(between.skipped);
        }
        let mut at = after;
        loop {
            let noted_after = self.inner.changes.lock().map_err(internal)?.noted_after;
            if at >= noted_after.min(head) {
                break;
            }
            let through = at.saturating_add(PAGE).min(noted_after).min(head);
            for (seq, record) in self.read(|r| r.journal_records(at, through))? {
                between.next(seq, record);
            }
            at = through;
            // The store is everyone's; a long range isn't read in one hold.
            tokio::task::yield_now().await;
        }
        let changes = self.inner.changes.lock().map_err(internal)?;
        let from = changes.noted.partition_point(|(seq, _)| *seq <= at);
        for (seq, record) in changes.noted.range(from..) {
            if *seq > head {
                break;
            }
            between.next(*seq, *record);
        }
        Ok(between.skipped)
    }
}
