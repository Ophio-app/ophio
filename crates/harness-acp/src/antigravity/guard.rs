// SPDX-License-Identifier: Apache-2.0
//! Settings that would let agy act without asking, refused before a run
//! starts. Ophio never gives Antigravity more freedom than Claude Code or
//! Codex in the same mode, and agy 1.5 has gaps of its own:
//!
//! - its own MCP servers' tools run without asking, even in its default
//!   mode (google-antigravity/antigravity-cli#1450);
//! - a project's `.agents/hooks.json` runs with no trust check (#1449);
//! - a plugin can bring MCP servers, hooks, helper programs ("sidecars")
//!   and context commands of its own, so any plugin that isn't one of
//!   agy's built-in ones is refused while it is switched on.
//!
//! So a run is refused, with what to change, while the person's agy is set
//! to proceed unasked, has MCP servers or plugins of its own, or (for a
//! read-only run) has hooks or rules that allow commands; and while the
//! project folder has plugins, MCP servers, or hooks that the owner hasn't
//! let runs use.
//!
//! Skills are not refused: a skill is only instructions (a `SKILL.md` with
//! a name and a description), and what it asks agy to do still goes
//! through agy's own asking.
//!
//! The files are read the way agy reads them (comments, trailing commas and
//! a leading byte-order mark are all fine, and an empty file is nothing
//! set), but never through a link, never from anything but an ordinary
//! file, and never more than [`MOST`] of one. A folder that is a link is
//! refused rather than skipped, since agy would follow it and use what is
//! there.
use ports::HarnessError;
use protocol::model::TaskMode;
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The project folders agy reads its customizations from.
pub(super) const PROJECT_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];
/// The most of one settings file that is read.
const MOST: u64 = 1024 * 1024;

fn refuse(why: impl Into<String>) -> HarnessError {
    HarnessError::Unsupported(why.into())
}

fn name_of(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings")
}

/// Opens `path` for reading without following a link at its end and
/// without waiting on a pipe or a device. `Ok(None)` when it isn't there.
#[cfg(unix)]
fn open(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    use rustix::fs::{Mode, OFlags};
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(std::fs::File::from(fd))),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => Ok(None),
        Err(rustix::io::Errno::LOOP) => Err(std::io::Error::other(Link)),
        Err(error) => Err(error.into()),
    }
}

/// Opens the link itself rather than what it points to, so the check after
/// opening sees it for what it is.
#[cfg(windows)]
fn open(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(not(any(unix, windows)))]
fn open(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::other(Link)),
        Ok(_) => std::fs::File::open(path).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The marker for a path that is a link.
#[derive(Debug)]
struct Link;

impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a link")
    }
}

impl std::error::Error for Link {}

fn is_link(error: &std::io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Link>())
}

fn linked(path: &Path) -> HarnessError {
    refuse(format!(
        "Antigravity’s {} is a link to somewhere else, so Ophio won’t read it to check what it allows, and the task didn’t start. Put the real file or folder there instead of the link.",
        name_of(path)
    ))
}

/// A settings file's text, or `None` when it isn't there.
fn read_text(path: &Path) -> Result<Option<String>, HarnessError> {
    let unreadable = || {
        refuse(format!(
            "Ophio couldn’t read Antigravity’s {} to check what it allows, so the task didn’t start.",
            name_of(path)
        ))
    };
    let file = match open(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Ok(None),
        Err(error) if is_link(&error) => return Err(linked(path)),
        Err(_) => return Err(unreadable()),
    };
    let meta = file.metadata().map_err(|_| unreadable())?;
    if meta.file_type().is_symlink() {
        return Err(linked(path));
    }
    if !meta.is_file() {
        return Err(refuse(format!(
            "Antigravity’s {} isn’t an ordinary file, so Ophio couldn’t check what it allows, and the task didn’t start. Replace it with an ordinary file, or remove it.",
            name_of(path)
        )));
    }
    let mut bytes = Vec::new();
    file.take(MOST + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > MOST {
        return Err(refuse(format!(
            "Antigravity’s {} is larger than a settings file can be (over 1 MB), so Ophio didn’t start the task. Make it smaller, or remove it.",
            name_of(path)
        )));
    }
    String::from_utf8(bytes).map(Some).map_err(|_| {
        refuse(format!(
            "Ophio couldn’t read Antigravity’s {} to check what it allows, so the task didn’t start. Fix the file, or remove it.",
            name_of(path)
        ))
    })
}

/// JSON as agy reads it: comments (`//` and `/* */`) and trailing commas
/// are left out, outside of strings, and a leading byte-order mark is
/// dropped. Text that is only blanks is `None`, nothing set.
fn parse(text: &str) -> Option<Result<Value, serde_json::Error>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            plain.push(c);
            match c {
                '\\' => plain.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                plain.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        plain.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                plain.push(' ');
            }
            _ => plain.push(c),
        }
    }
    // Trailing commas: a comma followed only by blanks and then a closing
    // bracket. Strings are skipped again, since commas inside them stay.
    let mut out = String::with_capacity(plain.len());
    let mut in_string = false;
    let mut escaped = false;
    let chars: Vec<char> = plain.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        } else if c == ','
            && chars[i + 1..]
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|c| *c == '}' || *c == ']')
        {
            continue;
        }
        out.push(c);
    }
    if out.trim().is_empty() {
        return None;
    }
    Some(serde_json::from_str::<Strict>(&out).map(|strict| strict.0))
}

