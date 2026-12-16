// SPDX-License-Identifier: Apache-2.0
use crate::{
    Core, State,
    antigravity::{
        ANTIGRAVITY_BUILTIN_SKILLS, ANTIGRAVITY_CONFIG_FILES, ANTIGRAVITY_CONFIG_SWITCHES,
        ANTIGRAVITY_CUSTOMIZATION_DIRS, ANTIGRAVITY_GLOBAL_CONFIG, ANTIGRAVITY_INSTRUCTION_FILES,
        ANTIGRAVITY_PROJECT_CONFIGS, ANTIGRAVITY_SETTINGS, is_project_config_name,
    },
    decode,
    path::{Root, normalize},
    revision,
};
use ports::library::{LibraryError, RootSpec};
use protocol::{
    capability::HarnessKind,
    ids::LibraryRootId,
    library::{InstructionScope, InstructionSource, InstructionState, RootKind},
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Host-supplied native discovery settings. No environment or credential/config
/// files are read to infer these values; the caller supplies effective settings.
#[derive(Debug, Clone)]
pub struct InstructionConfig {
    pub home: PathBuf,
    pub claude_home: PathBuf,
    pub codex_home: PathBuf,
    pub project_doc_max_bytes: usize,
    pub project_doc_fallback_filenames: Vec<String>,
    /// Optional boundary for isolated fixtures or a restricted inspector.
    pub ancestor_boundary: Option<PathBuf>,
}
impl InstructionConfig {
    pub fn antigravity_home(&self) -> PathBuf {
        self.home.join(".gemini")
    }

    pub fn new(home: PathBuf) -> Self {
        Self {
            claude_home: home.join(".claude"),
            codex_home: home.join(".codex"),
            home,
            project_doc_max_bytes: 32 * 1024,
            project_doc_fallback_filenames: Vec::new(),
            ancestor_boundary: None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedRoot {
    pub path: PathBuf,
    pub kind: RootKind,
    pub harness: HarnessKind,
}

pub(crate) fn suggested_roots(config: &InstructionConfig, project: &Path) -> Vec<SuggestedRoot> {
    let candidates = [
        (
            config.claude_home.join("skills"),
            RootKind::Skills,
            HarnessKind::ClaudeCode,
        ),
        (
            config.claude_home.join("agents"),
            RootKind::Agents,
            HarnessKind::ClaudeCode,
        ),
        (
            under(project, ".claude/skills"),
            RootKind::Skills,
            HarnessKind::ClaudeCode,
        ),
        (
            under(project, ".claude/agents"),
            RootKind::Agents,
            HarnessKind::ClaudeCode,
        ),
        (
            under(&config.home, ".agents/skills"),
            RootKind::Skills,
            HarnessKind::Codex,
        ),
        (
            under(project, ".agents/skills"),
            RootKind::Skills,
            HarnessKind::Codex,
        ),
        (
            config.codex_home.join("skills"),
            RootKind::Skills,
            HarnessKind::Codex,
        ),
    ];
    let gemini = config.antigravity_home();
    let global = is_directory(&gemini).then(|| gemini.join(ANTIGRAVITY_GLOBAL_CONFIG));
    let antigravity = global
        .into_iter()
        .chain(ANTIGRAVITY_CUSTOMIZATION_DIRS.map(|name| project.join(name)))
        .filter(|directory| is_directory(directory))
        .flat_map(|directory| {
            [("skills", RootKind::Skills), ("agents", RootKind::Agents)]
                .map(|(name, kind)| (directory.join(name), kind, HarnessKind::Antigravity))
        });
    candidates
        .into_iter()
        .chain(antigravity)
        .filter(|(p, _, _)| is_directory(p))
        .map(|(path, kind, harness)| SuggestedRoot {
            path,
            kind,
            harness,
        })
        .collect()
}

fn is_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !crate::path::is_link(&m))
}

struct Inspector<'a> {
    core: &'a Core,
    state: &'a State,
    harness: HarnessKind,
    loaded: &'a [PathBuf],
    out: Vec<InstructionSource>,
    visited: HashSet<PathBuf>,
}
impl Inspector<'_> {
    fn registered_root(&self, path: &Path) -> Option<(&Arc<Root>, PathBuf, String)> {
        let mut matches = self
            .state
            .roots
            .values()
            .filter_map(|root| root.within(path).map(|(base, rel)| (root, base, rel)));
        if self.harness != HarnessKind::Antigravity {
            return matches.next();
        }
        // Codex and Antigravity share `.agents/skills`. Prefer an Antigravity
        // grant over a generic or another harness's root.
        matches.min_by_key(|(root, _, _)| match root.spec.harness {
            Some(HarnessKind::Antigravity) => 0,
            None => 1,
            Some(_) => 2,
        })
    }

    fn native_root(&self, path: &Path) -> Option<Root> {
        let config = &self.core.config.instructions;
        let homes = [
            config.claude_home.clone(),
            config.codex_home.clone(),
            under(&config.home, ".agents/skills"),
        ];
        let gemini = config.antigravity_home();
        let home = if self.harness == HarnessKind::Antigravity {
            let relative = path.strip_prefix(&gemini).ok()?;
            let config_dir = Path::new(ANTIGRAVITY_GLOBAL_CONFIG);
            let allowed = ANTIGRAVITY_INSTRUCTION_FILES
                .into_iter()
                .any(|name| relative == Path::new(name) || relative == config_dir.join(name))
                || ["rules", "skills", "agents"]
                    .into_iter()
                    .any(|name| relative.starts_with(config_dir.join(name)))
                || relative.starts_with(ANTIGRAVITY_BUILTIN_SKILLS)
                || relative == Path::new(ANTIGRAVITY_SETTINGS)
                || relative == Path::new(ANTIGRAVITY_CONFIG_SWITCHES)
                || relative.starts_with(config_dir.join("hooks"))
                || relative.starts_with(ANTIGRAVITY_PROJECT_CONFIGS)
                || ANTIGRAVITY_CONFIG_FILES
                    .into_iter()
                    .any(|name| relative == config_dir.join(name));
            allowed.then_some(&gemini)?
        } else {
            homes.iter().find(|home| path.starts_with(home))?
        };
        Root::new(RootSpec {
            root_id: LibraryRootId::new(),
            label: String::new(),
            path: home.clone(),
            kind: RootKind::Instructions,
            writable: false,
            project_id: None,
            harness: Some(self.harness),
            only: None,
        })
        .ok()
    }

    fn observe(
        &self,
        path: &Path,
    ) -> (
        InstructionState,
        Option<Vec<u8>>,
        Option<LibraryRootId>,
        Option<String>,
    ) {
        if let Some((root, _, relative)) = self.registered_root(path) {
            let read = root
                .parent(&relative)
                .and_then(|(dir, name)| {
                    crate::path::read_file(&dir, &name, self.core.config.max_file_bytes)
                })
                .map(|p| p.0);
            return observation(read, Some(root.spec.root_id), Some(relative));
        }
        // The instruction inspector may read only documented instruction/resource
        // names in explicitly supplied native homes. It never reads auth/config.
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            && let Some(root) = self.native_root(path)
            && let Some((_, relative)) = root.within(path)
        {
            let read = root
                .parent(&relative)
                .and_then(|(dir, name)| {
                    crate::path::read_file(&dir, &name, self.core.config.max_file_bytes)
                })
                .map(|p| p.0);
            return observation(read, None, None);
        }
        // Elsewhere, such as the project's ancestors above every Library root,
        // a candidate is only checked for existence and never opened: an absent
        // one is missing, and one that is present stays unknown.
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (InstructionState::Missing, None, None, None)
            }
            _ => (InstructionState::Unknown, None, None, None),
        }
    }

    /// `applies` is false for a source runs of this project do not read.
    fn add(
        &mut self,
        path: PathBuf,
        scope: InstructionScope,
        label: String,
        depth: usize,
        imports: bool,
        applies: bool,
    ) -> Option<usize> {
        if self.out.len() >= 1024 || !self.visited.insert(path.clone()) {
            return None;
        }
        let (mut state, bytes, root_id, relative) = self.observe(&path);
        if self.loaded.iter().any(|p| p == &path) {
            state = InstructionState::Loaded;
        } else if !applies && state != InstructionState::Missing {
            state = InstructionState::NotApplied;
        }
        let len = bytes.as_ref().map(Vec::len);
        self.out.push(InstructionSource {
            label,
            root_id,
            path: relative,
            host_path: path.to_str().map(str::to_owned),
            harness: self.harness,
            scope,
            state,
            revision_at_start: None,
            current_revision: bytes.as_ref().map(|b| revision(b)),
            size: len.map(|n| n as u64),
            loaded_reported: self.loaded.iter().any(|p| p == &path),
            disabled: false,
        });
        if imports
            && depth < 4
            && let Some(bytes) = bytes
            && let Ok((text, _, _)) = decode(&bytes)
        {
            for import in imports_in(text) {
                let import = if let Some(relative) = import.strip_prefix("~/") {
                    self.core.config.instructions.home.join(relative)
                } else if Path::new(&import).is_absolute() {
                    PathBuf::from(import)
                } else {
                    path.parent().unwrap_or(Path::new("")).join(import)
                };
                // Resolve lexical parent components without following a symlink.
                let Some(import) = lexical_absolute(&import) else {
                    continue;
                };
                self.add(
                    import,
                    scope,
                    "Imported instructions".into(),
                    depth + 1,
                    true,
                    applies,
                );
            }
        }
        len
    }

    /// A settings file is listed by whether it exists; it is never read.
    fn setting(
        &mut self,
        path: PathBuf,
        label: &str,
        applies: bool,
        workspace_customization: Option<&Root>,
    ) {
        if self.out.len() >= 1024 || !self.visited.insert(path.clone()) {
            return;
        }
        let status = if self.harness == HarnessKind::Antigravity {
            if let Some((root, _, relative)) = self.registered_root(&path) {
                setting_status(root, &relative)
            } else if let Some(root) = self.native_root(&path)
                && let Some((_, relative)) = root.within(&path)
            {
                setting_status(&root, &relative)
            } else if let Some(root) = workspace_customization
                && let Some((_, relative)) = root.within(&path)
            {
                setting_status(root, &relative)
            } else {
                // No grant or native folder we can safely inspect. Don't follow
                // ambient parent paths to check for a configuration file.
                Err(LibraryError::NotEditable)
            }
        } else {
            std::fs::metadata(&path)
                .map(|m| m.is_file())
                .map_err(crate::path::io_error)
        };
        let state = match status {
            Ok(true) if applies => InstructionState::Discovered,
            Ok(true) => InstructionState::NotApplied,
            Err(LibraryError::NotFound) => InstructionState::Missing,
            _ => InstructionState::Unknown,
        };
        self.out.push(InstructionSource {
            label: label.into(),
            root_id: None,
            path: None,
            host_path: path.to_str().map(str::to_owned),
            harness: self.harness,
            scope: InstructionScope::Settings,
            state,
            revision_at_start: None,
            current_revision: None,
            size: None,
            loaded_reported: false,
            disabled: false,
        });
    }

    fn antigravity_customizations(&mut self, directory: &Path, scope: InstructionScope) {
        // Like Claude's project settings, identify workspace settings even
        // when their folder was not shared in Library. Pin the directory only
        // for the existence check; never register this as a Library grant.
        let workspace = (scope != InstructionScope::User)
            .then(|| {
                Root::new(RootSpec {
                    root_id: LibraryRootId::new(),
                    label: String::new(),
                    path: directory.to_owned(),
                    kind: RootKind::Instructions,
                    writable: false,
                    project_id: None,
                    harness: Some(self.harness),
                    only: Some(
                        ANTIGRAVITY_CONFIG_FILES
                            .into_iter()
                            .chain(["hooks"])
                            .map(str::to_owned)
                            .collect(),
                    ),
                })
                .ok()
            })
            .flatten();
        for name in ANTIGRAVITY_CONFIG_FILES {
            self.setting(directory.join(name), name, true, workspace.as_ref());
        }
        self.antigravity_setting_files(&directory.join("hooks"), workspace.as_ref(), false);
        for (folder, scope, depth, label) in [
            ("rules", scope, 0, "Antigravity rule"),
            ("skills", InstructionScope::Skill, 1, "Available skill"),
            ("agents", InstructionScope::Agent, 0, "Agent definition"),
        ] {
            self.resource_files(&directory.join(folder), scope, true, Some((depth, label)));
        }
    }

    /// Inventory names only. Bound the scan, and never follow a link or read
    /// hook contents or project settings even when a shared root reaches them.
    fn antigravity_setting_files(
        &mut self,
        directory: &Path,
        workspace: Option<&Root>,
        projects: bool,
    ) {
        let native;
        let root = if let Some((root, _, _)) = self.registered_root(directory) {
            root.as_ref()
        } else if let Some(root) = workspace {
            root
        } else {
            native = self.native_root(directory);
            let Some(root) = native.as_ref() else { return };
            root
        };
        let Some((base, relative)) = root.within(directory) else {
            return;
        };
        let mut pending = vec![(relative, 0)];
        let mut remaining = 4096;
        let mut found = Vec::new();
        while let Some((relative, depth)) = pending.pop() {
            let Ok(dir) = root.directory(&relative) else {
                continue;
            };
            let Ok(entries) = dir.entries() else { continue };
            for entry in entries.take(remaining) {
                remaining -= 1;
                let Ok(entry) = entry else { continue };
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !normalize(&name).is_ok_and(|normal| normal == name) {
                    continue;
                }
                let Ok(meta) = dir.symlink_metadata(&name) else {
                    continue;
                };
                let path = if relative.is_empty() {
                    name
                } else {
                    format!("{relative}/{name}")
                };
                if meta.is_dir() && !meta.file_type().is_symlink() && !projects && depth < 16 {
                    pending.push((path, depth + 1));
                } else if meta.is_file()
                    && !meta.file_type().is_symlink()
                    && (!projects
                        || Path::new(&path)
                            .file_name()
                            .is_some_and(is_project_config_name))
                {
                    found.push(under(&base, &path));
                }
            }
            if remaining == 0 {
                break;
            }
        }
        found.sort();
        let label = if projects {
            "Antigravity project settings"
        } else {
            "Antigravity hook"
        };
        for path in found {
            self.setting(path, label, true, workspace);
        }
    }

    fn resources(&mut self, directory: &Path, scope: InstructionScope, applies: bool) {
        self.resource_files(directory, scope, applies, None);
    }

    fn resource_files(
        &mut self,
        directory: &Path,
        scope: InstructionScope,
        applies: bool,
        antigravity: Option<(usize, &'static str)>,
    ) {
        let anchor = self
            .registered_root(directory)
            .map(|(root, _, _)| Arc::clone(root))
            .or_else(|| self.native_root(directory).map(Arc::new));
        let Some(root) = anchor else { return };
        let Some((base, relative)) = root.within(directory) else {
            return;
        };
        let mut pending = vec![(relative, 0)];
        let mut count = 0;
        let mut paths = Vec::new();
        while let Some((relative, depth)) = pending.pop() {
            if count >= 4096 {
                break;
            }
            let Ok(dir) = root.directory(&relative) else {
                continue;
            };
            let Ok(entries) = dir.entries() else { continue };
            for entry in entries.take(4096 - count).flatten() {
                count += 1;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(meta) = dir.symlink_metadata(&name) else {
                    continue;
                };
                let path = if relative.is_empty() {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() && depth < antigravity.map_or(16, |(depth, _)| depth) {
                    pending.push((path, depth + 1));
                } else if meta.is_file()
                    && if scope == InstructionScope::Skill {
                        name == "SKILL.md" && (antigravity.is_none() || depth == 1)
                    } else {
                        name.ends_with(".md")
                    }
                {
                    paths.push(under(&base, &path));
                }
            }
        }
        paths.sort();
        for path in paths {
            self.add(
                path,
                scope,
                antigravity
                    .map(|(_, label)| label)
                    .unwrap_or(match scope {
                        InstructionScope::Skill => "Available skill",
                        _ => "Agent definition",
                    })
                    .into(),
                0,
                false,
                applies,
            );
        }
    }
}

fn setting_status(root: &Root, relative: &str) -> Result<bool, LibraryError> {
    let (dir, name) = root.parent(relative)?;
    let metadata = dir.symlink_metadata(name).map_err(crate::path::io_error)?;
    root.verify_parent(relative, &dir)?;
    Ok(metadata.is_file() && !metadata.file_type().is_symlink())
}

fn observation(
    result: Result<Vec<u8>, ports::library::LibraryError>,
    root: Option<LibraryRootId>,
    path: Option<String>,
) -> (
    InstructionState,
    Option<Vec<u8>>,
    Option<LibraryRootId>,
    Option<String>,
) {
    match result {
        Ok(bytes) => (InstructionState::Discovered, Some(bytes), root, path),
        Err(ports::library::LibraryError::NotFound) => {
            (InstructionState::Missing, None, root, path)
        }
        Err(_) => (InstructionState::Unknown, None, root, path),
    }
}

pub(crate) fn sources(
    core: &Core,
    state: &State,
    project: &Path,
    harness: HarnessKind,
    loaded: &[PathBuf],
    project_settings: bool,
) -> Vec<InstructionSource> {
    let Some(project) = lexical_absolute(project) else {
        return Vec::new();
    };
    let config = &core.config.instructions;
    let mut inspector = Inspector {
        core,
        state,
        harness,
        loaded,
        out: Vec::new(),
        visited: HashSet::new(),
    };
    let mut ancestors: Vec<_> = project
        .ancestors()
        .take(128)
        .take_while(|p| {
            config
                .ancestor_boundary
                .as_ref()
                .is_none_or(|bound| p.starts_with(bound))
        })
        .map(Path::to_owned)
        .collect();
    let repo = ancestors
        .iter()
        .find(|p| p.join(".git").exists())
        .cloned()
        .unwrap_or_else(|| project.clone());
    ancestors.reverse();
    match harness {
        HarnessKind::ClaudeCode => {
            inspector.add(
                config.claude_home.join("CLAUDE.md"),
                InstructionScope::User,
                "User instructions".into(),
                0,
                true,
                true,
            );
            for directory in &ancestors {
                let scope = if directory == &repo {
                    InstructionScope::Project
                } else {
                    InstructionScope::Directory
                };
                for name in ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"] {
                    // Without the project's settings, Claude Code reads only the
                    // project folder's own shared instructions.
                    let applies =
                        project_settings || (directory == &project && name != "CLAUDE.local.md");
                    inspector.add(under(directory, name), scope, name.into(), 0, true, applies);
                }
            }
            inspector.resources(
                &config.claude_home.join("skills"),
                InstructionScope::Skill,
                true,
            );
            inspector.resources(
                &config.claude_home.join("agents"),
                InstructionScope::Agent,
                true,
            );
            for directory in ancestors.iter().filter(|p| p.starts_with(&repo)) {
                inspector.resources(
                    &under(directory, ".claude/skills"),
                    InstructionScope::Skill,
                    project_settings,
                );
                inspector.resources(
                    &under(directory, ".claude/agents"),
                    InstructionScope::Agent,
                    project_settings,
                );
            }
            for (name, label) in [
                (".claude/settings.json", "Project settings"),
                (".claude/settings.local.json", "Local project settings"),
            ] {
                inspector.setting(under(&project, name), label, project_settings, None);
            }
        }
        HarnessKind::Codex => {
            let mut remaining = config.project_doc_max_bytes;
            let dirs = std::iter::once((config.codex_home.clone(), InstructionScope::User)).chain(
                ancestors
                    .into_iter()
                    .filter(|p| p.starts_with(&repo))
                    .map(|p| {
                        let scope = if p == repo {
                            InstructionScope::Project
                        } else {
                            InstructionScope::Directory
                        };
                        (p, scope)
                    }),
            );
            for (directory, scope) in dirs {
                let mut candidates = vec!["AGENTS.override.md".to_owned(), "AGENTS.md".to_owned()];
                if scope != InstructionScope::User {
                    candidates.extend(
                        config
                            .project_doc_fallback_filenames
                            .iter()
                            .filter(|n| normalize(n).is_ok_and(|v| v == **n && !v.contains('/')))
                            .cloned(),
                    );
                }
                // A candidate that exists but can't be read may be the one Codex
                // uses, so it is shown rather than a missing fallback.
                let selected = candidates
                    .iter()
                    .map(|name| directory.join(name))
                    .find(|p| match inspector.observe(p) {
                        (_, Some(bytes), ..) => !bytes.is_empty(),
                        (state, None, ..) => state == InstructionState::Unknown,
                    });
                let path = selected.unwrap_or_else(|| directory.join("AGENTS.md"));
                let length = inspector.observe(&path).1.map(|b| b.len()).unwrap_or(0);
                let used = length.min(remaining);
                let label = if length > used {
                    format!("Instructions ({used} of {length} bytes within configured limit)")
                } else {
                    "Instructions".into()
                };
                let index = inspector.out.len();
                inspector.add(path, scope, label, 0, false, true);
                if remaining == 0
                    && length > 0
                    && let Some(item) = inspector.out.get_mut(index)
                    && item.state != InstructionState::Loaded
                {
                    item.state = InstructionState::Unknown;
                }
                remaining = remaining.saturating_sub(used);
            }
        }
        HarnessKind::Antigravity => {
            let home = config.antigravity_home();
            let global = home.join(ANTIGRAVITY_GLOBAL_CONFIG);
            for directory in [&home, &global] {
                for name in ANTIGRAVITY_INSTRUCTION_FILES {
                    inspector.add(
                        directory.join(name),
                        InstructionScope::User,
                        name.into(),
                        0,
                        false,
                        true,
                    );
                }
            }
            // These are displayed from broadest to nearest; the list does not
            // claim prompt insertion order or choose between the two basenames.
            for directory in ancestors.iter().filter(|p| p.starts_with(&repo)) {
                let scope = if directory == &repo {
                    InstructionScope::Project
                } else {
                    InstructionScope::Directory
                };
                for name in ANTIGRAVITY_INSTRUCTION_FILES {
                    inspector.add(directory.join(name), scope, name.into(), 0, false, true);
                }
                for dot_dir in ANTIGRAVITY_CUSTOMIZATION_DIRS {
                    let customization = directory.join(dot_dir);
                    if is_directory(&customization) {
                        inspector.antigravity_customizations(&customization, scope);
                    }
                }
            }
            inspector.setting(
                under(&home, ANTIGRAVITY_SETTINGS),
                "CLI settings",
                true,
                None,
            );
            inspector.setting(
                under(&home, ANTIGRAVITY_CONFIG_SWITCHES),
                "Antigravity plugin switches",
                true,
                None,
            );
            inspector.antigravity_setting_files(
                &home.join(ANTIGRAVITY_PROJECT_CONFIGS),
                None,
                true,
            );
            inspector.antigravity_customizations(&global, InstructionScope::User);
            inspector.resource_files(
                &under(&home, ANTIGRAVITY_BUILTIN_SKILLS),
                InstructionScope::Skill,
                true,
                Some((1, "Bundled skill")),
            );
        }
        _ => {
            // No guessed native discovery rules for terminal-only harnesses.
            for path in loaded {
                inspector.add(
                    path.clone(),
                    InstructionScope::Directory,
                    "Harness-reported source".into(),
                    0,
                    false,
                    true,
                );
            }
        }
    }
    for path in loaded {
        if !inspector.visited.contains(path) {
            inspector.add(
                path.clone(),
                InstructionScope::Directory,
                "Harness-reported source".into(),
                0,
                false,
                true,
            );
        }
    }
    inspector.out
}

