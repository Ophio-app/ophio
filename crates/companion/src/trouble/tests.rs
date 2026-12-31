// SPDX-License-Identifier: Apache-2.0
use super::*;
use protocol::time::Timestamp;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
};

fn private_temp() -> tempfile::TempDir {
    let root = std::env::temp_dir().canonicalize().unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn line(event: Value) -> Value {
    let mut value = json!({ "v": 1, "at": 10, "app": "0.1.0+1", "session": uuid::Uuid::new_v4(), "seq": 1, "route": "/chat" });
    value
        .as_object_mut()
        .unwrap()
        .extend(event.as_object().unwrap().clone());
    value
}

fn request(lines: Vec<Value>) -> Value {
    json!({"type": "trouble_batch", "id": uuid::Uuid::new_v4(), "lines": lines})
}

fn tap() -> Value {
    line(json!({"kind":"tap", "control":"", "role":"button"}))
}

#[test]
fn every_event_has_exactly_its_own_required_fields() {
    for e in [
        json!({"kind":"app", "state":"opened"}),
        json!({"kind":"screen", "from":"/unknown", "stayed_ms":0, "via":"back"}),
        json!({"kind":"tap", "control":"", "role":"button"}),
        json!({"kind":"tap_nothing", "control":"Send", "role":"button", "why":"no_change"}),
        json!({"kind":"tap_repeated", "control":"Send", "count":3, "within_ms":234}),
        json!({"kind":"shown", "code":"closed", "tone":"info", "text":"Closed"}),
        json!({"kind":"request", "name":"get_list", "ms":1530, "ok":true, "error":""}),
        json!({"kind":"request", "name":"get_list", "ms":3, "ok":false, "error":"offline"}),
        json!({"kind":"wait", "what":"loading", "ms":1200}),
        json!({"kind":"frozen", "ms":500}),
        json!({"kind":"crash", "message":"Error", "where":"app.js:12:2"}),
        json!({"kind":"connection", "state":"relay", "ms":0}),
        json!({"kind":"draft_dropped", "length":43}),
        json!({"kind":"dropped", "count":1}),
    ] {
        let original = line(e);
        let (_, decoded) = parse(&request(vec![original.clone()]).to_string()).unwrap();
        assert_eq!(serde_json::to_value(&decoded[0]).unwrap(), original);
        for field in original.as_object().unwrap().keys() {
            let mut bad = original.clone();
            bad.as_object_mut().unwrap().remove(field);
            assert!(
                parse(&request(vec![bad]).to_string()).is_none(),
                "missing {field}"
            );
        }
        for field in ["device", "received_at", "body"] {
            let mut bad = original.clone();
            bad[field] = json!("extra");
            assert!(
                parse(&request(vec![bad]).to_string()).is_none(),
                "extra {field}"
            );
        }
    }
}

#[test]
fn one_bad_line_rejects_the_whole_batch() {
    for bad in [
        json!({"v":2}),
        json!({"at": -1}),
        json!({"app": "x".repeat(101)}),
        json!({"session":"missing"}),
        json!({"seq":0}),
        json!({"seq":1.1}),
        json!({"seq":MAX_SAFE_INTEGER+1}),
        json!({"route":"/chat?id=4"}),
        json!({"route":"/chat/more"}),
        json!({"kind":"other"}),
        json!({"control": "x".repeat(81)}),
        json!({"role": "x".repeat(33)}),
        json!({"control": "first\nsecond"}),
        json!({"control":false}),
    ] {
        let mut value = tap();
        value
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(parse(&request(vec![tap(), value]).to_string()).is_none());
    }
    for event in [
        json!({"kind":"app", "state":"other"}),
        json!({"kind":"screen", "from":"talk", "stayed_ms":0, "via":"back"}),
        json!({"kind":"tap_nothing", "control":"", "role":"button", "why":"other"}),
        json!({"kind":"tap_repeated", "control":"", "count":2, "within_ms":111}),
        json!({"kind":"shown", "code":"closed", "tone":"other", "text":""}),
        json!({"kind":"shown", "code":"closed", "tone":"info", "text":"x".repeat(241)}),
        json!({"kind":"request", "name":"x".repeat(101), "ms":2, "ok":false, "error":"offline"}),
        json!({"kind":"request", "name":"fetch", "ms":2, "ok":true, "error":"offline"}),
        json!({"kind":"request", "name":"fetch", "ms":2, "ok":false, "error":"some text"}),
        json!({"kind":"wait", "what":"other", "ms":1234}),
        json!({"kind":"frozen", "ms":"0"}),
        json!({"kind":"crash", "message":"Error", "where":"https://invalid.example/a"}),
        json!({"kind":"crash", "message":"Error", "where":"x".repeat(201)}),
        json!({"kind":"connection", "state":"other", "ms":0}),
        json!({"kind":"draft_dropped", "length":true}),
        json!({"kind":"dropped", "count":0}),
    ] {
        assert!(parse(&request(vec![tap(), line(event)]).to_string()).is_none());
    }
}

#[test]
fn exact_wire_limits_and_unambiguous_envelopes() {
    let message = request(vec![tap()]);
    let text = message.to_string();
    for bad in [
        text.replace("\"seq\":1", "\"seq\":1,\"seq\":2"),
        text.replace("\"kind\":", "\"kind\":\"tap\",\"kind\":"),
        text.replace("\"role\":", "\"role\":\"button\",\"role\":"),
        text.replace("\"type\":", "\"extra\":true,\"type\":"),
        text.replace(message["id"].as_str().unwrap(), "bad"),
        request(vec![]).to_string(),
        request(vec![tap(); 65]).to_string(),
    ] {
        assert!(parse(&bad).is_none());
    }
    assert!(parse(&request(vec![tap(); 64]).to_string()).is_some());
    let valid = format!("{text}{}", " ".repeat(MAX_BYTES - text.len()));
    assert!(parse(&valid).is_some());
    assert!(parse(&(valid + " ")).is_none());
    let item = message["lines"][0].to_string();
    let padded = |bytes| {
        text.replace(
            &item,
            &item.replacen('{', &format!("{{{}", " ".repeat(bytes - item.len())), 1),
        )
    };
    assert!(parse(&padded(MAX_LINE)).is_some());
    assert!(parse(&padded(MAX_LINE + 1)).is_none());
}

const NOW: Timestamp = Timestamp(1_700_000_000_000);
fn append(data: &Path, at: Timestamp) -> std::io::Result<()> {
    let (_, lines) = parse(&request(vec![tap(), tap()]).to_string()).unwrap();
    storage::append(data, DeviceId::new(), at, lines)
}

#[test]
fn daily_limit_leaves_one_marker_even_after_reopening_and_resets_tomorrow() {
    let tmp = private_temp();
    let data = tmp.path();
    append(data, NOW).unwrap();
    let dir = data.join("trouble");
    let path = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let start = 20_000_000 - 2_049;
    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.seek(SeekFrom::Start(start - 1)).unwrap();
    file.write_all(b"\n").unwrap();
    append(data, NOW).unwrap();
    append(data, NOW).unwrap();
    let mut tail = String::new();
    std::io::Read::read_to_string(&mut file, &mut tail).unwrap();
    assert!(file.metadata().unwrap().len() <= 20_000_000);
    let marker: Value = serde_json::from_str(&tail).unwrap();
    assert_eq!(marker["kind"], "dropped");
    assert_eq!(marker["count"], 2);
    assert_eq!(marker["received_at"], NOW.0);
    assert!(marker["device"].is_string());
    append(data, Timestamp(NOW.0 + 86_400_000)).unwrap();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}

#[test]
fn expiry_keeps_sixty_calendar_days_and_never_touches_unrelated_files() {
    let tmp = private_temp();
    let data = tmp.path();
    append(data, NOW).unwrap();
    let dir = data.join("trouble");
    let instant = time::OffsetDateTime::from_unix_timestamp(NOW.0 / 1000).unwrap();
    let today = instant
        .to_offset(time::UtcOffset::local_offset_at(instant).unwrap())
        .date();
    let kept = dir.join(format!("{}.jsonl", today - time::Duration::days(59)));
    let old = dir.join(format!("{}.jsonl", today - time::Duration::days(60)));
    for path in [
        &old,
        &kept,
        &dir.join("2001-02-29.jsonl"),
        &dir.join("2000-01-01.jsonl.bak"),
    ] {
        fs::write(path, "").unwrap();
    }
    fs::create_dir(dir.join("2000-01-01.jsonl")).unwrap();
    storage::expire(data, NOW).unwrap();
    assert!(kept.exists());
    assert!(!old.exists());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 5);
}