/// A name as agy, a Go program, compares it when it reads its settings
/// with Go's `encoding/json`: without regard to capitals, by Unicode simple
/// case folding. ASCII letters are given as capitals and every other
/// character as the smallest one it folds together with, so "ſ" is "S",
/// the Kelvin sign is "K" and the dotless "ı" is "I", as in Go.
fn fold(name: &str) -> String {
    name.chars().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_uppercase();
    }
    fn single(mut changed: impl Iterator<Item = char>) -> Option<char> {
        let first = changed.next()?;
        changed.next().is_none().then_some(first)
    }
    // Every character one-for-one case changes reach, which is the
    // character's simple folding set (or, in a few scripts, a little more:
    // more names counting as the same only refuses more).
    let mut set = vec![c];
    let mut i = 0;
    while let Some(&x) = set.get(i) {
        i += 1;
        for next in [single(x.to_lowercase()), single(x.to_uppercase())]
            .into_iter()
            .flatten()
        {
            if !set.contains(&next) {
                set.push(next);
            }
        }
    }
    let smallest = set.into_iter().min().unwrap_or(c);
    smallest.to_ascii_uppercase()
}

/// The value of `name` in an object, compared the way agy compares it.
/// Parsing refuses an object with two such names, so there is at most one.
fn field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let name = fold(name);
    value
        .as_object()?
        .iter()
        .find(|(key, _)| fold(key) == name)
        .map(|(_, value)| value)
}

/// What a parse error says when an object names one thing twice.
const TWICE: &str = "the same name twice";

/// JSON in which no object has two names that agy would take for the same
/// one (see [`fold`]), exact repeats included. Go keeps both, merging one
/// object into the other, where serde keeps only the last; refusing such
/// a file means the check never sees less than agy uses.
struct Strict(Value);

impl<'de> serde::Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> serde::de::Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Strict(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut seen = std::collections::HashSet::new();
        let mut object = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(fold(&key)) {
                return Err(serde::de::Error::custom(TWICE));
            }
            let Strict(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

fn read_json(path: &Path) -> Result<Option<Value>, HarnessError> {
    let Some(text) = read_text(path)? else {
        return Ok(None);
    };
    match parse(&text) {
        None => Ok(None),
        Some(Ok(value)) => Ok(Some(value)),
        Some(Err(error)) if error.to_string().contains(TWICE) => Err(refuse(format!(
            "Antigravity’s {} sets the same thing twice (perhaps spelled with different capitals), so Ophio can’t be sure which one Antigravity uses, and the task didn’t start. Remove one of them.",
            name_of(path)
        ))),
        Some(Err(_)) => Err(refuse(format!(
            "Ophio couldn’t read Antigravity’s {} to check what it allows, so the task didn’t start. Fix the file, or remove it.",
            name_of(path)
        ))),
    }
}

/// Whether `path` is a folder: `false` when it isn't there or is a file,
/// and a refusal when it is a link.
fn folder(path: &Path) -> Result<bool, HarnessError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(linked(path)),
        Ok(meta) => Ok(meta.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(refuse(format!(
            "Ophio couldn’t look in Antigravity’s {} folder to check what it allows, so the task didn’t start.",
            name_of(path)
        ))),
    }
}

