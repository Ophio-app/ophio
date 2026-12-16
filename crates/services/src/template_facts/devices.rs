// SPDX-License-Identifier: Apache-2.0
//! What is paired with this computer, for the Security check: each phone
//! and chat link still allowed in, by kind, with its permissions and how
//! long since it was paired and last seen. A device's name and key, and a
//! chat's names and ids, are never read into it: a name can be another
//! person's, and an id is theirs too.
use super::days_between;
use protocol::auth::{ChannelKind, Grants};
use protocol::time::Timestamp;
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 50;

pub(super) const MEANINGS: &[&str] = &[
    "`devices`: each phone or computer paired with this one and not removed. `platform` is its kind (`android`, `iphone`, `mac`, `windows`, `linux`, `web` or `other`). `paired_days_ago` and `last_seen_days_ago` are whole days; no `last_seen_days_ago` means it has never connected since pairing.",
    "`chats`: each chat linked to this computer and not removed, by `channel`. `linked_days_ago` is whole days.",
    "`permissions` are Ophio's own names: `view` sees the screen and tasks, `control_input` uses the mouse and keyboard, `terminal` opens a terminal, `tasks` starts tasks, `approvals` answers approvals, `computer_use` lets agents use the screen, `library_read` and `library_write` read and change files in Library, `transfers` sends files, `admin` manages this computer (Manage), and `accounts` manages sign-ins and keys.",
    "`broad` is true when it holds any of `admin`, `accounts`, `terminal`, `control_input` or `computer_use`: each reaches well beyond one task.",
    "A device can be removed, or its permissions narrowed, in Ophio's settings on this computer. Nothing here does either.",
    "`truncated` is true when there were more than fit.",
];

#[derive(Deserialize)]
struct DeviceRow {
    record: RecordRow,
}

#[derive(Deserialize)]
struct RecordRow {
    platform: String,
    paired_at: Timestamp,
    #[serde(default)]
    last_seen_at: Option<Timestamp>,
    #[serde(default)]
    revoked_at: Option<Timestamp>,
    grants: Grants,
}

#[derive(Deserialize)]
struct ChannelRow {
    channel: ChannelKind,
    linked_at: Timestamp,
    #[serde(default)]
    revoked_at: Option<Timestamp>,
    grants: Grants,
}

#[derive(Serialize)]
struct DeviceEntry {
    platform: &'static str,
    permissions: Vec<&'static str>,
    broad: bool,
    paired_days_ago: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_days_ago: Option<u64>,
}

#[derive(Serialize)]
struct ChatEntry {
    channel: ChannelKind,
    permissions: Vec<&'static str>,
    broad: bool,
    linked_days_ago: u64,
}

/// The kind of device, from a fixed list: what a phone says it is can't
/// carry anything else into the facts.
fn platform(said: &str) -> &'static str {
    let said = said.trim().to_ascii_lowercase();
    match said.as_str() {
        "android" => "android",
        "ios" | "iphone" | "ipad" | "ipados" => "iphone",
        "macos" | "mac" | "darwin" => "mac",
        "windows" => "windows",
        "linux" => "linux",
        "web" | "browser" => "web",
        _ => "other",
    }
}

fn permissions(g: &Grants) -> (Vec<&'static str>, bool) {
    let all = [
        (g.view, "view"),
        (g.control_input, "control_input"),
        (g.terminal, "terminal"),
        (g.tasks, "tasks"),
        (g.approvals, "approvals"),
        (g.computer_use, "computer_use"),
        (g.library_read, "library_read"),
        (g.library_write, "library_write"),
        (g.transfers, "transfers"),
        (g.admin, "admin"),
        (g.accounts, "accounts"),
    ];
    let broad = g.admin || g.accounts || g.terminal || g.control_input || g.computer_use;
    (
        all.into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, n)| n)
            .collect(),
        broad,
    )
}

pub(super) fn read(r: &store::Read<'_>, now: Timestamp) -> store::Result<serde_json::Value> {
    Ok(build(
        r.list::<DeviceRow>("device")?,
        r.list::<ChannelRow>("channel")?,
        now,
    ))
}

