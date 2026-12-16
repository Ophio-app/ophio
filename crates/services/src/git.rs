// SPDX-License-Identifier: Apache-2.0
//! Reading a project's repository without running what its settings name.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

/// Tracked files whose saved times differ from the index, or whose content
/// differs from `HEAD`, staged or not. A file touched but not changed counts
/// until the next `git status` in the project refreshes the index.
pub(crate) const CHANGED: [&str; 4] = ["diff-index", "--name-only", "--ignore-submodules", "HEAD"];
/// Files that are neither tracked nor ignored.
pub(crate) const UNTRACKED: [&str; 3] = ["ls-files", "--others", "--exclude-standard"];

/// A project's repository, set up for Ophio to read without running anything
/// its own settings name.
///
/// A repository's settings file, hooks and `.git` folder are written by
/// whatever runs in the project, including an agent in a sandbox. Its
/// settings can name programs Git runs while reading: a filter for a file's
/// content, a filesystem monitor, a signature checker. Ophio runs Git outside
/// the sandbox, so it must never read those settings. Each repository is read
/// through a private stand-in for its shared folder: Git takes the stand-in's
/// settings, hooks and exclude list, and the real repository's index, `HEAD`,
/// branches and objects. The stand-in holds only the repository's format and
/// the plain values listed in `KEPT`, which name nothing to run. The person's
/// own settings for every repository still apply, as they do when they run Git.
pub(crate) struct Repository {
    /// Where Git starts, as Ophio was given it.
    path: PathBuf,
    work_tree: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    stand_in: tempfile::TempDir,
}

/// The repository's own values Ophio passes on: how its files are compared
/// and named, its default branch and where its remotes are. None of them names
/// a program. A remote's address is only read; these commands never fetch.
const KEPT: &str = "^(core\\.(filemode|symlinks|ignorecase|precomposeunicode|checkstat|trustctime|autocrlf|eol|safecrlf|quotepath)|init\\.defaultbranch|remote\\..+\\.url)$";

/// The repository format settings Ophio copies, with the values Git knows.
/// Anything else, including a promisor remote or per-worktree settings, is
/// left out.
const FORMAT: &str = "^(core\\.repositoryformatversion|extensions\\.(objectformat|compatobjectformat|refstorage|relativeworktrees))$";

/// The copy of the repository's settings file, in the stand-in.
const SETTINGS_COPY: &str = "repository-settings";

/// The most of a repository file Ophio copies into the stand-in.
const COPY_LIMIT: u64 = 16 * 1024 * 1024;