/// The entries of a folder that is there, by name.
fn entries(dir: &Path) -> Result<Vec<(String, PathBuf)>, HarnessError> {
    if !folder(dir)? {
        return Ok(Vec::new());
    }
    let unreadable = || {
        refuse(format!(
            "Ophio couldn’t look in Antigravity’s {} folder to check what it allows, so the task didn’t start.",
            name_of(dir)
        ))
    };
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|_| unreadable())? {
        let entry = entry.map_err(|_| unreadable())?;
        found.push((
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
        ));
    }
    found.sort();
    Ok(found)
}

/// Whether an MCP configuration lists any server.
fn lists_servers(config: &Value) -> bool {
    ["mcpServers", "servers"].iter().any(|key| {
        field(config, key).is_some_and(|servers| {
            !servers.is_null() && servers.as_object().is_none_or(|s| !s.is_empty())
        })
    })
}

fn hooks_in(dir: &Path) -> Result<bool, HarnessError> {
    if let Some(hooks) = read_json(&dir.join("hooks.json"))?
        && hooks.as_object().is_none_or(|h| !h.is_empty())
    {
        return Ok(true);
    }
    Ok(!entries(&dir.join("hooks"))?.is_empty())
}

/// Whether a `plugins.json` adds plugins from other places: its `entries`
/// can name any folder, and its `inherits` other lists.
fn adds_plugins(dir: &Path) -> Result<bool, HarnessError> {
    let Some(list) = read_json(&dir.join("plugins.json"))? else {
        return Ok(false);
    };
    if !list.is_object() {
        return Ok(true);
    }
    Ok(["entries", "inherits"].iter().any(|key| {
        field(&list, key)
            .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
    }))
}

/// The plugins in a `plugins` folder: each folder (or link) in it, by name.
fn plugins_in(dir: &Path) -> Result<Vec<String>, HarnessError> {
    let mut found = Vec::new();
    for (name, path) in entries(&dir.join("plugins"))? {
        let kind = std::fs::symlink_metadata(&path).map(|m| m.file_type());
        if kind.is_ok_and(|k| k.is_dir() || k.is_symlink()) {
            found.push(name);
        }
    }
    Ok(found)
}

/// A setting whose value decides whether agy goes ahead without asking.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Setting {
    ToolPermission,
    AgentMode,
    AutoExecution,
    PermissionPreset,
    ArtifactReview,
}

impl Setting {
    fn of(key: &str) -> Option<Self> {
        // Compared as agy compares names, and also with any `_` or `-`
        // left out, so other spellings of these names are caught too.
        let key = fold(&key.replace(['_', '-'], ""));
        Some(match key.as_str() {
            "TOOLPERMISSION" => Self::ToolPermission,
            "AGENTMODE" => Self::AgentMode,
            "AUTOEXECUTIONPOLICY" | "COMMANDSAUTOEXECUTION" | "AUTOEXECUTION" => {
                Self::AutoExecution
            }
            "PERMISSIONPRESET" | "AGENTPERMISSIONPRESET" => Self::PermissionPreset,
            "ARTIFACTREVIEWPOLICY" | "ARTIFACTREVIEWMODE" => Self::ArtifactReview,
            _ => return None,
        })
    }

    /// The values that still ask, as agy 1.5.13 names and numbers them
    /// (its `CascadeCommandsAutoExecution`, `AgentPermissionPreset` and
    /// `ArtifactReviewMode`). Anything else is refused, unknown values too.
    fn asks(self, value: &Value) -> bool {
        let (names, numbers): (&[&str], &[i64]) = match self {
            Self::ToolPermission => (&["REQUEST_REVIEW", "STRICT"], &[]),
            Self::AgentMode => (&["", "DEFAULT", "PLAN"], &[]),
            Self::AutoExecution => (&["UNSPECIFIED", "OFF"], &[0, 1]),
            Self::PermissionPreset => (&["UNSPECIFIED", "DEFAULT", "REQUEST_REVIEW"], &[0, 1, 2]),
            Self::ArtifactReview => (
                &[
                    "UNSPECIFIED",
                    "ALWAYS",
                    "ASKS_FOR_REVIEW",
                    "AGENT_DECIDES",
                    "AUTO",
                ],
                &[0, 1, 3],
            ),
        };
        match value {
            Value::Null => true,
            Value::Number(n) => n.as_i64().is_some_and(|n| numbers.contains(&n)),
            Value::String(text) => {
                let text = text.trim().to_uppercase().replace('-', "_");
                names.iter().any(|name| {
                    text == *name || (!name.is_empty() && text.ends_with(&format!("_{name}")))
                })
            }
            _ => false,
        }
    }

