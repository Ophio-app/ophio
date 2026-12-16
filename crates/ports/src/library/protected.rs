// SPDX-License-Identifier: Apache-2.0
//! Files that make a program run commands by itself: Git's own folder and
//! hooks, the settings agents read their hooks and tool servers from, the
//! editor configurations that start commands when a folder is opened, and
//! the shell and sign-in files that start them when a terminal opens or the
//! person signs in. Changing one is the same as running a command on the
//! computer, and none of these changes shows in `git status` or `git diff`,
//! so a device allowed to edit Library never changes them. Sharing a folder
//! in Library does not grant permission to change which commands run on the
//! computer.
//!
//! Names are compared as the file systems that ignore letter case compare
//! them (Windows, and macOS by default): `.GIT`, `.Git`, and a spelling
//! whose letters fold to the same ones, such as `.gıt` with a dotless i, are
//! all `.git`. Code points macOS ignores in names (zero-width joiners and
//! direction marks) are left out first, as Git does for its own folder.

use std::path::{Component, Path, PathBuf};

/// Folders protected with everything in them, at any depth.
const FOLDERS: [&str; 6] = [
    // Git's own folder: its `config` (`core.fsmonitor`, `core.hooksPath`,
    // aliases) and `hooks/` run commands on `git status` and `git commit`.
    // A worktree's `.git` file names a folder used the same way.
    ".git",
    // Hook folders Git is pointed at by husky and by `core.hooksPath`.
    ".husky",
    ".githooks",
    // VS Code: `tasks.json` runs on folder open, `settings.json` names
    // programs, `mcp.json` starts tool servers.
    ".vscode",
    // A Claude Code plugin's manifest, which can define hooks and servers.
    ".claude-plugin",
    // SSH: `authorized_keys` decides who may log in and what runs when they
    // do, and `config` names programs (`ProxyCommand`, `LocalCommand`).
    ".ssh",
];

/// Files protected wherever they are.
const FILES: [&str; 20] = [
    // direnv runs it on entering the folder.
    ".envrc",
    // Tool servers Claude Code and others start for a project.
    ".mcp.json",
    // Claude Code's own settings file in a home folder, with its servers.
    ".claude.json",
    // Git's per-person settings, as powerful as `.git/config`.
    ".gitconfig",
    // pre-commit's hook list, run on every commit once installed.
    ".pre-commit-config.yaml",
    // Hook lists of Claude Code plugins, Codex, Cursor and Antigravity.
    "hooks.json",
    // A Gemini CLI extension's manifest, with its tool servers.
    "gemini-extension.json",
    // Shell start-up files, run by every new terminal or at sign-in when a
    // whole home folder is shared, and the X session's start-up scripts.
    ".profile",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".zshenv",
    ".zshrc",
    ".zprofile",
    ".zlogin",
    ".zlogout",
    ".xprofile",
    ".xinitrc",
    ".xsessionrc",
];

/// What in an agent's or editor's own folder runs commands: a folder of
/// everything below it, or a file directly in that folder.
enum Inside {
    Folder(&'static str),
    File(fn(&str) -> bool),
}

/// Agent settings beside the files Library is for. Their Markdown (agents,
/// skills, commands, rules) stays editable.
const TOOL_FOLDERS: [(&str, Inside); 16] = [
    // Claude Code: `settings.json`, `settings.local.json` and any other
    // `settings*.json` define hooks; `hooks/` holds the scripts they run.
    (
        ".claude",
        Inside::File(|name| name.starts_with("settings") && name.ends_with(".json")),
    ),
    (".claude", Inside::Folder("hooks")),
    // Codex: `config.toml` (servers, `notify`), `requirements.toml`,
    // `hooks.json`, and `rules/`, which allow commands without asking.
    (
        ".codex",
        Inside::File(|name| name.ends_with(".toml") || name.ends_with(".json")),
    ),
    (".codex", Inside::Folder("rules")),
    // Gemini CLI: `settings.json` (hooks, servers, tool commands) and the
    // policies that allow commands.
    (".gemini", Inside::File(|name| name == "settings.json")),
    (".gemini", Inside::Folder("policies")),
    // Cursor: `mcp.json`, `hooks.json`, `environment.json`.
    (".cursor", Inside::File(|name| name.ends_with(".json"))),
    // Git's per-person settings kept under `~/.config/git`.
    (".config", Inside::Folder("git")),
    // Programs the desktop starts at sign-in, and the person's own services
    // and timers, when a whole home folder is shared.
    (".config", Inside::Folder("autostart")),
    (".config", Inside::Folder("systemd")),
    // fish's start-up files, and the variables a sign-in session starts
    // with (such as `PATH`, which decides which program a name runs).
    (".config", Inside::Folder("fish")),
    (".config", Inside::Folder("environment.d")),
    // What macOS starts at sign-in, from `~/Library/LaunchAgents`.
    ("library", Inside::Folder("launchagents")),
    // What Windows starts at sign-in, from the Start menu's
    // `Programs/Startup`. Its other shortcuts name programs too, and a pair
    // as plain as `programs/startup` could be a project's own folders.
    ("start menu", Inside::Folder("programs")),
    // PowerShell's profiles, run as each PowerShell starts.
    (
        "powershell",
        Inside::File(|name| name.ends_with("profile.ps1")),
    ),
    (
        "windowspowershell",
        Inside::File(|name| name.ends_with("profile.ps1")),
    ),
];

/// Whether changing `relative`, a `/`-separated path inside the folder
/// `root`, could change which commands run on the computer. The root's own
/// named parts count too, so a root inside `.git` is inside it.
pub fn runs_commands(root: &Path, relative: &str) -> bool {
    let mut parts: Vec<String> = root
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(fold(&name.to_string_lossy())),
            _ => None,
        })
        .collect();
    let within = parts.len();
    parts.extend(
        relative
            .split(['/', std::path::MAIN_SEPARATOR])
            .filter(|part| !part.is_empty())
            .map(fold),
    );
    // A root's own path can hold a short name, such as Windows' temporary
    // folder under a shortened user folder name like `RUNNER~1`; only names
    // inside it are refused.
    protected(&parts, if cfg!(windows) { within } else { usize::MAX })
}

