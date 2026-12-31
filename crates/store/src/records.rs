// SPDX-License-Identifier: Apache-2.0
//! Which tasks and runs a commit changed, and which journal events carry
//! them, so that a phone coming back can be told of the last change to each
//! instead of every one.
use crate::{Read, Result, decode};
use protocol::{Event, EventEnvelope, RunId, TaskId};
use rusqlite::params;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordId {
    Task(TaskId),
    Run(RunId),
}
impl RecordId {
    pub(crate) fn of(kind: &str, id: &str) -> Option<Self> {
        match kind {
            "task" => id.parse().ok().map(Self::Task),
            "run" => id.parse().ok().map(Self::Run),
            _ => None,
        }
    }
    /// The record `event` carries whole.
    pub fn told_by(event: &Event) -> Option<Self> {
        match event {
            Event::TaskUpserted { task } => Some(Self::Task(task.task_id)),
            Event::RunUpserted { run } => Some(Self::Run(run.run_id)),
            _ => None,
        }
    }
    fn kind(self) -> &'static str {
        match self {
            Self::Task(_) => "task",
            Self::Run(_) => "run",
        }
    }
    fn id(self) -> String {
        match self {
            Self::Task(id) => id.to_string(),
            Self::Run(id) => id.to_string(),
        }
    }
}

/// What one commit did to a task or run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordChange {
    pub record: RecordId,
    /// The events of this commit that carry it, in order.
    pub events: Vec<u64>,
    /// Whether the last of those events carries exactly what is stored. A
    /// record stored without telling subscribers differs from what a phone
    /// that applied every event holds.
    pub told: bool,
}

#[derive(Debug)]
pub(crate) enum Touch {
    Stored(RecordId, String),
    Deleted(RecordId),
    Told(RecordId, u64, String),
}

/// Whether the journal entry `envelope` carries exactly the record `json`,
/// which is the last thing in it.
fn carries(envelope: &str, record: RecordId, json: &str) -> bool {
    envelope
        .strip_suffix("}}")
        .and_then(|rest| rest.strip_suffix(json))
        .is_some_and(|rest| rest.ends_with(&format!("_upserted\",\"{}\":", record.kind())))
}

pub(crate) fn changes(read: &Read<'_>, touched: Vec<Touch>) -> Result<Vec<RecordChange>> {
    #[derive(Default)]
    struct Last {
        stored: Option<String>,
        deleted: bool,
        told: Option<String>,
        events: Vec<u64>,
    }
    let mut order = Vec::new();
    let mut last: HashMap<RecordId, Last> = HashMap::new();
    for touch in touched {
        let (Touch::Stored(record, _) | Touch::Deleted(record) | Touch::Told(record, ..)) = &touch;
        let entry = last.entry(*record).or_insert_with(|| {
            order.push(*record);
            Last::default()
        });
        match touch {
            Touch::Stored(_, json) => {
                entry.stored = Some(json);
                entry.deleted = false;
            }
            Touch::Deleted(_) => {
                entry.stored = None;
                entry.deleted = true;
            }
            Touch::Told(_, seq, envelope) => {
                entry.told = Some(envelope);
                entry.events.push(seq);
            }
        }
    }
    order
        .into_iter()
        .filter_map(|record| last.remove(&record).map(|last| (record, last)))
        .map(|(record, last)| {
            let stored = match (last.stored, last.deleted) {
                (None, false) => read.text(record.kind(), record.id())?,
                (stored, _) => stored,
            };
            let told = matches!((&last.told, &stored), (Some(envelope), Some(json)) if carries(envelope, record, json));
            Ok(RecordChange {
                record,
                events: last.events,
                told,
            })
        })
        .collect()
}

impl Read<'_> {
    /// The events after `after`, up to `through`, that carry a task or run.
    /// Reads each entry whole, so callers page through long ranges.
    pub fn journal_records(&self, after: u64, through: u64) -> Result<Vec<(u64, RecordId)>> {
        let mut statement = self.connection.prepare_cached(
            "SELECT seq, json_extract(json,'$.event.type'), \
             COALESCE(json_extract(json,'$.event.run.run_id'), json_extract(json,'$.event.task.task_id')) \
             FROM journal WHERE seq > ?1 AND seq <= ?2 ORDER BY seq",
        )?;
        let mut rows = statement.query(params![after as i64, through as i64])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let kind = match row.get_ref(1)?.as_str() {
                Ok("task_upserted") => "task",
                Ok("run_upserted") => "run",
                _ => continue,
            };
            let id: String = row.get(2)?;
            if let Some(record) = RecordId::of(kind, &id) {
                found.push((row.get::<_, i64>(0)? as u64, record));
            }
        }
        Ok(found)
    }
    /// At most `limit` events after `after`, up to `through`, without those in
    /// `skip`, which are not read. Also returns the last sequence looked at:
    /// `through` once nothing is left before it.
    pub fn journal_without(
        &self,
        after: u64,
        through: u64,
        limit: usize,
        skip: &HashSet<u64>,
    ) -> Result<(Vec<EventEnvelope>, u64)> {
        // Reading only the sequence leaves a long entry's pages alone.
        let mut sequences = self
            .connection
            .prepare_cached("SELECT seq FROM journal WHERE seq > ?1 AND seq <= ?2 ORDER BY seq")?;
        let mut entry = self
            .connection
            .prepare_cached("SELECT json FROM journal WHERE seq = ?1")?;
        let mut rows = sequences.query(params![after as i64, through as i64])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            if skip.contains(&(seq as u64)) {
                continue;
            }
            let json: String = entry.query_row([seq], |r| r.get(0))?;
            events.push(decode(&json)?);
            if events.len() >= limit {
                return Ok((events, seq as u64));
            }
        }
        Ok((events, through))
    }
}

#[cfg(test)]
mod tests {
    use crate::{Error, Retention, Store};
    use protocol::time::Timestamp;

    #[test]
    fn a_record_is_written_only_when_its_stored_text_would_differ() {
        let path = std::env::temp_dir()
            .join(format!("store-test-{}", uuid::Uuid::now_v7()))
            .join("db");
        let mut db = Store::open(path, Retention::default()).unwrap();
        let mut put = |value: serde_json::Value| {
            db.write(Timestamp(0), |tx| tx.put_changed("thing", "a", &value))
                .unwrap()
                .value
        };
        assert!(put(serde_json::json!({"n": 1})));
        assert!(!put(serde_json::json!({"n": 1})));
        assert!(put(serde_json::json!({"n": 2})));
        db.read(|r| {
            assert_eq!(
                r.get::<serde_json::Value>("thing", "a")?,
                Some(serde_json::json!({"n": 2}))
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn what_a_failed_attempt_undid_is_not_reported_as_changed() {
        let path = std::env::temp_dir()
            .join(format!("store-test-{}", uuid::Uuid::now_v7()))
            .join("db");
        let mut db = Store::open(path, Retention::default()).unwrap();
        let [kept, undone] = [(); 2].map(|()| protocol::TaskId::new());
        let commit = db
            .write(Timestamp(0), |tx| {
                tx.put("task", kept, &serde_json::json!({}))?;
                let failed: crate::Result<()> = tx.attempt(|tx| {
                    tx.put("task", undone, &serde_json::json!({}))?;
                    Err(Error::IntegerExhausted)
                });
                assert!(failed.is_err());
                Ok(())
            })
            .unwrap();
        let changed: Vec<_> = commit.records.iter().map(|c| c.record).collect();
        assert_eq!(changed, [super::RecordId::Task(kept)]);
        assert!(!commit.records[0].told);
    }
}
