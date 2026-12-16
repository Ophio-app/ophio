// SPDX-License-Identifier: Apache-2.0
//! Publish complete downloads without losing their staged bytes on failure.
use std::{fs::File, io, path::Path};

/// Copies a finished download into the task's folder under a safe, unused
/// name. The staged file is removed only after the complete copy is published.
pub(super) async fn deliver(staged: &Path, folder: &Path, suggested: &str) -> io::Result<String> {
    let staged = staged.to_owned();
    let folder = folder.to_owned();
    let suggested = suggested.to_owned();
    tokio::task::spawn_blocking(move || {
        deliver_with(&staged, &folder, &suggested, |source, destination| {
            io::copy(source, destination)
        })
    })
    .await
    .map_err(io::Error::other)?
}

fn deliver_with(
    staged: &Path,
    folder: &Path,
    suggested: &str,
    copy: impl FnOnce(&mut File, &mut File) -> io::Result<u64>,
) -> io::Result<String> {
    let folder = Folder::open(folder)?;
    let mut source = File::open(staged)?;
    // Keep incomplete bytes under a temporary name on the destination's
    // filesystem, even when Chromium stages downloads on another volume.
    let mut temporary = folder.temporary()?;
    copy(&mut source, temporary.file())?;
    temporary.file().sync_all()?;
    drop(source);
    let name = safe_name(suggested);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem.to_owned(), format!(".{extension}")),
        _ => (name.clone(), String::new()),
    };
    for n in 1..1000 {
        let candidate = if n == 1 {
            name.clone()
        } else {
            format!("{stem} ({n}){extension}")
        };
        // Publishing claims the name atomically: no placeholder or partial
        // final file, and no overwrite if another download won the name.
        match temporary.publish(&candidate) {
            Ok(()) => {
                let _ = std::fs::remove_file(staged);
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No unused download name is available",
    ))
}

/// The downloads folder in a project, opened once, so a link the agent
/// leaves in its place can't send a download anywhere else on the computer.
#[cfg(unix)]
struct Folder(std::os::fd::OwnedFd);
#[cfg(unix)]
impl Folder {
    /// Opens, making if needed, `folder` in its project, never through a
    /// link: the agent can write the project, so it can name anything
    /// `downloads`. The project folder is the person's, and its path was
    /// resolved when it was added; where an agent could still swap it for a
    /// link, as on a Mac, that link isn't followed either.
    fn open(folder: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags};
        let (Some(project), Some(name)) = (folder.parent(), folder.file_name()) else {
            return Err(io::Error::other("a downloads folder must be in a project"));
        };
        let project = rustix::fs::open(
            project,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| {
            if std::fs::symlink_metadata(project).is_ok_and(|m| m.file_type().is_symlink()) {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the project folder is a link, and downloads never follow one",
                )
            } else {
                error.into()
            }
        })?;
        match rustix::fs::mkdirat(&project, name, Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let folder = rustix::fs::openat(
            &project,
            name,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| {
            let link = rustix::fs::statat(&project, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|s| {
                    rustix::fs::FileType::from_raw_mode(s.st_mode) == rustix::fs::FileType::Symlink
                });
            if link {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the downloads folder is a link, and downloads never follow one",
                )
            } else {
                error.into()
            }
        })?;
        Ok(Self(folder))
    }
    fn temporary(&self) -> io::Result<Temporary<'_>> {
        use rustix::fs::{Mode, OFlags};
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        loop {
            let name = format!(
                ".ophio-download-{}-{started:x}-{}",
                std::process::id(),
                COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            match rustix::fs::openat(
                &self.0,
                name.as_str(),
                OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            ) {
                Ok(file) => {
                    return Ok(Temporary {
                        folder: self,
                        name,
                        file: File::from(file),
                        published: false,
                    });
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Bytes being delivered, under a temporary name until published; removed
/// if they never are.
#[cfg(unix)]
struct Temporary<'a> {
    folder: &'a Folder,
    name: String,
    file: File,
    published: bool,
}
#[cfg(unix)]
impl Temporary<'_> {
    fn file(&mut self) -> &mut File {
        &mut self.file
    }
    /// Gives the bytes `name`, unless something already has it.
    fn publish(&mut self, name: &str) -> io::Result<()> {
        let folder = &self.folder.0;
        #[cfg(target_os = "linux")]
        match rustix::fs::renameat_with(
            folder,
            self.name.as_str(),
            folder,
            name,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                self.published = true;
                return Ok(());
            }
            // Some filesystems can't refuse to replace in one step.
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => {}
            Err(error) => return Err(error.into()),
        }
        rustix::fs::linkat(
            folder,
            self.name.as_str(),
            folder,
            name,
            rustix::fs::AtFlags::empty(),
        )?;
        let _ = rustix::fs::unlinkat(folder, self.name.as_str(), rustix::fs::AtFlags::empty());
        self.published = true;
        Ok(())
    }
}
#[cfg(unix)]
impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if !self.published {
            let _ = rustix::fs::unlinkat(
                &self.folder.0,
                self.name.as_str(),
                rustix::fs::AtFlags::empty(),
            );
        }
    }
}