/// What marks a folder as a Git repository's own folder whatever its name,
/// as Git finds one: a `HEAD` file beside `objects/` and `refs/` folders, or
/// beside a `commondir` file naming the folder that has them. A bare
/// repository such as `project.git` is one; its `config` and `hooks/` run
/// commands as a `.git` folder's do.
pub const REPOSITORY_HEAD: &str = "HEAD";
pub const REPOSITORY_FOLDERS: [&str; 2] = ["objects", "refs"];
pub const REPOSITORY_COMMON: &str = "commondir";

/// What a name in a folder is, for [`repository_markers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Folder,
    File,
    Link,
}

/// How many of a repository folder's marks (see [`REPOSITORY_HEAD`]) a
/// folder holds, given what `entry` says each name in it is. Two or more is
/// a repository's own folder: one is complete with `HEAD` and `commondir`,
/// and one assembled a piece at a time already has two before its last. So
/// a folder with one mark can't be given another ([`repository_mark`]), and
/// a repository can't be built in a shared folder a file at a time with
/// its `config` written first.
pub fn repository_markers(entry: impl Fn(&str) -> Option<Entry>) -> usize {
    let file = |name| matches!(entry(name), Some(Entry::File | Entry::Link));
    let folder = |name| matches!(entry(name), Some(Entry::Folder | Entry::Link));
    usize::from(file(REPOSITORY_HEAD))
        + usize::from(file(REPOSITORY_COMMON))
        + REPOSITORY_FOLDERS
            .iter()
            .filter(|name| folder(name))
            .count()
}

/// Whether `name` is one of a repository folder's marks, as a file system
/// that ignores letter case finds it.
pub fn repository_mark(name: &str) -> bool {
    let name = fold(name);
    [REPOSITORY_HEAD, REPOSITORY_COMMON]
        .iter()
        .chain(&REPOSITORY_FOLDERS)
        .any(|mark| fold(mark) == name)
}

/// What `name` in the folder `path` is, without following links.
pub fn entry_at(path: &Path, name: &str) -> Option<Entry> {
    let metadata = std::fs::symlink_metadata(path.join(name)).ok()?;
    Some(if metadata.file_type().is_symlink() {
        Entry::Link
    } else if metadata.is_dir() {
        Entry::Folder
    } else {
        Entry::File
    })
}

/// Whether the folder at `path` is a Git repository's own folder by what is
/// in it (see [`repository_markers`]). Links are not followed; pass a path
/// whose links are already resolved.
pub fn repository_folder(path: &Path) -> bool {
    repository_markers(|name| entry_at(path, name)) >= 2
}

/// The largest Git settings file read in full. Git's own are a few
/// kilobytes; the limit keeps an included file named by its full path,
/// such as a huge log, from filling memory.
const SETTINGS_BYTES: u64 = 4 << 20;
/// How deep `include.path` is followed, as deep as Git follows it.
const INCLUDE_DEPTH: usize = 10;
/// How many entries of one folder are looked at for repositories beside a
/// path, so a folder with very many entries doesn't slow every check.
const NEIGHBOURS: usize = 4096;

/// The folders Git runs hooks from for the repositories around `path`, and
/// the settings files those repositories include, all of which make Git run
/// commands: a folder such as `scripts/git-hooks` whose programs run on
/// `git commit` once a repository's `core.hooksPath` names it, and a file
/// that `include.path` or `includeIf` pulls into a repository's settings.
///
/// The repositories looked at are `path` and the folders holding it, and
/// the repositories directly inside each of those folders from `top` down
/// (`top` is the shared folder `path` is in), so a hooks folder a
/// repository names beside itself (`../shared-hooks`) is found from inside
/// it too. Settings are read from each repository's `config` (and a
/// worktree's `config.worktree`), from the person's and the computer's Git
/// settings (see [`git_settings_files`]), and from every file these include,
/// whatever an `includeIf` asks for. Every `core.hooksPath` found counts,
/// not only the one Git would use, since which applies can depend on
/// things not known here. A relative folder is taken from the top of the
/// repository's files, or from a bare repository's own folder, as Git
/// takes it.
pub fn hooks_folders(path: &Path, top: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    hooks_folders_from(path, top, home, &git_settings_files(home))
}