/// `relative`, written with `/`, inside `directory`. Each part is joined on
/// its own, so a Windows path the phone shows uses one separator throughout.
fn under(directory: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(directory.to_owned(), |path, part| path.join(part))
}

fn lexical_absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.to_str().is_none() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    Some(out)
}

/// Conservative import tokenizer: skip fenced and inline code, accept standalone
/// @paths and quoted paths, never treat email addresses as imports.
fn imports_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    let mut comment = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if trimmed.starts_with("<!--") {
            comment = true;
        }
        if comment {
            if line.contains("-->") {
                comment = false;
            }
            continue;
        }
        let mut code = false;
        let chars: Vec<_> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '`' {
                code = !code;
            }
            if !code
                && chars[i] == '@'
                && (i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(')
            {
                i += 1;
                let quoted = chars.get(i) == Some(&'"');
                if quoted {
                    i += 1;
                }
                let start = i;
                while i < chars.len()
                    && if quoted {
                        chars[i] != '"'
                    } else {
                        !chars[i].is_whitespace() && !matches!(chars[i], ')' | '`' | ',' | ';')
                    }
                {
                    i += 1;
                }
                let path: String = chars[start..i].iter().collect();
                if !path.is_empty() {
                    out.push(path);
                }
                // What ended the path is read next: a backtick still opens or
                // closes a code span.
                continue;
            }
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod import_tests {
    use super::imports_in;

    // The character that ends an import's path is read like any other, so a
    // backtick right after one still opens or closes a code span.
    #[test]
    fn the_character_after_an_import_still_counts() {
        assert_eq!(imports_in("@a.md`x` @b.md"), ["a.md", "b.md"]);
        assert_eq!(imports_in("@a.md` @b.md`"), ["a.md"]);
        assert_eq!(imports_in("(@a.md) @b.md; `@c.md`"), ["a.md", "b.md"]);
        assert_eq!(imports_in("@\"with space.md\"`@c.md`"), ["with space.md"]);
    }
}