/// The downloads folder in a project, and the project, held open until the
/// download is published, so a link or junction the agent leaves in their
/// place can't send a download anywhere else on the computer.
///
/// Windows has no `openat`, so files are still made and named through the
/// path. Holding both folders without delete sharing keeps that path
/// naming them: Windows refuses to delete or rename a folder held so, and
/// to rename any folder above an open one. What's left is turning an empty
/// folder into a junction where it stands, which needs no rename; each
/// step checks that what it made is directly in the folder held.
#[cfg(windows)]
struct Folder {
    path: std::path::PathBuf,
    held: File,
    _project: File,
}
#[cfg(windows)]
impl Folder {
    /// Opens, making if needed, `folder` in its project, never through a
    /// link or junction. As on Unix, the project folder must exist and the
    /// folders above it are the person's own.
    fn open(folder: &Path) -> io::Result<Self> {
        let Some(project) = folder.parent().filter(|_| folder.file_name().is_some()) else {
            return Err(io::Error::other("a downloads folder must be in a project"));
        };
        let project = hold(project, "the project folder")?;
        match std::fs::create_dir(folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let held = hold(folder, "the downloads folder")?;
        if !directly_in(&held, &project)? {
            return Err(link("the project folder"));
        }
        Ok(Self {
            path: folder.to_owned(),
            held,
            _project: project,
        })
    }
    fn temporary(&self) -> io::Result<Temporary<'_>> {
        let file = tempfile::Builder::new()
            .prefix(".ophio-download-")
            .tempfile_in(&self.path)?;
        // Once this file is in the folder, the folder isn't empty, so it
        // can't become a junction before the file is published.
        if !directly_in(file.as_file(), &self.held)? {
            return Err(link("the downloads folder"));
        }
        Ok(Temporary {
            folder: self,
            file: Some(file),
        })
    }
}

/// `path` opened as itself, not what a link or junction there points to,
/// and refused unless it is a folder. Other processes may still read and
/// write it, but not delete or rename it while the handle is open.
#[cfg(windows)]
fn hold(path: &Path, what: &str) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // Read access, not attributes alone: Windows enforces a handle's
    // sharing only when it reads, writes or deletes.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // Read through the handle. Like the check this replaced, only links,
    // junctions and mount points are refused; a cloud-synced folder's
    // placeholder is a reparse point too, but sends nothing elsewhere.
    let metadata = file.metadata()?;
    if metadata.file_type().is_symlink() {
        return Err(link(what));
    }
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("{what} is not a folder"),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn link(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{what} is a link, and downloads never follow one"),
    )
}