/// The person's and the computer's Git settings files, wherever this
/// computer's Git may read them from: `.gitconfig` and `.config/git/config`
/// in `home`, the files `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL` and
/// `GIT_CONFIG_SYSTEM` name, and the system files Git installs read.
fn git_settings_files(home: Option<&Path>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(home) = home {
        files.push(home.join(".config/git/config"));
        files.push(home.join(".gitconfig"));
    }
    for name in ["XDG_CONFIG_HOME", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"] {
        if let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) {
            let value = PathBuf::from(value);
            files.push(if name == "XDG_CONFIG_HOME" {
                value.join("git/config")
            } else {
                value
            });
        }
    }
    #[cfg(not(windows))]
    files.extend(
        [
            "/etc/gitconfig",
            "/usr/local/etc/gitconfig",
            "/opt/homebrew/etc/gitconfig",
            "/Library/Developer/CommandLineTools/usr/share/git-core/gitconfig",
            "/Applications/Xcode.app/Contents/Developer/usr/share/git-core/gitconfig",
        ]
        .map(PathBuf::from),
    );
    #[cfg(windows)]
    {
        for name in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(programs) = std::env::var_os(name) {
                let git = PathBuf::from(programs).join("Git");
                files.push(git.join("etc/gitconfig"));
                files.push(git.join("mingw64/etc/gitconfig"));
            }
        }
        if let Some(data) = std::env::var_os("ProgramData") {
            files.push(PathBuf::from(data).join("Git/config"));
        }
    }
    files
}

/// [`hooks_folders`] with the person's and the computer's settings read
/// from `global` alone.
fn hooks_folders_from(
    path: &Path,
    top: &Path,
    home: Option<&Path>,
    global: &[PathBuf],
) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    let mut everywhere = Named::default();
    for file in global {
        everywhere.collect(file, home, 0, &mut seen);
    }
    let mut folders = Vec::new();
    let resolve = |value: &str, from: &Path, folders: &mut Vec<PathBuf>| {
        if value.is_empty() {
            return;
        }
        let folder = match (value.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => home.join(rest),
            (None, Some(home)) if value == "~" => home.to_owned(),
            _ => from.join(value),
        };
        push_both(folders, &folder);
    };
    // A folder named from home or by its full path applies to every
    // repository, including ones not found here; a relative one to each
    // repository found.
    let (anywhere, relative): (Vec<&String>, Vec<&String>) = everywhere
        .hooks
        .iter()
        .partition(|value| value.starts_with('~') || Path::new(value).is_absolute());
    for value in anywhere {
        resolve(value, Path::new("/"), &mut folders);
    }
    // Custom global and system settings can have any name, even one that
    // is otherwise editable in Library. Protect them like their includes.
    for file in global.iter().chain(&everywhere.includes) {
        if file.is_dir() {
            continue;
        }
        push_both(&mut folders, file);
    }
    let mut places: Vec<PathBuf> = path.ancestors().map(Path::to_owned).collect();
    for at in path.ancestors().filter(|at| at.starts_with(top)) {
        let Ok(entries) = std::fs::read_dir(at) else {
            continue;
        };
        places.extend(
            entries
                .take(NEIGHBOURS)
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .filter(|child| entry_at(child, ".git").is_some()),
        );
    }
    for at in places {
        let Some(configs) = repository_at(&at) else {
            continue;
        };
        let mut local = Named::default();
        let mut seen = Vec::new();
        for file in &configs {
            local.collect(file, home, 0, &mut seen);
        }
        for value in local.hooks.iter().chain(relative.iter().copied()) {
            resolve(value, &at, &mut folders);
        }
        // A repository's own config can be a link to an ordinary-looking
        // file outside the repository metadata folder.
        for file in configs.iter().chain(&local.includes) {
            if file.is_dir() {
                continue;
            }
            push_both(&mut folders, file);
        }
    }
    folders
}

/// The settings files of the repository whose files are at `at`, or which
/// is the bare repository `at`. Git follows a `.git` link to the folder or
/// file it names, so a linked `.git` is read as what it leads to.
fn repository_at(at: &Path) -> Option<Vec<PathBuf>> {
    let git = match entry_at(at, ".git") {
        Some(Entry::Link) => std::fs::metadata(at.join(".git")).ok().map(|metadata| {
            if metadata.is_dir() {
                Entry::Folder
            } else {
                Entry::File
            }
        }),
        other => other,
    };
    match git {
        Some(Entry::Folder) => Some(repository_configs(&at.join(".git"))),
        Some(Entry::File) => {
            let git_dir = read_settings(&at.join(".git")).and_then(|text| {
                text.trim_start_matches('\u{feff}')
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("gitdir:"))
                    .map(|dir| at.join(dir.trim()))
            })?;
            Some(repository_configs(&git_dir))
        }
        _ if repository_folder(at) => Some(repository_configs(at)),
        _ => None,
    }
}

