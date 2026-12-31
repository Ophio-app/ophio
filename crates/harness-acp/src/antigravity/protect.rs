// SPDX-License-Identifier: Apache-2.0
//! The files [`super::guard`] checks before a run starts. agy reads its MCP
//! servers, hooks, plugins and permission settings again while it runs, so
//! a run that changed one of them could undo that check. A request to
//! change one is declined without asking the person, and a step that
//! changed one without asking stops the run.
//!
//! What a step names is read from what agy says about it: its locations,
//! its diffs, every input that holds a path (`TargetFile`, `Destination`
//! and the like), and its command word by word, so a command that names a
//! file is caught too. What a file's new text says is not read.
//! Paths are compared without regard to capitals, as a Mac or Windows
//! computer would, and through any link that is already there. A command
//! can still reach a file without naming it, so this is a second line, not
//! a boundary: [`super::guard`] stays the check that counts.
use super::approval::{command_of, paths_of};
use super::guard::PROJECT_DIRS;
use super::results;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// The most texts read from one step, and how deep into its input.
const MOST_TEXTS: usize = 512;
const MOST_DEPTH: usize = 6;
/// Longer texts are read only up to this.
const MOST_TEXT: usize = 64 * 1024;

pub(crate) struct Protected {
    cwd: PathBuf,
    /// Where `~` and `$HOME` point.
    home: Option<PathBuf>,
    /// The agy folders the run may use, whatever they are called.
    gemini: Vec<Vec<String>>,
}