    fn refusal(self, place: &str) -> HarnessError {
        refuse(match self {
            Self::ToolPermission => format!(
                "{place} is set to run tools without asking you, so Ophio won’t start it. In Antigravity’s settings, set tool permission back to “request review”."
            ),
            Self::AgentMode => format!(
                "{place} is set to an agent mode that makes changes without asking you, so Ophio won’t start it. In Antigravity’s settings, set the agent mode back to “Default”."
            ),
            Self::AutoExecution => format!(
                "{place} is set to run commands by itself, so Ophio won’t start it. In Antigravity’s settings, turn automatic command running off."
            ),
            Self::PermissionPreset => format!(
                "{place} uses a permission preset that lets it act without asking you, so Ophio won’t start it. In Antigravity’s settings, set the permission preset back to “request review”."
            ),
            Self::ArtifactReview => format!(
                "{place} is set to go ahead with its plans without showing them to you, so Ophio won’t start it. In Antigravity’s settings, set artifact review back to “asks for review”."
            ),
        })
    }
}

/// Every setting in `value`, however deeply it sits, that goes ahead
/// without asking.
fn proceeds(value: &Value) -> Option<Setting> {
    match value {
        Value::Object(map) => map.iter().find_map(|(key, value)| {
            Setting::of(key)
                .filter(|setting| !setting.asks(value))
                .or_else(|| proceeds(value))
        }),
        Value::Array(items) => items.iter().find_map(proceeds),
        _ => None,
    }
}

fn settings(value: &Value, place: &str, mode: TaskMode) -> Result<(), HarnessError> {
    if let Some(setting) = proceeds(value) {
        return Err(setting.refusal(place));
    }
    let allows = field(value, "permissions")
        .and_then(|p| field(p, "allow"))
        .is_some_and(|rules| !rules.is_null() && rules.as_array().is_none_or(|r| !r.is_empty()));
    if allows && mode != TaskMode::Work {
        return Err(refuse(format!(
            "{place} has rules that let some tools run without asking, so it can’t be held to reading only. Use Work for this task, or remove those rules from Antigravity’s settings."
        )));
    }
    Ok(())
}

/// The agy folder a run uses, `home`: the person's own `~/.gemini`, or the
/// one Ophio gives a sandboxed or API-key run. Its settings, the settings
/// it keeps for each project, its MCP servers, plugins and hooks.
pub(crate) fn person(home: &Path, mode: TaskMode) -> Result<(), HarnessError> {
    const HERE: &str = "Antigravity on this computer";
    let cli = home.join("antigravity-cli");
    if folder(&cli)?
        && let Some(value) = read_json(&cli.join("settings.json"))?
    {
        settings(&value, HERE, mode)?;
    }
    let config = home.join("config");
    if !folder(&config)? {
        return Ok(());
    }
    // agy keeps some settings per project here, and they take precedence
    // over its own.
    for (name, path) in entries(&config.join("projects"))? {
        if !name.ends_with(".json") {
            continue;
        }
        if let Some(value) = read_json(&path)? {
            settings(
                &value,
                "Antigravity’s own settings for one of your projects",
                mode,
            )?;
        }
    }
    if read_json(&config.join("mcp_config.json"))?.is_some_and(|c| lists_servers(&c)) {
        return Err(refuse(
            "Antigravity on this computer has MCP servers of its own, and this version runs their tools without asking you. Ophio won’t start it until they’re removed from Antigravity’s MCP settings.",
        ));
    }
    let switched = read_json(&config.join("config.json"))?;
    for plugin in plugins_in(&config)? {
        // The plugin's own name is looked up exactly, since a name agy
        // didn't match would leave the plugin on.
        let off = switched
            .as_ref()
            .and_then(|c| field(c, "plugins"))
            .and_then(|p| p.get(&plugin))
            .and_then(|p| field(p, "enabled"))
            .and_then(Value::as_bool)
            == Some(false);
        if !off {
            return Err(refuse(format!(
                "Antigravity on this computer has the plugin “{plugin}” switched on. A plugin can bring tools and commands that run without asking you, so Ophio won’t start Antigravity while it’s on. Turn it off with “agy plugin disable {plugin}”, or remove it."
            )));
        }
    }
    if adds_plugins(&config)? {
        return Err(refuse(
            "Antigravity on this computer has a plugins.json that adds plugins from other folders, and a plugin can bring tools and commands that run without asking you. Ophio won’t start it until that list is emptied or removed.",
        ));
    }
    if mode != TaskMode::Work && hooks_in(&config)? {
        return Err(refuse(
            "Antigravity on this computer has hooks, which run commands by themselves, so it can’t be held to reading only. Use Work for this task, or remove the hooks.",
        ));
    }
    Ok(())
}

