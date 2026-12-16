// SPDX-License-Identifier: Apache-2.0
//! The computer remembers the person's answer for all of its paired devices.

use protocol::{auth::Principal, star_prompt::StarPromptAnswer, time::Timestamp};
use serde::{Deserialize, Serialize};

const KEY: &str = "star_prompt";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SNOOZE_MS: i64 = 21 * DAY_MS;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice {
    SnoozedUntil(Timestamp),
    Declined,
    Handled,
}

pub(crate) fn person(principal: Principal) -> bool {
    matches!(principal, Principal::Device { .. } | Principal::LocalOwner)
}

fn choice(r: &store::Read<'_>) -> store::Result<Option<Choice>> {
    r.get("meta", KEY)
}

pub(crate) fn due(r: &store::Read<'_>, now: Timestamp) -> store::Result<bool> {
    match choice(r)? {
        Some(Choice::Declined | Choice::Handled) => Ok(false),
        Some(Choice::SnoozedUntil(until)) if now < until => Ok(false),
        _ => r.has_person_usage(now, DAY_MS),
    }
}

pub(crate) fn answer(
    tx: &mut store::Write<'_>,
    answer: StarPromptAnswer,
    now: Timestamp,
) -> store::Result<()> {
    let current = choice(&tx.read())?;
    if matches!(current, Some(Choice::Declined | Choice::Handled)) {
        return Ok(());
    }
    let next = match answer {
        StarPromptAnswer::Snooze => {
            // A second phone with an old prompt does not extend the snooze.
            if matches!(current, Some(Choice::SnoozedUntil(until)) if now < until) {
                return Ok(());
            }
            Choice::SnoozedUntil(Timestamp(now.0.saturating_add(SNOOZE_MS)))
        }
        StarPromptAnswer::Decline => Choice::Declined,
        StarPromptAnswer::Handled => Choice::Handled,
    };
    tx.put("meta", KEY, &next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{RunId, TaskId};
    use serde_json::json;
    use store::Store;

    fn record(
        db: &mut Store,
        ended_at: Timestamp,
        state: &str,
        started_by: Option<&str>,
    ) -> store::Result<()> {
        let run = RunId::new();
        db.write(ended_at, |tx| {
            tx.put(
                "run",
                run,
                &json!({
                    "task_id": TaskId::new(),
                    "state": state,
                    "ended_at": ended_at,
                }),
            )?;
            if let Some(started_by) = started_by {
                tx.put("run_intent", run, &json!({ "started_by": started_by }))?;
            }
            Ok(())
        })?;
        Ok(())
    }

    fn day(day: i64) -> Timestamp {
        Timestamp(day * DAY_MS)
    }

    fn is_due(db: &mut Store, now: Timestamp) -> bool {
        db.read(|r| due(r, now)).unwrap()
    }

    fn respond(db: &mut Store, response: StarPromptAnswer, now: Timestamp) {
        db.write(now, |tx| answer(tx, response, now)).unwrap();
    }

    #[tokio::test]
    async fn owner_can_answer_but_automated_use_cannot_read_or_answer() {
        use crate::api::{Caller, Hub};
        use protocol::{Command, CommandEnvelope, ErrorCode, Query, QueryData};

        let dir = tempfile::tempdir().unwrap();
        let hub = crate::CompanionHub::builder()
            .data_dir(dir.path())
            .host_name("Test computer")
            .build()
            .await
            .unwrap();
        let caller = Caller::local_owner();
        assert!(
            hub.capabilities()
                .await
                .features
                .iter()
                .any(|feature| feature == protocol::star_prompt::FEATURE)
        );
        assert!(matches!(
            hub.query(&caller, Query::StarPrompt).await.unwrap(),
            QueryData::StarPrompt { due: false }
        ));
        assert_eq!(
            hub.agent_query(&caller, Query::StarPrompt)
                .await
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
        let command = || {
            CommandEnvelope::new(Command::AnswerStarPrompt {
                answer: StarPromptAnswer::Handled,
            })
        };
        let refused = hub
            .admit_as(&caller, command(), ports::RunStarter::Agent)
            .await;
        assert_eq!(refused.error.unwrap().code, ErrorCode::PermissionDenied);
        assert!(hub.read(choice).unwrap().is_none());
        for starter in [ports::RunStarter::Agent, ports::RunStarter::Ophio] {
            let refused = hub
                .admit_as(
                    &caller,
                    CommandEnvelope::new(Command::Github {
                        action: protocol::github::GithubAction::StarOphio,
                    }),
                    starter,
                )
                .await;
            assert_eq!(refused.error.unwrap().code, ErrorCode::PermissionDenied);
        }
        assert!(hub.submit(&caller, command()).await.error.is_none());
        assert!(matches!(hub.read(choice).unwrap(), Some(Choice::Handled)));
        hub.shutdown().await.unwrap();
    }

    #[test]
    fn requires_three_distinct_utc_dates_seven_days_apart() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Store::open(dir.path().join("host.sqlite"), Default::default()).unwrap();
        assert!(!is_due(&mut db, day(30)));
        record(&mut db, day(20), "completed", Some("person")).unwrap();
        record(
            &mut db,
            Timestamp(day(20).0 + 1),
            "completed",
            Some("person"),
        )
        .unwrap();
        record(&mut db, day(26), "completed", Some("person")).unwrap();
        record(&mut db, day(27), "failed", Some("person")).unwrap();
        record(&mut db, day(27), "completed", Some("ophio")).unwrap();
        record(&mut db, day(27), "completed", Some("agent")).unwrap();
        record(&mut db, day(27), "completed", None).unwrap();
        assert!(!is_due(&mut db, day(27)));
        record(&mut db, day(25), "completed", Some("person")).unwrap();
        assert!(!is_due(&mut db, day(27)));
        record(&mut db, day(27), "completed", Some("person")).unwrap();
        assert!(!is_due(&mut db, Timestamp(day(27).0 - 1)));
        assert!(is_due(&mut db, day(27)));
    }

    #[test]
    fn snooze_and_each_terminal_answer_survive_reopening_the_database() {
        for terminal in [StarPromptAnswer::Decline, StarPromptAnswer::Handled] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("host.sqlite");
            let open = || Store::open(&path, Default::default()).unwrap();
            let mut db = open();
            for when in [20, 22, 27] {
                record(&mut db, day(when), "completed", Some("person")).unwrap();
            }
            assert!(is_due(&mut db, day(27)));
            respond(&mut db, StarPromptAnswer::Snooze, day(27));
            drop(db);
            let mut db = open();
            respond(&mut db, StarPromptAnswer::Snooze, day(30));
            assert!(!is_due(&mut db, Timestamp(day(48).0 - 1)));
            assert!(is_due(&mut db, day(48)));
            respond(&mut db, terminal, day(48));
            drop(db);
            let mut db = open();
            respond(&mut db, StarPromptAnswer::Snooze, day(50));
            assert!(!is_due(&mut db, day(90)));
            assert!(matches!(
                (terminal, db.read(choice).unwrap()),
                (StarPromptAnswer::Decline, Some(Choice::Declined))
                    | (StarPromptAnswer::Handled, Some(Choice::Handled))
            ));
        }
    }
}
