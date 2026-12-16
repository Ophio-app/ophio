// SPDX-License-Identifier: Apache-2.0
use ports::library::protected::fold;
use std::{ffi::OsStr, path::Path};

/// Workspace customization directory names recognized by Antigravity.
pub const ANTIGRAVITY_CUSTOMIZATION_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];
/// Manifests at the top of a workspace or global customization directory.
pub const ANTIGRAVITY_CONFIG_FILES: [&str; 6] = [
    "skills.json",
    "plugins.json",
    "rules.json",
    "agents.json",
    "hooks.json",
    "mcp_config.json",
];
/// Folder names at the top of a workspace or global customization directory.
pub const ANTIGRAVITY_CUSTOMIZATION_FOLDERS: [&str; 5] =
    ["rules", "skills", "plugins", "agents", "hooks"];
/// Paths relative to Antigravity's Gemini home.
pub const ANTIGRAVITY_BUILTIN_SKILLS: &str = "antigravity-cli/builtin/skills";
pub const ANTIGRAVITY_SETTINGS: &str = "antigravity-cli/settings.json";
pub const ANTIGRAVITY_GLOBAL_CONFIG: &str = "config";
pub(crate) const ANTIGRAVITY_CONFIG_SWITCHES: &str = "config/config.json";
pub(crate) const ANTIGRAVITY_PROJECT_CONFIGS: &str = "config/projects";
pub const ANTIGRAVITY_INSTRUCTION_FILES: [&str; 2] = ["GEMINI.md", "AGENTS.md"];

/// The native CLI checks the filename suffix, including the name `.json`.
/// A suffix a file system that ignores letter case takes for it, such as
/// `.JSON` or one spelled with a long s (U+017F), reaches the same file there.
pub(crate) fn is_project_config_name(name: &OsStr) -> bool {
    match name.to_str() {
        Some(name) => fold(name).ends_with(".json"),
        None => name
            .as_encoded_bytes()
            .last_chunk::<5>()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".json")),
    }
}

/// Native settings can change which tools and commands Antigravity runs.
/// Sharing a folder in Library does not grant permission to change them.
/// Names are compared as a file system that ignores letter case compares
/// them, so `HOOKS`, or `hooks` spelled with a Kelvin sign (U+212A), is
/// `hooks`.
pub(crate) fn is_setting(path: &Path, home: &Path) -> bool {
    let name_is = |component: Option<&OsStr>, name: &str| {
        component
            .and_then(OsStr::to_str)
            .is_some_and(|component| fold(component) == fold(name))
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    let name = path.file_name();
    let in_workspace = |dir: &Path| {
        ANTIGRAVITY_CUSTOMIZATION_DIRS
            .iter()
            .any(|candidate| name_is(dir.file_name(), candidate))
    };
    // Resolve a settings directory only when the final name may be a setting.
    // An owner's root may point at the target of a linked Gemini directory.
    let same_directory = |directory: &Path, native: &Path| {
        directory == native
            || ports::library::canonical(directory)
                .ok()
                .zip(ports::library::canonical(native).ok())
                .is_some_and(|(a, b)| a == b)
    };
    let global = home.join(ANTIGRAVITY_GLOBAL_CONFIG);
    let customization_dir = |dir| in_workspace(dir) || same_directory(dir, &global);
    let global_hooks = global.join("hooks");
    // Match the hooks folder itself as well as existing or future files at
    // any depth, even when the shared root is already inside it.
    if path.starts_with(&global_hooks)
        || path.ancestors().any(|ancestor| {
            name_is(ancestor.file_name(), "hooks")
                && ancestor.parent().is_some_and(customization_dir)
        })
        || ports::library::canonical(&global_hooks).is_ok_and(|native| path.starts_with(native))
    {
        return true;
    }
    if name_is(name, "config.json") && same_directory(dir, &global) {
        return true;
    }
    if name.is_some_and(is_project_config_name)
        && same_directory(dir, &home.join(ANTIGRAVITY_PROJECT_CONFIGS))
    {
        return true;
    }
    if name_is(name, "settings.json") {
        return same_directory(dir, &home.join("antigravity-cli"));
    }
    if ANTIGRAVITY_CONFIG_FILES
        .iter()
        .any(|config| name_is(name, config))
        && customization_dir(dir)
    {
        return true;
    }
    let bundle = if name_is(name, "plugin.json")
        && [".antigravity-plugin", ".gemini-plugin"]
            .iter()
            .any(|manifest| name_is(dir.file_name(), manifest))
    {
        dir.parent()
    } else if ["plugin.json", "hooks.json", "mcp_config.json"]
        .iter()
        .any(|config| name_is(name, config))
    {
        Some(dir)
    } else {
        None
    };
    bundle
        .and_then(Path::parent)
        .filter(|plugins| name_is(plugins.file_name(), "plugins"))
        .and_then(Path::parent)
        .is_some_and(customization_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows and macOS find a name by its letters folded as Unicode folds
    /// them, so a Kelvin sign is a `k` and a long s an `s` there. A request
    /// spelled that way reaches the real settings file.
    #[test]
    fn settings_are_found_in_any_spelling_a_case_ignoring_file_system_accepts() {
        let home = Path::new("/home/you/.gemini");
        for path in [
            "/home/you/p/.agents/rules.json",
            "/home/you/p/.AGENTS/Rules.JSON",
            "/home/you/p/.agents/rule\u{17F}.json",
            "/home/you/p/.agent\u{17F}/mcp_config.json",
            "/home/you/p/.agents/hoo\u{212A}s/run.sh",
            "/home/you/p/.agents/plugins/x/.gemini-plugin/plugin.j\u{17F}on",
            "/home/you/p/_agents/plugin\u{17F}/x/hooks.json",
        ] {
            assert!(is_setting(Path::new(path), home), "{path}");
        }
        for path in [
            "/home/you/p/.agents/rules.md",
            "/home/you/p/.agents/skills/s/SKILL.md",
            "/home/you/p/agents/rules.json",
        ] {
            assert!(!is_setting(Path::new(path), home), "{path}");
        }
    }

    #[test]
    fn project_config_names_are_compared_as_folded_names() {
        for name in [
            "p.json",
            "P.JSON",
            ".json",
            "p.j\u{17F}on",
            "p.js\u{200C}on",
        ] {
            assert!(is_project_config_name(OsStr::new(name)), "{name}");
        }
        for name in ["p.jsonl", "json", "p.md", "p.j"] {
            assert!(!is_project_config_name(OsStr::new(name)), "{name}");
        }
    }
}
