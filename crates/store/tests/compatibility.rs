// SPDX-License-Identifier: Apache-2.0
//! Compatibility fixtures from before device grants carried an expected revision.
//!
//! Refresh at a release point (keep older fixture directories):
//! 1. `git worktree add --detach /tmp/companion-release-fixtures <release>`.
//! 2. In that TEMPORARY checkout, add a protocol example which exports
//!    `schemars::schema_for!(protocol::Command)` and the document types changed
//!    since the preceding device release (`git diff <old> <release> -- crates/protocol`).
//!    Enumerate every Command schema `oneOf` branch and construct a synthetic
//!    instance: fixed UUIDs/timestamps, dummy strings, no real installation data.
//! 3. Add a temporary store example: deserialize those instances with the RELEASE
//!    Command type, wrap each in that release's StoredCommand (accepted, pending),
//!    and serialize with serde_json::to_string_pretty. Serialize changed document
//!    types and the journal events which embed them the same way. Run the examples
//!    with an isolated CARGO_TARGET_DIR. Never hand-edit an old wire shape to make
//!    it resemble today's serializer. Existing fixtures can seed unchanged variants.
//! 4. Commit only the generated synthetic JSON under a descriptive fixture directory; add the
//!    release's exact variant count and document/event types to the test below.
//!    Remove the temporary checkout. Never regenerate historical fixtures using
//!    current types: the old serializer is the compatibility oracle.
//!
//! The newer SetDeviceGrants.expected field must be optional for old commands;
//! Approval.delivery defaults to None (also embedded in ApprovalUpserted journal
//! entries). ChangeDeviceGrants, ErrorCode::{DeviceGrantsChanged, LastManager},
//! and ApprovalDelivery are new variants/types, so cannot invalidate old data.
//! Grants::apply_delta changes behavior only, not the stored Grants shape.
use protocol::{Command, Event, EventEnvelope, model::Approval};
use std::{collections::BTreeSet, path::Path};
use store::StoredCommand;

#[test]
fn pre_grant_revision_commands_documents_and_journal_still_decode() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pre-grant-revisions");
    let mut variants = BTreeSet::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if !name.starts_with("command-") {
            continue;
        }
        let json = std::fs::read_to_string(&path).unwrap();
        let command: StoredCommand =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let variant = value["envelope"]["body"]["command"].as_str().unwrap();
        assert_eq!(name, format!("command-{variant}.json"));
        assert!(variants.insert(variant.to_owned()));
        assert_eq!(command.envelope.command_id, command.receipt.command_id);
        if let Command::SetDeviceGrants { expected, .. } = command.envelope.body {
            assert!(expected.is_none());
            assert!(value["envelope"]["body"].get("expected").is_none());
        }
    }
    // Of the original 62 variants, two have since been retired. A stored one
    // no longer decodes and is quarantined like any unreadable command.
    assert_eq!(
        variants.len(),
        60,
        "every historical Command variant still accepted is covered"
    );
    let approval: Approval =
        serde_json::from_str(include_str!("fixtures/pre-grant-revisions/approval.json")).unwrap();
    assert!(approval.delivery.is_none());
    let event: EventEnvelope = serde_json::from_str(include_str!(
        "fixtures/pre-grant-revisions/journal-approval.json"
    ))
    .unwrap();
    let Event::ApprovalUpserted {
        approval: journal_approval,
    } = event.event
    else {
        panic!("approval event")
    };
    assert_eq!(approval, journal_approval);
}

/// Synthetic current-protocol fixtures, not replacements for release history.
#[test]
fn checks_v1_stored_commands_cover_every_command_and_person_edit() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/checks-v1");
    let dir = tempfile::tempdir().unwrap();
    let mut db =
        store::Store::open(dir.path().join("db.sqlite"), store::Retention::default()).unwrap();
    let mut commands = BTreeSet::new();
    let mut edits = BTreeSet::new();
    let mut count = 0;
    for entry in std::fs::read_dir(fixtures).unwrap() {
        let path = entry.unwrap().path();
        let json = std::fs::read_to_string(&path).unwrap();
        let stored: StoredCommand = serde_json::from_str(&json)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let command = value["envelope"]["body"]["command"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(matches!(
            stored.envelope.body,
            Command::ChecksSave { .. }
                | Command::ChecksAsk { .. }
                | Command::ChecksApplyDraft { .. }
                | Command::ChecksDiscardDraft { .. }
                | Command::ChecksRunNow { .. }
                | Command::ChecksStopJob { .. }
        ));
        if let Command::ChecksSave { ref edit, .. } = stored.envelope.body {
            let edit_value = serde_json::to_value(edit).unwrap();
            edits.insert(edit_value["kind"].as_str().unwrap().to_owned());
        }
        commands.insert(command);
        assert_eq!(stored.envelope.command_id, stored.receipt.command_id);
        db.write(protocol::time::Timestamp(1_700_000_000_000), |tx| {
            tx.command(&stored)
        })
        .unwrap();
        let decoded = db
            .read(|read| read.command(stored.envelope.command_id))
            .unwrap()
            .unwrap();
        assert_eq!(decoded.envelope, stored.envelope);
        count += 1;
    }
    assert_eq!(
        commands,
        BTreeSet::from([
            "checks_save".to_owned(),
            "checks_ask".to_owned(),
            "checks_apply_draft".to_owned(),
            "checks_discard_draft".to_owned(),
            "checks_run_now".to_owned(),
            "checks_stop_job".to_owned(),
        ])
    );
    assert_eq!(
        edits,
        BTreeSet::from([
            "set_enabled".to_owned(),
            "delete".to_owned(),
            "save".to_owned(),
            "undo".to_owned(),
            "keep_inputs".to_owned(),
        ])
    );
    assert_eq!(count, 10);
}

#[test]
fn quarantine_is_atomic_and_reserves_the_original_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("companion.sqlite");
    let mut db = store::Store::open(&path, store::Retention::default()).unwrap();
    let old: StoredCommand = serde_json::from_str(include_str!(
        "fixtures/pre-grant-revisions/command-set_device_grants.json"
    ))
    .unwrap();
    let id = old.envelope.command_id;
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO commands(id,json) VALUES(?1,'{broken')",
            [id.to_string()],
        )
        .unwrap();
    let failed: store::Result<store::Commit<()>> = db.write(protocol::time::Timestamp(0), |tx| {
        tx.quarantine_command(&id.to_string())?;
        Err(store::Error::IntegerExhausted)
    });
    assert!(failed.is_err());
    db.read(|r| {
        assert!(!r.command_quarantined(id)?);
        assert!(matches!(
            r.commands()?.as_slice(),
            [store::CommandRead::Unreadable { .. }]
        ));
        assert!(r.journal(0)?.events.is_empty());
        Ok(())
    })
    .unwrap();
    db.write(protocol::time::Timestamp(0), |tx| {
        tx.quarantine_command(&id.to_string())
    })
    .unwrap();
    assert!(
        matches!(db.write(protocol::time::Timestamp(0), |tx| tx.command(&old)), Err(store::Error::Rule(e)) if e.code == protocol::ErrorCode::OutcomeUnknown)
    );
    db.read(|r| {
        assert!(r.command_quarantined(id)?);
        assert!(r.commands()?.is_empty());
        assert_eq!(r.journal(0)?.events.len(), 1);
        Ok(())
    })
    .unwrap();
}
