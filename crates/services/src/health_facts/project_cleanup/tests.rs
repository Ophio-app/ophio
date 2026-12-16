// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::{ffi::OsStr, os::unix::fs::PermissionsExt};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("repo");
        fs::create_dir(&root).unwrap();
        Self::run(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("keep.txt"), "saved\n").unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(root.join("package.json"), "{}\n").unwrap();
        fs::write(
            root.join(".gitignore"),
            "/target/\n/node_modules/\n/hidden/\n",
        )
        .unwrap();
        fs::write(
            root.join(".gitattributes"),
            "keep.txt filter=health-check-test\n",
        )
        .unwrap();
        Self::commit(&root);
        Self { _temp: temp, root }
    }

    fn run(path: &Path, args: &[&str]) -> String {
        // Only fixture setup uses mutating Git commands and only inside its
        // throwaway repository. Do not inherit developer or runner Git config.
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@invalid.example")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@invalid.example")
            .arg("-C")
            .arg(path)
            .arg("-c")
            .arg("core.hooksPath=/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn commit(path: &Path) {
        Self::run(path, &["add", "--all"]);
        Self::run(path, &["commit", "-qm", "fixture"]);
    }

    fn wt(&self, dir: &str, branch: Option<&str>) -> PathBuf {
        let path = self.root.parent().unwrap().join(dir);
        let mut args = vec!["worktree", "add", "-q"];
        args.extend(branch.map_or_else(|| vec!["--detach"], |s| vec!["-b", s]));
        args.push(path.to_str().unwrap());
        Self::run(&self.root, &args);
        path
    }

    fn age() -> SystemTime {
        SystemTime::now() + Duration::from_secs(20 * DAY)
    }

    fn scan(&self) -> Vec<CleanupCandidate> {
        crate::health_facts::fs_safety::with_test_process_scope(None, || {
            scan(vec![self.root.clone()], Self::age())
        })
    }
}

fn at(candidates: &[CleanupCandidate], kind: CleanupKind, path: &Path) -> bool {
    candidates
        .iter()
        .any(|c| c.kind == kind && OsStr::new(&c.location) == path.as_os_str())
}

fn on_branch(candidates: &[CleanupCandidate], kind: CleanupKind, branch: &str) -> bool {
    candidates
        .iter()
        .any(|c| c.kind == kind && c.evidence.branch.as_deref() == Some(branch))
}

#[test]
fn proposes_only_saved_idle_secondary_worktrees_and_build_folders() {
    let f = Fixture::new();
    let eligible = f.wt("saved one", Some("topic/saved"));
    let target = eligible.join("target");
    let modules = eligible.join("node_modules");
    fs::create_dir_all(target.join("debug/deps")).unwrap();
    fs::create_dir_all(target.join("debug/.fingerprint")).unwrap();
    fs::write(target.join("debug/deps/libfixture.rlib"), "rebuildable").unwrap();
    fs::create_dir(&modules).unwrap();
    fs::write(modules.join(".package-lock.json"), "{}\n").unwrap();
    let detached = f.wt("detached", None);
    let dirty = f.wt("dirty", Some("topic/dirty"));
    fs::write(dirty.join("notes.txt"), "never delete me").unwrap();
    let ignored = f.wt("ignored", Some("topic/ignored"));
    fs::create_dir(ignored.join("hidden")).unwrap();
    fs::write(ignored.join("hidden/sole-copy"), "never delete me either").unwrap();
    let unmerged = f.wt("unmerged", Some("topic/unmerged"));
    fs::write(unmerged.join("new.txt"), "not integrated").unwrap();
    Fixture::commit(&unmerged);
    let locked = f.wt("locked", Some("topic/locked"));
    Fixture::run(&f.root, &["worktree", "lock", locked.to_str().unwrap()]);
    Fixture::run(&f.root, &["branch", "topic/merged-unused"]);

    let found = f.scan();
    assert!(at(&found, CleanupKind::GitWorktree, &eligible));
    assert!(at(&found, CleanupKind::BuildFolder, &target));
    assert!(at(&found, CleanupKind::BuildFolder, &modules));
    let evidence = &found
        .iter()
        .find(|c| c.kind == CleanupKind::GitWorktree)
        .unwrap()
        .evidence;
    assert_eq!(evidence.saved_ref.as_deref(), Some("refs/heads/main"));
    assert_eq!(evidence.clean, Some(true));
    assert_eq!(evidence.cargo_locks_clear, Some(true));
    assert_eq!(evidence.processes_clear, Some(true));
    for path in [&f.root, &detached, &dirty, &ignored, &unmerged, &locked] {
        assert!(!at(&found, CleanupKind::GitWorktree, path), "{path:?}");
    }
    assert!(at(&found, CleanupKind::UncommittedWork, &dirty));
    assert!(on_branch(
        &found,
        CleanupKind::UnpushedWork,
        "topic/unmerged"
    ));
    assert!(on_branch(
        &found,
        CleanupKind::MergedLocalBranch,
        "topic/merged-unused"
    ));
    assert!(!on_branch(
        &found,
        CleanupKind::MergedLocalBranch,
        "topic/saved"
    ));
    assert!(
        found
            .iter()
            .filter(|c| c.kind == CleanupKind::MergedLocalBranch
                || c.kind == CleanupKind::UncommittedWork
                || c.kind == CleanupKind::UnpushedWork)
            .all(|c| c.class == CleanupClass::WarnOnly)
    );
    assert!(eligible.exists() && target.exists() && modules.exists());
    assert!(
        Fixture::run(&f.root, &["branch", "--list", "topic/merged-unused"])
            .contains("topic/merged-unused")
    );

    let fresh = scan(vec![f.root.clone()], SystemTime::now());
    assert!(!at(&fresh, CleanupKind::GitWorktree, &eligible));
    assert!(!at(&fresh, CleanupKind::UncommittedWork, &dirty));
    assert!(!on_branch(
        &fresh,
        CleanupKind::UnpushedWork,
        "topic/unmerged"
    ));
}

