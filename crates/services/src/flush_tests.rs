// SPDX-License-Identifier: Apache-2.0
//! The store is free while a write waits for the disk.
use crate::{Caller, CompanionHub, Hub, api::Outbound};
use protocol::{
    Command, CommandEnvelope, CommandId, Query, QueryData, ReceiptStatus, command::CommandStage,
};
use std::time::Duration;

async fn hub(folder: &tempfile::TempDir) -> CompanionHub {
    std::fs::create_dir(folder.path().join("home")).unwrap();
    CompanionHub::builder()
        .data_dir(folder.path().join("data"))
        .home_dir(folder.path().join("home"))
        .build()
        .await
        .unwrap()
}
/// Whatever starting up still writes must not be the flush that is held.
async fn quiet(hub: &CompanionHub) {
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut head = hub.inner.head.load(std::sync::atomic::Ordering::SeqCst);
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let now = hub.inner.head.load(std::sync::atomic::Ordering::SeqCst);
        if now == head || tokio::time::Instant::now() > until {
            return;
        }
        head = now;
    }
}
fn ask(hub: &CompanionHub, command_id: CommandId) -> tokio::task::JoinHandle<QueryData> {
    let hub = hub.clone();
    tokio::spawn(async move {
        hub.query(&Caller::local_owner(), Query::CommandStatus { command_id })
            .await
            .unwrap()
    })
}
fn put(hub: &CompanionHub, id: u32) -> std::thread::JoinHandle<bool> {
    let hub = hub.clone();
    std::thread::spawn(move || {
        hub.write(|tx| {
            tx.put("meta", id, &id)?;
            tx.emit(protocol::Event::BootEpochChanged {
                boot_epoch: hub.inner.epoch,
            })?;
            Ok(())
        })
        .is_ok()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_waits_behind_a_slow_disk() {
    let folder = tempfile::tempdir().unwrap();
    let hub = hub(&folder).await;
    let mut subscription = hub.subscribe(&Caller::local_owner(), None).await.unwrap();
    quiet(&hub).await;
    let (started, go_on) = hub.inner.db.lock().unwrap().hold_next_flush();
    let first = put(&hub, 1);
    tokio::task::block_in_place(|| started.recv_timeout(Duration::from_secs(20))).unwrap();
    let second = put(&hub, 2);
    let asked = tokio::time::timeout(Duration::from_secs(20), async {
        // A phone's question is answered, and it hears of both writes.
        hub.query(
            &Caller::local_owner(),
            Query::Snapshot {
                reads_withheld: Some(true),
                account_items: true,
                schedule_digest: true,
            },
        )
        .await
        .unwrap();
        let mut heard = 0;
        while heard < 2 {
            if let Outbound::Event(event) = subscription.live.recv().await.unwrap()
                && matches!(event.event, protocol::Event::BootEpochChanged { .. })
            {
                heard += 1;
            }
        }
    })
    .await;
    let waited = !first.is_finished() && !second.is_finished();
    go_on.send(()).unwrap();
    assert!(asked.is_ok(), "someone waited for the disk");
    assert!(waited, "a write returned before it was on disk");
    assert!(first.join().unwrap() && second.join().unwrap());
    hub.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_that_refuses_a_flush_loses_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let hub = hub(&folder).await;
    hub.inner.db.lock().unwrap().refuse_flushes(true);
    let writes: Vec<_> = (0..8).map(|id| put(&hub, id)).collect();
    for write in writes {
        assert!(write.join().unwrap(), "the write was kept another way");
    }
    assert!(!hub.inner.db.lock().unwrap().shares_flushes());
    for id in 0..8_u32 {
        assert_eq!(hub.read(|r| r.get::<u32>("meta", id)).unwrap(), Some(id));
    }
    hub.shutdown().await.unwrap();
}

/// The phone clears the message box once it hears that a message arrived, so
/// nothing may say so while the message can still be lost.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_says_a_command_arrived_before_it_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let hub = hub(&folder).await;
    quiet(&hub).await;
    let command = CommandEnvelope::new(Command::RenameComputer {
        name: "Studio".into(),
    });
    let id = command.command_id;
    let submit = || {
        let (hub, command) = (hub.clone(), command.clone());
        tokio::spawn(async move { hub.submit(&Caller::local_owner(), command).await })
    };
    let (started, go_on) = hub.inner.db.lock().unwrap().hold_next_flush();
    let first = submit();
    tokio::task::block_in_place(|| started.recv_timeout(Duration::from_secs(20))).unwrap();
    assert!(hub.read(|r| r.command(id)).unwrap().is_some());
    let again = submit();
    let status = ask(&hub, id);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let waited = !first.is_finished() && !again.is_finished() && !status.is_finished();
    go_on.send(()).unwrap();
    assert!(waited, "someone said it arrived before it was on disk");
    assert_eq!(first.await.unwrap().status, ReceiptStatus::Accepted);
    assert_eq!(again.await.unwrap().status, ReceiptStatus::Duplicate);
    let QueryData::CommandStatus { receipt, .. } = status.await.unwrap() else {
        panic!("command status expected")
    };
    assert_eq!(receipt.unwrap().status, ReceiptStatus::Accepted);
    hub.shutdown().await.unwrap();
}

/// Everyone already sees the command, and its sender may never ask again.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_disk_refuses_at_first_still_runs_once_it_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let hub = hub(&folder).await;
    quiet(&hub).await;
    {
        let db = hub.inner.db.lock().unwrap();
        db.refuse_flushes(true);
        db.refuse_next_settle();
    }
    let command = CommandEnvelope::new(Command::CreateProject {
        name: "First draft".into(),
    });
    let id = command.command_id;
    let receipt = hub.submit(&Caller::local_owner(), command).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    tokio::time::timeout(Duration::from_secs(20), async {
        while hub.read(|r| r.command(id)).unwrap().unwrap().pending {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command never ran");
    let ran = hub.read(|r| r.command(id)).unwrap().unwrap();
    assert_eq!(ran.stage, CommandStage::Observed, "{:?}", ran.error);
    assert!(folder.path().join("home/Projects/First draft").is_dir());
    hub.shutdown().await.unwrap();
}
