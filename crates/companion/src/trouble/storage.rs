// SPDX-License-Identifier: Apache-2.0
use super::{Event, Line, MAX_LINE, notes::Note};
use protocol::{DeviceId, time::Timestamp};
use serde::Serialize;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{Mutex, PoisonError},
};
use time::{Date, OffsetDateTime, UtcOffset, format_description::well_known::Iso8601};

const DAILY_BYTES: u64 = 20_000_000;
// The last line announces the loss and still fits inside the limit.
const STOP_AT: u64 = DAILY_BYTES - (MAX_LINE as u64 + 1);

fn date(at: Timestamp) -> io::Result<Date> {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(at.millis()) * 1_000_000)
        .map_err(io::Error::other)?;
    let offset = UtcOffset::local_offset_at(utc).map_err(io::Error::other)?;
    Ok(utc.to_offset(offset).date())
}

fn expired(name: &str, today: Date) -> bool {
    let Some(day) = name.strip_suffix(".jsonl") else {
        return false;
    };
    day.len() == 10
        && Date::parse(day, &Iso8601::DATE)
            .is_ok_and(|d| d.to_string() == day && (today - d).whole_days() >= 60)
}

pub(super) fn expire(data: &Path, now: Timestamp) -> io::Result<()> {
    Folder::open(data, false)?.expire(date(now)?)
}

#[derive(Serialize)]
struct Saved {
    device: DeviceId,
    received_at: Timestamp,
    #[serde(flatten)]
    line: Line,
}

fn encode(record: &impl Serialize, output: &mut Vec<u8>) -> io::Result<()> {
    let start = output.len();
    serde_json::to_writer(&mut *output, record)?;
    if output.len() - start > MAX_LINE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.push(b'\n');
    Ok(())
}

/// Recognize the marker even after a restart, without scanning a day's log.
fn full(file: &mut File, size: u64) -> io::Result<bool> {
    if size >= DAILY_BYTES {
        return Ok(true);
    }
    if size + (MAX_LINE as u64) < STOP_AT {
        return Ok(false);
    }
    let mut tail = [0; MAX_LINE + 1];
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    let last = tail.split(|&b| b == b'\n').rev().find(|s| !s.is_empty());
    Ok(last.is_some_and(|s| {
        serde_json::from_slice::<serde_json::Value>(s).is_ok_and(|v| v["kind"] == "dropped")
    }))
}

/// One writer in this process at a time: a phone's batch and an agent's note
/// each check the day's size before they add to it.
static WRITER: Mutex<()> = Mutex::new(());

/// Add whole records to the day's file, chosen by `fill` from the size it has.
/// False means the day is already full.
fn write(
    data: &Path,
    at: Timestamp,
    fill: impl FnOnce(u64, &mut Vec<u8>) -> io::Result<()>,
) -> io::Result<bool> {
    let _one = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    let today = date(at)?;
    let folder = Folder::open(data, true)?;
    let mut file = folder.daily(&format!("{today}.jsonl"))?;
    let size = file.seek(SeekFrom::End(0))?;
    if full(&mut file, size)? {
        return Ok(false);
    }
    let mut output = Vec::new();
    if size > 0 {
        // A process interruption can leave an unfinished record. Keep the
        // next complete record on its own line, without rewriting history.
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            output.push(b'\n');
        }
    }
    let empty = output.len();
    fill(size, &mut output)?;
    if output.len() == empty {
        return Ok(false);
    }
    if size + output.len() as u64 > DAILY_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if let Err(error) = file.write_all(&output) {
        // Avoid leaving half a record after running out of disk space.
        let _ = file.set_len(size);
        return Err(error);
    }
    Ok(true)
}

pub(super) fn append(
    data: &Path,
    device: DeviceId,
    received_at: Timestamp,
    lines: Vec<Line>,
) -> io::Result<()> {
    write(data, received_at, |size, output| {
        let count = lines.len();
        for (i, line) in lines.into_iter().enumerate() {
            let start = output.len();
            let mut record = Saved {
                device,
                received_at,
                line,
            };
            encode(&record, output)?;
            if size + output.len() as u64 > STOP_AT {
                output.truncate(start);
                record.line.event = Event::Dropped {
                    count: (count - i) as u64,
                };
                encode(&record, output)?;
                break;
            }
        }
        Ok(())
    })
    .map(drop)
}

/// Save an agent's note, or say that the day has no room for it. Only a
/// phone's batch writes the marker that ends a day.
pub(super) fn note(data: &Path, at: Timestamp, note: &Note) -> io::Result<bool> {
    write(data, at, |size, output| {
        let start = output.len();
        encode(note, output)?;
        if size + output.len() as u64 > STOP_AT {
            output.truncate(start);
        }
        Ok(())
    })
}

#[cfg(unix)]
struct Folder(File);

#[cfg(unix)]
impl Folder {
    /// Keep both directories pinned while making or opening a child. Refuse
    /// a link even if its target would otherwise pass the ownership checks.
    fn open(data: &Path, create: bool) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, mkdirat, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(target_os = "linux")]
        let data = rustix::fs::openat2(
            rustix::fs::CWD,
            data,
            flags,
            Mode::empty(),
            rustix::fs::ResolveFlags::NO_SYMLINKS,
        )?;
        #[cfg(target_os = "macos")]
        let data = rustix::fs::open(data, flags | OFlags::NOFOLLOW_ANY, Mode::empty())?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let data = rustix::fs::open(data, flags, Mode::empty())?;
        if create {
            match mkdirat(&data, "trouble", Mode::from_raw_mode(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let dir = File::from(openat(data, "trouble", flags, Mode::empty())?);
        Self::check(&dir, 0o700)?;
        Ok(Self(dir))
    }

    fn check(file: &File, mode: u32) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o7777 != mode
            || (mode == 0o600 && (!meta.is_file() || meta.nlink() != 1))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn daily(&self, name: &str) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        let file = File::from(openat(
            &self.0,
            name,
            OFlags::CREATE
                | OFlags::RDWR
                | OFlags::APPEND
                | OFlags::NOFOLLOW
                | OFlags::NONBLOCK
                | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        Self::check(&file, 0o600)?;
        Ok(file)
    }

    fn expire(&self, today: Date) -> io::Result<()> {
        use rustix::fs::{AtFlags, Dir, FileType, statat, unlinkat};
        for entry in Dir::read_from(&self.0)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_ok_and(|s| expired(s, today))
                && let Ok(info) = statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)
                && FileType::from_raw_mode(info.st_mode) == FileType::RegularFile
            {
                let _ = unlinkat(&self.0, name, AtFlags::empty());
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
struct Folder {
    path: std::path::PathBuf,
    _held: File,
}

#[cfg(windows)]
impl Folder {
    fn open(data: &Path, create: bool) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let path = data.join("trouble");
        if create {
            platform_windows::fs::private_dir(&path)?;
        }
        // Pin the directory without delete sharing while verifying its ACL
        // and walking it. Open the reparse point itself, never its target.
        let held = File::options()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000 | 0x00200000)
            .open(&path)?;
        platform_windows::fs::private_dir(&path)?;
        Ok(Self { path, _held: held })
    }
    fn daily(&self, name: &str) -> io::Result<File> {
        platform_windows::fs::private_open(&self.path.join(name))
    }
    fn expire(&self, today: Date) -> io::Result<()> {
        use std::os::windows::fs::MetadataExt;
        for entry in std::fs::read_dir(&self.path)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|s| expired(s, today))
                && let Ok(meta) = entry.metadata()
                && meta.is_file()
                && meta.file_attributes() & 0x400 == 0
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }
}