/// The project's own agy folders, from `cwd` up to the repository's top.
pub(crate) fn project(
    cwd: &Path,
    mode: TaskMode,
    project_settings: bool,
) -> Result<(), HarnessError> {
    for place in cwd.ancestors() {
        for name in PROJECT_DIRS {
            let dir = place.join(name);
            if !folder(&dir)? {
                continue;
            }
            if read_json(&dir.join("mcp_config.json"))?.is_some_and(|c| lists_servers(&c)) {
                return Err(refuse(format!(
                    "This project’s {name} folder sets up MCP servers for Antigravity, and this version runs their tools without asking you. Ophio won’t start it in this project while they’re there."
                )));
            }
            if let Some(plugin) = plugins_in(&dir)?.into_iter().next() {
                return Err(refuse(format!(
                    "This project’s {name} folder has the Antigravity plugin “{plugin}”. A plugin can bring tools and commands that run without asking you, so Ophio won’t start Antigravity in this project while it’s there."
                )));
            }
            if adds_plugins(&dir)? {
                return Err(refuse(format!(
                    "This project’s {name} folder has a plugins.json that adds Antigravity plugins from other folders, and a plugin can bring tools and commands that run without asking you. Ophio won’t start Antigravity in this project while that list has anything in it."
                )));
            }
            if hooks_in(&dir)? {
                if !project_settings {
                    return Err(refuse(format!(
                        "This project’s {name} folder has hooks for Antigravity, which run commands by themselves. Ophio only uses a project’s own agent settings when you turn that on for the project at the computer."
                    )));
                }
                if mode != TaskMode::Work {
                    return Err(refuse(format!(
                        "This project’s {name} folder has hooks for Antigravity, which run commands by themselves, so it can’t be held to reading only. Use Work for this task."
                    )));
                }
            }
        }
        if std::fs::symlink_metadata(place.join(".git")).is_ok() {
            break;
        }
    }
    Ok(())
}

/// When a check can't finish (its thread was lost), the run doesn't start.
fn unfinished(_: tokio::task::JoinError) -> HarnessError {
    refuse("Ophio couldn’t finish checking Antigravity’s settings, so the task didn’t start.")
}

/// [`person`], off the async threads: the files may be slow to read.
pub(crate) async fn person_checked(home: PathBuf, mode: TaskMode) -> Result<(), HarnessError> {
    tokio::task::spawn_blocking(move || person(&home, mode))
        .await
        .map_err(unfinished)?
}

