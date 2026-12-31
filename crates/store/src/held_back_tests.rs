// SPDX-License-Identifier: Apache-2.0
use super::*;
use crate::{Retention, Store};
use protocol::{
    AttentionId, BootEpoch, TaskId,
    agent_updates::{AgentUpdateNotice, AgentUpdateNoticeKind},
    capability::{
        AccountReadiness, Availability, HarnessCapabilities, HarnessInfo, IntegrationLevel,
        ModelIdentity, ModelOption,
    },
    event::EventSource,
    model::{AttentionKind, Provenance},
    time::Timestamp,
};
use rusqlite::params;

/// Just enough of Øphio 0.3's records to fail where it fails: its list of
/// agents has no Antigravity, and like it these ignore fields they don't
/// know. Every other part these leave out is unchanged since 0.3.
mod legacy {
    use protocol::{
        AttentionId, TaskId, agent_updates::AgentUpdateNoticeKind, model::AttentionKind,
        time::Timestamp,
    };
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum HarnessKind {
        ClaudeCode,
        Codex,
        Hermes,
        OpenClaw,
        Pi,
    }
    #[derive(Debug, Deserialize)]
    pub struct Notice {
        pub harness: HarnessKind,
        pub kind: AgentUpdateNoticeKind,
        pub version: Option<String>,
        pub models: Vec<String>,
    }
    #[derive(Debug, Deserialize)]
    pub struct Attention {
        pub attention_id: AttentionId,
        pub kind: AttentionKind,
        pub title: String,
        pub body: Option<String>,
        pub task_id: Option<TaskId>,
        pub created_at: Timestamp,
        pub resolved_at: Option<Timestamp>,
        pub priority: u8,
        #[serde(default)]
        pub agent_update: Option<Notice>,
    }
    #[derive(Debug, Deserialize)]
    pub struct Harness {
        pub kind: HarnessKind,
        pub display_name: String,
    }
    #[derive(Debug, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum Source {
        Harness {
            harness: HarnessKind,
        },
        #[serde(other)]
        Other,
    }
    #[derive(Debug, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum Event {
        HarnessesChanged {
            harnesses: Vec<Harness>,
        },
        AttentionUpserted {
            item: Attention,
        },
        #[serde(other)]
        Other,
    }
    #[derive(Debug, Deserialize)]
    pub struct Envelope {
        pub seq: u64,
        pub source: Source,
        pub event: Event,
    }
}

/// Every agent this version knows; adding one fails to compile here, so
/// whether 0.3 reads it gets decided.
fn every_harness() -> [HarnessKind; 6] {
    use HarnessKind::*;
    let every = [ClaudeCode, Codex, Antigravity, Hermes, OpenClaw, Pi];
    for kind in every {
        match kind {
            ClaudeCode | Codex | Antigravity | Hermes | OpenClaw | Pi => {}
        }
    }
    every
}

fn harness(kind: HarnessKind, name: &str) -> HarnessInfo {
    let model = format!("{name}-model");
    HarnessInfo {
        kind,
        display_name: name.into(),
        native_version: Some("1.2.3".into()),
        integration: IntegrationLevel::Managed,
        installed: if kind == HarnessKind::Antigravity {
            Availability::Unsupported {
                reason: "Install it on the computer".into(),
            }
        } else {
            Availability::Available
        },
        account: AccountReadiness::SignedOut {
            remedy: "Sign in on the computer".into(),
        },
        models: vec![ModelOption {
            id: model.clone(),
            label: name.into(),
            suggested_for_computer_use: false,
            input_modalities: Vec::new(),
            is_default: true,
            details: None,
        }],
        model_identities: [(
            model.clone(),
            ModelIdentity {
                key: model,
                maker_tool: Some(kind),
                hidden_by_default: false,
                show_route: None,
            },
        )]
        .into(),
        helper_support: None,
        efforts: vec!["high".into()],
        capabilities: HarnessCapabilities {
            start_run: Availability::Available,
            steer_running: Availability::Available,
            interrupt: Availability::Available,
            native_approvals: Availability::Available,
            resume_session: Availability::Available,
            child_agents: Availability::Available,
            computer_use_delegation: Availability::Available,
            model_selection: Availability::Available,
            effort_selection: Availability::Available,
            cancel_queued_message: None,
        },
        modes: vec![],
        catalog: None,
        usage_limit: None,
    }
}