impl Repository {
    /// The repository `path` is in, or None when it is in none Ophio can read.
    pub(crate) async fn open(path: &Path) -> Option<Self> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || Self::open_blocking(&path))
            .await
            .ok()?
    }

    /// [`Repository::open`] for a caller that may block.
    pub(crate) fn open_blocking(path: &Path) -> Option<Self> {
        let layout = Layout::find(path)?;
        let stand_in = tempfile::Builder::new()
            .prefix("ophio-git-")
            .tempdir()
            .ok()?;
        let settings = layout.settings(stand_in.path())?;
        let made = (|| {
            let stand_in = stand_in.path();
            std::fs::create_dir(stand_in.join("refs"))?;
            std::fs::create_dir(stand_in.join("info"))?;
            std::fs::write(stand_in.join("config"), settings)?;
            // Which files are ignored, and where a shallow clone's history
            // stops: plain lists Git reads from the shared folder.
            for name in ["info/exclude", "shallow"] {
                if let Some(bytes) = read_small(&layout.common_dir.join(name), COPY_LIMIT) {
                    std::fs::write(stand_in.join(name), bytes)?;
                }
            }
            std::io::Result::Ok(())
        })();
        made.ok()?;
        Some(Self {
            path: path.to_owned(),
            work_tree: layout.work_tree,
            git_dir: layout.git_dir,
            common_dir: layout.common_dir,
            stand_in,
        })
    }

    /// The checkout's top folder.
    #[cfg(target_os = "linux")]
    pub(crate) fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// The checkout's own Git folder, which holds its `HEAD` and index.
    #[cfg(target_os = "linux")]
    pub(crate) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// The folder shared by every worktree of the repository, which holds
    /// its objects.
    pub(crate) fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    /// `git` reading this repository. Keep `self` until it has exited.
    pub(crate) fn command(&self) -> tokio::process::Command {
        let mut command = reading_git();
        command.current_dir(&self.path);
        for (key, value) in self.locations(&self.git_dir) {
            command.env(key, value.as_ref());
        }
        command
    }

    /// Points `command`, a `git` the caller has set up, at this repository
    /// through its stand-in. Keep `self` until it has exited.
    #[cfg(target_os = "linux")]
    pub(crate) fn point(&self, command: &mut std::process::Command) {
        self.point_in(command, &self.git_dir);
    }

    /// Points `command` at the checkout of this repository whose Git folder
    /// is `git_dir`, for reading that checkout's `HEAD`.
    #[cfg(target_os = "linux")]
    pub(crate) fn point_in(&self, command: &mut std::process::Command, git_dir: &Path) {
        for (key, value) in self.locations(git_dir) {
            command.env(key, value.as_ref());
        }
    }

    fn locations<'a>(
        &'a self,
        git_dir: &'a Path,
    ) -> [(&'static str, std::borrow::Cow<'a, Path>); 4] {
        [
            ("GIT_DIR", git_dir.into()),
            ("GIT_COMMON_DIR", self.stand_in.path().into()),
            (
                "GIT_OBJECT_DIRECTORY",
                self.common_dir.join("objects").into(),
            ),
            ("GIT_WORK_TREE", self.work_tree.as_path().into()),
        ]
    }

    /// The repository's own values whose names match `pattern`, read from
    /// its settings file as data: nothing it includes is read.
    #[cfg(target_os = "linux")]
    pub(crate) fn own_values(&self, pattern: &str) -> Option<Vec<(String, String)>> {
        let scratch = self.stand_in.path();
        read_values(scratch, &scratch.join(SETTINGS_COPY), pattern)
    }

    /// Trimmed output of a read-only `git` command, or None when it fails,
    /// takes over two seconds or prints more than 1 MiB.
    pub(crate) async fn output(&self, args: &[&str]) -> Option<String> {
        let mut command = self.command();
        command.args(args);
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            containment::inherit::tokio_output(&mut command),
        )
        .await
        .ok()?
        .ok()?;
        if !output.status.success() || output.stdout.len() > 1024 * 1024 {
            return None;
        }
        String::from_utf8(output.stdout)
            .ok()
            .map(|s| s.trim().to_owned())
    }
}

/// `git` for reading, with nothing the environment says about which
/// repository to read or how to read paths. Objects are read as stored,
/// never as a replacement the repository names; nothing is fetched for a
/// partial clone, and Git never asks for a password.
fn reading_git() -> tokio::process::Command {
    let mut command = tokio::process::Command::from(reading_git_blocking());
    command.kill_on_drop(true);
    command
}

/// [`reading_git`] as a standard command.
fn reading_git_blocking() -> std::process::Command {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new("git");
    command
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: Øphio may run without a console.
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
    ] {
        command.env_remove(key);
    }
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

/// What `command` prints, or None when it can't start or takes longer than
/// `limit`. Only its standard output is read.
fn output_within(
    command: &mut std::process::Command,
    limit: std::time::Duration,
) -> Option<std::process::Output> {
    use std::io::Read;
    let mut child = containment::inherit::spawn(command).ok()?;
    let mut stdout = child.stdout.take()?;
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).ok().map(|_| bytes)
        });
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if started.elapsed() < limit => {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let stdout = reader.join().ok().flatten();
        Some(std::process::Output {
            status: status?,
            stdout: stdout?,
            stderr: Vec::new(),
        })
    })
}

