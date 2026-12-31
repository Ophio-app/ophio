// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::path::Path;

async fn add(f: &Fixture, folder: &std::path::Path) -> CommandReceipt {
    f.hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::AddProject {
                host_path: folder.to_string_lossy().into_owned(),
                name: None,
            }),
        )
        .await
}

fn create(name: &str) -> CommandEnvelope {
    CommandEnvelope::new(Command::CreateProject { name: name.into() })
}

async fn creation(f: &Fixture, name: &str) -> Result<CommandResult, ProtocolError> {
    let receipt = f.hub.submit(&Caller::local_owner(), create(name)).await;
    if let Some(error) = receipt.error {
        return Err(error);
    }
    settle(&f.hub, receipt.command_id).await;
    let work = f
        .hub
        .read(|r| r.command(receipt.command_id))
        .unwrap()
        .unwrap();
    if let Some(error) = work.error {
        return Err(error);
    }
    assert_eq!(work.stage, CommandStage::Observed);
    Ok(work.result.unwrap())
}

#[tokio::test]
async fn create_project_makes_an_empty_ordinary_project_once_for_a_managing_phone() {
    let home = tempfile::tempdir().unwrap();
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    assert!(
        f.hub
            .capabilities()
            .await
            .features
            .iter()
            .any(|s| s == "create_project")
    );
    let phone = f.device().await;
    let command = create("First draft 2.0");
    let receipt = f.hub.submit(&phone, command.clone()).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    assert!(receipt.result.is_none());
    let duplicate = f.hub.submit(&phone, command.clone()).await;
    assert_eq!(duplicate.status, ReceiptStatus::Duplicate);
    settle(&f.hub, command.command_id).await;
    let status = f
        .hub
        .query(
            &phone,
            Query::CommandStatus {
                command_id: command.command_id,
            },
        )
        .await
        .unwrap();
    let QueryData::CommandStatus {
        stage: Some(CommandStage::Observed),
        result: Some(result),
        error: None,
        ..
    } = status
    else {
        panic!("{status:?}")
    };
    let CommandResult::ProjectAdded { project_id } = *result else {
        panic!("{result:?}")
    };
    let folder = home.path().join("Projects/First draft 2.0");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    let project: Project = f.hub.read(|r| r.require("project", project_id)).unwrap();
    assert_eq!(project.name, "First draft 2.0");
    assert_eq!(
        Path::new(&project.host_path),
        ports::library::canonical(&folder).unwrap()
    );
    assert!(!project.home && !project.one_off && project.vcs.is_none());
    let queue: QueueView = f.hub.read(|r| r.require("queue", project_id)).unwrap();
    // Ready to run: nobody has paused it, so nothing says it is paused.
    assert!(!queue.paused && queue.pause_reason.is_none());
    assert!(queue.items.is_empty() && queue.writer.is_none());
    assert!(f.hub.read(|r| r.list::<Task>("task")).unwrap().is_empty());
    assert_eq!(
        f.hub.read(|r| r.list::<Project>("project")).unwrap().len(),
        2
    );
    let mut changed = command.clone();
    changed.body = create("Other").body;
    assert_eq!(
        f.hub.submit(&phone, changed).await.error.unwrap().code,
        ErrorCode::Conflict
    );
    assert!(!home.path().join("Projects/Other").exists());
    // A stale registration must not cause a deleted project to be recreated.
    std::fs::remove_dir(&folder).unwrap();
    assert_eq!(
        f.hub.submit(&phone, command).await.status,
        ReceiptStatus::Duplicate
    );
    assert_eq!(
        creation(&f, &project.name).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert!(!folder.exists());
    f.close().await;
}

#[tokio::test]
async fn create_project_requires_a_person_manage_permission_and_durable_admission() {
    let home = tempfile::tempdir().unwrap();
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    let owner = Caller::local_owner();
    let mut restricted = owner.clone();
    restricted.grants.admin = false;
    let denied = f.hub.submit(&restricted, create("Denied")).await;
    assert_eq!(denied.error.unwrap().code, ErrorCode::PermissionDenied);
    let internal = f.hub.admit(&owner, create("Automatic")).await;
    assert_eq!(internal.error.unwrap().code, ErrorCode::PermissionDenied);
    let mut expired = create("Too late");
    expired.expires_in_ms = Some(0);
    assert_eq!(
        f.hub.submit(&owner, expired).await.error.unwrap().code,
        ErrorCode::Expired
    );
    let command = create("Not admitted");
    let id = command.command_id;
    *f.hub.inner.fail_write_if.lock().unwrap() =
        Some(Box::new(move |r| r.command(id).unwrap().is_some()));
    assert!(f.hub.submit(&owner, command).await.error.is_some());
    assert!(!home.path().join("Projects").exists());
    f.close().await;
}

#[tokio::test]
async fn create_project_rechecks_manage_after_admission_before_making_projects() {
    let home = tempfile::tempdir().unwrap();
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    let phone = f.device().await;
    let Principal::Device { device_id } = phone.principal else {
        panic!("expected a phone")
    };
    let receipt = f.hub.submit(&phone, create("Revoked")).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    // On this current-thread runtime dispatch cannot begin until we yield.
    f.hub
        .write(|tx| {
            let mut device: crate::identity::Device = tx.read().require("device", device_id)?;
            device.record.grants.admin = false;
            tx.put("device", device_id, &device)
        })
        .unwrap();
    settle(&f.hub, receipt.command_id).await;
    let work = f
        .hub
        .read(|r| r.command(receipt.command_id))
        .unwrap()
        .unwrap();
    assert_eq!(work.error.unwrap().code, ErrorCode::PermissionDenied);
    assert!(!home.path().join("Projects").exists());
    f.close().await;
}

#[tokio::test]
async fn create_project_rejects_nonportable_names_before_making_projects() {
    let home = tempfile::tempdir().unwrap();
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    for name in [
        "",
        " ",
        " leading",
        "trailing ",
        ".",
        "..",
        ".git",
        "../elsewhere",
        "a/b",
        r"a\b",
        r"C:\work",
        "app:stream",
        "a?",
        "a.",
        "a\0b",
        "a\nb",
        "a\u{202e}b",
        "NUL",
        "com1.test",
        "LPT² .txt",
        &"é".repeat(101),
    ] {
        let denied = f.hub.submit(&Caller::local_owner(), create(name)).await;
        assert_eq!(
            denied.status,
            ReceiptStatus::Rejected,
            "{name:?}: {denied:?}"
        );
        assert_eq!(denied.error.unwrap().code, ErrorCode::InvalidRequest);
    }
    assert!(!home.path().join("Projects").exists());
    f.close().await;
}

#[tokio::test]
async fn create_project_never_adopts_existing_entries_or_follows_links() {
    let home = tempfile::tempdir().unwrap();
    let projects = home.path().join("Projects");
    let outside = home.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(projects.join("Empty")).unwrap();
    std::fs::write(projects.join("File"), "keep").unwrap();
    link_folder(&outside, &projects.join("Alias"));
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    for name in ["Empty", "File", "Alias"] {
        assert_eq!(
            creation(&f, name).await.unwrap_err().code,
            ErrorCode::Conflict,
            "{name}"
        );
    }
    assert_eq!(std::fs::read(projects.join("File")).unwrap(), b"keep");
    remove_link(&projects.join("Alias"));
    std::fs::rename(&projects, home.path().join("Moved")).unwrap();
    link_folder(&outside, &projects);
    assert_eq!(
        creation(&f, "New").await.unwrap_err().code,
        ErrorCode::PathNotAllowed
    );
    assert!(!outside.join("New").exists());
    remove_link(&projects);
    assert!(
        f.hub
            .read(|r| r.list::<Project>("project"))
            .unwrap()
            .iter()
            .all(|p| p.home)
    );
    f.close().await;
}

/// Most Macs and Windows computers open `projects` as `Projects`; elsewhere
/// they are two folders, and the new one goes in its own.
#[tokio::test]
async fn create_project_uses_a_projects_folder_named_in_small_letters() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("projects")).unwrap();
    let same = home.path().join("Projects").exists();
    assert!(same || !cfg!(windows));
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    creation(&f, "New").await.unwrap();
    let name = if same { "projects" } else { "Projects" };
    assert!(home.path().join(name).join("New").is_dir());
    let folders: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(folders.len(), if same { 1 } else { 2 }, "{folders:?}");
    let projects = f.hub.read(|r| r.list::<Project>("project")).unwrap();
    let new = projects.iter().find(|p| !p.home).unwrap();
    assert!(
        Path::new(&new.host_path).ends_with(Path::new(name).join("New")),
        "{}",
        new.host_path
    );
    assert_eq!(
        creation(&f, "New").await.unwrap_err().code,
        ErrorCode::Conflict
    );
    f.close().await;
}