#[test]
fn neither_a_configured_checkout_nor_a_published_unmerged_topic_is_eligible() {
    let f = Fixture::new();
    let registered = f.wt("second registered root", Some("topic/registered"));
    let published = f.wt("published", Some("topic/published"));
    fs::write(published.join("new.txt"), "not integrated\n").unwrap();
    Fixture::commit(&published);
    let oid = Fixture::run(&published, &["rev-parse", "HEAD"]);
    Fixture::run(
        &f.root,
        &["update-ref", "refs/remotes/example/other-name", oid.trim()],
    );
    let found = scan(vec![f.root.clone(), registered.clone()], Fixture::age());
    assert!(!at(&found, CleanupKind::GitWorktree, &registered));
    assert!(!at(&found, CleanupKind::GitWorktree, &published));
    assert!(!on_branch(
        &found,
        CleanupKind::UnpushedWork,
        "topic/published"
    ));
}

#[test]
fn reads_neither_git_filters_nor_fsmonitor_and_never_refreshes_the_index() {
    let f = Fixture::new();
    let wt = f.wt("potential filter", Some("topic/hidden-edit"));
    Fixture::run(&wt, &["update-index", "--assume-unchanged", "keep.txt"]);
    fs::write(wt.join("keep.txt"), "unsaved edit\n").unwrap();
    let dir = Fixture::run(&wt, &["rev-parse", "--absolute-git-dir"]);
    let index = Path::new(dir.trim()).join("index");
    let bytes = fs::read(&index).unwrap();
    let time = fs::metadata(&index).unwrap().modified().unwrap();
    let marker = f.root.parent().unwrap().join("git-ran-program");
    let executable = f.root.parent().unwrap().join("unexpected-program");
    fs::write(
        &executable,
        format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    for key in [
        "filter.health-check-test.clean",
        "filter.health-check-test.process",
        "core.fsmonitor",
    ] {
        Fixture::run(&f.root, &["config", key, executable.to_str().unwrap()]);
    }

    let found = f.scan();
    assert!(!at(&found, CleanupKind::GitWorktree, &wt));
    assert!(at(&found, CleanupKind::UncommittedWork, &wt));
    assert!(!marker.exists());
    assert_eq!(fs::read(&index).unwrap(), bytes);
    assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), time);
}

#[test]
fn an_in_progress_git_operation_and_a_partial_clone_fail_closed() {
    let f = Fixture::new();
    let wt = f.wt("merging", Some("topic/merging"));
    let dir = Fixture::run(&wt, &["rev-parse", "--absolute-git-dir"]);
    fs::write(Path::new(dir.trim()).join("MERGE_HEAD"), "ongoing\n").unwrap();
    assert!(!at(&f.scan(), CleanupKind::GitWorktree, &wt));
    Fixture::run(&f.root, &["config", "remote.example.promisor", "true"]);
    assert!(f.scan().is_empty());
}

#[test]
fn an_embedded_repo_in_ignored_build_output_protects_the_checkout() {
    let f = Fixture::new();
    let wt = f.wt("embedded checkout", Some("topic/embedded"));
    let build = wt.join("target");
    let nested = build.join("separate-repo");
    fs::create_dir_all(&nested).unwrap();
    Fixture::run(&nested, &["init", "-q", "-b", "main"]);
    fs::write(nested.join("sole-copy.txt"), "unsaved work").unwrap();
    let found = f.scan();
    assert!(!at(&found, CleanupKind::GitWorktree, &wt));
    assert!(!at(&found, CleanupKind::BuildFolder, &build));
}

#[test]
fn a_detached_commit_warns_only_when_no_ref_preserves_it() {
    let f = Fixture::new();
    let wt = f.wt("detached orphan", None);
    fs::write(wt.join("orphan.txt"), "work saved only in this checkout").unwrap();
    Fixture::commit(&wt);
    let found = f.scan();
    assert!(at(&found, CleanupKind::UnpushedWork, &wt));
    assert!(!at(&found, CleanupKind::GitWorktree, &wt));
    Fixture::run(&wt, &["tag", "local-save"]);
    assert!(!at(&f.scan(), CleanupKind::UnpushedWork, &wt));
}