/// `path` as written, worked out from its names, and the real path it leads
/// to when that differs.
fn push_both(folders: &mut Vec<PathBuf>, path: &Path) {
    // Git follows a link before a subsequent `..`. Keep the spelling as
    // well as the destination, including a file not yet created there.
    let spelling = lexical(path);
    if let Ok(real) = super::resolved(path)
        && real != spelling
    {
        folders.push(real);
    }
    folders.push(spelling);
}

/// What Git settings files name that makes Git run commands.
#[derive(Debug, Default)]
struct Named {
    /// Every `core.hooksPath` value, in the order read.
    hooks: Vec<String>,
    /// Every file included, by the path Git reads it from.
    includes: Vec<PathBuf>,
}

impl Named {
    /// Reads the settings file `file` and those it includes. A relative
    /// include is taken from the including file's folder and `~/` from
    /// `home`, as Git takes them. A file already read in `seen` is not
    /// read again, so includes that loop end.
    fn collect(&mut self, file: &Path, home: Option<&Path>, depth: usize, seen: &mut Vec<PathBuf>) {
        if depth > INCLUDE_DEPTH {
            return;
        }
        // Keep the including directory for relative includes, even if the
        // file itself is a link. Resolve its parent before collapsing `..`.
        let key = file
            .parent()
            .zip(file.file_name())
            .and_then(|(parent, name)| super::resolved(parent).ok().map(|dir| dir.join(name)))
            .unwrap_or_else(|| lexical(file));
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        let Some(text) = read_settings(file) else {
            return;
        };
        let (hooks, includes) = settings(&text);
        self.hooks.extend(hooks);
        for include in includes {
            if include.is_empty() {
                continue;
            }
            let included = match (include.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => file.parent().unwrap_or(Path::new("/")).join(&include),
            };
            // Git can't read a folder as settings, and a whole folder
            // named this way would stop Library changing anything in it.
            if !std::fs::metadata(&included).is_ok_and(|metadata| metadata.is_dir()) {
                self.includes.push(included.clone());
            }
            self.collect(&included, home, depth + 1, seen);
        }
    }
}

/// A Git settings file's text, if it is an ordinary file: a pipe or a
/// device named by an include would otherwise stop the check waiting, or
/// read forever. Only the first [`SETTINGS_BYTES`] are read.
fn read_settings(path: &Path) -> Option<String> {
    use std::io::Read;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(SETTINGS_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `path` is one of `folders` or inside one, compared as a file
/// system that ignores letter case compares names.
pub fn within(path: &Path, folders: &[PathBuf]) -> bool {
    let parts = |path: &Path| -> Vec<String> {
        lexical(path)
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(fold(&name.to_string_lossy())),
                _ => None,
            })
            .collect()
    };
    let path = parts(path);
    folders
        .iter()
        .any(|folder| path.starts_with(&parts(folder)))
}

/// A repository folder's settings files: its own `config` (or the shared
/// one a worktree's `commondir` names) and a worktree's `config.worktree`.
fn repository_configs(git_dir: &Path) -> Vec<PathBuf> {
    let common = read_settings(&git_dir.join(REPOSITORY_COMMON))
        .map(|dir| git_dir.join(dir.trim()))
        .unwrap_or_else(|| git_dir.to_owned());
    vec![common.join("config"), git_dir.join("config.worktree")]
}

/// `path` with `.` and `..` worked out from its names alone.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Every `core.hooksPath` a Git settings file sets and every file its
/// `include.path` and `includeIf` sections include, in order, read as Git
/// reads them: section and key names in any letter case, quoted parts,
/// escapes, comments and lines continued with a backslash.
fn settings(text: &str) -> (Vec<String>, Vec<String>) {
    #[derive(PartialEq)]
    enum Section {
        Core,
        Include,
        Other,
    }
    let mut chars = text.chars().peekable();
    let mut section = Section::Other;
    let (mut hooks, mut includes) = (Vec::new(), Vec::new());
    let skip_line = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
        for c in chars.by_ref() {
            if c == '\n' {
                break;
            }
        }
    };
    while let Some(&c) = chars.peek() {
        match c {
            ' ' | '\t' | '\r' | '\n' | '\u{feff}' => {
                chars.next();
            }
            '#' | ';' => skip_line(&mut chars),
            '[' => {
                chars.next();
                let (name, sub) = section_header(&mut chars);
                section = match sub {
                    None if name.eq_ignore_ascii_case("core") => Section::Core,
                    None if name.eq_ignore_ascii_case("include") => Section::Include,
                    // Whatever the condition, the file may be included.
                    Some(_) if name.eq_ignore_ascii_case("includeif") => Section::Include,
                    _ => Section::Other,
                };
            }
            _ => {
                let mut key = String::new();
                while let Some(&c) = chars.peek() {
                    if !(c.is_ascii_alphanumeric() || c == '-') {
                        break;
                    }
                    key.push(c);
                    chars.next();
                }
                while matches!(chars.peek(), Some(' ' | '\t')) {
                    chars.next();
                }
                if key.is_empty() || chars.peek() != Some(&'=') {
                    skip_line(&mut chars);
                    continue;
                }
                chars.next();
                let value = config_value(&mut chars);
                if section == Section::Core && key.eq_ignore_ascii_case("hookspath") {
                    hooks.push(value);
                } else if section == Section::Include && key.eq_ignore_ascii_case("path") {
                    includes.push(value);
                }
            }
        }
    }
    (hooks, includes)
}

