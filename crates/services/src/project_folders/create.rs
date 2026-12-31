// SPDX-License-Identifier: Apache-2.0
//! One new folder, directly under the person's Projects. No caller-supplied root.
use super::{CompanionHub, Dir, PATH_LIMIT, Path, PathBuf, open_project_root, opened_path};
use crate::{
    api::Caller,
    commands::{ensure_unregistered, register_project},
    error,
    health_facts::actions::ensure_location_idle,
};
use protocol::{ErrorCode, ProtocolError, command::CommandResult, time::Timestamp};
use std::{ffi::OsStr, io};

impl CompanionHub {
    pub(crate) fn project_home(&self) -> Option<&Path> {
        self.inner.home.as_deref().filter(|home| {
            cfg!(any(target_os = "linux", target_os = "macos", windows))
                && home.is_absolute()
                && home.parent().is_some()
                && home.to_str().is_some()
        })
    }

    /// Admission is read-only. In particular a project whose directory was
    /// deleted is still registered: don't recreate its working directory.
    pub(crate) fn check_new_project(&self, r: &store::Read<'_>, name: &str) -> store::Result<()> {
        if name.trim() != name
            || name.starts_with('.')
            || crate::transfers::valid_name(name).is_err()
        {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Choose a project name that can be used as one folder name on any computer.",
            )
            .into());
        }
        let home = self
            .project_home()
            .ok_or_else(|| crate::unsupported("A home folder on this computer"))?;
        let path = home.join("Projects").join(name);
        if path.as_os_str().len() > PATH_LIMIT {
            return Err(error(
                ErrorCode::LimitExceeded,
                "The project folder path is too long.",
            )
            .into());
        }
        self.project_folder(&path)?;
        ensure_unregistered(r, &path)?;
        ensure_location_idle(r, &path)
    }

    /// Called only after the request is durable. Never hold the database lock
    /// over a disk operation: a home directory can be on a remote volume.
    pub(crate) async fn create_project(
        &self,
        caller: &Caller,
        name: &str,
        deadline: Option<Timestamp>,
    ) -> Result<CommandResult, ProtocolError> {
        let permit = self
            .inner
            .folder_browsers
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                error(
                    ErrorCode::TemporarilyUnavailable,
                    "The computer is busy reading folders. Try again shortly.",
                )
            })?;
        let hub = self.clone();
        let caller = caller.clone();
        let name = name.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hub.make_project_folder(&caller, name, deadline)
        })
        .await
        .map_err(|_| {
            error(
                ErrorCode::OutcomeUnknown,
                "Check Projects on the computer to see whether the folder was created.",
            )
        })?
    }

    fn make_project_folder(
        &self,
        caller: &Caller,
        name: String,
        deadline: Option<Timestamp>,
    ) -> Result<CommandResult, ProtocolError> {
        let home = self.project_home().ok_or_else(unavailable)?;
        let root = open_project_root(home).map_err(|_| unavailable())?;
        // Build each expected Windows path in extended form before stripping
        // the prefix: adding the last component can cross MAX_PATH.
        #[cfg(windows)]
        let home = std::fs::canonicalize(home).map_err(|_| unavailable())?;
        let permitted = |r: &store::Read<'_>| -> store::Result<()> {
            if !Self::current_caller(r, caller)?.grants.admin {
                return Err(error(
                    ErrorCode::PermissionDenied,
                    "Manage permission was withdrawn.",
                )
                .into());
            }
            if deadline.is_some_and(|t| t <= self.inner.clock.now()) {
                return Err(error(
                    ErrorCode::Expired,
                    "The request to create a project expired.",
                )
                .into());
            }
            Ok(())
        };
        // Recheck on the worker, not only when it was queued. An existing
        // Projects is fine, but never a symlink or Windows junction.
        self.read(|r| {
            permitted(r)?;
            self.check_new_project(r, &name)
        })?;
        match mkdir(&root, "Projects") {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(create_error(e)),
        }
        let (projects, at) = child(&root, "Projects")?;
        // A disk that ignores case, as on most Macs and Windows, opens a
        // `projects` made earlier: go by the name it has there.
        let on_disk = named(&at, "Projects").ok_or_else(unavailable)?;
        let projects_path = home.join(on_disk);
        let path = ports::library::plain(projects_path.join(&name));
        if at != ports::library::plain(projects_path) {
            return Err(unavailable());
        }
        self.project_folder(&path)?;
        self.read(|r| {
            permitted(r)?;
            ensure_unregistered(r, &path)?;
            ensure_location_idle(r, &path)
        })?;
        // This mkdir, not an earlier existence test, must win the name.
        mkdir(&projects, &name).map_err(create_error)?;
        let (created, at) = child(&projects, &name)?;
        if at != path {
            return Err(unavailable());
        }
        if created
            .entries()
            .map_err(|_| unavailable())?
            .next()
            .is_some()
        {
            return Err(error(
                ErrorCode::Conflict,
                "The new folder is no longer empty. Check it on the computer.",
            ));
        }
        let result = self.write(|tx| {
            permitted(&tx.read())?;
            let added = register_project(tx, &path, Some(name), None, self.inner.clock.now())?;
            crate::history::admit_projects(&tx.read())?;
            Ok(added)
        });
        if result.is_ok() {
            self.forget_agent_files();
        } else if self.read(|r| ensure_unregistered(r, &path)).is_ok()
            && opened_path(&created).is_ok_and(|current| current == path)
        {
            // Best effort, only the empty directory we opened. Do not remove
            // any contents or an existing Projects directory on failure.
            let _ = created.remove_open_dir();
        }
        result
    }
}

fn unavailable() -> ProtocolError {
    error(
        ErrorCode::PathNotAllowed,
        "The computer needs an ordinary Projects folder in your home folder, not a link. Check it on the computer.",
    )
}

fn create_error(e: io::Error) -> ProtocolError {
    match e.kind() {
        io::ErrorKind::AlreadyExists => error(
            ErrorCode::Conflict,
            "That name is already in use in Projects. Choose another name or add the existing folder.",
        ),
        io::ErrorKind::PermissionDenied => error(
            ErrorCode::PermissionDenied,
            "The computer doesn't have permission to create the project folder.",
        ),
        _ => error(
            ErrorCode::TemporarilyUnavailable,
            "The computer couldn't create the project folder. Check the disk and try again.",
        ),
    }
}

fn mkdir(parent: &Dir, name: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        use cap_std::fs::{DirBuilder, DirBuilderExt};
        parent.create_dir_with(name, DirBuilder::new().mode(0o700))
    }
    #[cfg(not(unix))]
    parent.create_dir(name)
}

/// The ordinary folder `name` in `parent`, never through a link, and where it is.
fn child(parent: &Dir, name: &str) -> Result<(Dir, PathBuf), ProtocolError> {
    let meta = parent.symlink_metadata(name).map_err(|_| unavailable())?;
    if !super::ordinary_folder(&meta) {
        return Err(unavailable());
    }
    let dir = parent.open_dir(name).map_err(|_| unavailable())?;
    let at = opened_path(&dir).map_err(|_| unavailable())?;
    Ok((dir, at))
}

/// The last part of `at`, if it is `name` in capitals or small letters.
fn named<'a>(at: &'a Path, name: &str) -> Option<&'a OsStr> {
    at.file_name().filter(|n| n.eq_ignore_ascii_case(name))
}