/// As the companion raises an agent's release news.
fn notice(kind: HarnessKind, task_id: Option<TaskId>) -> AttentionItem {
    AttentionItem {
        child_id: None,
        attention_id: AttentionId::new(),
        kind: AttentionKind::Completed,
        title: format!("{} 1.5.0 is out on this computer", kind.display_name()),
        body: Some("It brings two new models.".into()),
        task_id,
        run_id: None,
        approval_id: None,
        created_at: Timestamp(1_700_000_000_000),
        resolved_at: None,
        priority: 1,
        topic: None,
        quiet: false,
        report_id: None,
        account_id: None,
        alert: None,
        alert_handled_at: None,
        new_version: None,
        agent_update: Some(AgentUpdateNotice {
            harness: kind,
            kind: AgentUpdateNoticeKind::NewModelsAvailable,
            version: Some("1.5.0".into()),
            models: vec!["model-a".into(), "model-b".into()],
        }),
        schedule_digest: false,
        schedule_digest_deferred: false,
    }
}

fn catalog() -> Vec<HarnessInfo> {
    vec![
        harness(HarnessKind::ClaudeCode, "Claude Code"),
        harness(HarnessKind::Codex, "Codex"),
        harness(HarnessKind::Antigravity, "Antigravity"),
        harness(HarnessKind::Pi, "Pi"),
    ]
}

/// An agent as it is written, whichever version's type names it.
fn wire(kind: impl Serialize) -> Value {
    serde_json::to_value(kind).unwrap()
}