#[tokio::test]
async fn create_project_refuses_private_locations_and_rolls_back_a_failed_registration() {
    let home = tempfile::tempdir().unwrap();
    let projects = home.path().join("Projects");
    std::fs::create_dir(&projects).unwrap();
    let private = Fixture::with(|b| b.home_dir(home.path()).private_dir(&projects)).await;
    assert_eq!(
        creation(&private, "New").await.unwrap_err().code,
        ErrorCode::PathNotAllowed
    );
    assert!(!projects.join("New").exists());
    private.close().await;
    let f = Fixture::with(|b| b.home_dir(home.path())).await;
    *f.hub.inner.fail_write_if.lock().unwrap() = Some(Box::new(|r| {
        r.list::<Project>("project")
            .unwrap()
            .iter()
            .any(|p| !p.home)
    }));
    assert!(creation(&f, "New").await.is_err());
    assert!(!projects.join("New").exists());
    assert!(creation(&f, "New").await.is_ok());
    f.close().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cleanup_claim_refuses_overlapping_project_roots_and_aliases() {
    let f = Fixture::new().await;
    let folders = tempfile::tempdir().unwrap();
    let base = folders.path().canonicalize().unwrap();
    let ancestor = base.join("work");
    let claimed = ancestor.join("cache");
    let child = claimed.join("child");
    let sibling = ancestor.join("cache-other");
    let alias = base.join("alias");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    std::os::unix::fs::symlink(&claimed, &alias).unwrap();
    f.hub
        .write(|tx| crate::health_facts::actions::test_claim_location(tx, &claimed))
        .unwrap();

    for path in [&ancestor, &claimed, &child, &alias] {
        let receipt = add(&f, path).await;
        assert_eq!(
            receipt.status,
            ReceiptStatus::Rejected,
            "{path:?}: {receipt:?}"
        );
        assert_eq!(
            receipt.error.unwrap().code,
            ErrorCode::TemporarilyUnavailable
        );
    }
    let receipt = add(&f, &sibling).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    f.close().await;
}

#[tokio::test]
async fn a_project_is_not_the_disk_the_home_folder_or_ophios_own() {
    let outer = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/service-tests")
        .join(uuid::Uuid::now_v7().to_string());
    let (home, settings) = (outer.join("users/sam"), outer.join("settings"));
    std::fs::create_dir_all(home.join("site")).unwrap();
    std::fs::create_dir_all(settings.join("keys")).unwrap();
    let f = Fixture::with(|b| b.home_dir(&home).private_dir(&settings)).await;
    std::fs::create_dir_all(f.path.join("artifacts")).unwrap();
    let disk = if cfg!(windows) { "C:\\" } else { "/" };
    let refusals = [
        (
            PathBuf::from(disk),
            "That’s the top of the computer’s disk. Choose the project’s own folder.",
        ),
        (
            home.clone(),
            "That’s the home folder. Choose the project’s own folder inside it.",
        ),
        // Above the home folder, where Ophio keeps none of its own files.
        (
            outer.join("users"),
            "That folder holds the home folder. Choose the project’s own folder.",
        ),
    ];
    let own = "Øphio keeps its own files in that folder. Choose the project’s own folder.";
    let folders = [
        f.path.clone(),
        f.path.join("artifacts"),
        f.path.parent().unwrap().to_owned(),
        settings.clone(),
        settings.join("keys"),
    ];
    for (folder, message) in refusals
        .into_iter()
        .chain(folders.into_iter().map(|folder| (folder, own)))
    {
        let receipt = add(&f, &folder).await;
        let error = receipt.error.expect("refused");
        assert_eq!(error.code, ErrorCode::PathNotAllowed, "{folder:?}");
        assert_eq!(error.message, message, "{folder:?}");
    }
    let receipt = add(&f, &home.join("site")).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    f.close().await;
    std::fs::remove_dir_all(outer).unwrap();
}

/// Registration, and each run's record of the repository, read it without
/// running the filesystem monitor or the content filter its settings name.
#[cfg(unix)]
#[tokio::test]
async fn registration_reads_git_without_the_repositorys_programs() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await;
    let folder = f.project_dir();
    std::fs::create_dir_all(&folder).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .current_dir(&folder)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(folder.join("readme.md"), "hello").unwrap();
    git(&["add", "readme.md"]);
    git(&["commit", "-q", "-m", "first"]);
    let ran = f.path.with_extension("monitor-ran");
    let monitor = f.path.with_extension("monitor");
    std::fs::write(
        &monitor,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(&monitor, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&["config", "core.fsmonitor", &monitor.to_string_lossy()]);
    let filtered = f.path.with_extension("filter-ran");
    git(&[
        "config",
        "filter.planted.clean",
        &format!("touch '{}'; cat", filtered.display()),
    ]);
    std::fs::write(folder.join(".git/info/attributes"), "* filter=planted\n").unwrap();
    std::fs::write(folder.join("readme.md"), "hello again").unwrap();
    std::fs::write(folder.join("notes.md"), "new").unwrap();

    let project_id = f.project().await;
    let project: Project = f.hub.read(|r| r.require("project", project_id)).unwrap();
    let vcs = project.vcs.unwrap();
    assert!(vcs.head.is_some());
    assert_eq!(vcs.dirty_files, 1);
    let revision = crate::results::repository_revision(
        &folder.to_string_lossy(),
        protocol::time::Timestamp(0),
    )
    .await
    .unwrap();
    assert_eq!(revision.dirty, Some(true));
    assert!(!ran.exists(), "the repository's filesystem monitor ran");
    assert!(!filtered.exists(), "the repository's content filter ran");
    f.close().await;
    std::fs::remove_file(monitor).unwrap();
}

/// A hard link in the project can name a file anywhere on the computer.
#[cfg(unix)]
#[tokio::test]
async fn a_hard_link_in_a_project_is_not_downloaded() {
    let f = Fixture::new().await;
    let project_id = f.project().await;
    let secret = f.path.with_extension("secret");
    std::fs::write(&secret, "private").unwrap();
    std::fs::hard_link(&secret, f.project_dir().join("notes.txt")).unwrap();
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::CreateDownload {
                shown_in_task: None,
                source: DownloadSource::ProjectFile {
                    project_id,
                    path: "notes.txt".into(),
                },
            }),
        )
        .await;
    let error = receipt.error.expect("refused");
    assert_eq!(error.code, ErrorCode::PathNotAllowed);
    assert!(error.message.contains("hard-linked"), "{}", error.message);
    f.close().await;
    std::fs::remove_file(secret).unwrap();
}

