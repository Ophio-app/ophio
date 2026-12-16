// SPDX-License-Identifier: Apache-2.0
//! Read-only discovery of native Claude Code sessions. A record is not proof
//! that a process is running, that Ophio owns it, or that it can be resumed.
use crate::{
    observed::{MAX_ENTRIES, MAX_METADATA, MAX_RECORDS, timestamp},
    outside_native::{
        Selection, canonical_id, file_timestamp, open_regular, plain_directory, plain_file,
    },
};
use protocol::time::Timestamp;
use serde::Deserialize;
#[cfg(test)]
use std::time::UNIX_EPOCH;
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Metadata authored by Claude Code. No message text or owner identifiers are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeSession {
    pub session_id: String,
    pub cwd: PathBuf,
    pub started_at: Option<Timestamp>,
    pub last_activity: Option<Timestamp>,
    pub title: Option<String>,
    pub git_branch: Option<String>,
    pub entrypoint: Option<String>,
}

#[derive(Debug, Default)]
pub struct ClaudeSessionListing {
    /// Most recently active sessions first.
    pub sessions: Vec<ClaudeSession>,
    /// A discovery limit was reached and some sessions may be absent.
    pub limited: bool,
}

const MAX_FILES: usize = MAX_RECORDS;
const HEAD_BYTES: u64 = MAX_METADATA / 2;
const TAIL_BYTES: u64 = MAX_METADATA - HEAD_BYTES;
const INDEX_NAME: &str = "sessions-index.json";

struct Candidate {
    project: OsString,
    name: OsString,
    modified: Option<SystemTime>,
}

/// List recent sessions under an absolute Claude configuration directory
/// (`~/.claude` by default). The caller chooses whether to set a custom directory.
/// This performs blocking filesystem reads and does not consult Ophio's
/// managed-session store. Callers must reconcile managed sessions by ID.
pub fn list_recent_claude_sessions(claude_config_dir: &Path) -> io::Result<ClaudeSessionListing> {
    list_claude_sessions(claude_config_dir, Selection::Observed)
}

pub(crate) fn list_outside_claude_sessions(
    config: &Path,
    cutoff: Timestamp,
) -> io::Result<ClaudeSessionListing> {
    list_claude_sessions(config, Selection::Recent(cutoff))
}

/// Look for the exact basename in each project. This does not spend the file
/// open budget on other sessions, and validates the ID and folder in the file
/// before giving the same handle to the preview reader.
pub(crate) fn find_claude_session(
    config: &Path,
    id: &str,
) -> io::Result<Option<(ClaudeSession, File)>> {
    if !canonical_id(id) {
        return Ok(None);
    }
    let config: PathBuf = config.components().collect();
    let (candidates, limited) = candidates(&config, Selection::Exact(id))?;
    for candidate in candidates {
        let Ok(mut file) = open_candidate(&config, &candidate) else {
            continue;
        };
        if let Some(session) = read_candidate(&mut file, id)? {
            return Ok(Some((session, file)));
        }
    }
    if limited {
        return Err(crate::outside_native::lookup_limit());
    }
    Ok(None)
}

fn candidates(config: &Path, selection: Selection<'_>) -> io::Result<(Vec<Candidate>, bool)> {
    if !config.is_absolute() || !plain_directory(config)? {
        return Ok((Vec::new(), false));
    }
    let projects = config.join("projects");
    if !plain_directory(&projects)? {
        return Ok((Vec::new(), false));
    }
    let mut candidates = Vec::new();
    let mut remaining = MAX_ENTRIES;
    let mut limited = false;
    let exact_name = match selection {
        Selection::Exact(id) => Some(OsString::from(format!("{id}.jsonl"))),
        _ => None,
    };
    // Only direct children of a project slug are session files. In particular,
    // never descend into a session's subagents directory or try to decode a slug.
    'projects: for project in fs::read_dir(&projects)? {
        if remaining == 0 {
            limited = true;
            break;
        }
        remaining -= 1;
        let Ok(project) = project else { continue };
        let path = project.path();
        if !plain_directory(&path).unwrap_or(false) {
            continue;
        }
        let mut add = |name, path: PathBuf| {
            let Ok(metadata) = path.symlink_metadata() else {
                return;
            };
            let modified = metadata.modified().ok();
            if plain_file(&metadata) && selection.accepts_modified(modified) {
                candidates.push(Candidate {
                    project: project.file_name(),
                    name,
                    modified,
                });
            }
        };
        if let Some(name) = &exact_name {
            add(name.clone(), path.join(name));
            continue;
        }
        let Ok(entries) = fs::read_dir(path) else {
            continue;
        };
        for entry in entries {
            if remaining == 0 {
                limited = true;
                break 'projects;
            }
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if (name == INDEX_NAME && selection.is_observed())
                || session_id(&name).is_some_and(|id| selection.accepts_id(id))
            {
                add(name, entry.path());
            }
        }
    }
    candidates.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.name.cmp(&b.name))
    });
    limited |= candidates.len() > MAX_FILES;
    candidates.truncate(MAX_FILES);
    Ok((candidates, limited))
}