fn raw_documents(db: &Store, kind: &str) -> Vec<(String, String)> {
    db.connection
        .prepare("SELECT id,json FROM documents WHERE kind=?1 ORDER BY id")
        .unwrap()
        .query_map([kind], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn raw_journal(db: &Store) -> Vec<String> {
    db.connection
        .prepare("SELECT json FROM journal ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The stored record as an older version sees it: without the held key.
fn without_held(json: &str) -> String {
    let mut value: Value = serde_json::from_str(json).unwrap();
    value.as_object_mut().unwrap().remove(KEY);
    value.to_string()
}

#[test]
fn the_prefix_is_the_key_and_0_3_reads_every_agent_but_antigravity() {
    assert_eq!(PREFIX, format!("{{\"{KEY}\":"));
    for kind in every_harness() {
        let legacy =
            serde_json::from_value::<legacy::HarnessKind>(serde_json::to_value(kind).unwrap());
        assert_eq!(older_reads(kind), legacy.is_ok(), "{kind:?}");
    }
}

#[test]
fn automatic_records_read_back_whole_and_0_3_reads_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut db = Store::open(&path, Retention::default()).unwrap();
    let task = TaskId::new();
    let antigravity = notice(HarnessKind::Antigravity, None);
    // Not raised today, but an item with a task must keep its index.
    let antigravity_task = notice(HarnessKind::Antigravity, Some(task));
    let codex = notice(HarnessKind::Codex, None);
    let mut items = vec![antigravity.clone(), antigravity_task.clone(), codex.clone()];
    items.sort_by_key(|item| item.attention_id.to_string());
    let published = vec![
        Event::AttentionUpserted {
            item: antigravity.clone(),
        },
        Event::HarnessesChanged {
            harnesses: catalog(),
        },
        Event::BootEpochChanged {
            boot_epoch: BootEpoch::new(),
        },
        Event::AttentionUpserted {
            item: codex.clone(),
        },
        Event::HarnessesChanged {
            harnesses: vec![harness(HarnessKind::Codex, "Codex")],
        },
        Event::AttentionUpserted {
            item: antigravity_task.clone(),
        },
    ];
    let commit = db
        .write(Timestamp(5), |tx| {
            for item in &items {
                tx.put("attention", item.attention_id, item)?;
            }
            for event in &published {
                tx.emit(event.clone())?;
            }
            tx.emit_from(
                Event::HarnessesChanged {
                    harnesses: catalog(),
                },
                EventSource::Harness {
                    harness: HarnessKind::Codex,
                },
                Provenance::Observed,
            )
        })
        .unwrap();
    // What is published, and so what phones receive, is unchanged.
    let mut expected = published.clone();
    expected.push(Event::HarnessesChanged {
        harnesses: catalog(),
    });
    assert_eq!(
        commit
            .events
            .iter()
            .map(|e| e.event.clone())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        commit.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=7).collect::<Vec<_>>()
    );
    let in_memory = commit.events;
    let read_back = |db: &mut Store| {
        db.read(|r| {
            assert_eq!(r.journal(0)?.events, in_memory);
            for (after, limit) in [(0, 2), (2, 3), (5, 10), (6, 1)] {
                let page = r.journal_page(after, limit)?.events;
                let end = (after as usize + limit).min(in_memory.len());
                assert_eq!(page, in_memory[after as usize..end]);
            }
            assert_eq!(r.list::<AttentionItem>("attention")?, items);
            for item in &items {
                assert_eq!(
                    r.require::<AttentionItem>("attention", item.attention_id)?,
                    *item
                );
                let loose: Value = r.require("attention", item.attention_id)?;
                assert_eq!(loose, serde_json::to_value(item).unwrap());
            }
            assert_eq!(
                r.entries::<AttentionItem>("attention")?,
                items
                    .iter()
                    .map(|item| (item.attention_id.to_string(), item.clone()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                r.task_attention::<AttentionItem>(task)?,
                vec![antigravity_task.clone()]
            );
            Ok(())
        })
        .unwrap()
    };
    read_back(&mut db);
    drop(db);
    let mut db = Store::open(&path, Retention::default()).unwrap();
    read_back(&mut db);

    // The stored projection: records naming Antigravity hold it back, and
    // 0.3 reads the rest in its place; everything else is stored as before.
    for (id, json) in raw_documents(&db, "attention") {
        let item = items
            .iter()
            .find(|item| item.attention_id.to_string() == id)
            .unwrap();
        let old: legacy::Attention = serde_json::from_str(&json).unwrap();
        assert_eq!(old.attention_id, item.attention_id);
        assert_eq!((old.kind, &old.title), (item.kind, &item.title));
        assert_eq!((&old.body, old.task_id), (&item.body, item.task_id));
        assert_eq!(
            (old.created_at, old.resolved_at),
            (item.created_at, item.resolved_at)
        );
        assert_eq!(old.priority, item.priority);
        let seen: AttentionItem = serde_json::from_str(&json).unwrap();
        if item.agent_update.as_ref().unwrap().harness == HarnessKind::Antigravity {
            assert!(json.starts_with(PREFIX), "{json}");
            assert!(old.agent_update.is_none());
            assert_eq!(
                seen,
                AttentionItem {
                    agent_update: None,
                    ..item.clone()
                }
            );
            assert!(!without_held(&json).contains("antigravity"), "{json}");
        } else {
            assert_eq!(json, safe_json(item).unwrap());
            let update = old.agent_update.unwrap();
            assert_eq!(update.harness, legacy::HarnessKind::Codex);
            assert_eq!(update.kind, AgentUpdateNoticeKind::NewModelsAvailable);
            assert_eq!(update.version.as_deref(), Some("1.5.0"));
            assert_eq!(update.models, ["model-a", "model-b"]);
        }
    }
    let journal = raw_journal(&db);
    assert_eq!(journal.len(), in_memory.len());
    for (json, envelope) in journal.iter().zip(&in_memory) {
        let old: legacy::Envelope = serde_json::from_str(json).unwrap();
        assert_eq!(old.seq, envelope.seq);
        let seen: EventEnvelope = serde_json::from_str(json).unwrap();
        match (&envelope.event, old.event) {
            (
                Event::HarnessesChanged { harnesses },
                legacy::Event::HarnessesChanged { harnesses: old },
            ) => {
                let readable: Vec<_> = harnesses
                    .iter()
                    .filter(|h| h.kind != HarnessKind::Antigravity)
                    .cloned()
                    .collect();
                assert_eq!(
                    old.iter()
                        .map(|h| (wire(h.kind), h.display_name.as_str()))
                        .collect::<Vec<_>>(),
                    readable
                        .iter()
                        .map(|h| (wire(h.kind), h.display_name.as_str()))
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    seen.event,
                    Event::HarnessesChanged {
                        harnesses: readable.clone()
                    }
                );
                assert_eq!(json.starts_with(PREFIX), readable.len() < harnesses.len());
            }
            (Event::AttentionUpserted { item }, legacy::Event::AttentionUpserted { item: old }) => {
                assert_eq!(old.attention_id, item.attention_id);
                let antigravity =
                    item.agent_update.as_ref().unwrap().harness == HarnessKind::Antigravity;
                assert_eq!(old.agent_update.is_none(), antigravity);
                assert_eq!(json.starts_with(PREFIX), antigravity);
                if antigravity {
                    assert_eq!(
                        seen.event,
                        Event::AttentionUpserted {
                            item: AttentionItem {
                                agent_update: None,
                                ..item.clone()
                            }
                        }
                    );
                }
            }
            (Event::BootEpochChanged { .. }, legacy::Event::Other) => {}
            (event, old) => panic!("{event:?} was read by 0.3 as {old:?}"),
        }
        assert_eq!((seen.seq, seen.at), (envelope.seq, envelope.at));
        assert_eq!(seen.source, envelope.source);
        match (old.source, &envelope.source) {
            (legacy::Source::Harness { harness }, EventSource::Harness { harness: kind }) => {
                assert_eq!(wire(harness), wire(kind));
            }
            (legacy::Source::Other, EventSource::Companion) => {}
            (old, source) => panic!("{source:?} was read by 0.3 as {old:?}"),
        }
        if !json.starts_with(PREFIX) {
            assert_eq!(*json, safe_json(envelope).unwrap());
        } else {
            assert!(!without_held(json).contains("antigravity"), "{json}");
        }
    }
}

#[test]
fn records_written_before_this_change_read_as_they_are_and_stay_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let item = notice(HarnessKind::Antigravity, None);
    let envelope = EventEnvelope {
        seq: 1,
        at: Timestamp(3),
        source: EventSource::Companion,
        provenance: Provenance::Observed,
        event: Event::HarnessesChanged {
            harnesses: catalog(),
        },
    };
    let (document, entry) = (safe_json(&item).unwrap(), safe_json(&envelope).unwrap());
    let db = Store::open(&path, Retention::default()).unwrap();
    db.connection
        .execute(
            "INSERT INTO documents(kind,id,json) VALUES('attention',?1,?2)",
            params![item.attention_id.to_string(), document],
        )
        .unwrap();
    db.connection
        .execute("INSERT INTO journal(at,json) VALUES(3,?1)", [&entry])
        .unwrap();
    drop(db);
    let mut db = Store::open(&path, Retention::default()).unwrap();
    db.read(|r| {
        assert_eq!(
            r.require::<AttentionItem>("attention", item.attention_id)?,
            item
        );
        assert_eq!(r.journal(0)?.events, vec![envelope.clone()]);
        Ok(())
    })
    .unwrap();
    // Not migrated: the rows are the bytes they were.
    assert_eq!(
        raw_documents(&db, "attention"),
        vec![(item.attention_id.to_string(), document.clone())]
    );
    assert_eq!(raw_journal(&db), vec![entry.clone()]);
    // The simulation fails on them where 0.3 does.
    let error = serde_json::from_str::<legacy::Attention>(&document).unwrap_err();
    assert!(error.to_string().contains("unknown variant"), "{error}");
    let error = serde_json::from_str::<legacy::Envelope>(&entry).unwrap_err();
    assert!(error.to_string().contains("unknown variant"), "{error}");
}

#[test]
fn an_item_an_older_version_rewrote_reads_as_a_plain_notice() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path().join("db"), Retention::default()).unwrap();
    let item = notice(HarnessKind::Antigravity, None);
    db.write(Timestamp(0), |tx| {
        tx.put("attention", item.attention_id, &item)
    })
    .unwrap();
    // 0.3 drops the fields it does not know when it writes an item back.
    let (_, json) = raw_documents(&db, "attention").remove(0);
    let mut rewritten: AttentionItem = serde_json::from_str(&json).unwrap();
    rewritten.alert_handled_at = Some(Timestamp(9));
    db.connection
        .execute(
            "UPDATE documents SET json=?1 WHERE kind='attention'",
            [serde_json::to_string(&rewritten).unwrap()],
        )
        .unwrap();
    let read: AttentionItem = db
        .read(|r| r.require("attention", item.attention_id))
        .unwrap();
    assert_eq!(
        read,
        AttentionItem {
            agent_update: None,
            alert_handled_at: Some(Timestamp(9)),
            ..item
        }
    );
}

#[test]
fn only_an_exact_attention_item_is_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path().join("db"), Retention::default()).unwrap();
    let item = notice(HarnessKind::Antigravity, None);
    let mut extra = serde_json::to_value(&item).unwrap();
    extra["from_somewhere_else"] = serde_json::json!(true);
    db.write(Timestamp(0), |tx| {
        tx.put("attention", "extra", &extra)?;
        tx.put("other", item.attention_id, &item)
    })
    .unwrap();
    assert_eq!(
        raw_documents(&db, "attention"),
        vec![("extra".to_owned(), safe_json(&extra).unwrap())]
    );
    assert_eq!(
        raw_documents(&db, "other"),
        vec![(item.attention_id.to_string(), safe_json(&item).unwrap())]
    );
}