/// A project folder replaced by a link leads somewhere else, so nothing is
/// downloaded from it or sent to it.
#[cfg(unix)]
#[tokio::test]
async fn a_project_folder_replaced_by_a_link_is_not_opened() {
    let f = Fixture::new().await;
    let project_id = f.project().await;
    let private = f.path.with_extension("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::write(private.join("notes.txt"), "private").unwrap();
    let moved = f.project_dir().with_extension("moved");
    std::fs::rename(f.project_dir(), &moved).unwrap();
    std::os::unix::fs::symlink(&private, f.project_dir()).unwrap();
    let owner = Caller::local_owner();
    let download = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::CreateDownload {
                shown_in_task: None,
                source: DownloadSource::ProjectFile {
                    project_id,
                    path: "notes.txt".into(),
                },
            }),
        )
        .await;
    assert_eq!(
        download.error.expect("refused").code,
        ErrorCode::PathNotAllowed
    );
    let upload = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::CreateUpload {
                evidence: None,
                name: "draft.txt".into(),
                size: 1,
                sha256: hash(b"x"),
                destination: TransferDestination::ProjectDir {
                    project_id,
                    dir: String::new(),
                },
            }),
        )
        .await;
    assert_eq!(upload.error.expect("refused").code, ErrorCode::NotFound);
    std::fs::remove_file(f.project_dir()).unwrap();
    std::fs::rename(&moved, f.project_dir()).unwrap();
    std::fs::remove_dir_all(private).unwrap();
    f.close().await;
}