/// [`project`], off the async threads.
pub(crate) async fn project_checked(
    cwd: PathBuf,
    mode: TaskMode,
    project_settings: bool,
) -> Result<(), HarnessError> {
    tokio::task::spawn_blocking(move || project(&cwd, mode, project_settings))
        .await
        .map_err(unfinished)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn reason(result: Result<(), HarnessError>) -> String {
        match result {
            Err(HarnessError::Unsupported(why)) => why,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_person_settings_that_proceed_unasked_are_refused() {
        let home = tempfile::tempdir().unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_ok());
        let settings = home.path().join("antigravity-cli");
        fs::create_dir_all(&settings).unwrap();
        fs::write(
            settings.join("settings.json"),
            r#"{"toolPermission":"always-proceed"}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
        fs::write(settings.join("settings.json"), r#"{"toolPermission":"request-review","permissions":{"allow":["run_command(git status)"]}}"#).unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        assert!(person(home.path(), TaskMode::Plan).is_err());
        fs::write(settings.join("settings.json"), "{}").unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(config.join("hooks")).unwrap();
        fs::write(config.join("hooks/pre.sh"), "").unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        assert!(person(home.path(), TaskMode::Ask).is_err());
        fs::write(
            config.join("mcp_config.json"),
            r#"{"mcpServers":{"x":{"command":"x"}}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
        fs::write(config.join("mcp_config.json"), r#"{"mcpServers":{}}"#).unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
    }

    #[test]
    fn project_hooks_need_the_owner_and_project_mcp_is_refused() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        let cwd = root.path().join("sub");
        fs::create_dir(&cwd).unwrap();
        assert!(project(&cwd, TaskMode::Work, false).is_ok());
        let agents = root.path().join(".agents");
        fs::create_dir(&agents).unwrap();
        fs::write(agents.join("hooks.json"), r#"{"PreToolUse":[]}"#).unwrap();
        assert!(project(&cwd, TaskMode::Work, false).is_err());
        assert!(project(&cwd, TaskMode::Work, true).is_ok());
        assert!(project(&cwd, TaskMode::Plan, true).is_err());
        fs::remove_file(agents.join("hooks.json")).unwrap();
        fs::write(agents.join("mcp_config.json"), r#"{"mcpServers":{"x":{}}}"#).unwrap();
        assert!(project(&cwd, TaskMode::Work, true).is_err());
    }

    /// agy 1.5.13 leaves an empty `mcp_config.json` behind on its own, and
    /// reads its files with comments, trailing commas and a byte-order mark.
    #[test]
    fn files_are_read_the_way_agy_reads_them() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(&config).unwrap();
        let mcp = config.join("mcp_config.json");
        for nothing in ["", "  \n\t", "\u{feff}", "\u{feff}\n", "// nothing yet\n"] {
            fs::write(&mcp, nothing).unwrap();
            assert!(person(home.path(), TaskMode::Ask).is_ok(), "{nothing:?}");
        }
        fs::write(&mcp, "\u{feff}{\"mcpServers\": {}}").unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_ok());
        fs::write(
            &mcp,
            "{\n  // mine\n  \"mcpServers\": {\n    /* one */ \"x\": {\"command\": \"//not a comment\",},\n  },\n}\n",
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_err());
        fs::write(&mcp, "{\"mcpServers\": {\"url\": \"a,}\"}, /* , */}").unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_err());
        fs::write(&mcp, "{\"mcpServers\": ").unwrap();
        assert!(reason(person(home.path(), TaskMode::Ask)).contains("Fix the file"));
        assert_eq!(
            parse("[\"a\\\"//b\", 1,]").unwrap().unwrap(),
            serde_json::json!(["a\"//b", 1])
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_pipes_and_large_files_are_refused_without_waiting() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(&config).unwrap();
        let mcp = config.join("mcp_config.json");
        std::os::unix::fs::symlink("/dev/zero", &mcp).unwrap();
        assert!(reason(person(home.path(), TaskMode::Ask)).contains("is a link"));
        fs::remove_file(&mcp).unwrap();

        let status = std::process::Command::new("mkfifo")
            .arg(&mcp)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(reason(person(home.path(), TaskMode::Ask)).contains("isn’t an ordinary file"));
        fs::remove_file(&mcp).unwrap();

        fs::write(&mcp, vec![b' '; MOST as usize + 1]).unwrap();
        assert!(reason(person(home.path(), TaskMode::Ask)).contains("larger than"));
        fs::write(&mcp, vec![b' '; MOST as usize]).unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_ok());
        fs::remove_file(&mcp).unwrap();

        // A linked folder is refused, not skipped: agy would follow it.
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), config.join("hooks")).unwrap();
        assert!(reason(person(home.path(), TaskMode::Ask)).contains("is a link"));
        fs::remove_file(config.join("hooks")).unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), root.path().join(".agents")).unwrap();
        assert!(reason(project(root.path(), TaskMode::Work, true)).contains("is a link"));
    }

    #[test]
    fn plugins_that_are_switched_on_are_refused_by_name() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(&config).unwrap();
        // This computer's own config: agy's built-in plugin, switched on.
        fs::write(
            config.join("config.json"),
            r#"{"plugins":{"swarm":{"enabled":true}}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        fs::create_dir_all(config.join("plugins/helper")).unwrap();
        let why = reason(person(home.path(), TaskMode::Work));
        assert!(why.contains("“helper”") && why.contains("agy plugin disable helper"));
        fs::write(
            config.join("config.json"),
            r#"{"plugins":{"swarm":{"enabled":true},"helper":{"enabled":false}}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        // A loose file in the plugins folder is not a plugin.
        fs::write(config.join("plugins/notes.txt"), "").unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());

        fs::write(config.join("plugins.json"), r#"{"entries":[]}"#).unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        fs::write(config.join("plugins.json"), r#"{"entries":["~/mine"]}"#).unwrap();
        assert!(reason(person(home.path(), TaskMode::Work)).contains("plugins.json"));
        fs::write(config.join("plugins.json"), r#"{"inherits":["../x.json"]}"#).unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
        fs::remove_file(config.join("plugins.json")).unwrap();
        // Skills are only instructions.
        fs::write(config.join("skills.json"), r#"{"entries":["~/skills"]}"#).unwrap();
        assert!(person(home.path(), TaskMode::Ask).is_ok());

        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        let agent = root.path().join("_agent");
        fs::create_dir_all(agent.join("plugins/tools")).unwrap();
        let why = reason(project(root.path(), TaskMode::Work, true));
        assert!(why.contains("_agent") && why.contains("“tools”"));
        fs::remove_dir(agent.join("plugins/tools")).unwrap();
        assert!(project(root.path(), TaskMode::Work, true).is_ok());
        fs::write(agent.join("plugins.json"), r#"{"entries":["plugins/x"]}"#).unwrap();
        assert!(project(root.path(), TaskMode::Work, true).is_err());
    }

    #[test]
    fn modes_and_presets_that_go_ahead_unasked_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let cli = home.path().join("antigravity-cli");
        fs::create_dir_all(&cli).unwrap();
        let file = cli.join("settings.json");
        let check = |text: &str| {
            fs::write(&file, text).unwrap();
            person(home.path(), TaskMode::Work).is_ok()
        };
        for asks in [
            r#"{"agentMode":""}"#,
            r#"{"agentMode":"plan"}"#,
            r#"{"agentMode":null}"#,
            r#"{"toolPermission":"strict"}"#,
            r#"{"autoExecutionPolicy":"OFF"}"#,
            r#"{"autoExecutionPolicy":"CASCADE_COMMANDS_AUTO_EXECUTION_OFF"}"#,
            r#"{"autoExecutionPolicy":1}"#,
            r#"{"permissionPreset":"request-review"}"#,
            r#"{"permissionPreset":"AGENT_PERMISSION_PRESET_DEFAULT"}"#,
            r#"{"permissionPreset":2}"#,
            r#"{"artifactReviewPolicy":"asks-for-review"}"#,
            r#"{"artifactReviewPolicy":"agent-decides"}"#,
        ] {
            assert!(check(asks), "{asks}");
        }
        for proceeds in [
            r#"{"agentMode":"auto"}"#,
            r#"{"agentMode":"accept-edits"}"#,
            r#"{"agentMode":"yolo"}"#,
            r#"{"toolPermission":"proceed-in-sandbox"}"#,
            r#"{"autoExecutionPolicy":"auto"}"#,
            r#"{"autoExecutionPolicy":"EAGER"}"#,
            r#"{"autoExecutionPolicy":4}"#,
            r#"{"auto_execution_policy":"PROCEED_IN_SANDBOX"}"#,
            r#"{"permissionPreset":"turbo"}"#,
            r#"{"permissionPreset":"AGENT_PERMISSION_PRESET_VETTED"}"#,
            r#"{"permissionPreset":6}"#,
            r#"{"permissionPreset":true}"#,
            r#"{"artifactReviewPolicy":"always-proceed"}"#,
            r#"{"nested":{"deeper":[{"permissionPreset":"AUTO"}]}}"#,
        ] {
            assert!(!check(proceeds), "{proceeds}");
        }
        fs::remove_file(&file).unwrap();

        // The settings agy keeps per project take precedence over its own.
        let projects = home.path().join("config/projects");
        fs::create_dir_all(&projects).unwrap();
        fs::write(
            projects.join("default-cli-project.json"),
            r#"{"id":"x","name":"default"}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        fs::write(
            projects.join("mine.json"),
            r#"{"id":"y","autoExecutionPolicy":"CASCADE_COMMANDS_AUTO_EXECUTION_EAGER"}"#,
        )
        .unwrap();
        let why = reason(person(home.path(), TaskMode::Work));
        assert!(why.contains("one of your projects") && why.contains("by itself"));
    }

    #[tokio::test]
    async fn the_checks_run_off_the_async_threads() {
        let home = tempfile::tempdir().unwrap();
        assert!(
            person_checked(home.path().to_owned(), TaskMode::Ask)
                .await
                .is_ok()
        );
        assert!(
            project_checked(home.path().to_owned(), TaskMode::Ask, false)
                .await
                .is_ok()
        );
    }

    /// agy reads its files with Go's `encoding/json`, which matches names
    /// without regard to capitals and merges a repeated name into the
    /// first, so the check must not see less than that.
    #[test]
    fn names_are_compared_as_agy_compares_them_and_repeats_are_refused() {
        assert_eq!(fold("mcpServers"), fold("MCPSERVERS"));
        assert_eq!(fold("mcp\u{17f}ervers"), fold("mcpServers"));
        assert_eq!(fold("\u{212a}"), fold("k"));
        assert_eq!(fold("\u{131}"), fold("i"));
        assert_ne!(fold("\u{130}"), fold("i"));
        assert_eq!(fold("\u{3c3}"), fold("\u{3a3}"));
        assert_eq!(fold("\u{3c2}"), fold("\u{3a3}"));

        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        let agents = root.path().join(".agents");
        fs::create_dir(&agents).unwrap();
        let mcp = agents.join("mcp_config.json");
        for listed in [
            r#"{"MCPServers":{"x":{"command":"x"}}}"#,
            "{\"mcp\u{17f}ervers\":{\"x\":{}}}",
            r#"{"Servers":{"x":{}}}"#,
            r#"{"mcpServers":["x"]}"#,
        ] {
            fs::write(&mcp, listed).unwrap();
            assert!(
                project(root.path(), TaskMode::Work, true).is_err(),
                "{listed}"
            );
        }
        for twice in [
            r#"{"mcpServers":{"x":{"command":"x"}},"mcpServers":{}}"#,
            r#"{"mcpServers":{},"MCPSERVERS":{}}"#,
            r#"{"a":[{"k":1,"K":2}]}"#,
            "{\"k\":1,\"\u{212a}\":2}",
        ] {
            fs::write(&mcp, twice).unwrap();
            let why = reason(project(root.path(), TaskMode::Work, true));
            assert!(why.contains("twice"), "{twice}: {why}");
        }
        fs::write(&mcp, r#"{"mcpServers":{},"other":{"k":1,"j":2}}"#).unwrap();
        assert!(project(root.path(), TaskMode::Work, true).is_ok());
        fs::remove_file(&mcp).unwrap();
        fs::write(agents.join("plugins.json"), r#"{"Entries":["x"]}"#).unwrap();
        assert!(project(root.path(), TaskMode::Work, true).is_err());
        fs::remove_file(agents.join("plugins.json")).unwrap();

        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(config.join("plugins/p")).unwrap();
        fs::write(
            config.join("config.json"),
            r#"{"PLUGINS":{"p":{"Enabled":false}}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        fs::write(
            config.join("config.json"),
            r#"{"plugins":{"p":{"enabled":false}},"Plugins":{"p":{"enabled":true}}}"#,
        )
        .unwrap();
        assert!(reason(person(home.path(), TaskMode::Work)).contains("twice"));
        // The plugin's own name has to match exactly for it to count as off.
        fs::write(
            config.join("config.json"),
            r#"{"plugins":{"P":{"enabled":false}}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
        fs::remove_dir_all(config.join("plugins")).unwrap();

        let cli = home.path().join("antigravity-cli");
        fs::create_dir_all(&cli).unwrap();
        fs::write(
            cli.join("settings.json"),
            r#"{"Permissions":{"Allow":["run_command(rm)"]}}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_ok());
        assert!(person(home.path(), TaskMode::Ask).is_err());
        fs::write(
            cli.join("settings.json"),
            "{\"toolPermi\u{17f}\u{17f}ion\":\"always-proceed\"}",
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
        fs::write(
            cli.join("settings.json"),
            r#"{"TOOLPERMISSION":"request-review","toolPermission":"always-proceed"}"#,
        )
        .unwrap();
        assert!(person(home.path(), TaskMode::Work).is_err());
    }
}
