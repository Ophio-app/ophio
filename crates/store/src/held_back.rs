// SPDX-License-Identifier: Apache-2.0
//! Øphio 0.3 rejects an unknown agent when it opens an attention item at
//! startup or replays a journal entry to a phone. Two records can name a
//! new agent even if nobody chose it: an agent release notice and a change
//! to the catalog, which always lists all the agents this build knows.
//!
//! Store only the unsupported part in a field 0.3 ignores. It sees the
//! ordinary notice text and the agents it knows. This version puts the
//! detail back on read, including each agent's original position. As with
//! any unknown field, a rewrite by 0.3 drops it. Nothing changes on the
//! wire, in existing rows, or in tasks, projects and schedules that reflect
//! a person's choices. Going back after using those still needs a backup.
use crate::{Error, Result, safe_json};
use protocol::{Event, EventEnvelope, capability::HarnessKind, model::AttentionItem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const KEY: &str = "held_for_newer_versions";
// Stored first so unrelated reads need only compare a few bytes.
const PREFIX: &str = "{\"held_for_newer_versions\":";

fn older_reads(harness: HarnessKind) -> bool {
    match harness {
        HarnessKind::ClaudeCode
        | HarnessKind::Codex
        | HarnessKind::Hermes
        | HarnessKind::OpenClaw
        | HarnessKind::Pi => true,
        HarnessKind::Antigravity => false,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Detail {
    Catalog(Vec<(usize, Value)>),
    AgentUpdate(Value),
}

#[derive(Serialize)]
struct Stored<'a, T> {
    held_for_newer_versions: Detail,
    #[serde(flatten)]
    readable: &'a T,
}

fn with_detail<T: Serialize>(readable: &T, detail: Detail) -> Result<String> {
    safe_json(&Stored {
        held_for_newer_versions: detail,
        readable,
    })
}

fn held_update(item: &AttentionItem) -> bool {
    item.agent_update
        .as_ref()
        .is_some_and(|update| !older_reads(update.harness))
}

/// Return a projection only for automatic notices and catalog changes.
pub(crate) fn envelope(envelope: &EventEnvelope) -> Result<Option<String>> {
    let (event, detail) = match &envelope.event {
        Event::HarnessesChanged { harnesses } if harnesses.iter().any(|h| !older_reads(h.kind)) => {
            let mut readable = Vec::with_capacity(harnesses.len());
            let mut held = Vec::new();
            for (at, harness) in harnesses.iter().enumerate() {
                if older_reads(harness.kind) {
                    readable.push(harness.clone());
                } else {
                    held.push((at, serde_json::to_value(harness)?));
                }
            }
            (
                Event::HarnessesChanged {
                    harnesses: readable,
                },
                Detail::Catalog(held),
            )
        }
        Event::AttentionUpserted { item } if held_update(item) => {
            let mut item = item.clone();
            let detail = Detail::AgentUpdate(serde_json::to_value(item.agent_update.take())?);
            (Event::AttentionUpserted { item }, detail)
        }
        _ => return Ok(None),
    };
    let stored = EventEnvelope {
        seq: envelope.seq,
        at: envelope.at,
        source: envelope.source.clone(),
        provenance: envelope.provenance,
        event,
    };
    with_detail(&stored, detail).map(Some)
}

pub(crate) fn attention(json: String) -> Result<String> {
    if !json.contains("\"agent_update\":") {
        return Ok(json);
    }
    let Ok(mut item) = serde_json::from_str::<AttentionItem>(&json) else {
        return Ok(json);
    };
    // Preserve any other value that merely resembles an item, including
    // fields our model does not recognize.
    if !held_update(&item) || safe_json(&item)? != json {
        return Ok(json);
    }
    let detail = Detail::AgentUpdate(serde_json::to_value(item.agent_update.take())?);
    with_detail(&item, detail)
}

fn misplaced() -> Error {
    Error::Json(serde::de::Error::custom(
        "held-back detail does not fit its record",
    ))
}

/// Only the two known fields can be restored. No paths or arbitrary keys
/// from stored data are ever applied to a record.
pub(crate) fn restore(json: &str) -> Result<Option<Value>> {
    if !json.starts_with(PREFIX) {
        return Ok(None);
    }
    let mut record: Value = serde_json::from_str(json)?;
    let event = record.get("seq").is_some() && record.get("event").is_some();
    if !event && record.get("attention_id").is_none() {
        return Ok(None);
    }
    let detail = record
        .as_object_mut()
        .and_then(|v| v.remove(KEY))
        .ok_or_else(misplaced)?;
    match Detail::deserialize(detail)? {
        Detail::Catalog(parts) if event && record["event"]["type"] == "harnesses_changed" => {
            let list = record
                .pointer_mut("/event/harnesses")
                .and_then(Value::as_array_mut)
                .ok_or_else(misplaced)?;
            let mut next = 0;
            for (at, harness) in parts {
                if at < next || at > list.len() {
                    return Err(misplaced());
                }
                list.insert(at, harness);
                next = at + 1;
            }
        }
        Detail::AgentUpdate(update) => {
            let item = if event && record["event"]["type"] == "attention_upserted" {
                record.pointer_mut("/event/item").ok_or_else(misplaced)?
            } else if !event {
                &mut record
            } else {
                return Err(misplaced());
            };
            if item.get("attention_id").is_none() || item.get("agent_update").is_some() {
                return Err(misplaced());
            }
            item["agent_update"] = update;
        }
        _ => return Err(misplaced()),
    }
    Ok(Some(record))
}

#[cfg(test)]
#[path = "held_back_tests.rs"]
mod tests;