/// Whether the open `file` is directly in the open `folder`, by the names
/// Windows has for the handles themselves, wherever their paths led.
#[cfg(windows)]
fn directly_in(file: &File, folder: &File) -> io::Result<bool> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_NAME_NORMALIZED, FILE_NAME_OPENED};
    // Some file systems can't give a normalized name; the opened name is
    // also where the handle ended up, which is all this compares.
    let (file, folder) = match (
        handle_path(file, FILE_NAME_NORMALIZED),
        handle_path(folder, FILE_NAME_NORMALIZED),
    ) {
        (Ok(file), Ok(folder)) => (file, folder),
        _ => (
            handle_path(file, FILE_NAME_OPENED)?,
            handle_path(folder, FILE_NAME_OPENED)?,
        ),
    };
    Ok(file.parent() == Some(folder.as_path()))
}

/// The full path of an open handle, from its device name down.
#[cfg(windows)]
#[allow(unsafe_code)]
fn handle_path(file: &File, kind: u32) -> io::Result<std::path::PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_NT};
    let mut buffer = vec![0u16; 512];
    loop {
        let capacity = u32::try_from(buffer.len()).map_err(io::Error::other)?;
        // SAFETY: the handle is open for the call, and the buffer holds
        // `capacity` writable units.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                capacity,
                kind | VOLUME_NAME_NT,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        // A name that fits comes back without its terminator; one that
        // doesn't, as the room it needs.
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(std::ffi::OsString::from_wide(&buffer).into());
        }
        buffer.resize(length, 0);
    }
}

#[cfg(windows)]
struct Temporary<'a> {
    folder: &'a Folder,
    file: Option<tempfile::NamedTempFile>,
}
#[cfg(windows)]
impl Temporary<'_> {
    fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("unpublished").as_file_mut()
    }
    fn publish(&mut self, name: &str) -> io::Result<()> {
        let file = self.file.take().expect("unpublished");
        match file.persist_noclobber(self.folder.path.join(name)) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.file = Some(error.file);
                Err(error.error)
            }
        }
    }
}

/// The most bytes a download's name may take: under the 255 most
/// filesystems allow, with room for a ` (999)` that keeps it unused.
const NAME_BYTES: usize = 150;

