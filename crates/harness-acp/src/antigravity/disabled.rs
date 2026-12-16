// SPDX-License-Identifier: Apache-2.0
//! Keep disabled Library items out of Antigravity without rewriting the
//! person's files. For agy 1.5.13, no verified process-level setting skips an
//! individual customization. Refuse the launch rather than leave it visible.
use ports::{Disabled, DisabledEntry, HarnessError, RunSpec};
use protocol::capability::HarnessKind;
use std::path::{Path, PathBuf};

const DOCS: [&str; 2] = ["GEMINI.md", "AGENTS.md"];
const CUSTOMIZATIONS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

pub(crate) struct Launch {
    /// ACP subcommand arguments, after `acp`. No top-level flags are needed.
    pub args: Vec<String>,
    pub instructions: Option<String>,
}

pub(crate) fn launch(spec: &RunSpec) -> Result<Launch, HarnessError> {
    check(&spec.cwd, &spec.disabled, super::gemini_home().as_deref())?;
    Ok(Launch {
        args: Vec::new(),
        instructions: None,
    })
}

/// Per-process arguments that keep an interactive agy terminal from what is
/// disabled in Ophio.
pub fn terminal_arguments(cwd: &Path, disabled: &Disabled) -> Result<Vec<String>, HarnessError> {
    terminal_arguments_at(cwd, disabled, super::gemini_home().as_deref())
}

/// [`terminal_arguments`] with agy's own folder given, for checks that keep
/// away from the person's.
#[doc(hidden)]
pub fn terminal_arguments_at(
    cwd: &Path,
    disabled: &Disabled,
    home: Option<&Path>,
) -> Result<Vec<String>, HarnessError> {
    check(cwd, disabled, home)?;
    Ok(Vec::new())
}

fn document(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| DOCS.contains(&name))
}

fn real(path: &Path) -> PathBuf {
    ports::library::canonical(path).unwrap_or_else(|_| path.to_owned())
}

// A path may have been discovered by Codex (notably AGENTS.md and
// .agents/skills), so the Antigravity guard must also match by location.
struct Discovery<'a> {
    cwd: &'a Path,
    root: &'a Path,
    home: Option<&'a Path>,
}

impl Discovery<'_> {
    fn applies(&self, path: &Path) -> bool {
        let is_under = |base: &Path| path.starts_with(base) || path.starts_with(real(base));
        if let Some(home) = self.home
            && (is_under(&home.join("config"))
                || is_under(&home.join("antigravity-cli/builtin/skills"))
                || path == home.join("antigravity-cli/settings.json")
                || (document(path) && path.parent().is_some_and(|p| p == home || p == real(home))))
        {
            return true;
        }
        let related = |anchor: &Path| {
            anchor.starts_with(self.root)
                && (self.cwd.starts_with(anchor) || anchor.starts_with(self.cwd))
        };
        if document(path) && path.parent().is_some_and(related) {
            return true;
        }
        path.ancestors().skip(1).any(|p| {
            p.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| CUSTOMIZATIONS.contains(&name))
                && p.parent().is_some_and(related)
        })
    }

    fn shared_document(&self, path: &Path) -> Option<String> {
        // A previously disabled file can later be linked at one of agy's
        // instruction paths, even if the file itself has a different name.
        let target = real(path);
        self.cwd
            .ancestors()
            .take_while(|dir| dir.starts_with(self.root))
            .map(Path::to_path_buf)
            .chain(
                self.home
                    .into_iter()
                    .flat_map(|home| [home.to_owned(), home.join("config")]),
            )
            .flat_map(|dir| DOCS.map(|name| dir.join(name)))
            .find(|candidate| real(candidate) == target)
            .map(|candidate| shown(&candidate))
    }
}

fn shown(path: &Path) -> String {
    // Keep enough context to distinguish similarly named plugin manifests.
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    if matches!(name.as_ref(), "plugin.json" | "SKILL.md")
        && let Some(parent) = path.parent().and_then(Path::file_name)
    {
        return format!("{}/{}", parent.to_string_lossy(), name);
    }
    name.into_owned()
}

fn refused(name: &str) -> HarnessError {
    HarnessError::Unsupported(format!(
        "Antigravity cannot start because ‘{name}’ is disabled in Ophio. Antigravity cannot hide that item for just this run. Enable it in Library or choose another agent."
    ))
}