/// The folder at a project's path is the one it was added as only while no
/// part of that path has been swapped for a link.
#[test]
fn a_project_folder_opens_only_where_it_was_added() {
    let base = tempfile::tempdir().unwrap();
    let base = ports::library::plain(base.path().canonicalize().unwrap());
    let project = base.join("work").join("app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(base.join("elsewhere").join("app")).unwrap();
    let open = |path: &Path| crate::project_folders::open_project_root(path).map(|_| ());
    open(&project).unwrap();
    // An ancestor moved away, and a link to another folder in its place.
    std::fs::rename(base.join("work"), base.join("moved")).unwrap();
    link_folder(&base.join("elsewhere"), &base.join("work"));
    assert_eq!(
        open(&project).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    // The folder itself replaced by a link to the folder it was.
    remove_link(&base.join("work"));
    std::fs::create_dir(base.join("work")).unwrap();
    link_folder(&base.join("moved").join("app"), &project);
    assert_eq!(
        open(&project).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    remove_link(&project);
    std::fs::rename(base.join("moved").join("app"), &project).unwrap();
    open(&project).unwrap();
}
/// Ophio's own folder may be under a link, as macOS's `/var` is. A chat's
/// scratch folder in it may not itself be one.
#[test]
fn a_scratch_folder_opens_only_as_the_folder_itself() {
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("real").join("0a1b")).unwrap();
    std::fs::create_dir(base.path().join("private")).unwrap();
    link_folder(&base.path().join("real"), &base.path().join("data"));
    let scratch = base.path().join("data").join("0a1b");
    let open = || crate::project_folders::open_scratch_root(&scratch).map(|_| ());
    open().unwrap();
    std::fs::remove_dir(&scratch).unwrap();
    assert!(open().is_err());
    link_folder(&base.path().join("private"), &scratch);
    assert_eq!(open().unwrap_err().kind(), std::io::ErrorKind::NotFound);
}
#[cfg(unix)]
fn link_folder(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}
/// A junction, which needs no privilege to make, unlike a symbolic link.
#[cfg(windows)]
fn link_folder(target: &Path, link: &Path) {
    let made = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}
#[cfg(unix)]
fn remove_link(link: &Path) {
    std::fs::remove_file(link).unwrap();
}
#[cfg(windows)]
fn remove_link(link: &Path) {
    std::fs::remove_dir(link).unwrap();
}

/// Bytes sent to a folder that can't take them would only be refused, for
/// good, once every one had arrived.
#[tokio::test]
async fn an_upload_names_a_project_folder_it_cannot_use_when_declared() {
    let f = Fixture::new().await;
    let project_id = f.project().await;
    std::fs::write(f.project_dir().join("notes.txt"), "x").unwrap();
    let owner = Caller::local_owner();
    let destination = |dir: &str| TransferDestination::ProjectDir {
        project_id,
        dir: dir.into(),
    };
    let declare = |dir: &str| {
        CommandEnvelope::new(Command::CreateUpload {
            evidence: None,
            name: "draft.txt".into(),
            size: 1,
            sha256: hash(b"x"),
            destination: destination(dir),
        })
    };
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut refusals = vec![
        (
            "drafts",
            ErrorCode::NotFound,
            "There’s no folder “drafts” in Test. Create it on the computer or choose another folder, then send the file again.",
        ),
        (
            "notes.txt",
            ErrorCode::PathNotAllowed,
            "“notes.txt” in Test isn’t a folder files can be sent to. Choose another folder, then send the file again.",
        ),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sealed = f.project_dir().join("sealed");
        std::fs::create_dir(&sealed).unwrap();
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o555)).unwrap();
        // An account that writes there anyway can't show the refusal.
        if std::fs::write(sealed.join("probe"), "").is_err() {
            refusals.push((
                "sealed",
                ErrorCode::PermissionDenied,
                "This computer can’t add files to “sealed” in Test. Choose another folder, or allow changes to it on the computer, then send the file again.",
            ));
        }
    }
    for (dir, code, message) in refusals {
        let receipt = f.hub.submit(&owner, declare(dir)).await;
        let error = receipt.error.expect("refused");
        assert_eq!((error.code, error.message.as_str()), (code, message));
        let error = f
            .hub
            .check_upload_destination(&owner, "draft.txt", &destination(dir))
            .await
            .unwrap_err();
        assert_eq!(error.message, message);
    }
    let declared: Vec<TransferRecord> = f.hub.read(|r| r.list("transfer")).unwrap();
    assert!(declared.is_empty());
    std::fs::create_dir(f.project_dir().join("drafts")).unwrap();
    let receipt = f.hub.submit(&owner, declare("drafts")).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let project: Project = f.hub.read(|r| r.require("project", project_id)).unwrap();
    let moved = f.project_dir().with_extension("moved");
    std::fs::rename(f.project_dir(), &moved).unwrap();
    let error = f
        .hub
        .submit(&owner, declare(""))
        .await
        .error
        .expect("refused");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.message,
        format!(
            "The project folder {} can’t be found. Reconnect its drive or move it back, then send the file again.",
            project.host_path
        )
    );
    std::fs::rename(moved, f.project_dir()).unwrap();
    f.close().await;
}

