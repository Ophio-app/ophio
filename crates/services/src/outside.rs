// SPDX-License-Identifier: Apache-2.0
//! Reconcile bounded native discovery with the projects and runs Ophio owns.
use crate::{CompanionHub, error, outside_metadata::T3Snapshot};
use ports::harness::OutsideNative;
use protocol::{
    ErrorCode, ProjectId, ProtocolError,
    capability::HarnessKind,
    model::Project,
    outside::{
        ContinueOutside, ContinuedFrom, OutsideConversation, OutsideConversations, OutsidePreview,
        OutsideSource, OutsideStatus,
    },
    time::Timestamp,
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(8);
const RECENT_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const MAX_CONVERSATIONS: usize = 50;
const MAX_OTHER_PROJECTS: usize = 75;

pub(crate) const PENDING: &str = "outside_pending";

/// A new chat can wait in Next up or fail to launch. Do not say it was
/// copied until the harness confirms a different native conversation.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PendingOutside {
    pub(crate) harness: HarnessKind,
    pub(crate) native_session: String,
    source: OutsideSource,
    title: Option<String>,
}

impl PendingOutside {
    pub(crate) fn confirmed(self, at: Timestamp) -> ContinuedFrom {
        ContinuedFrom {
            harness: self.harness,
            native_session: self.native_session,
            source: self.source,
            title: self.title,
            at,
        }
    }
}

pub(crate) fn validate_session(harness: HarnessKind, id: &str) -> Result<(), ProtocolError> {
    if !matches!(harness, HarnessKind::ClaudeCode | HarnessKind::Codex) {
        return Err(error(
            ErrorCode::Unsupported,
            "Only Claude Code and Codex conversations can be continued from another app. Antigravity and other agents aren’t supported.",
        ));
    }
    if id.len() != 36 || !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
        return Err(error(
            ErrorCode::InvalidRequest,
            "This conversation ID is not valid.",
        ));
    }
    Ok(())
}

impl CompanionHub {
    pub(crate) async fn prepare_outside(
        &self,
        project: &Project,
        outside: &ContinueOutside,
    ) -> Result<PendingOutside, ProtocolError> {
        let native = self
            .outside_for_folder(&project.host_path, outside.harness, &outside.native_session)
            .await?;
        let (t3, _) = self.outside_t3_snapshot().await;
        let thread = t3.lookup(native.harness, &native.native_session);
        let title = thread
            .and_then(|t| t.title.as_deref())
            .or(native.title.as_deref());
        Ok(PendingOutside {
            harness: native.harness,
            native_session: native.native_session.clone(),
            source: thread.map_or(native.source, |t| t.source),
            title: title.map(|s| crate::native_text::fit(s.to_owned(), 512)),
        })
    }