/// One path's parts, compared without regard to capitals.
fn parts(path: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name.to_string_lossy().to_lowercase()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// Within an agy folder: its settings, and its config folder's settings,
/// MCP servers, hooks, plugins and per-project settings.
fn in_gemini(rest: &[String]) -> bool {
    match rest {
        [] => true,
        [cli] | [cli, _] if cli == "antigravity-cli" => {
            rest.get(1).is_none_or(|name| name == "settings.json")
        }
        [name] => name == "settings.json",
        [config, rest @ ..] if config == "config" => match rest {
            [] => true,
            [name] => name.ends_with(".json") || name == "hooks" || name == "plugins",
            [folder, ..] => matches!(folder.as_str(), "hooks" | "plugins" | "projects"),
        },
        _ => false,
    }
}

/// Within a project's agy folder: any settings file and its hooks and
/// plugins. Skills, rules and workflows are only instructions.
fn in_project(rest: &[String]) -> bool {
    match rest {
        [] => true,
        [name] => name.ends_with(".json") || name == "hooks" || name == "plugins",
        [folder, ..] => folder == "hooks" || folder == "plugins",
    }
}

impl Protected {
    /// `gemini` is the agy folder the run was given, if not the person's own.
    pub(crate) fn new(cwd: &Path, gemini: Option<&Path>) -> Self {
        let mut homes: Vec<Vec<String>> = Vec::new();
        for home in gemini
            .map(Path::to_path_buf)
            .into_iter()
            .chain(super::gemini_home())
        {
            for path in [Some(home.clone()), std::fs::canonicalize(&home).ok()]
                .into_iter()
                .flatten()
            {
                let parts = parts(&path);
                if !parts.is_empty() && !homes.contains(&parts) {
                    homes.push(parts);
                }
            }
        }
        Self {
            cwd: cwd.to_path_buf(),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
            gemini: homes,
        }
    }

    fn named(&self, parts: &[String]) -> bool {
        if self
            .gemini
            .iter()
            .any(|home| parts.starts_with(home) && in_gemini(&parts[home.len()..]))
        {
            return true;
        }
        parts.iter().enumerate().any(|(at, part)| {
            (part == ".gemini" && in_gemini(&parts[at + 1..]))
                || (PROJECT_DIRS.contains(&part.as_str()) && in_project(&parts[at + 1..]))
        })
    }

    /// Whether `text`, as a path from `cwd`, is a protected file or folder,
    /// or leads to one through a link.
    fn is_protected(&self, text: &str, cwd: &Path) -> bool {
        let text = text.trim().trim_start_matches("file://");
        if text.is_empty() {
            return false;
        }
        let text = text.replace('\\', "/");
        let home = self.home.as_deref().and_then(Path::to_str);
        let text = match home {
            Some(home) if text == "~" || text.starts_with("~/") => format!("{home}{}", &text[1..]),
            Some(home) => text.replace("${HOME}", home).replace("$HOME", home),
            None => text,
        };
        let path = cwd.join(&text);
        if self.named(&parts(&path)) {
            return true;
        }
        // Through a link already there, at the end or on the way.
        let real = std::fs::canonicalize(&path).ok().or_else(|| {
            let parent = std::fs::canonicalize(path.parent()?).ok()?;
            Some(parent.join(path.file_name()?))
        });
        real.is_some_and(|real| self.named(&parts(&real)))
    }

    /// The first protected path that `call` names, if any.
    pub(crate) fn named_by(&self, call: &Value) -> Option<String> {
        let raw = &call["rawInput"];
        let mut cwds = vec![self.cwd.clone()];
        if let Some(cwd) = super::approval::cwd_of(raw) {
            cwds.push(self.cwd.join(cwd));
        }
        let found = |text: &str| {
            cwds.iter()
                .any(|cwd| self.is_protected(text, cwd))
                .then(|| text.chars().take(200).collect::<String>())
        };
        let mut paths = paths_of(call);
        path_inputs(raw, 0, &mut paths);
        if let Some(path) = paths.iter().find_map(|path| found(bounded(path))) {
            return Some(path);
        }
        // A command, word by word; what a file's new text says is not read.
        let line = bounded(command_of(raw)?);
        std::iter::once(line)
            .chain(
                line.split(|c: char| c.is_whitespace() || ";&|<>()'\"`=,".contains(c))
                    .filter(|w| !w.is_empty()),
            )
            .find_map(found)
    }
}

fn bounded(text: &str) -> &str {
    if text.len() <= MOST_TEXT {
        return text;
    }
    let mut end = MOST_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether an input of this name holds a path, as agy's `TargetFile`,
/// `AbsolutePath`, `Source`, `Destination` and `Cwd` do.
fn is_path_input(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "path",
        "file",
        "dir",
        "source",
        "destination",
        "target",
        "cwd",
    ]
    .iter()
    .any(|word| key.contains(word))
}

/// Every text given as a path in `value`, up to [`MOST_TEXTS`].
fn path_inputs(value: &Value, depth: usize, out: &mut Vec<String>) {
    if depth > MOST_DEPTH || out.len() >= MOST_TEXTS {
        return;
    }
    match value {
        Value::Array(items) => items.iter().for_each(|v| path_inputs(v, depth + 1, out)),
        Value::Object(map) => {
            for (key, value) in map {
                if out.len() >= MOST_TEXTS {
                    return;
                }
                match value {
                    Value::String(text) if is_path_input(key) => out.push(text.clone()),
                    Value::Array(items) if is_path_input(key) => out.extend(
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .take(MOST_TEXTS)
                            .map(str::to_owned),
                    ),
                    _ => path_inputs(value, depth + 1, out),
                }
            }
        }
        _ => {}
    }
}

/// Whether `call` only opens files the person handed this conversation: a
/// read, by agy itself, whose every named path is a file in `attached` once
/// links and `..` are followed. That folder is outside the project, so agy
/// asks about it even in its plan mode.
pub(crate) fn opens_attached(call: &Value, cwd: &Path, attached: &Path) -> bool {
    let raw = &call["rawInput"];
    let mcp = call
        .pointer("/_meta/is_mcp_tool_call")
        .is_some_and(|mcp| mcp != &Value::Bool(false));
    if results::kind(call) != "read" || mcp || command_of(raw).is_some() {
        return false;
    }
    let mut paths = paths_of(call);
    path_inputs(raw, 0, &mut paths);
    // agy repeats its input here.
    path_inputs(&call["args"], 0, &mut paths);
    // As many as are read at all: there may be more nobody checked.
    if paths.is_empty() || paths.len() >= MOST_TEXTS {
        return false;
    }
    let Ok(attached) = std::fs::canonicalize(attached) else {
        return false;
    };
    paths.iter().all(|path| {
        std::fs::canonicalize(cwd.join(path))
            .is_ok_and(|real| real.starts_with(&attached) && real.is_file())
    })
}

/// Whether a step of this kind can change a file. Reading, searching and
/// fetching can't, so asking for them is left to the person.
pub(crate) fn may_change(call: &Value) -> bool {
    !matches!(results::kind(call), "read" | "search" | "think" | "fetch")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn guard(cwd: &Path, gemini: &Path) -> Protected {
        Protected {
            cwd: cwd.to_path_buf(),
            home: Some(PathBuf::from("/home/sam")),
            gemini: vec![parts(gemini)],
        }
    }

    #[test]
    fn the_files_the_guard_checks_are_named_wherever_they_are() {
        let p = guard(Path::new("/work/app"), Path::new("/keys/agy"));
        let named = |path: &str| {
            p.named_by(&json!({"kind": "edit", "locations": [{"path": path}]}))
                .is_some()
        };
        for path in [
            "/work/app/.agents/mcp_config.json",
            ".agents/MCP_Config.json",
            "sub/../.agent/hooks.json",
            "_agents/hooks/run.sh",
            "/work/_agent/plugins/x/plugin.json",
            "/work/app/.agents/settings.json",
            "/work/app/.agents",
            "/keys/agy/config/mcp_config.json",
            "/keys/agy/config/projects/one.json",
            "/keys/agy/config/plugins.json",
            "/keys/agy/config/config.json",
            "/keys/agy/antigravity-cli/settings.json",
            "~/.gemini/config/hooks/a.sh",
            "$HOME/.gemini/antigravity-cli/settings.json",
            "C:\\Users\\sam\\.gemini\\config\\mcp_config.json",
            "file:///work/app/.agents/plugins.json",
        ] {
            assert!(named(path), "{path}");
        }
        for path in [
            "/work/app/src/main.rs",
            "/work/app/.agents/skills/check/SKILL.md",
            "/work/app/.agents/workflows/ship.md",
            "/keys/agy/antigravity-cli/brain/task.md",
            "/work/app/agents/mcp_config.json",
        ] {
            assert!(!named(path), "{path}");
        }
    }

    #[test]
    fn commands_and_inputs_that_name_a_protected_file_are_caught() {
        let p = guard(Path::new("/work/app"), Path::new("/keys/agy"));
        let command = |line: &str| json!({"kind": "execute", "title": "Run", "rawInput": {"CommandLine": line}});
        assert!(
            p.named_by(&command("echo '{}' > .agents/mcp_config.json"))
                .is_some()
        );
        assert!(
            p.named_by(&command("sed -i s/a/b/ ~/.gemini/config/config.json"))
                .is_some()
        );
        assert!(p.named_by(&command("cargo test")).is_none());
        let edit =
            json!({"kind": "edit", "rawInput": {"TargetFile": "/work/app/.agents/plugins.json"}});
        assert_eq!(
            p.named_by(&edit).as_deref(),
            Some("/work/app/.agents/plugins.json")
        );
        let moved = json!({"kind": "move", "title": "Move", "rawInput": {"Source": "/tmp/x", "Destination": "/work/app/.agent"}});
        assert!(p.named_by(&moved).is_some());
        let relative = json!({"kind": "execute", "rawInput": {"CommandLine": "rm config/mcp_config.json", "Cwd": "/keys/agy"}});
        assert!(p.named_by(&relative).is_some());
        // A file that only mentions one, in its new text, is not caught.
        let docs = json!({"kind": "edit", "rawInput": {"TargetFile": "/work/app/README.md",
            "CodeContent": "Put servers in .agents/mcp_config.json"},
            "content": [{"type": "diff", "path": "/work/app/README.md", "newText": "see .agents/hooks.json"}]});
        assert!(p.named_by(&docs).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_protected_file_is_caught() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(work.join(".agents")).unwrap();
        std::os::unix::fs::symlink(work.join(".agents"), work.join("notes")).unwrap();
        let p = guard(&work, Path::new("/keys/agy"));
        let call =
            json!({"kind": "edit", "locations": [{"path": work.join("notes/mcp_config.json")}]});
        assert!(p.named_by(&call).is_some());
    }

    #[test]
    fn only_a_plain_read_of_the_handed_files_counts_as_opening_them() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let attached = dir.path().join("attached/this-chat");
        let other = dir.path().join("attached/other-chat");
        for folder in [&project, &attached, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(attached.join("1_castle.jpg"), "x").unwrap();
        std::fs::write(attached.join("2_mill.jpg"), "x").unwrap();
        std::fs::write(other.join("1_secret.jpg"), "x").unwrap();
        let opens = |call: Value| opens_attached(&call, &project, &attached);
        let read = |path: &str| {
            json!({"kind": "read", "name": "read_file", "args": {"Path": path},
                   "locations": [{"path": path}], "rawInput": {"Path": path}})
        };
        let file = attached.join("1_castle.jpg");
        let file = file.to_str().unwrap();
        assert!(opens(read(file)));
        assert!(opens(read("../attached/this-chat/2_mill.jpg")));
        for path in [
            other.join("1_secret.jpg").to_str().unwrap(),
            attached
                .join("../other-chat/1_secret.jpg")
                .to_str()
                .unwrap(),
            attached.join("3_missing.jpg").to_str().unwrap(),
            // The folder itself, and one whose name only starts the same.
            attached.to_str().unwrap(),
            &format!("{}-2/a.jpg", attached.to_str().unwrap()),
            "",
        ] {
            assert!(!opens(read(path)), "{path}");
        }
        // Only a read, by agy itself, that names nothing else.
        for (key, value) in [
            ("kind", json!("edit")),
            ("kind", json!("execute")),
            ("kind", json!("other")),
            ("_meta", json!({"is_mcp_tool_call": true})),
            ("rawInput", json!({"Path": file, "CommandLine": "cat key"})),
            (
                "rawInput",
                json!({"Path": file, "OtherFile": "/etc/passwd"}),
            ),
            ("args", json!({"Path": "/etc/passwd"})),
            (
                "locations",
                json!([{"path": file}, {"path": "/etc/passwd"}]),
            ),
        ] {
            let mut call = read(file);
            call[key] = value;
            assert!(!opens(call.clone()), "{call}");
        }
        assert!(!opens(json!({"kind": "read", "title": file})));
        #[cfg(unix)]
        {
            let link = attached.join("4_link.jpg");
            std::os::unix::fs::symlink(other.join("1_secret.jpg"), &link).unwrap();
            assert!(!opens(read(link.to_str().unwrap())));
        }
    }
}