/// A phone allowed to send files never places one where Git, an agent or
/// an editor would find commands to run: in a repository's own folder, by
/// a name such tools read their hooks and settings from, or through a link
/// into one.
#[tokio::test]
async fn an_upload_never_lands_where_git_or_an_agent_runs_commands() {
    let f = Fixture::new().await;
    let project_id = f.project().await;
    let folder = f.project_dir();
    for dir in [".git/hooks", ".GIT/info", "docs", "remote.git/hooks"] {
        std::fs::create_dir_all(folder.join(dir)).unwrap();
    }
    for dir in ["remote.git/objects", "remote.git/refs"] {
        std::fs::create_dir_all(folder.join(dir)).unwrap();
    }
    std::fs::write(folder.join("remote.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    // A repository whose hooks are in an ordinary folder, and a folder with
    // one of a repository folder's marks already.
    std::fs::write(
        folder.join(".git/config"),
        "[core]\n\thooksPath = scripts/git-hooks\n",
    )
    .unwrap();
    for dir in ["scripts/git-hooks", "half"] {
        std::fs::create_dir_all(folder.join(dir)).unwrap();
    }
    std::fs::write(folder.join("half/HEAD"), "ref: refs/heads/main\n").unwrap();
    let owner = Caller::local_owner();
    let declare = |dir: &str, name: &str| {
        CommandEnvelope::new(Command::CreateUpload {
            evidence: None,
            name: name.into(),
            size: 1,
            sha256: hash(b"x"),
            destination: TransferDestination::ProjectDir {
                project_id,
                dir: dir.into(),
            },
        })
    };
    let refused = [
        (".git/hooks", "pre-commit"),
        (".GIT/info", "attributes"),
        ("", ".envrc"),
        ("", ".mcp.json"),
        ("docs", ".gitconfig"),
        ("remote.git/hooks", "post-receive"),
        ("remote.git", "config"),
        ("scripts/git-hooks", "pre-commit"),
        ("half", "commondir"),
    ];
    // A link into one is refused as a folder files can't be sent to.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(folder.join(".git/hooks"), folder.join("hooks-link")).unwrap();
        let error = f
            .hub
            .submit(&owner, declare("hooks-link", "pre-commit"))
            .await
            .error;
        assert_eq!(error.map(|e| e.code), Some(ErrorCode::PathNotAllowed));
    }
    for (dir, name) in refused {
        let error = f
            .hub
            .submit(&owner, declare(dir, name))
            .await
            .error
            .unwrap_or_else(|| panic!("{dir}/{name} must be refused"));
        assert_eq!(error.code, ErrorCode::PathNotAllowed, "{dir}/{name}");
        assert!(
            error.message.contains("commands"),
            "{dir}/{name}: {}",
            error.message
        );
    }
    let inbox = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::CreateUpload {
                evidence: None,
                name: ".envrc".into(),
                size: 1,
                sha256: hash(b"x"),
                destination: TransferDestination::Inbox,
            }),
        )
        .await;
    assert_eq!(
        inbox.error.map(|e| e.code),
        Some(ErrorCode::PathNotAllowed),
        "an .envrc in the inbox runs on entering it"
    );
    let declared: Vec<TransferRecord> = f.hub.read(|r| r.list("transfer")).unwrap();
    assert!(declared.is_empty(), "{declared:?}");
    for (dir, name) in [
        ("", "notes.txt"),
        ("docs", ".gitignore"),
        ("docs", "git.rs"),
        ("scripts", "build.sh"),
        ("half", "config"),
    ] {
        let receipt = f.hub.submit(&owner, declare(dir, name)).await;
        assert_eq!(
            receipt.status,
            ReceiptStatus::Accepted,
            "{dir}/{name}: {receipt:?}"
        );
    }
    f.close().await;
}