fn check(cwd: &Path, disabled: &Disabled, home: Option<&Path>) -> Result<(), HarnessError> {
    if !cwd.is_dir() {
        return Err(HarnessError::Protocol(
            "Antigravity working directory does not exist".into(),
        ));
    }
    if disabled.is_empty() {
        return Ok(());
    }
    let resolved = real(cwd);
    fn checkout_root(cwd: &Path) -> &Path {
        cwd.ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(cwd)
    }
    let contexts = [
        Discovery {
            cwd,
            root: checkout_root(cwd),
            home,
        },
        Discovery {
            cwd: &resolved,
            root: checkout_root(&resolved),
            home,
        },
    ];
    let applies = |path: &Path| contexts.iter().any(|context| context.applies(path));
    let applies_to_entry = |entry: &&DisabledEntry| {
        entry.harness == Some(HarnessKind::Antigravity) || applies(&entry.path)
    };
    if let Some(entry) = disabled
        .skills
        .iter()
        .chain(&disabled.agents)
        .find(applies_to_entry)
    {
        return Err(refused(&entry.name));
    }
    for file in &disabled.files {
        if applies(file) {
            return Err(refused(&shown(file)));
        }
        if let Some(name) = contexts
            .iter()
            .find_map(|context| context.shared_document(file))
        {
            return Err(refused(&name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_disabled_antigravity_items_without_modifying_them() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join(".gemini");
        let cwd = tmp.path().join("checkout/nested");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir(tmp.path().join("checkout/.git")).unwrap();
        for path in [
            home.join("GEMINI.md"),
            home.join("config/rules/team.md"),
            home.join("config/plugins.json"),
            home.join("antigravity-cli/settings.json"),
            tmp.path().join("checkout/AGENTS.md"),
            cwd.join(".agent/hooks.json"),
            cwd.join("child/.agents/rules/review.md"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "keep this on disk").unwrap();
            let disabled = Disabled {
                files: vec![path.clone()],
                ..Disabled::default()
            };
            let error = terminal_arguments_at(&cwd, &disabled, Some(&home)).unwrap_err();
            assert!(error.to_string().contains(&shown(&path)), "{error}");
            assert_eq!(std::fs::read_to_string(path).unwrap(), "keep this on disk");
        }
    }

    #[test]
    fn refuses_our_skills_agents_and_shared_skills_but_not_unrelated_items() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("checkout");
        std::fs::create_dir(&cwd).unwrap();
        let shared = DisabledEntry {
            path: cwd.join(".agents/skills/shared/SKILL.md"),
            name: "Shared skill".into(),
            harness: Some(HarnessKind::Codex),
        };
        let named = DisabledEntry {
            path: tmp.path().join("linked/helper.md"),
            name: "Antigravity helper".into(),
            harness: Some(HarnessKind::Antigravity),
        };
        for disabled in [
            Disabled {
                skills: vec![shared.clone()],
                ..Disabled::default()
            },
            Disabled {
                agents: vec![named.clone()],
                ..Disabled::default()
            },
        ] {
            let error = terminal_arguments_at(&cwd, &disabled, None).unwrap_err();
            assert!(
                error.to_string().contains("is disabled in Ophio"),
                "{error}"
            );
        }
        let disabled = Disabled {
            skills: vec![DisabledEntry {
                path: cwd.join(".codex/skills/only-codex/SKILL.md"),
                ..shared
            }],
            files: vec![tmp.path().join("AGENTS.md"), cwd.join("CLAUDE.md")],
            ..Disabled::default()
        };
        assert!(
            terminal_arguments_at(&cwd, &disabled, None)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[test]
    fn catches_a_disabled_document_linked_in_the_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("checkout");
        std::fs::create_dir(&cwd).unwrap();
        let external = tmp.path().join("guidance.md");
        std::fs::write(&external, "hidden").unwrap();
        std::os::unix::fs::symlink(&external, cwd.join("GEMINI.md")).unwrap();
        let disabled = Disabled {
            files: vec![external],
            ..Disabled::default()
        };
        let error = terminal_arguments_at(&cwd, &disabled, None).unwrap_err();
        assert!(error.to_string().contains("GEMINI.md"), "{error}");
    }
}