#[cfg(unix)]
#[test]
fn private_modes_and_no_follow_for_writes_and_expiry() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let tmp = private_temp();
    let data = tmp.path();
    append(data, NOW).unwrap();
    let dir = data.join("trouble");
    let path = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(append(data, NOW).is_err());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(append(data, NOW).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let other = data.join("other");
    fs::hard_link(&path, &other).unwrap();
    assert!(append(data, NOW).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&other, &path).unwrap();
    assert!(append(data, NOW).is_err());
    let old = dir.join("2000-01-01.jsonl");
    symlink(&other, &old).unwrap();
    storage::expire(data, NOW).unwrap();
    assert!(old.is_symlink());
    let saved = data.join("saved");
    fs::rename(&dir, &saved).unwrap();
    symlink(&saved, &dir).unwrap();
    assert!(append(data, NOW).is_err());
    assert!(storage::expire(data, NOW).is_err());
    assert_eq!(fs::read_to_string(other).unwrap().lines().count(), 2);
}

#[tokio::test]
async fn a_stalled_writer_does_not_queue_work_or_acknowledge_unwritten_lines() {
    let tmp = private_temp();
    let log = Log::new(tmp.path());
    let _held = log.0.lock().await;
    let (tx, mut rx) = mpsc::channel(1);
    let clock = services::testing::FakeClock::default();
    assert!(log.receive(
        &request(vec![tap()]).to_string(),
        DeviceId::new(),
        &clock,
        &tx
    ));
    assert!(!log.receive(
        r#"{"type":"ping","nonce":1,"extra":"trouble_batch"}"#,
        DeviceId::new(),
        &clock,
        &tx
    ));
    drop(tx);
    assert!(rx.recv().await.is_none());
    assert!(!tmp.path().join("trouble").exists());
}

