// SPDX-License-Identifier: Apache-2.0
//! Subagents the person's Claude Code setup pins to another company's model.
//! Claude Code offers them like any other, but signed in to Anthropic it can
//! only fail to start them ("There's an issue with the selected model"), so a
//! run isn't offered them. The files themselves are never touched, and other
//! tools that read them, or a model router, still find them.
use ports::RunSpec;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const ROUTER: &str = "ANTHROPIC_BASE_URL";
/// Far more than anyone keeps, so a strange folder can't hold up a run.
const MAX_FILES: usize = 512;
const MAX_BYTES: u64 = 64 * 1024;

/// The names of the subagents `spec`'s run can't start, from the settings
/// folder `home` and, when its project's settings apply, the project's own.
pub(crate) fn unusable(spec: &RunSpec, home: &Path) -> Vec<String> {
    if std::env::var_os(ROUTER).is_some() {
        return vec![];
    }
    pinned_elsewhere(spec, home)
}

fn pinned_elsewhere(spec: &RunSpec, home: &Path) -> Vec<String> {
    // Native helpers are off for this run, or something other than
    // Anthropic answers it and may well know the model.
    if spec.helper_policy.is_some()
        || crate::relay(spec).is_some()
        || spec.env.0.iter().any(|(name, _)| name == ROUTER)
        || routed(&home.join("settings.json"))
    {
        return vec![];
    }
    let mut folders = vec![home.join("agents")];
    if spec.project_settings {
        let project = spec.cwd.join(".claude");
        if routed(&project.join("settings.json")) || routed(&project.join("settings.local.json")) {
            return vec![];
        }
        // Read last: a project's subagent replaces the person's of that name.
        folders.push(project.join("agents"));
    }
    let mut models = BTreeMap::new();
    for folder in folders {
        for file in definitions(folder) {
            if let Some((name, model)) = definition(&file) {
                models.insert(name, model);
            }
        }
    }
    models
        .into_iter()
        .filter(|(_, model)| model.as_deref().is_some_and(another_companys))
        .map(|(name, _)| name)
        .collect()
}

/// Whether `model` is plainly not Anthropic's. Anything unfamiliar, an alias
/// or a cloud provider's own name included, is left for Claude Code to judge.
fn another_companys(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    ["gpt-", "codex-", "gemini-"]
        .iter()
        .any(|maker| model.starts_with(maker))
        || model
            .strip_prefix('o')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether a settings file sends Claude Code's requests somewhere else.
fn routed(settings: &Path) -> bool {
    text(settings, 1024 * 1024)
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|settings| !settings["env"][ROUTER].is_null())
}

/// The Markdown files in `folder` and the folders inside it, links to
/// folders not followed.
fn definitions(folder: PathBuf) -> Vec<PathBuf> {
    let (mut files, mut folders, mut seen) = (vec![], vec![folder], 0);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_FILES {
                return files;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "md") && path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn text(path: &Path, limit: u64) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The name and model a definition's frontmatter gives, when it gives a name.
fn definition(path: &Path) -> Option<(String, Option<String>)> {
    let text = text(path, MAX_BYTES)?;
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let (mut name, mut model) = (None, None);
    for line in lines {
        if line.trim_end() == "---" {
            return Some((name?, model));
        }
        // An indented line belongs to the field above it.
        match line.split_once(':') {
            Some(("name", value)) => name = plain(value),
            Some(("model", value)) => model = plain(value),
            _ => {}
        }
    }
    None
}

/// A one-line YAML value: quoted, or plain with a comment after it.
fn plain(value: &str) -> Option<String> {
    let value = value.trim();
    let value = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split(" #").next()?.trim_end(),
    };
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(folder: &Path, file: &str, front: &str) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(file), format!("---\n{front}\n---\nWork.\n")).unwrap();
    }

    #[test]
    fn only_subagents_pinned_to_another_companys_model_are_left_out() {
        let (dir, _adapter, mut spec) = crate::tests::fixture();
        let home = dir.path().join("home");
        let agents = home.join("agents");
        agent(&agents, "a.md", "name: builder\nmodel: gpt-6-codex");
        agent(&agents, "b.md", "name: \"quoted\"\nmodel: 'o3' # fast");
        agent(
            &agents.join("more"),
            "c.md",
            "model: gemini-3-pro\nname: nested",
        );
        agent(&agents, "d.md", "name: ours\nmodel: claude-opus-5-6");
        agent(&agents, "e.md", "name: alias\nmodel: opus");
        agent(
            &agents,
            "f.md",
            "name: inherits\ndescription: |\n  model: gpt-6",
        );
        agent(
            &agents,
            "g.md",
            "name: cloud\nmodel: us.anthropic.claude-opus-5-6",
        );
        agent(&agents, "h.md", "name: replaced\nmodel: gpt-6");
        std::fs::write(agents.join("i.md"), "name: loose\nmodel: gpt-6").unwrap();
        std::fs::write(agents.join("j.txt"), "---\nname: text\nmodel: gpt-6\n---").unwrap();
        assert_eq!(
            pinned_elsewhere(&spec, &home),
            ["builder", "nested", "quoted", "replaced"]
        );

        // The project's own count only once the person lets its settings apply.
        let project = spec.cwd.join(".claude/agents");
        agent(&project, "h.md", "name: replaced\nmodel: sonnet");
        agent(&project, "k.md", "name: theirs\nmodel: gpt-6");
        assert_eq!(pinned_elsewhere(&spec, &home).len(), 4);
        spec.project_settings = true;
        assert_eq!(
            pinned_elsewhere(&spec, &home),
            ["builder", "nested", "quoted", "theirs"]
        );
    }

    #[test]
    fn a_model_router_or_turned_off_helpers_leaves_every_subagent_alone() {
        let (dir, _adapter, mut spec) = crate::tests::fixture();
        let home = dir.path().join("home");
        agent(&home.join("agents"), "a.md", "name: builder\nmodel: gpt-6");
        assert_eq!(pinned_elsewhere(&spec, &home), ["builder"]);
        spec.env.0 = vec![(ROUTER.into(), "http://127.0.0.1:1".into())];
        assert!(pinned_elsewhere(&spec, &home).is_empty());
        spec.env.0.clear();
        std::fs::write(
            home.join("settings.json"),
            r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:1"}}"#,
        )
        .unwrap();
        assert!(pinned_elsewhere(&spec, &home).is_empty());
    }
}