/// Where a repository's parts are, found the way Git finds them but without
/// reading its settings.
struct Layout {
    work_tree: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl Layout {
    /// The repository holding `path`: the nearest `.git` folder, or `.git`
    /// file naming one, in it or a folder above it on the same filesystem.
    fn find(path: &Path) -> Option<Self> {
        #[cfg(windows)]
        let start = std::path::absolute(path).ok()?;
        #[cfg(not(windows))]
        let start = path.canonicalize().ok()?;
        if !start.is_dir() {
            return None;
        }
        #[cfg(unix)]
        let device = {
            use std::os::unix::fs::MetadataExt;
            let device = |dir: &Path| std::fs::metadata(dir).ok().map(|m| m.dev());
            let first = device(&start)?;
            move |dir: &Path| device(dir) == Some(first)
        };
        #[cfg(not(unix))]
        let device = |_: &Path| true;
        for dir in start.ancestors() {
            if !device(dir) {
                return None;
            }
            let dot = dir.join(".git");
            let Ok(meta) = std::fs::metadata(&dot) else {
                continue;
            };
            let git_dir = if meta.is_dir() {
                dot
            } else if meta.is_file() {
                // Git stops at a `.git` file, and refuses one it can't read.
                let text = String::from_utf8(read_small(&dot, 4096)?).ok()?;
                let named = text.strip_prefix("gitdir:")?.trim();
                dir.join(named)
            } else {
                continue;
            };
            if !git_dir.join("HEAD").exists() {
                if meta.is_dir() {
                    continue;
                }
                return None;
            }
            let common_dir = match read_small(&git_dir.join("commondir"), 4096) {
                Some(named) => git_dir.join(String::from_utf8(named).ok()?.trim()),
                None => git_dir.clone(),
            };
            if !common_dir.join("objects").is_dir() {
                return None;
            }
            return Some(Self {
                work_tree: dir.to_owned(),
                git_dir,
                common_dir,
            });
        }
        None
    }

    /// The stand-in's settings file: the repository's format and its values
    /// from `KEPT`. None when the repository's settings file can't be read.
    fn settings(&self, scratch: &Path) -> Option<String> {
        let copy = scratch.join(SETTINGS_COPY);
        let source = self.common_dir.join("config");
        let bytes = if source.exists() {
            read_small(&source, 1024 * 1024)?
        } else {
            Vec::new()
        };
        std::fs::write(&copy, bytes).ok()?;
        let format = read_values(scratch, &copy, FORMAT)?;
        let mut text = String::from("[core]\n\tbare = false\n");
        let mut extensions = String::new();
        for (key, value) in &format {
            let value = value.as_str();
            let known = match key.as_str() {
                "core.repositoryformatversion" => {
                    if !matches!(value, "0" | "1") {
                        // A format this Git may not read, as Git would refuse.
                        return None;
                    }
                    text.push_str(&format!("\trepositoryformatversion = {value}\n"));
                    continue;
                }
                "extensions.objectformat" | "extensions.compatobjectformat" => {
                    matches!(value, "sha1" | "sha256")
                }
                "extensions.refstorage" => matches!(value, "files" | "reftable"),
                "extensions.relativeworktrees" => matches!(value, "true" | "false"),
                _ => false,
            };
            if known {
                let name = key.trim_start_matches("extensions.");
                extensions.push_str(&format!("\t{name} = {value}\n"));
            }
        }
        if !extensions.is_empty() {
            text.push_str("[extensions]\n");
            text.push_str(&extensions);
        }
        for (key, value) in read_values(scratch, &copy, KEPT)? {
            let (section, rest) = key.split_once('.')?;
            let (sub, name) = match rest.rsplit_once('.') {
                Some((sub, name)) => (format!(" \"{}\"", escaped(sub)), name),
                None => (String::new(), rest),
            };
            text.push_str(&format!(
                "[{section}{sub}]\n\t{name} = {}\n",
                quoted(&value)
            ));
        }
        Some(text)
    }
}

/// The values in settings file `file` whose names match `pattern`, read by
/// Git as data: nothing it includes is read.
fn read_values(scratch: &Path, file: &Path, pattern: &str) -> Option<Vec<(String, String)>> {
    let mut command = reading_git_blocking();
    command
        .current_dir(scratch)
        .arg("config")
        .arg("--file")
        .arg(file)
        .args(["--no-includes", "--null", "--get-regexp", pattern]);
    let output = output_within(&mut command, std::time::Duration::from_secs(2))?;
    // Git exits with 1 when no value matches.
    if !output.status.success() && output.status.code() != Some(1) {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(
        text.split_terminator('\0')
            .map(|entry| match entry.split_once('\n') {
                Some((key, value)) => (key.to_owned(), value.to_owned()),
                // A setting written without a value is true.
                None => (entry.to_owned(), "true".to_owned()),
            })
            .collect(),
    )
}

/// `text` with what ends a quoted name in a Git settings file escaped.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Value `text`, quoted for a Git settings file.
fn quoted(text: &str) -> String {
    let escaped = escaped(text).replace('\n', "\\n").replace('\t', "\\t");
    format!("\"{escaped}\"")
}

/// The bytes of regular file `path` if there are at most `limit`. A pipe or
/// device in its place is never waited on.
fn read_small(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// Trimmed output of a read-only `git` command in the repository `path` is
/// in, or None when it fails, takes over two seconds or prints more than 1 MiB.
pub(crate) async fn output(path: &Path, args: &[&str]) -> Option<String> {
    Repository::open(path).await?.output(args).await
}

/// Branches offered for a person to choose from, most recently committed first.
pub(crate) const BRANCH_LIMIT: usize = 200;

/// The local branches of the repository at `path`, read now. None when the
/// folder is not a repository Git can read in time.
pub(crate) async fn branches(path: &Path) -> Option<protocol::model::BranchListing> {
    const HEADS: &str = "refs/heads/";
    let count = format!("--count={}", BRANCH_LIMIT + 1);
    let listed = output(
        path,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &count,
            "--format=%(refname)",
            HEADS,
        ],
    )
    .await?;
    let mut branches: Vec<String> = listed
        .lines()
        .filter_map(|line| line.strip_prefix(HEADS))
        .map(str::to_owned)
        .collect();
    let truncated = branches.len() > BRANCH_LIMIT;
    branches.truncate(BRANCH_LIMIT);
    let current = output(path, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .and_then(|head| head.strip_prefix(HEADS).map(str::to_owned));
    // A branch with no commits yet, or one past the limit, is still the one
    // checked out.
    if let Some(current) = &current
        && !branches.contains(current)
    {
        branches.insert(0, current.clone());
    }
    let dirty_files = output(path, &CHANGED)
        .await
        .map_or(0, |changed| changed.lines().count() as u32);
    Some(protocol::model::BranchListing {
        current,
        branches,
        dirty_files,
        truncated,
    })
}

/// Whether Git would accept `name` as a branch (`git check-ref-format
/// --branch`), so a request cannot pass an option or a revision expression.
pub(crate) fn branch_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "@"
        && name != "HEAD"
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ignore_pathspec_settings_and_replaced_objects() {
        let command = reading_git();
        let envs: Vec<_> = command.as_std().get_envs().collect();
        for key in [
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
        ] {
            assert!(envs.contains(&(key.as_ref(), None)), "{key}");
        }
        let replace = std::ffi::OsStr::new("1");
        assert!(envs.contains(&("GIT_NO_REPLACE_OBJECTS".as_ref(), Some(replace))));
    }

    #[test]
    fn branch_names_follow_gits_rules() {
        for ok in [
            "main",
            "feature/search",
            "fix-1.2",
            "Ünïcode",
            "a@b",
            "x/y/z",
        ] {
            assert!(branch_name_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "@",
            "HEAD",
            "-rf",
            "--force",
            "a..b",
            "a@{1}",
            "end.",
            "end/",
            "/start",
            "a//b",
            ".hidden",
            "a/.b",
            "x.lock",
            "a/b.lock/c",
            "sp ace",
            "tab\t",
            "a~1",
            "a^",
            "a:b",
            "a?",
            "a*",
            "a[",
            "a\\b",
            "nul\0",
        ] {
            assert!(!branch_name_ok(bad), "{bad:?}");
        }
        assert!(!branch_name_ok(&"b".repeat(256)));
    }

    #[tokio::test]
    async fn branches_list_recent_first_with_the_current_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(branches(&dir.path().join("missing")).await, None);
        let git = |args: &[&str], date: &str| {
            let output = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .current_dir(dir.path())
                .env("GIT_COMMITTER_DATE", date)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
        };
        let old = "2001-01-01T00:00:00Z";
        let new = "2002-01-01T00:00:00Z";
        git(&["init", "--quiet", "--initial-branch=main"], old);
        // A new repository has its branch checked out before any commit.
        let unborn = branches(dir.path()).await.unwrap();
        assert_eq!(unborn.current.as_deref(), Some("main"));
        assert_eq!(unborn.branches, ["main"]);
        std::fs::write(dir.path().join("file"), "a").unwrap();
        git(&["add", "file"], old);
        git(&["commit", "--quiet", "-m", "one"], old);
        git(&["branch", "aa-older"], old);
        git(&["checkout", "--quiet", "-b", "zz/newer"], old);
        git(&["commit", "--quiet", "--allow-empty", "-m", "two"], new);
        git(&["checkout", "--quiet", "main"], old);
        std::fs::write(dir.path().join("file"), "b").unwrap();
        let listing = branches(dir.path()).await.unwrap();
        assert_eq!(listing.current.as_deref(), Some("main"));
        assert_eq!(listing.branches, ["zz/newer", "aa-older", "main"]);
        assert_eq!(listing.dirty_files, 1);
        assert!(!listing.truncated);
        git(&["checkout", "--quiet", "--detach"], old);
        assert_eq!(branches(dir.path()).await.unwrap().current, None);
    }

    /// Runs `git` in `dir` as a person would, failing the test if it fails.
    fn person_git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reading_never_runs_a_program_the_repositorys_settings_name() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        person_git(&repo, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(repo.join("file"), "a\n").unwrap();
        person_git(&repo, &["add", "file"]);
        person_git(&repo, &["commit", "--quiet", "-m", "one"]);
        // A commit carrying a signature, so showing signatures runs the
        // signature checker.
        let tree = person_git(&repo, &["rev-parse", "HEAD^{tree}"]);
        let parent = person_git(&repo, &["rev-parse", "HEAD"]);
        let commit = format!(
            "tree {tree}\nparent {parent}\nauthor T <t@example.invalid> 1 +0000\n\
             committer T <t@example.invalid> 1 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n \
             -----END PGP SIGNATURE-----\n\nsigned\n"
        );
        std::fs::write(dir.path().join("commit"), commit).unwrap();
        let signed = person_git(
            &repo,
            &[
                "hash-object",
                "-t",
                "commit",
                "-w",
                dir.path().join("commit").to_str().unwrap(),
            ],
        );
        person_git(&repo, &["update-ref", "refs/heads/main", &signed]);

        // What an agent in the project could plant: a program, and settings
        // that name it.
        let ran = dir.path().join("ran");
        let program = dir.path().join("program");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho >> '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let program = program.to_str().unwrap();
        for (key, value) in [
            ("filter.planted.clean", program),
            ("filter.planted.smudge", program),
            ("core.fsmonitor", program),
            ("gpg.program", program),
            ("log.showSignature", "true"),
            ("diff.external", program),
            ("core.pager", program),
        ] {
            person_git(&repo, &["config", key, value]);
        }
        std::fs::write(repo.join(".git/info/attributes"), "* filter=planted\n").unwrap();
        std::fs::write(repo.join(".git/info/exclude"), "ignored\n").unwrap();
        std::fs::write(repo.join("ignored"), "").unwrap();
        std::fs::write(repo.join("new"), "").unwrap();
        // An index saved no later than the file, so Git compares the file's
        // content, through the filter its settings name.
        let file = std::fs::File::options()
            .write(true)
            .open(repo.join("file"))
            .unwrap();
        file.set_modified(std::time::SystemTime::now()).unwrap();
        let index = std::fs::File::options()
            .write(true)
            .open(repo.join(".git/index"))
            .unwrap();
        index
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();

        let listing = branches(&repo).await.unwrap();
        assert_eq!(listing.current.as_deref(), Some("main"));
        assert_eq!(output(&repo, &UNTRACKED).await.as_deref(), Some("new"));
        assert!(
            output(&repo, &["log", "-n", "1", "--format=%s"])
                .await
                .is_some()
        );
        assert!(output(&repo, &["diff", "HEAD~1", "HEAD"]).await.is_some());
        assert!(!ran.exists(), "Git ran a program the repository named");
    }

    #[tokio::test]
    async fn worktrees_remotes_and_newer_formats_read_as_git_reads_them() {
        let dir = tempfile::tempdir().unwrap();
        let formats = [
            "--object-format=sha1",
            "--object-format=sha256",
            "--ref-format=reftable",
        ];
        for (n, format) in formats.into_iter().enumerate() {
            let repo = dir.path().join(format!("repo{n}"));
            std::fs::create_dir(&repo).unwrap();
            person_git(&repo, &["init", "--quiet", "--initial-branch=main", format]);
            std::fs::write(repo.join("file"), "a").unwrap();
            person_git(&repo, &["add", "file"]);
            person_git(&repo, &["commit", "--quiet", "-m", "one"]);
            person_git(
                &repo,
                &["remote", "add", "origin", "https://example.invalid/r.git"],
            );
            let odd = "https://example.invalid/a \"b\" \\c\td;#e";
            person_git(&repo, &["remote", "add", "my.fork", odd]);
            assert_eq!(
                output(&repo, &["remote", "get-url", "my.fork"])
                    .await
                    .as_deref(),
                Some(odd)
            );
            let head = person_git(&repo, &["rev-parse", "HEAD"]);
            let sub = repo.join("sub");
            std::fs::create_dir(&sub).unwrap();
            assert_eq!(
                output(&sub, &["rev-parse", "HEAD"]).await,
                Some(head.clone())
            );
            assert_eq!(
                output(&repo, &["remote", "get-url", "origin"])
                    .await
                    .as_deref(),
                Some("https://example.invalid/r.git"),
            );
            let linked = repo.with_extension("linked");
            person_git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "-b",
                    "side",
                    linked.to_str().unwrap(),
                ],
            );
            std::fs::write(linked.join("file"), "b").unwrap();
            let listing = branches(&linked).await.unwrap();
            assert_eq!(listing.current.as_deref(), Some("side"), "{format:?}");
            assert_eq!(listing.branches.len(), 2, "{format:?}");
            assert_eq!(listing.dirty_files, 1, "{format:?}");
            let repository = Repository::open(&linked).await.unwrap();
            assert_eq!(
                repository.common_dir().canonicalize().unwrap(),
                repo.join(".git").canonicalize().unwrap()
            );
        }
        assert!(
            Repository::open(&dir.path().join("missing"))
                .await
                .is_none()
        );
        assert!(Repository::open(dir.path()).await.is_none());
    }
}