#[cfg(unix)]
#[test]
fn a_replaced_ancestor_cannot_redirect_the_log() {
    let tmp = private_temp();
    let actual = tmp.path().join("actual");
    let link = tmp.path().join("link");
    fs::create_dir_all(actual.join("data")).unwrap();
    std::os::unix::fs::symlink(&actual, &link).unwrap();
    assert!(append(&link.join("data"), NOW).is_err());
    assert!(!actual.join("data/trouble").exists());
}

#[test]
fn an_interrupted_write_does_not_swallow_the_next_record() {
    let tmp = private_temp();
    append(tmp.path(), NOW).unwrap();
    let dir = tmp.path().join("trouble");
    let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    fs::File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"device\":")
        .unwrap();
    append(tmp.path(), NOW).unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert_eq!(
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .count(),
        4
    );
}

#[tokio::test]
async fn disk_errors_do_not_get_a_success_reply_or_disable_later_writes() {
    let tmp = private_temp();
    let log = Log::new(tmp.path());
    let dir = tmp.path().join("trouble");
    fs::write(&dir, "reserved").unwrap();
    let clock = services::testing::FakeClock::default();
    let batch = request(vec![tap()]).to_string();
    for expect_reply in [false, true] {
        let (tx, mut rx) = mpsc::channel(1);
        assert!(log.receive(&batch, DeviceId::new(), &clock, &tx));
        drop(tx);
        assert_eq!(rx.recv().await.is_some(), expect_reply);
        if !expect_reply {
            assert_eq!(fs::read_to_string(&dir).unwrap(), "reserved");
            fs::remove_file(&dir).unwrap();
        }
    }
}

mod notes {
    use super::*;
    use ports::bridge::{AddedCaller, AddedTool};
    use protocol::{ProjectId, RunId, TaskId, capability::HarnessKind};

    fn caller() -> AddedCaller {
        AddedCaller {
            run_id: RunId::new(),
            task_id: TaskId::new(),
            project_id: ProjectId::new(),
            harness: HarnessKind::Codex,
            model: Some("fixture".into()),
            chat: true,
        }
    }
    fn tool(data: &Path) -> Notes {
        Notes::new(data, Arc::new(services::testing::FakeClock::default()))
    }
    fn saved(data: &Path) -> Vec<Value> {
        let Ok(files) = fs::read_dir(data.join("trouble")) else {
            return Vec::new();
        };
        files
            .flat_map(|f| {
                let text = fs::read_to_string(f.unwrap().path()).unwrap();
                text.lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect::<Vec<Value>>()
            })
            .collect()
    }
    fn about(what: impl Into<String>) -> Value {
        json!({"about": "blocked", "what": what.into()})
    }

    #[tokio::test]
    async fn a_note_is_one_plain_line_from_the_run_that_wrote_it() {
        let tmp = private_temp();
        let notes = tool(tmp.path());
        let from = caller();
        let answer = notes
            .call(
                from.clone(),
                json!({
                    "about": "person",
                    "what": " They asked\r\n\tfor the \u{202e}same\u{200b} thing\u{1b}[31m \u{2028}twice ",
                    "idea": "\u{200b} \n"
                }),
            )
            .await;
        assert_eq!(answer.unwrap(), "Noted. Carry on.");
        let line = &saved(tmp.path())[0];
        assert_eq!(line["what"], "They asked for the same thing [31m twice");
        assert_eq!(line["about"], "person");
        assert_eq!(line["run_id"], json!(from.run_id));
        assert_eq!(line["task_id"], json!(from.task_id));
        assert_eq!(line["project_id"], json!(from.project_id));
        assert_eq!(line["harness"], "codex");
        assert_eq!(line["model"], "fixture");
        assert_eq!(line["chat"], true);
        for absent in ["idea", "device", "session", "seq"] {
            assert!(line.get(absent).is_none(), "{absent}");
        }
    }