/// A file name a page suggested, made safe to create in a folder.
pub(super) fn safe_name(suggested: &str) -> String {
    let base = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        // A direction change could show `report\u{202e}fdp.exe` as
        // `reportexe.pdf`, hiding what the file is.
        .filter(|&c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}'))
        .map(|c| {
            if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = trim(&cleaned);
    if cleaned.is_empty() {
        return "download".into();
    }
    not_reserved(within_bytes(cleaned))
}

fn trim(name: &str) -> &str {
    name.trim_matches(|c: char| c == '.' || c.is_whitespace())
}

/// `name` cut to [`NAME_BYTES`] on a character boundary, keeping a short
/// extension so the file still opens with the right program.
fn within_bytes(name: &str) -> String {
    fn cut(text: &str, limit: usize) -> &str {
        let mut end = limit.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        trim(&text[..end])
    }
    if name.len() <= NAME_BYTES {
        return name.into();
    }
    if let Some((stem, extension)) = name.rsplit_once('.')
        && extension.len() <= 16
    {
        let stem = cut(stem, NAME_BYTES - extension.len() - 1);
        if !stem.is_empty() {
            return format!("{stem}.{extension}");
        }
    }
    cut(name, NAME_BYTES).into()
}

/// Windows keeps some names for devices, whatever their extension: a file
/// called `con.txt` can't be made there, and reading `nul` reads nothing.
/// The project may be opened on Windows later, so these never become names.
fn not_reserved(name: String) -> String {
    let first = name.split('.').next().unwrap_or_default();
    let device = first.trim_end().to_ascii_uppercase();
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((device.starts_with("COM") || device.starts_with("LPT"))
        && device[3..].chars().count() == 1
        && device[3..]
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '\u{b9}' | '\u{b2}' | '\u{b3}')));
    if !reserved {
        return name;
    }
    let first = first.len();
    format!("{}_{}", &name[..first], &name[first..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const BYTES: &[u8] = b"a complete download worth keeping";

    #[tokio::test]
    async fn failed_delivery_keeps_bytes_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let folder = dir.path().join("downloads");
        std::fs::write(&staged, BYTES).unwrap();
        std::fs::write(&folder, b"a file blocks the destination").unwrap();

        assert!(deliver(&staged, &folder, "report.txt").await.is_err());
        assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
        std::fs::remove_file(&folder).unwrap();
        assert_eq!(
            deliver(&staged, &folder, "report.txt").await.unwrap(),
            "report.txt"
        );
        assert_eq!(std::fs::read(folder.join("report.txt")).unwrap(), BYTES);
        assert!(!staged.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unwritable_destination_keeps_bytes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let folder = dir.path().join("downloads");
        std::fs::write(&staged, BYTES).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        // Root bypasses mode bits in some CI containers. Other tests exercise
        // delivery failure there without relying on Unix permissions.
        let denied = File::create(folder.join("probe")).is_err();
        let result = if denied {
            Some(deliver(&staged, &folder, "report.txt").await)
        } else {
            None
        };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(result) = result {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        }
    }

    #[test]
    fn failed_copy_never_publishes_partial_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let folder = dir.path().join("downloads");
        std::fs::write(&staged, BYTES).unwrap();
        let error = deliver_with(&staged, &folder, "report.txt", |_, destination| {
            destination.write_all(b"partial")?;
            assert!(!folder.join("report.txt").exists());
            assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
            Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "injected full destination",
            ))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn publication_preserves_a_name_claimed_while_copying() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let folder = dir.path().join("downloads");
        std::fs::write(&staged, BYTES).unwrap();
        let name = deliver_with(
            &staged,
            &folder,
            "../../report.txt",
            |source, destination| {
                let mut first = [0; 8];
                source.read_exact(&mut first)?;
                destination.write_all(&first)?;
                assert!(!folder.join("report.txt").exists());
                std::fs::write(folder.join("report.txt"), b"another download")?;
                io::copy(source, destination).map(|rest| rest + 8)
            },
        )
        .unwrap();
        assert_eq!(name, "report (2).txt");
        assert_eq!(
            std::fs::read(folder.join("report.txt")).unwrap(),
            b"another download"
        );
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), BYTES);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        assert!(!staged.exists());
    }

    /// Links `link` to the folder `target`, or says the system won't let
    /// this user make one, as Windows without Developer Mode doesn't.
    fn link_folder(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(target, link).is_err() {
            return false;
        }
        true
    }

    /// The agent can write the project, so it can leave a link named
    /// `downloads` pointing anywhere on the computer.
    #[tokio::test]
    async fn a_downloads_folder_that_is_a_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let project = dir.path().join("project");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&staged, BYTES).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        if !link_folder(&elsewhere, &project.join("downloads")) {
            return;
        }
        let error = deliver(&staged, &project.join("downloads"), "report.txt")
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
    }

    /// Nor a link left where the project folder was.
    #[tokio::test]
    async fn a_project_folder_that_is_a_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let project = dir.path().join("project");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&staged, BYTES).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::create_dir(elsewhere.join("downloads")).unwrap();
        if !link_folder(&elsewhere, &project) {
            return;
        }
        let error = deliver(&staged, &project.join("downloads"), "report.txt")
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            std::fs::read_dir(elsewhere.join("downloads"))
                .unwrap()
                .count(),
            0
        );
        assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
    }

    /// While a download is delivered, nothing can move the folders it is
    /// written into, so their paths can't come to lead anywhere else.
    #[cfg(windows)]
    #[test]
    fn held_folders_cannot_be_moved_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let above = dir.path().join("above");
        let project = above.join("project");
        let downloads = project.join("downloads");
        std::fs::create_dir_all(&project).unwrap();
        let folder = Folder::open(&downloads).unwrap();
        assert!(std::fs::rename(&downloads, project.join("moved")).is_err());
        assert!(std::fs::remove_dir(&downloads).is_err());
        assert!(std::fs::rename(&project, above.join("moved")).is_err());
        assert!(std::fs::rename(&above, dir.path().join("moved")).is_err());
        let temporary = folder.temporary().unwrap();
        drop(temporary);
        drop(folder);
        std::fs::rename(&above, dir.path().join("moved")).unwrap();
    }

    #[test]
    fn device_names_windows_keeps_are_never_used() {
        for (suggested, safe) in [
            ("CON", "CON_"),
            ("nul.txt", "nul_.txt"),
            ("Com1.tar.gz", "Com1_.tar.gz"),
            ("lpt9", "lpt9_"),
            ("AUX .log", "AUX _.log"),
            ("com\u{b9}.bin", "com\u{b9}_.bin"),
            ("conin$", "conin$_"),
        ] {
            assert_eq!(safe_name(suggested), safe, "{suggested}");
        }
        for kept in [
            "console.txt",
            "com10",
            "lpt",
            "nullable.json",
            "prn-report.pdf",
        ] {
            assert_eq!(safe_name(kept), kept);
        }
    }

    #[test]
    fn long_names_fit_in_bytes_and_keep_their_extension() {
        // Three bytes a character: 120 characters were too many.
        let name = format!("{}.pdf", "\u{6587}".repeat(120));
        let safe = safe_name(&name);
        assert!(safe.len() <= NAME_BYTES, "{}", safe.len());
        assert!(safe.ends_with(".pdf"));
        assert_eq!(safe.trim_end_matches(".pdf").len() % 3, 0);
        assert!(safe.len() > NAME_BYTES - 3);
        // A long name with no short extension is cut where a character ends.
        let safe = safe_name(&"\u{e9}".repeat(200));
        assert_eq!(safe, "\u{e9}".repeat(NAME_BYTES / 2));
        assert_eq!(safe_name("short.txt"), "short.txt");
        // The longest name still has room for a number keeping it unused.
        assert!(format!("{} (999)", safe_name(&name)).len() <= 255);
    }

    #[test]
    fn direction_changes_are_removed_so_a_name_shows_what_it_is() {
        assert_eq!(safe_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(
            safe_name(
                "\u{2066}a\u{2067}b\u{2068}c\u{2069}\u{200e}\u{200f}\u{061c}\u{202a}\u{202b}\u{202c}\u{202d}.txt"
            ),
            "abc.txt"
        );
        assert_eq!(safe_name("\u{202e}"), "download");
    }

    #[tokio::test]
    async fn exhausted_names_keep_the_staged_file_and_remove_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let folder = dir.path().join("downloads");
        std::fs::write(&staged, BYTES).unwrap();
        std::fs::create_dir(&folder).unwrap();
        for n in 1..1000 {
            let name = if n == 1 {
                "report.txt".into()
            } else {
                format!("report ({n}).txt")
            };
            std::fs::write(folder.join(name), b"existing").unwrap();
        }
        assert_eq!(
            deliver(&staged, &folder, "report.txt")
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&staged).unwrap(), BYTES);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 999);
        assert_eq!(
            std::fs::read(folder.join("report.txt")).unwrap(),
            b"existing"
        );
    }

    #[tokio::test]
    async fn concurrent_deliveries_publish_distinct_complete_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let folder = dir.path().join("downloads");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let (a, b) = tokio::join!(
            deliver(&first, &folder, "report.txt"),
            deliver(&second, &folder, "report.txt")
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_ne!(a, b);
        assert_eq!(std::fs::read(folder.join(a)).unwrap(), b"first");
        assert_eq!(std::fs::read(folder.join(b)).unwrap(), b"second");
        assert!(!first.exists() && !second.exists());
    }
}