fn homes(f: &Fixture) -> Vec<Project> {
    let projects: Vec<Project> = f.hub.read(|r| r.list("project")).unwrap();
    projects.into_iter().filter(|p| p.home).collect()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cleanup_claim_refuses_to_repoint_home_without_changing_the_saved_folder() {
    let folders = tempfile::tempdir().unwrap();
    let base = folders.path().canonicalize().unwrap();
    let home = base.join("home");
    let destination = base.join("new-home");
    let claimed = destination.join("old-cache");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir_all(&claimed).unwrap();
    let f = Fixture::with(|b| b.home_dir(&home)).await;
    let existing = homes(&f);
    let now = f.hub.inner.clock.now();
    f.hub
        .write(|tx| crate::health_facts::actions::test_claim_location(tx, &claimed))
        .unwrap();

    let error = f
        .hub
        .write(|tx| crate::commands::settle_home(tx, Some(&destination), now))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::TemporarilyUnavailable);
    assert_eq!(homes(&f), existing);
    f.close().await;
}

/// Every computer has its home folder as Home, which stays, follows the
/// home folder and sends none of its files to or from the phone.
#[tokio::test]
async fn home_is_always_there_and_keeps_its_files() {
    let outer = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/service-tests")
        .join(uuid::Uuid::now_v7().to_string());
    std::fs::create_dir_all(outer.join("sam")).unwrap();
    std::fs::create_dir_all(outer.join("sam-moved")).unwrap();
    std::fs::write(outer.join("sam/notes.txt"), "private").unwrap();
    let outer = outer.canonicalize().unwrap();
    let (home, moved) = (outer.join("sam"), outer.join("sam-moved"));
    let f = Fixture::with(|b| b.home_dir(&home)).await;
    let [found] = &homes(&f)[..] else {
        panic!("{:?}", homes(&f))
    };
    assert_eq!(found.name, "Home");
    crate::testing::assert_path_eq(&found.host_path, &home, true);
    let owner = Caller::local_owner();
    let remove = Command::RemoveProject {
        project_id: found.project_id,
    };
    let receipt = f.hub.submit(&owner, CommandEnvelope::new(remove)).await;
    assert_eq!(receipt.error.expect("refused").code, ErrorCode::Conflict);
    let download = Command::CreateDownload {
        shown_in_task: None,
        source: DownloadSource::ProjectFile {
            project_id: found.project_id,
            path: "notes.txt".into(),
        },
    };
    let receipt = f.hub.submit(&owner, CommandEnvelope::new(download)).await;
    assert_eq!(
        receipt.error.expect("refused").code,
        ErrorCode::PathNotAllowed
    );

    let f = f.reopened(|b| b.home_dir(&home)).await;
    assert_eq!(homes(&f).as_slice(), std::slice::from_ref(found));
    let f = f.reopened(|b| b.home_dir(&moved)).await;
    let [after] = &homes(&f)[..] else {
        panic!("{:?}", homes(&f))
    };
    assert_eq!(after.project_id, found.project_id);
    crate::testing::assert_path_eq(&after.host_path, &moved, true);
    f.close().await;
    std::fs::remove_dir_all(outer).unwrap();
}

/// Without a home folder there's no Home.
#[tokio::test]
async fn no_home_folder_no_home() {
    let f = Fixture::new().await;
    assert_eq!(homes(&f), []);
    assert!(
        !f.hub
            .capabilities()
            .await
            .features
            .iter()
            .any(|s| s == "create_project")
    );
    assert_eq!(
        creation(&f, "Missing").await.unwrap_err().code,
        ErrorCode::Unsupported
    );
    f.close().await;
}