fn list_claude_sessions(
    config: &Path,
    selection: Selection<'_>,
) -> io::Result<ClaudeSessionListing> {
    // Strip trailing separators so the no-follow check sees the directory
    // entry itself, even when the configured path ends with a slash.
    let config: PathBuf = config.components().collect();
    let (candidates, limited) = candidates(&config, selection)?;
    let mut listing = ClaudeSessionListing {
        limited,
        ..ClaudeSessionListing::default()
    };
    let mut transcripts = HashMap::new();
    let mut indexes = HashMap::new();
    // Even a corrupt file costs a slot. At most MAX_FILES * MAX_METADATA bytes
    // are read, regardless of how many records are usable.
    for candidate in candidates {
        let Ok(mut file) = open_candidate(&config, &candidate) else {
            continue;
        };
        if candidate.name == INDEX_NAME {
            let Ok(metadata) = file.metadata() else {
                continue;
            };
            if metadata.len() > MAX_METADATA {
                listing.limited = true;
                continue;
            }
            let mut bytes = Vec::new();
            if file.take(metadata.len()).read_to_end(&mut bytes).is_err() {
                continue;
            }
            if let Ok(index) = serde_json::from_slice::<ClaudeIndex>(&bytes) {
                for session in index
                    .entries
                    .into_iter()
                    .filter_map(|entry| entry.session())
                {
                    indexes.entry(session.session_id.clone()).or_insert(session);
                }
            }
        } else if let Some(id) = session_id(&candidate.name) {
            if transcripts.contains_key(id) {
                continue;
            }
            if let Ok(Some(session)) = read_candidate(&mut file, id) {
                transcripts.insert(id.to_owned(), session);
            }
        }
    }
    // A legacy index is a fallback, not a second row for the same conversation.
    for (id, session) in indexes {
        match transcripts.entry(id) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let transcript = entry.get_mut();
                if transcript.title.is_none() {
                    transcript.title = session.title;
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(session);
            }
        }
    }
    listing.sessions = transcripts.into_values().collect();
    listing.sessions.sort_unstable_by(|a, b| {
        b.last_activity
            .cmp(&a.last_activity)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    listing.limited |= listing.sessions.len() > MAX_RECORDS;
    listing.sessions.truncate(MAX_RECORDS);
    Ok(listing)
}

fn session_id(name: &OsStr) -> Option<&str> {
    let id = name.to_str()?.strip_suffix(".jsonl")?;
    (!id.is_empty() && id.len() <= 256).then_some(id)
}

fn open_candidate(config: &Path, candidate: &Candidate) -> io::Result<File> {
    open_regular(
        config,
        &[OsStr::new("projects"), &candidate.project],
        &candidate.name,
    )
}

fn read_candidate(file: &mut File, id: &str) -> io::Result<Option<ClaudeSession>> {
    let metadata = file.metadata()?;
    let modified = metadata.modified().ok().and_then(file_timestamp);
    read_transcript(file, id, metadata.len(), modified)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeIndex {
    entries: Vec<ClaudeEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeEntry {
    session_id: String,
    project_path: String,
    created: Option<String>,
    modified: Option<String>,
    custom_title: Option<String>,
    summary: Option<String>,
    git_branch: Option<String>,
}

impl ClaudeEntry {
    fn session(self) -> Option<ClaudeSession> {
        let cwd = PathBuf::from(self.project_path);
        if self.session_id.is_empty() || self.session_id.len() > 256 || !cwd.is_absolute() {
            return None;
        }
        let started_at = timestamp(self.created.as_deref());
        Some(ClaudeSession {
            session_id: self.session_id,
            cwd,
            started_at,
            last_activity: timestamp(self.modified.as_deref()).or(started_at),
            title: text(self.custom_title, 1024).or_else(|| text(self.summary, 1024)),
            git_branch: text(self.git_branch, 256),
            entrypoint: None,
        })
    }
}

// Serde skips all unselected fields, including messages, prompts, tool output,
// and account and organization IDs on session-owner records.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptRow {
    #[serde(rename = "type")]
    kind: String,
    session_id: Option<String>,
    cwd: Option<PathBuf>,
    timestamp: Option<String>,
    git_branch: Option<String>,
    entrypoint: Option<String>,
    is_sidechain: Option<bool>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    summary: Option<String>,
}

#[derive(Default)]
struct TranscriptMetadata {
    cwd: Option<PathBuf>,
    started_at: Option<Timestamp>,
    last_timestamp: Option<Timestamp>,
    git_branch: Option<String>,
    entrypoint: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    summary: Option<String>,
}

fn text(value: Option<String>, limit: usize) -> Option<String> {
    let value = value?;
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed.len() <= limit).then(|| trimmed.to_owned())
}

impl TranscriptMetadata {
    fn read(&mut self, bytes: &[u8], id: &str, from_start: bool) {
        for line in bytes.split(|&byte| byte == b'\n') {
            let Ok(row) = serde_json::from_slice::<TranscriptRow>(line) else {
                continue;
            };
            if row.is_sidechain == Some(true) {
                continue;
            }
            // Older summary rows identify a leaf rather than naming a session.
            // Such a row can title a verified session but never establish one.
            let matches = row.session_id.as_deref() == Some(id);
            let (slot, value) = match row.kind.as_str() {
                "session-owner" => continue,
                "custom-title" if matches => (&mut self.custom_title, row.custom_title),
                "ai-title" if matches => (&mut self.ai_title, row.ai_title),
                "summary" if matches || row.session_id.is_none() => {
                    (&mut self.summary, row.summary)
                }
                _ if matches => {
                    let Some(cwd) = row.cwd.filter(|cwd| cwd.is_absolute()) else {
                        continue;
                    };
                    self.cwd.get_or_insert(cwd);
                    if let Some(at) = timestamp(row.timestamp.as_deref()) {
                        if from_start {
                            self.started_at = Some(self.started_at.map_or(at, |prev| prev.min(at)));
                        }
                        self.last_timestamp =
                            Some(self.last_timestamp.map_or(at, |prev| prev.max(at)));
                    }
                    if let Some(branch) = text(row.git_branch, 256) {
                        self.git_branch = Some(branch);
                    }
                    if self.entrypoint.is_none() {
                        self.entrypoint = text(row.entrypoint, 64);
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(title) = text(value, 1024) {
                *slot = Some(title);
            }
        }
    }
}

fn read_transcript(
    file: &mut File,
    id: &str,
    size: u64,
    modified: Option<Timestamp>,
) -> io::Result<Option<ClaudeSession>> {
    let mut bytes = Vec::new();
    let mut metadata = TranscriptMetadata::default();
    if size <= MAX_METADATA {
        file.take(size).read_to_end(&mut bytes)?;
        metadata.read(&bytes, id, true);
    } else {
        file.by_ref().take(HEAD_BYTES).read_to_end(&mut bytes)?;
        if let Some(last_newline) = bytes.iter().rposition(|&byte| byte == b'\n') {
            metadata.read(&bytes[..last_newline], id, true);
        }
        bytes.clear();
        // The first tail bytes may be the end of an arbitrarily large JSON
        // record. Start at the next newline, not at the middle of that record.
        file.seek(SeekFrom::Start(size - TAIL_BYTES))?;
        file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
        if let Some(first_newline) = bytes.iter().position(|&byte| byte == b'\n') {
            metadata.read(&bytes[first_newline + 1..], id, false);
        }
    }
    Ok(metadata.cwd.map(|cwd| ClaudeSession {
        session_id: id.to_owned(),
        cwd,
        started_at: metadata.started_at,
        last_activity: modified.or(metadata.last_timestamp),
        title: metadata
            .custom_title
            .or(metadata.ai_title)
            .or(metadata.summary),
        git_branch: metadata.git_branch,
        entrypoint: metadata.entrypoint,
    }))
}

#[cfg(test)]
#[path = "claude_session_tests.rs"]
mod tests;
