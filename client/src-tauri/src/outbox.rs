// SPDX-License-Identifier: Apache-2.0
//
// Sends whose fate the phone may not learn. Each record is on disk (synced)
// before its command leaves the phone, so an app killed mid-send asks the
// computer about that command id on its next start instead of sending anew.
use crate::error::{Error, Result};
use std::{fs, io::Write, path::PathBuf};

const MAX_RECORD: usize = 256 * 1024;
const MAX_RECORDS: usize = 64;

pub struct Outbox {
    root: PathBuf,
}

/// Profile and command ids are generated identifiers; anything else is refused
/// so a record can never name a path outside its directory.
fn name(id: &str) -> Result<&str> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(id)
    } else {
        Err(Error::Invalid("That identifier isn’t valid."))
    }
}

fn unrecorded() -> Error {
    Error::Native("The phone could not record this send.".into())
}

fn sync_dir(dir: &std::path::Path) -> Result<()> {
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| unrecorded())
}

impl Outbox {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("outbox"),
        }
    }

    fn dir(&self, profile: &str) -> Result<PathBuf> {
        Ok(self.root.join(name(profile)?))
    }

    pub fn put(&self, profile: &str, id: &str, record: &str) -> Result<()> {
        if record.len() > MAX_RECORD {
            return Err(Error::Invalid("That send is too large to record."));
        }
        let dir = self.dir(profile)?;
        let path = dir.join(format!("{}.json", name(id)?));
        fs::create_dir_all(&dir).map_err(|_| unrecorded())?;
        if !path.exists() && self.ids(&dir)?.len() >= MAX_RECORDS {
            return Err(Error::Invalid(
                "Too many sends are waiting for an answer from this computer.",
            ));
        }
        let temp = path.with_extension("pending");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temp).map_err(|_| unrecorded())?;
        file.write_all(record.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| unrecorded())?;
        fs::rename(&temp, &path).map_err(|_| unrecorded())?;
        sync_dir(&dir)
    }

    fn ids(&self, dir: &std::path::Path) -> Result<Vec<String>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(unrecorded()),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| unrecorded())?;
            let file = entry.file_name();
            if let Some(id) = file.to_str().and_then(|n| n.strip_suffix(".json"))
                && name(id).is_ok()
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    pub fn list(&self, profile: &str) -> Result<Vec<String>> {
        let dir = self.dir(profile)?;
        let ids = self.ids(&dir)?;
        read_records(&dir, ids)
    }

    pub fn remove(&self, profile: &str, id: &str) -> Result<()> {
        let dir = self.dir(profile)?;
        match fs::remove_file(dir.join(format!("{}.json", name(id)?))) {
            Ok(()) => sync_dir(&dir),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(unrecorded()),
        }
    }

    /// Forgetting a computer forgets what the phone was waiting to hear from it.
    pub fn forget(&self, profile: &str) -> Result<()> {
        match fs::remove_dir_all(self.dir(profile)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(unrecorded()),
        }
    }
}