/// A section header after its `[`, up to and including its `]`: the
/// section's name and the quoted subsection after it, if any. A `]` inside
/// the quotes, as in `[includeIf "gitdir:~/a[b]/"]`, doesn't end it.
fn section_header(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> (String, Option<String>) {
    let mut name = String::new();
    let mut sub: Option<String> = None;
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('\n', _) => break,
            ('"', false) => {
                quoted = true;
                sub.get_or_insert_with(String::new);
            }
            ('"', true) => quoted = false,
            ('\\', true) => {
                if let (Some(next), Some(sub)) = (chars.next(), sub.as_mut()) {
                    sub.push(next);
                }
            }
            (c, true) => {
                if let Some(sub) = sub.as_mut() {
                    sub.push(c);
                }
            }
            (']', false) => break,
            (c, false) => {
                if sub.is_none() {
                    name.push(c);
                }
            }
        }
    }
    (name.trim().to_owned(), sub)
}

/// A Git setting's value, up to the end of its line. Only unquoted outer
/// whitespace is discarded here; callers must keep spaces in quoted names.
fn config_value(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut value = String::new();
    let mut space = String::new();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '\n' => break,
            '\r' if chars.peek() == Some(&'\n') => {}
            '#' | ';' if !quoted => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                break;
            }
            ' ' | '\t' if !quoted => space.push(c),
            _ => {
                if !value.is_empty() {
                    value.push_str(&space);
                }
                space.clear();
                match c {
                    '"' => quoted = !quoted,
                    '\\' => match chars.next() {
                        Some('\n') => {}
                        Some('\r') if chars.peek() == Some(&'\n') => {
                            chars.next();
                        }
                        Some('n') => value.push('\n'),
                        Some('t') => value.push('\t'),
                        Some('b') => {
                            value.pop();
                        }
                        Some(other) => value.push(other),
                        None => break,
                    },
                    other => value.push(other),
                }
            }
        }
    }
    value
}

/// Whether the folded `parts` name a protected file or folder. Parts from
/// `short_from` on are refused when shaped like a Windows short name.
fn protected(parts: &[String], short_from: usize) -> bool {
    let Some(last) = parts.last() else {
        return false;
    };
    if FILES.contains(&last.as_str()) {
        return true;
    }
    parts.iter().enumerate().any(|(at, part)| {
        FOLDERS.contains(&part.as_str())
            // Windows also opens a file or folder by a short name it made
            // up, such as `GIT~1` for `.git`. Which name it stands for
            // can't be told from the name, so none is changed.
            || (at >= short_from && short_alias(part))
            || parts.get(at + 1).is_some_and(|next| {
                let is_last = at + 2 == parts.len();
                TOOL_FOLDERS.iter().any(|(folder, inside)| {
                    part == folder
                        && match inside {
                            Inside::Folder(name) => next == name,
                            Inside::File(matches) => is_last && matches(next),
                        }
                })
            })
    })
}

/// A name as a file system that ignores letter case compares it: without
/// the code points macOS ignores, each character folded to one case the
/// way Unicode folds it (so `K`, the Kelvin sign, is `k`, and `ſ` is `s`).
/// Two names a request could use for the same file fold to the same text.
pub fn fold(name: &str) -> String {
    name.chars()
        .filter(|c| !ignored_by_macos(*c))
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect()
}

/// Code points HFS+ leaves out when it compares names, as Git lists them.
fn ignored_by_macos(c: char) -> bool {
    matches!(
        c,
        '\u{200C}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{206A}'..='\u{206F}' | '\u{FEFF}'
    )
}