    #[tokio::test]
    async fn what_it_cannot_take_is_said_and_nothing_is_written() {
        let tmp = private_temp();
        let notes = tool(tmp.path());
        for (arguments, said) in [
            (json!({}), "note_trouble takes"),
            (json!("text"), "note_trouble takes"),
            (json!({"about": "blocked"}), "note_trouble takes"),
            (json!({"about": "other", "what": "x"}), "note_trouble takes"),
            (
                json!({"about": "blocked", "what": "x", "run_id": RunId::new()}),
                "note_trouble takes",
            ),
            (about(" \u{200b}\n"), "needs a sentence"),
            (about("x".repeat(401)), "400 characters"),
            (
                json!({"about": "blocked", "what": "x", "idea": "y".repeat(201)}),
                "200 characters",
            ),
            // Within the limit in characters, over it in bytes.
            (
                json!({"about": "blocked", "what": "🙂".repeat(400), "idea": "🙂".repeat(200)}),
                "fewer words",
            ),
        ] {
            let error = notes.call(caller(), arguments.clone()).await.unwrap_err();
            assert!(error.contains(said), "{arguments}: {error}");
        }
        assert!(!tmp.path().join("trouble").exists());
        (notes.call(caller(), about("x".repeat(400))).await).unwrap();
        assert_eq!(saved(tmp.path()).len(), 1);
    }

    #[tokio::test]
    async fn a_turn_has_five_notes_and_a_task_never_repeats_one() {
        let tmp = private_temp();
        let notes = tool(tmp.path());
        let from = caller();
        for n in 0..5 {
            let answer = notes
                .call(from.clone(), about(format!("Problem {n}")))
                .await;
            assert_eq!(answer.unwrap(), "Noted. Carry on.");
        }
        let sixth = notes.call(from.clone(), about("Problem 5")).await.unwrap();
        assert!(sixth.contains("already has 5 notes"), "{sixth}");
        // The next turn of the same task may add one, but not the same one.
        let next = AddedCaller {
            run_id: RunId::new(),
            ..from
        };
        let again = notes.call(next.clone(), about(" Problem  0 ")).await;
        assert!(again.unwrap().contains("already noted"));
        (notes.call(next, about("Problem 5")).await).unwrap();
        (notes.call(caller(), about("Problem 0")).await).unwrap();
        assert_eq!(saved(tmp.path()).len(), 7);
    }

    #[tokio::test]
    async fn a_failed_write_is_said_and_may_be_tried_again() {
        let tmp = private_temp();
        let notes = tool(tmp.path());
        let from = caller();
        let blocker = tmp.path().join("trouble");
        fs::write(&blocker, "reserved").unwrap();
        for _ in 0..6 {
            let answer = notes.call(from.clone(), about("Lost")).await.unwrap();
            assert!(answer.contains("couldn't be saved"), "{answer}");
        }
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "reserved");
        fs::remove_file(&blocker).unwrap();
        let answer = notes.call(from, about("Lost")).await.unwrap();
        assert_eq!(answer, "Noted. Carry on.");
    }

    #[tokio::test]
    async fn a_full_day_takes_no_note_and_keeps_its_one_marker() {
        let tmp = private_temp();
        let notes = tool(tmp.path());
        (notes.call(caller(), about("First")).await).unwrap();
        let path = (fs::read_dir(tmp.path().join("trouble")).unwrap().next())
            .unwrap()
            .unwrap()
            .path();
        let start = 20_000_000 - 2_049;
        let mut file = fs::File::options().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(start - 1)).unwrap();
        file.write_all(b"\n").unwrap();
        let answer = notes.call(caller(), about("Second")).await.unwrap();
        assert!(answer.contains("full"), "{answer}");
        assert_eq!(file.metadata().unwrap().len(), start);
    }

    #[tokio::test]
    async fn notes_and_batches_written_together_keep_every_line_whole() {
        let tmp = private_temp();
        let notes = Arc::new(tool(tmp.path()));
        let mut writers = tokio::task::JoinSet::new();
        for n in 0..20 {
            let (notes, data) = (notes.clone(), tmp.path().to_owned());
            writers.spawn(async move {
                (notes.call(caller(), about(format!("Note {n}"))).await).unwrap();
                tokio::task::spawn_blocking(move || append(&data, NOW).unwrap())
                    .await
                    .unwrap();
            });
        }
        writers.join_all().await;
        let lines = saved(tmp.path());
        let noted = lines.iter().filter(|l| l["kind"] == "agent_note").count();
        assert_eq!((noted, lines.len()), (20, 60));
    }
}