#[test]
fn only_registered_project_roots_are_discovered() {
    let f = Fixture::new();
    let wt = f.wt("registered through git", Some("topic/saved"));
    fs::create_dir(f.root.join("subdir")).unwrap();
    assert!(scan(vec![f.root.join("subdir")], Fixture::age()).is_empty());
    assert!(scan(vec![f.root.parent().unwrap().to_owned()], Fixture::age()).is_empty());
    assert!(at(&f.scan(), CleanupKind::GitWorktree, &wt));
}

/// What `git worktree list --porcelain -z` says about the fixture's checkouts.
fn git_lists(root: &Path) -> Vec<Worktree> {
    let text = Fixture::run(root, &["worktree", "list", "--porcelain", "-z"]);
    let mut result = Vec::new();
    for record in text.strip_suffix("\0\0").unwrap().split("\0\0") {
        let mut fields = record.split('\0');
        let mut wt = Worktree {
            path: PathBuf::from(fields.next().unwrap().strip_prefix("worktree ").unwrap()),
            ..Worktree::default()
        };
        for field in fields {
            let (key, value) = field.split_once(' ').unwrap_or((field, ""));
            match key {
                "HEAD" => wt.oid = Some(value.to_owned()),
                "branch" => wt.branch = Some(value.to_owned()),
                "detached" => wt.detached = true,
                "locked" | "prunable" => wt.inactive = true,
                _ => panic!("unexpected {field}"),
            }
        }
        result.push(wt);
    }
    result
}

#[test]
fn checkouts_are_listed_as_git_lists_them() {
    let f = Fixture::new();
    f.wt("on a branch", Some("topic/branch"));
    f.wt("detached", None);
    let locked = f.wt("locked", Some("topic/locked"));
    Fixture::run(&f.root, &["worktree", "lock", locked.to_str().unwrap()]);
    let gone = f.wt("gone", Some("topic/gone"));
    fs::remove_dir_all(&gone).unwrap();
    let mut listed = git_lists(&f.root);
    listed[1..].sort_by(|a, b| a.path.cmp(&b.path));
    let mut read = keeping_repositories(|| checkouts(&f.root)).unwrap();
    read[1..].sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(read, listed);
    assert_eq!(read.len(), 5);
    assert_eq!(read.iter().filter(|wt| wt.inactive).count(), 2);

    // A checkout recorded under a name Ophio won't read leaves the whole
    // repository alone.
    let id = fs::read_dir(f.root.join(".git/worktrees"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(id.join("gitdir"), "/a\nb/.git\n").unwrap();
    assert!(keeping_repositories(|| checkouts(&f.root)).is_none());
}

#[test]
fn never_reads_a_settings_file_the_repository_includes() {
    let f = Fixture::new();
    let wt = f.wt("saved", Some("topic/saved"));
    // Any reader of the included file opens this pipe, which lets the
    // writer below go on.
    let pipe = f.root.parent().unwrap().join("included");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &pipe,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let settings = fs::read(f.root.join(".git/config")).unwrap();
    Fixture::run(&f.root, &["config", "include.path", pipe.to_str().unwrap()]);
    let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (pipe, released) = (pipe.clone(), released.clone());
        thread::spawn(move || {
            let opened = fs::OpenOptions::new().write(true).open(&pipe);
            opened.is_ok() && !released.load(std::sync::atomic::Ordering::SeqCst)
        })
    };
    let found = f.scan();
    released.store(true, std::sync::atomic::Ordering::SeqCst);
    // Let the writer go if nothing read the pipe.
    let _reader = open(&pipe, OFlags::RDONLY | OFlags::NONBLOCK, Mode::empty()).unwrap();
    assert!(!writer.join().unwrap(), "the scan read the included file");
    // Ophio can't tell what the included file says, so it leaves the
    // repository alone, and reads it again once nothing is included.
    assert!(found.is_empty());
    fs::write(f.root.join(".git/config"), settings).unwrap();
    assert!(at(&f.scan(), CleanupKind::GitWorktree, &wt));
}

#[test]
#[ignore = "read-only scan of explicitly supplied registered roots; prints counts, never paths"]
fn live_counts_only() {
    let roots: Vec<_> = std::env::var_os("OPHIO_HEALTH_TEST_REGISTERED_ROOTS")
        .into_iter()
        .flat_map(|roots| std::env::split_paths(&roots).collect::<Vec<_>>())
        .collect();
    assert!(
        !roots.is_empty(),
        "Supply OPHIO_HEALTH_TEST_REGISTERED_ROOTS with registered project roots only"
    );
    let count = roots.len();
    let candidates = scan(roots, SystemTime::now());
    let approvals = candidates
        .iter()
        .filter(|c| c.class == CleanupClass::ProjectApproval)
        .count();
    println!(
        "{count} supplied roots, {approvals} project proposals, {} warnings",
        candidates.len() - approvals
    );
    let mut counts = BTreeMap::new();
    for candidate in candidates {
        *counts.entry(candidate.kind).or_insert(0usize) += 1;
    }
    println!("Project cleanup counts by kind: {counts:?}");
}