#[test]
fn held_pieces_go_back_in_their_places() {
    let antigravity = |n: &str| harness(HarnessKind::Antigravity, n);
    for harnesses in [
        vec![
            antigravity("first"),
            harness(HarnessKind::ClaudeCode, "Claude Code"),
            antigravity("middle"),
            harness(HarnessKind::Codex, "Codex"),
            antigravity("last"),
        ],
        vec![antigravity("only")],
        catalog(),
    ] {
        let envelope = EventEnvelope {
            seq: 4,
            at: Timestamp(1),
            source: EventSource::Companion,
            provenance: Provenance::Observed,
            event: Event::HarnessesChanged { harnesses },
        };
        let stored = super::envelope(&envelope).unwrap().unwrap();
        assert!(stored.starts_with(PREFIX));
        let restored: EventEnvelope =
            serde_json::from_value(restore(&stored).unwrap().unwrap()).unwrap();
        assert_eq!(restored, envelope);
        serde_json::from_str::<legacy::Envelope>(&stored).unwrap();
    }
    // Nothing to hold back: stored as usual, and read without restoring.
    let envelope = EventEnvelope {
        seq: 4,
        at: Timestamp(1),
        source: EventSource::Companion,
        provenance: Provenance::Observed,
        event: Event::HarnessesChanged {
            harnesses: vec![harness(HarnessKind::Hermes, "Hermes")],
        },
    };
    assert!(super::envelope(&envelope).unwrap().is_none());
    assert!(restore(&safe_json(&envelope).unwrap()).unwrap().is_none());
}

#[test]
fn an_unrelated_document_keeps_a_field_with_the_same_name() {
    let json = format!(r#"{PREFIX}"ordinary text","other":123}}"#);
    let read: Value = crate::decode(&json).unwrap();
    assert_eq!(read, serde_json::from_str::<Value>(&json).unwrap());
}

#[test]
fn held_pieces_that_do_not_fit_are_an_invalid_record() {
    for held in [
        r#"{"catalog":[[3,{}]]}"#,
        r#"{"catalog":[[0,{}],[0,{}]]}"#,
        r#"{"agent_update":{}}"#,
        r#"{"other":[]}"#,
    ] {
        let json = format!(
            r#"{PREFIX}{held},"seq":5,"event":{{"type":"harnesses_changed","harnesses":[1,2]}}}}"#
        );
        assert!(
            matches!(restore(&json), Err(Error::Json(_))),
            "{json} was accepted"
        );
    }
}