    pub(crate) async fn outside_for_folder(
        &self,
        project_folder: &str,
        harness: HarnessKind,
        native_session: &str,
    ) -> Result<OutsideNative, ProtocolError> {
        validate_session(harness, native_session)?;
        if self.read(|r| r.has_native_session(harness, native_session))? {
            return Err(missing_session());
        }
        let source = self.outside_source()?;
        let native =
            tokio::time::timeout(LOOKUP_TIMEOUT, source.outside_find(harness, native_session))
                .await
                .map_err(|_| unavailable_session())?
                .map_err(|_| unavailable_session())?
                .filter(|native| {
                    native.harness == harness && native.native_session == native_session
                })
                .ok_or_else(missing_session)?;
        let folder = PathBuf::from(project_folder);
        tokio::task::spawn_blocking(move || {
            let project = canonical_folder(&folder);
            if project.is_none() || project != canonical_folder(&native.cwd) {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "Choose the project in the exact folder where this conversation started.",
                ));
            }
            Ok(native)
        })
        .await
        .map_err(|_| unavailable_session())?
    }

    pub(crate) async fn outside_preview(
        &self,
        harness: HarnessKind,
        native_session: &str,
        before: Option<Timestamp>,
    ) -> Result<OutsidePreview, ProtocolError> {
        validate_session(harness, native_session)?;
        if self.read(|r| r.has_native_session(harness, native_session))? {
            return Err(missing_session());
        }
        let source = self.outside_source()?;
        let (native, messages, truncated) = tokio::time::timeout(
            LOOKUP_TIMEOUT,
            source.outside_preview(harness, native_session, before),
        )
        .await
        .map_err(|_| unavailable_session())?
        .map_err(|_| unavailable_session())?
        .filter(|(native, _, _)| {
            native.harness == harness && native.native_session == native_session
        })
        .ok_or_else(missing_session)?;
        let projects = self.read(|r| {
            if r.has_native_session(harness, native_session)? {
                return Err(missing_session().into());
            }
            r.list::<Project>("project")
        })?;
        let (t3, _) = self.outside_t3_snapshot().await;
        let conversation = tokio::task::spawn_blocking(move || {
            conversation(native, &Projects::new(projects), &t3)
        })
        .await
        .map_err(|_| unavailable_session())?
        .ok_or_else(missing_session)?;
        Ok(OutsidePreview {
            conversation,
            messages,
            truncated,
        })
    }

    pub(crate) async fn outside_conversations(
        &self,
        project_id: Option<ProjectId>,
    ) -> Result<OutsideConversations, ProtocolError> {
        let source = self.outside_source()?;
        let now = self.inner.clock.now();
        let scan = tokio::time::timeout(LOOKUP_TIMEOUT, source.outside_scan(now))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| ports::harness::OutsideNativeScan {
                error: Some("Øphio couldn’t read outside conversations on this computer. Try again in a moment.".into()),
                ..Default::default()
            });
        let (projects, records) = self.read(|r| {
            if let Some(id) = project_id {
                let _: Project = r.require("project", id)?;
            }
            let mut records = Vec::new();
            for native in scan.records.into_iter().take(512) {
                if native.last_activity.0 >= now.0.saturating_sub(RECENT_MS)
                    && validate_session(native.harness, &native.native_session).is_ok()
                    && !r.has_native_session(native.harness, &native.native_session)?
                {
                    records.push(native);
                }
            }
            Ok((r.list::<Project>("project")?, records))
        })?;
        let (t3, t3_error) = self.outside_t3_snapshot().await;
        tokio::task::spawn_blocking(move || {
            let projects = Projects::new(projects);
            let mut records = records;
            records.sort_by_key(|record| std::cmp::Reverse(record.last_activity));
            let mut seen = HashSet::new();
            let conversations = records
                .into_iter()
                .filter(|r| seen.insert((r.harness, r.native_session.clone())))
                .filter_map(|r| conversation(r, &projects, &t3))
                .filter(|r| {
                    project_id.is_none_or(|p| {
                        r.project_id == Some(p) || r.repository_project_id == Some(p)
                    })
                })
                .take(MAX_CONVERSATIONS)
                .collect();
            let mut seen_folders = HashSet::new();
            let other_projects = t3
                .projects
                .iter()
                .filter_map(|p| {
                    let path = canonical_folder(Path::new(&p.host_path))?;
                    if projects.exact.contains_key(&path) || !seen_folders.insert(path) {
                        return None;
                    }
                    let mut project = p.clone();
                    project.host_path = path_text(Path::new(&p.host_path))?;
                    project.name = crate::native_text::fit(p.name.clone(), 512);
                    Some(project)
                })
                .take(MAX_OTHER_PROJECTS)
                .collect();
            let mut notes = [scan.error, t3_error].into_iter().flatten();
            let error = notes.next().map(|first| match notes.next() {
                Some(second) => format!("{first} {second}"),
                None => first,
            });
            OutsideConversations {
                checked_at: Some(now),
                conversations,
                other_projects,
                error,
            }
        })
        .await
        .map_err(|_| unavailable_session())
    }
}