/// Whether `name` has the shape of a Windows 8.3 short name: up to eight
/// characters ending `~` and digits, then at most a three-character
/// extension.
fn short_alias(name: &str) -> bool {
    let (stem, extension) = name.split_once('.').unwrap_or((name, ""));
    let Some((_, number)) = stem.rsplit_once('~') else {
        return false;
    };
    stem.chars().count() <= 8
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && extension.chars().count() <= 3
        && !extension.contains('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative(path: &str, short_names: bool) -> bool {
        let parts: Vec<String> = path.split('/').map(fold).collect();
        protected(&parts, if short_names { 0 } else { usize::MAX })
    }

    #[test]
    fn git_agent_and_editor_settings_are_protected_at_any_depth() {
        for path in [
            ".git",
            ".git/config",
            ".git/hooks/pre-commit",
            "a/b/.git/config",
            ".GIT/config",
            ".Git/HOOKS/pre-push",
            "sub/.git",
            ".husky/pre-commit",
            "web/.husky/_/husky.sh",
            ".githooks/pre-push",
            ".vscode/tasks.json",
            ".vscode/settings.json",
            ".envrc",
            "deep/.envrc",
            ".mcp.json",
            ".claude.json",
            ".gitconfig",
            ".pre-commit-config.yaml",
            "plugins/x/hooks/hooks.json",
            "ext/gemini-extension.json",
            ".claude-plugin/plugin.json",
            ".claude/settings.json",
            ".claude/settings.local.json",
            ".claude/Settings.Local.JSON",
            ".claude/hooks",
            ".claude/hooks/format.sh",
            ".codex/config.toml",
            ".codex/hooks.json",
            ".codex/rules/default.rules",
            ".gemini/settings.json",
            ".gemini/policies/allow.toml",
            ".cursor/mcp.json",
            ".config/git/config",
            ".ssh",
            ".ssh/authorized_keys",
            ".ssh/config",
            "backup/.SSH/id_ed25519",
            ".config/autostart/sync.desktop",
            ".config/systemd/user/backup.service",
            ".config/systemd",
            ".bashrc",
            ".profile",
            ".ZSHRC",
            ".zshenv",
            ".config/fish/config.fish",
            ".config/environment.d/path.conf",
            "Library/LaunchAgents/com.example.sync.plist",
            "AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/sync.lnk",
            "Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
            "Documents/WindowsPowerShell/profile.ps1",
        ] {
            assert!(relative(path, false), "{path} is protected");
        }
    }

    #[test]
    fn the_files_library_is_for_stay_editable() {
        for path in [
            "notes.md",
            ".gitignore",
            ".gitattributes",
            "src/git.rs",
            "git/config",
            ".github/workflows/ci.yml",
            ".claude",
            ".claude/CLAUDE.md",
            ".claude/agents/x.md",
            ".claude/skills/s/SKILL.md",
            ".claude/commands/review.md",
            ".claude/skills/settings.json/SKILL.md",
            ".codex/AGENTS.md",
            ".codex/prompts/fix.md",
            ".codex/skills/s/SKILL.md",
            ".codex/skills/s/config.toml.md",
            ".gemini/GEMINI.md",
            ".gemini/commands/x.toml",
            "settings.json",
            // By name alone; a repository's `core.hooksPath` can make it one
            // (see `hooks_folders`).
            "hooks/pre-commit",
            "my.envrc.md",
            ".config/nvim/init.lua",
            "notes/ssh.md",
            "notes/bashrc.md",
            ".config/fishing.md",
            "Library/Preferences/notes.md",
            "code/programs/startup/README.md",
            "Documents/PowerShell/Modules/tool.psm1",
        ] {
            assert!(!relative(path, false), "{path} stays editable");
        }
    }

    #[test]
    fn unicode_case_folding_and_ignored_code_points_find_the_same_name() {
        // The Kelvin sign folds to `k`, the long s to `s`.
        assert!(relative(".hus\u{212A}y/pre-commit", false));
        assert!(relative(".claude/\u{17F}ettings.json", false));
        // macOS ignores a zero-width joiner in a name.
        assert!(relative(".g\u{200C}it/config", false));
        assert!(relative("\u{FEFF}.git/config", false));
        // NTFS and APFS fold a dotless i as they fold `i`.
        assert!(relative(".g\u{131}t/config", false));
    }

    #[test]
    fn windows_short_names_are_never_changed_where_they_exist() {
        for name in [
            "GIT~1/config",
            "src/HUSKY~1/pre-commit",
            ".claude/SETTIN~1.JSO",
        ] {
            assert!(relative(name, true), "{name} could alias a protected name");
            assert!(
                !relative(name, false),
                "{name} is an ordinary name elsewhere"
            );
        }
        for name in ["notes~draft.md", "a~b", "longer-name~1.md", "x~1.markdown"] {
            assert!(!relative(name, true), "{name} isn't a short name");
        }
    }

    #[test]
    fn a_root_counts_its_own_named_parts() {
        let home = Path::new("/home/you");
        assert!(runs_commands(home, ".git/hooks"));
        assert!(runs_commands(&home.join(".git"), "hooks/pre-commit"));
        assert!(runs_commands(&home.join(".claude"), "settings.json"));
        assert!(!runs_commands(&home.join(".claude"), "skills/s/SKILL.md"));
        assert!(runs_commands(home, "a//.git/config"));
        assert!(!runs_commands(home, ""));
        assert!(!runs_commands(home, "notes.md"));
    }

    #[test]
    fn a_repository_folder_has_two_of_its_marks() {
        let with = |names: &[(&str, Entry)]| {
            let names = names.to_vec();
            repository_markers(move |name| names.iter().find(|(n, _)| *n == name).map(|(_, e)| *e))
        };
        use Entry::{File, Folder, Link};
        assert_eq!(
            with(&[("HEAD", File), ("objects", Folder), ("refs", Folder)]),
            3
        );
        assert_eq!(with(&[("objects", Folder), ("refs", Folder)]), 2);
        assert_eq!(with(&[("HEAD", Link), ("commondir", File)]), 2);
        assert_eq!(with(&[("HEAD", File), ("config", File)]), 1);
        // A folder named `HEAD`, or files named like Git's folders, aren't
        // its marks.
        assert_eq!(with(&[("HEAD", Folder), ("objects", File)]), 0);
        for name in ["HEAD", "head", "Objects", "REFS", "commondir"] {
            assert!(repository_mark(name), "{name}");
        }
        for name in ["config", "hooks", "HEAD.md"] {
            assert!(!repository_mark(name), "{name}");
        }
    }

    #[test]
    fn hooks_path_is_read_as_git_reads_it() {
        for (text, expected) in [
            (
                "[core]\n\thooksPath = scripts/git-hooks\n",
                Some("scripts/git-hooks"),
            ),
            ("[CORE]\nHOOKSPATH=tools/hooks", Some("tools/hooks")),
            ("[core] hookspath = hooks ; a comment", Some("hooks")),
            (
                "[core]\n  hooksPath = \"my hooks\" # why\n",
                Some("my hooks"),
            ),
            (
                "[core]\nhooksPath = one\n[core]\nhooksPath = two\n",
                Some("two"),
            ),
            ("[core]\nhooksPath = sc\\\nripts\n", Some("scripts")),
            ("[core]\r\n\thooksPath = win\r\n", Some("win")),
            ("[core \"x\"]\nhooksPath = no\n", None),
            ("[user]\nhooksPath = no\n[core]\nbare\n", None),
            ("# [core]\n# hooksPath = no\n", None),
        ] {
            assert_eq!(
                settings(text).0.last().map(String::as_str),
                expected,
                "{text:?}"
            );
        }
    }

    #[test]
    fn every_hooks_folder_and_included_file_is_read() {
        let (hooks, includes) = settings(
            "[core]\nhooksPath = one\n[include]\n\tpath = team.inc\n\
             [includeIf \"gitdir:~/work/\"]\npath = ~/work.inc\n\
             [IncludeIf \"onbranch:a]b\"]\n\tPATH = \"odd one.inc\"\n\
             [CORE]\nhooksPath = two\n\
             [include \"x\"]\npath = no\n[includeIf]\npath = no\n[user]\npath = no\n",
        );
        assert_eq!(hooks, ["one", "two"]);
        assert_eq!(includes, ["team.inc", "~/work.inc", "odd one.inc"]);
    }

    /// A scratch folder for one test, removed when dropped.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ophio-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn git_settings_protect_custom_global_files_even_before_creation() {
        let s = Scratch::new("global-settings");
        let file = s.0.join("team-settings");
        let found = hooks_folders_from(&s.0, &s.0, None, std::slice::from_ref(&file));
        assert!(within(&file, &found));
        assert!(!within(&s.0.join("ordinary"), &found));
    }

    #[test]
    fn git_settings_keep_spaces_inside_quotes() {
        let s = Scratch::new("quoted-settings");
        s.write(".git/config", "[include]\npath = \"../ team.inc\"\n");
        let file = s.write(" team.inc", "[core]\nhooksPath = \" hooks\"\n");
        let found = hooks_folders_from(&s.0, &s.0, None, &[]);
        assert!(within(&file, &found));
        assert!(within(&s.0.join(" hooks"), &found));
    }

    #[cfg(unix)]
    #[test]
    fn git_settings_follow_links_before_parent_components() {
        let s = Scratch::new("linked-settings");
        s.write(".git/config", "[include]\npath = ../link/../team.inc\n");
        let file = s.write("team/team.inc", "[core]\nhooksPath = link/../hooks\n");
        std::fs::create_dir_all(s.0.join("team/sub")).unwrap();
        std::os::unix::fs::symlink("team/sub", s.0.join("link")).unwrap();
        let found = hooks_folders_from(&s.0, &s.0, None, &[]);
        assert!(within(&file, &found));
        assert!(within(&s.0.join("team/hooks"), &found));
    }

    #[cfg(unix)]
    #[test]
    fn git_settings_protect_target_of_linked_local_config() {
        let s = Scratch::new("linked-local-settings");
        let file = s.write("team-settings", "[core]\nhooksPath = custom-hooks\n");
        std::fs::create_dir_all(s.0.join(".git")).unwrap();
        std::os::unix::fs::symlink("../team-settings", s.0.join(".git/config")).unwrap();
        let found = hooks_folders_from(&s.0, &s.0, None, &[]);
        assert!(within(&s.0.join("custom-hooks"), &found));
        assert!(within(&file, &found));
        assert!(!within(&s.0.join("notes"), &found));
    }

    #[test]
    fn included_settings_and_hooks_folders_beside_a_repository_are_found() {
        let s = Scratch::new("hooks-includes");
        let top = s.0.join("top");
        // The repository includes a file beside it, which names a hooks
        // folder outside the repository and includes another file, whatever
        // its condition; that one includes the first back.
        s.write(
            "top/repo/.git/config",
            "[core]\n\tbare = false\n[include]\n\tpath = ../../shared/team.inc\n",
        );
        let team = s.write(
            "top/shared/team.inc",
            "[core]\n\thooksPath = ../hooks-elsewhere\n\
             [includeIf \"gitdir:/nowhere/\"]\n\tpath = deeper.inc\n",
        );
        let deeper = s.write(
            "top/shared/deeper.inc",
            "[core]\n\thooksPath = tools/hooks\n[include]\n\tpath = team.inc\n",
        );
        std::fs::create_dir_all(top.join("hooks-elsewhere")).unwrap();
        std::fs::create_dir_all(top.join("notes/.githooks")).unwrap();
        // The computer's settings name one folder for every repository and
        // one in each.
        let system = s.write(
            "system.gitconfig",
            "[core]\n\thooksPath = /srv/every-hook\n[core]\n\thooksPath = .githooks\n",
        );
        let found =
            |path: &Path| hooks_folders_from(path, &top, None, std::slice::from_ref(&system));
        let inside = found(&top.join("repo/src"));
        for (path, what) in [
            (team.clone(), "an included file"),
            (deeper.clone(), "a file included under a condition"),
            (
                top.join("hooks-elsewhere/pre-commit"),
                "an included hooks folder",
            ),
            (
                top.join("repo/tools/hooks/pre-commit"),
                "a hooks folder a deeper include names",
            ),
            (
                top.join("repo/.githooks/pre-commit"),
                "the computer's relative hooks folder",
            ),
            (
                PathBuf::from("/srv/every-hook/pre-commit"),
                "the computer's hooks folder",
            ),
        ] {
            assert!(within(&path, &inside), "{what}: {path:?} in {inside:?}");
        }
        // From outside the repository, it is found beside the folders
        // around the path.
        let beside = found(&top.join("hooks-elsewhere"));
        assert!(within(&top.join("hooks-elsewhere/pre-commit"), &beside));
        assert!(within(&team, &found(&top.join("shared"))));
        // A folder with the same name outside any repository stays ordinary,
        // and so do the other files beside an included one.
        let notes = found(&top.join("notes/.githooks"));
        assert!(!within(&top.join("notes/.githooks/pre-commit"), &notes));
        assert!(!within(&top.join("shared/readme.md"), &notes));
        // Repositories outside `top` aren't looked for beside the path.
        let outside =
            hooks_folders_from(&top.join("hooks-elsewhere"), &top.join("notes"), None, &[]);
        assert!(!within(&top.join("hooks-elsewhere/pre-commit"), &outside));
    }

    /// A pipe or a device named as an included file is not read, so the
    /// check never waits for it.
    #[cfg(unix)]
    #[test]
    fn an_include_that_is_not_an_ordinary_file_is_passed_over() {
        let s = Scratch::new("hooks-pipe");
        let pipe = s.0.join("repo/pipe.inc");
        std::fs::create_dir_all(s.0.join("repo")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        s.write(
            "repo/.git/config",
            "[include]\n\tpath = ../pipe.inc\n\tpath = /dev/zero\n\tpath = ../after.inc\n",
        );
        s.write("repo/after.inc", "[core]\n\thooksPath = hooks\n");
        let (done, wait) = std::sync::mpsc::channel();
        let repo = s.0.join("repo");
        std::thread::spawn(move || {
            let _ = done.send(hooks_folders_from(&repo, &repo, None, &[]));
        });
        let found = wait
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the check finished without reading the pipe");
        assert!(within(&s.0.join("repo/hooks/pre-commit"), &found));
        assert!(within(&pipe, &found), "the pipe is still protected");
    }

    #[test]
    fn within_compares_whole_names_after_dots() {
        let folders = [PathBuf::from("/home/you/repo/scripts/git-hooks")];
        assert!(within(
            Path::new("/home/you/repo/scripts/git-hooks"),
            &folders
        ));
        assert!(within(
            Path::new("/home/you/repo/scripts/Git-Hooks/pre-commit"),
            &folders
        ));
        assert!(within(
            Path::new("/home/you/repo/x/../scripts/git-hooks/pre-commit"),
            &folders
        ));
        assert!(!within(
            Path::new("/home/you/repo/scripts/git-hooks-old/pre-commit"),
            &folders
        ));
        assert!(!within(Path::new("/home/you/repo/scripts"), &folders));
    }
}