/// The page settles or removes a record by the command id inside it. Check
/// that against its filename first, so a damaged record can neither keep a
/// place forever nor cause another send's record to be removed.
fn read_records(dir: &std::path::Path, ids: Vec<String>) -> Result<Vec<String>> {
    let mut records = Vec::new();
    for id in ids {
        let path = dir.join(format!("{id}.json"));
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // Removed since the folder was read: its send was settled.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unrecorded()),
        };
        match String::from_utf8(bytes) {
            Ok(text)
                if text.len() <= MAX_RECORD
                    && serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|record| {
                        record
                            .pointer("/attempt/commandId")
                            .and_then(serde_json::Value::as_str)
                            == Some(id.as_str())
                    }) =>
            {
                records.push(text)
            }
            // Removing it is only tidying; the list is still good without.
            _ => {
                if fs::remove_file(&path).is_ok() {
                    let _ = sync_dir(dir);
                }
            }
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("outbox-{}", uuid_like()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn uuid_like() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    #[test]
    fn a_record_survives_reopening_until_removed() {
        let root = temp();
        Outbox::new(root.clone())
            .put("p1", "0190-a", r#"{"attempt":{"commandId":"0190-a"}}"#)
            .unwrap();
        let reopened = Outbox::new(root.clone());
        assert_eq!(
            reopened.list("p1").unwrap(),
            vec![r#"{"attempt":{"commandId":"0190-a"}}"#.to_owned()]
        );
        assert!(reopened.list("p2").unwrap().is_empty());
        reopened.remove("p1", "0190-a").unwrap();
        reopened.remove("p1", "0190-a").unwrap();
        assert!(reopened.list("p1").unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    /// The page removes settled records while it lists them on start. One
    /// removed between reading the folder and reading the record must not
    /// cost the page every other record.
    #[test]
    fn a_record_removed_while_listing_does_not_hide_the_rest() {
        let root = temp();
        let outbox = Outbox::new(root.clone());
        outbox
            .put("p1", "kept", r#"{"attempt":{"commandId":"kept"}}"#)
            .unwrap();
        outbox
            .put("p1", "settled", r#"{"attempt":{"commandId":"settled"}}"#)
            .unwrap();
        let dir = outbox.dir("p1").unwrap();
        let ids = outbox.ids(&dir).unwrap();
        assert_eq!(ids, ["kept", "settled"]);
        // Removed after the folder was read, before its record was.
        outbox.remove("p1", "settled").unwrap();
        assert_eq!(
            read_records(&dir, ids).unwrap(),
            vec![r#"{"attempt":{"commandId":"kept"}}"#.to_owned()]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_record_is_removed_when_listed() {
        let root = temp();
        let outbox = Outbox::new(root.clone());
        outbox
            .put("p1", "kept", r#"{"attempt":{"commandId":"kept"}}"#)
            .unwrap();
        outbox.put("p1", "cut", r#"{"attempt":{"comm"#).unwrap();
        let dir = outbox.dir("p1").unwrap();
        fs::write(dir.join("bytes.json"), [0xff, 0xfe, b'{']).unwrap();
        assert_eq!(
            outbox.list("p1").unwrap(),
            vec![r#"{"attempt":{"commandId":"kept"}}"#.to_owned()]
        );
        assert_eq!(outbox.ids(&dir).unwrap(), ["kept"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn damaged_json_cannot_hide_its_filename_or_name_another_send() {
        let root = temp();
        let outbox = Outbox::new(root.clone());
        let good =
            r#"{"projectId":"p","draftTaskId":null,"attempt":{"commandId":"good","text":"keep"}}"#;
        outbox.put("p1", "good", good).unwrap();
        outbox.put("p1", "missing", "{}").unwrap();
        outbox
            .put("p1", "wrong", r#"{"attempt":{"commandId":"good"}}"#)
            .unwrap();
        assert_eq!(outbox.list("p1").unwrap(), [good]);
        assert_eq!(outbox.ids(&outbox.dir("p1").unwrap()).unwrap(), ["good"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn identifiers_cannot_leave_the_outbox() {
        let root = temp();
        let outbox = Outbox::new(root.clone());
        for bad in ["../x", "a/b", "", ".", "a.b"] {
            assert!(outbox.put("p1", bad, "{}").is_err(), "{bad}");
            assert!(outbox.put(bad, "id", "{}").is_err(), "{bad}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bounded_and_forgotten_with_the_computer() {
        let root = temp();
        let outbox = Outbox::new(root.clone());
        assert!(
            outbox
                .put("p1", "big", &"x".repeat(MAX_RECORD + 1))
                .is_err()
        );
        for i in 0..MAX_RECORDS {
            outbox.put("p1", &format!("id{i}"), "{}").unwrap();
        }
        assert!(outbox.put("p1", "one-more", "{}").is_err());
        // Rewriting an existing record is not a new one.
        outbox.put("p1", "id0", r#"{"b":2}"#).unwrap();
        outbox.forget("p1").unwrap();
        assert!(outbox.list("p1").unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