fn missing_session() -> ProtocolError {
    error(
        ErrorCode::NotFound,
        "This outside conversation isn’t on this computer or already belongs to Øphio.",
    )
}

fn unavailable_session() -> ProtocolError {
    error(
        ErrorCode::TemporarilyUnavailable,
        "Øphio couldn’t read this outside conversation. Try again in a moment.",
    )
}

fn path_text(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    (text.len() <= 4_096 && !text.contains(char::is_control)).then(|| text.to_owned())
}

fn conversation(
    native: OutsideNative,
    projects: &Projects,
    t3: &T3Snapshot,
) -> Option<OutsideConversation> {
    let cwd = path_text(&native.cwd)?;
    let canonical = canonical_folder(&native.cwd);
    let project_id = canonical
        .as_ref()
        .and_then(|p| projects.exact.get(p))
        .copied();
    let repository_project_id = if project_id.is_none() {
        canonical
            .as_deref()
            .and_then(git_common_dir)
            .and_then(|dir| projects.repositories.get(&dir))
            .copied()
    } else {
        None
    };
    let thread = t3.lookup(native.harness, &native.native_session);
    let status = thread.and_then(|t| t.status);
    let title = thread
        .and_then(|t| t.title.as_deref())
        .or(native.title.as_deref());
    Some(OutsideConversation {
        harness: native.harness,
        native_session: native.native_session,
        title: title.map(|s| crate::native_text::fit(s.to_owned(), 512)),
        cwd,
        project_id,
        repository_project_id,
        source: thread.map_or(native.source, |t| t.source),
        branch: native.branch.map(|s| crate::native_text::fit(s, 256)),
        last_activity: native.last_activity,
        busy: native.busy || status == Some(OutsideStatus::Working),
        status,
        open_link: thread.and_then(|t| t.open_link.clone()),
    })
}

pub(crate) fn canonical_folder(path: &Path) -> Option<PathBuf> {
    let path = ports::library::canonical(path).ok()?;
    path.is_dir().then_some(path)
}

fn read_pointer(file: &Path) -> Option<String> {
    if !fs::symlink_metadata(file).ok()?.is_file() {
        return None;
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    let file = options.open(file).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    (file.take(4_097).read_to_string(&mut text).ok()? <= 4_096).then_some(text)
}

/// Git keeps a linked worktree’s .git file pointing to its own metadata,
/// with a commondir file there pointing back to the main repository. Read
/// only those pointers so discovery doesn't run Git or look in parent folders.
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    let directory = if dot.is_dir() {
        canonical_folder(&dot)?
    } else {
        let text = read_pointer(&dot)?;
        let gitdir = text
            .trim_end_matches(['\r', '\n'])
            .strip_prefix("gitdir: ")?;
        if gitdir.is_empty() || gitdir.contains(char::is_control) {
            return None;
        }
        canonical_folder(&root.join(gitdir))?
    };
    let common = directory.join("commondir");
    match common.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(directory),
        _ => {
            let text = read_pointer(&common)?;
            let text = text.trim_end_matches(['\r', '\n']);
            if text.is_empty() || text.contains(char::is_control) {
                return None;
            }
            canonical_folder(&directory.join(text))
        }
    }
}

struct Projects {
    exact: HashMap<PathBuf, ProjectId>,
    repositories: HashMap<PathBuf, ProjectId>,
}

impl Projects {
    fn new(mut projects: Vec<Project>) -> Self {
        projects.sort_by_key(|p| p.project_id.to_string());
        let mut exact = HashMap::new();
        let mut repositories = HashMap::new();
        for project in projects {
            if let Some(folder) = canonical_folder(Path::new(&project.host_path)) {
                if let Some(repo) = git_common_dir(&folder) {
                    repositories.entry(repo).or_insert(project.project_id);
                }
                exact.entry(folder).or_insert(project.project_id);
            }
        }
        Self {
            exact,
            repositories,
        }
    }
}