fn build(devices: Vec<DeviceRow>, chats: Vec<ChannelRow>, now: Timestamp) -> serde_json::Value {
    let mut devices: Vec<DeviceEntry> = devices
        .into_iter()
        .filter(|d| d.record.revoked_at.is_none())
        .map(|d| {
            let (permissions, broad) = permissions(&d.record.grants);
            DeviceEntry {
                platform: platform(&d.record.platform),
                permissions,
                broad,
                paired_days_ago: days_between(d.record.paired_at, now),
                last_seen_days_ago: d.record.last_seen_at.map(|at| days_between(at, now)),
            }
        })
        .collect();
    // The longest unseen first: those are the ones worth a look.
    devices.sort_by_key(|d| std::cmp::Reverse(d.last_seen_days_ago.unwrap_or(d.paired_days_ago)));
    let mut chats: Vec<ChatEntry> = chats
        .into_iter()
        .filter(|c| c.revoked_at.is_none())
        .map(|c| {
            let (permissions, broad) = permissions(&c.grants);
            ChatEntry {
                channel: c.channel,
                permissions,
                broad,
                linked_days_ago: days_between(c.linked_at, now),
            }
        })
        .collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.linked_days_ago));
    let truncated = devices.len() > MAX_ENTRIES || chats.len() > MAX_ENTRIES;
    devices.truncate(MAX_ENTRIES);
    chats.truncate(MAX_ENTRIES);
    serde_json::json!({
        "version": 1,
        "checked_at": now,
        "devices": devices,
        "chats": chats,
        "truncated": truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::super::DAY_MS;
    use super::super::tests::*;
    use super::*;

    /// A device as the store keeps it, with its name, key and id, which
    /// must never reach the facts.
    fn stored_device(platform: &str, grants: Grants, seen: Option<i64>) -> serde_json::Value {
        serde_json::json!({
            "record": {
                "device_id": protocol::DeviceId::new(),
                "name": format!("{TASK_TEXT} {PATH}"),
                "platform": platform,
                "paired_at": 0,
                "last_seen_at": seen,
                "revoked_at": null,
                "grants": grants,
                "is_current": false,
            },
            "key": vec![7u8; 32],
        })
    }

    #[test]
    fn lists_paired_devices_and_chats_by_kind_and_permission_only() {
        let now = Timestamp(200 * DAY_MS);
        let owner = Grants::owner();
        let narrow = Grants {
            view: true,
            tasks: true,
            ..Grants::default()
        };
        let mut gone = stored_device("android", owner.clone(), None);
        gone["record"]["revoked_at"] = serde_json::json!(5);
        let devices: Vec<DeviceRow> = [
            stored_device("Android", owner, Some(10 * DAY_MS)),
            stored_device(
                &format!("android {TOKEN}"),
                narrow.clone(),
                Some(199 * DAY_MS),
            ),
            gone,
        ]
        .into_iter()
        .map(|v| serde_json::from_value(v).unwrap())
        .collect();
        let chat = serde_json::json!({
            "id": protocol::ChannelIdentityId::new(),
            "channel": "telegram",
            "external_user": "sam@example.com",
            "external_chat": KEY,
            "display_name": TASK_TEXT,
            "linked_at": 100 * DAY_MS,
            "revoked_at": null,
            "grants": narrow,
        });
        let chats = vec![serde_json::from_value::<ChannelRow>(chat).unwrap()];
        let out = build(devices, chats, now);
        let text = out.to_string();
        assert_clean(&text);
        assert!(!text.contains("[7,7"), "no keys: {text}");
        let list = out["devices"].as_array().unwrap();
        assert_eq!(list.len(), 2, "a removed device isn't listed");
        assert_eq!(list[0]["platform"], "android");
        assert_eq!(list[0]["broad"], true);
        assert_eq!(list[0]["last_seen_days_ago"], 190);
        assert!(
            list[0]["permissions"]
                .as_array()
                .unwrap()
                .contains(&"admin".into())
        );
        assert_eq!(
            list[1]["platform"], "other",
            "what a phone says it is stays a kind"
        );
        assert_eq!(list[1]["broad"], false);
        assert_eq!(out["chats"][0]["channel"], "telegram");
        assert_eq!(out["chats"][0]["linked_days_ago"], 100);
    }
}
