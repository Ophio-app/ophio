// SPDX-License-Identifier: Apache-2.0
//! Peer coding agents recognized by their running executable or CLI entry.

use std::{
    ffi::OsString,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

fn name(path: &Path) -> &[u8] {
    let name = path.file_name().unwrap_or_default().as_bytes();
    name.strip_suffix(b" (deleted)").unwrap_or(name)
}

fn agent_name(path: &Path) -> bool {
    matches!(
        name(path),
        b"claude"
            | b"codex"
            | b"agy"
            | b"gemini"
            | b"t3"
            | b"t3code"
            | b"T3 Code"
            | b"T3 Code (Beta)"
            | b"T3 Code (Nightly)"
    )
}

fn interpreter_entry<'a>(executable: &Path, args: &'a [OsString]) -> Option<&'a Path> {
    let runtime = name(executable);
    if !matches!(
        runtime,
        b"node" | b"nodejs" | b"bun" | b"electron" | b"Electron"
    ) {
        return None;
    }
    // Look only at the entry, not an arbitrary later argument or inline code.
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_bytes() {
            b"--" => return args.next().map(Path::new),
            b"--eval" | b"--print" => return None,
            flag if [b"--eval=".as_slice(), b"--print=", b"-e", b"-p"]
                .iter()
                .any(|prefix| flag.starts_with(prefix)) =>
            {
                return None;
            }
            b"-r"
            | b"--require"
            | b"--import"
            | b"--loader"
            | b"--experimental-loader"
            | b"--env-file"
            | b"--env-file-if-exists"
            | b"-C"
            | b"--conditions" => {
                args.next()?;
            }
            b"run" if runtime == b"bun" => {}
            flag if flag.starts_with(b"-") => {}
            _ => return Some(Path::new(arg)),
        }
    }
    None
}

fn agent_command(
    executable: &Path,
    args: &[OsString],
    cwd: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    // A native install, or the command that launched a versioned executable.
    if agent_name(executable) || args.first().is_some_and(|arg| agent_name(Path::new(arg))) {
        return true;
    }
    let Some(entry) = interpreter_entry(executable, args) else {
        return false;
    };
    if agent_name(entry)
        || entry.ends_with("@anthropic-ai/claude-code/cli.js")
        || entry.ends_with("@openai/codex/bin/codex.js")
        || entry.ends_with("@google/gemini-cli/dist/index.js")
        || entry.ends_with("t3/dist/bin.mjs")
        || entry.ends_with("app.asar/apps/server/dist/bin.mjs")
        || entry.ends_with("app.asar.unpacked/apps/server/dist/bin.mjs")
    {
        return true;
    }
    // T3 Code's source checkout can have any name. Verify its package, not
    // just the generic `apps/server` layout, and resolve relative dev entries.
    if !entry.ends_with("src/bin.ts") && !entry.ends_with("dist/bin.mjs") {
        return false;
    }
    let full = if entry.is_absolute() {
        entry.to_path_buf()
    } else if let Some(cwd) = cwd() {
        cwd.join(entry)
    } else {
        return false;
    };
    let Some(package) = full.parent().and_then(Path::parent) else {
        return false;
    };
    (package.ends_with("apps/server")
        || package
            .file_name()
            .is_some_and(|name| name.as_bytes().starts_with(b"t3@")))
        && is_t3_package(&package.join("package.json"))
}

fn is_t3_package(path: &Path) -> bool {
    use io::Read;
    use rustix::fs::{Mode, OFlags, open};
    // Do not wait on a pipe at a path taken from another program's arguments.
    let Some(file) = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
    .map(std::fs::File::from) else {
        return false;
    };
    if !file.metadata().is_ok_and(|stat| stat.is_file()) {
        return false;
    }
    let mut json = Vec::new();
    file.take(32 * 1024).read_to_end(&mut json).is_ok()
        && serde_json::from_slice::<serde_json::Value>(&json)
            .is_ok_and(|manifest| manifest["name"].as_str() == Some("t3"))
}

#[cfg(target_os = "linux")]
pub(super) fn is_agent(pid: u32) -> io::Result<bool> {
    use std::os::unix::ffi::OsStringExt;

    let proc = PathBuf::from(format!("/proc/{pid}"));
    let status = std::fs::read(proc.join("status"))?;
    let uid = status
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(b"Uid:"))
        .and_then(|line| std::str::from_utf8(line).ok())
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|uid| uid.parse::<u32>().ok())
        .ok_or_else(|| io::Error::other("unreadable process user"))?;
    // Logins often have system processes among their ancestors. Those aren't
    // same-user peers and their executable may not be readable.
    if uid != rustix::process::geteuid().as_raw() {
        return Ok(false);
    }
    let executable = std::fs::read_link(proc.join("exe"))?;
    if agent_name(&executable) {
        return Ok(true);
    }
    let line = std::fs::read(proc.join("cmdline"))?;
    let line = line
        .strip_suffix(b"\0")
        .filter(|line| !line.is_empty())
        .ok_or_else(|| io::Error::other("unreadable process arguments"))?;
    let args: Vec<_> = line
        .split(|b| *b == 0)
        .map(|arg| OsString::from_vec(arg.to_vec()))
        .collect();
    Ok(agent_command(&executable, &args, || {
        std::fs::read_link(proc.join("cwd")).ok()
    }))
}

#[cfg(target_os = "macos")]
pub(super) fn is_agent(pid: u32) -> io::Result<bool> {
    use platform_macos::process;

    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    let (_, uid) = process::parent_and_uid(pid)
        .ok_or_else(|| io::Error::other("unreadable process status"))?;
    if uid != rustix::process::geteuid().as_raw() {
        return Ok(false);
    }
    let executable = process::executable(pid)
        .ok_or_else(|| io::Error::other("unreadable process executable"))?;
    if agent_name(&executable) {
        return Ok(true);
    }
    let args = process::arguments(pid)?;
    Ok(agent_command(&executable, &args, || {
        process::working_folder(pid)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detects(executable: &str, argv: &[&str]) -> bool {
        let argv: Vec<_> = argv.iter().map(OsString::from).collect();
        agent_command(Path::new(executable), &argv, || None)
    }

    #[test]
    fn recognizes_native_harnesses_and_cli_entries() {
        for (executable, argv) in [
            ("/bin/claude", &["claude"][..]),
            ("/lib/claude/versions/2.1.0", &["/bin/claude"]),
            ("/bin/codex", &["codex", "app-server"]),
            ("/bin/agy", &["agy"]),
            ("/bin/gemini", &["gemini"]),
            ("/bin/t3", &["t3"]),
            (
                "/bin/node",
                &["node", "/pkg/@anthropic-ai/claude-code/cli.js"],
            ),
            (
                "/bin/node",
                &["node", "/pkg/@openai/codex/bin/codex.js", "app-server"],
            ),
            (
                "/bin/node",
                &["node", "/pkg/@google/gemini-cli/dist/index.js"],
            ),
            ("/bin/bun", &["bun", "run", "/node_modules/t3/dist/bin.mjs"]),
            (
                "/bin/Electron",
                &[
                    "Electron",
                    "--require",
                    "/desktop/compileCache.cjs",
                    "/desktop/resources/app.asar/apps/server/dist/bin.mjs",
                ],
            ),
            ("/desktop/T3 Code (Beta)", &["T3 Code (Beta)"]),
            ("/desktop/T3 Code (Nightly)", &["T3 Code (Nightly)"]),
        ] {
            assert!(detects(executable, argv), "{executable} {argv:?}");
        }
    }

    #[test]
    fn unrelated_programs_can_mention_an_agent_without_becoming_one() {
        for (executable, argv) in [
            ("/bin/bash", &["bash", "-lc", "ophio setup"][..]),
            ("/bin/fish", &["fish"]),
            ("/bin/kitty", &["kitty", "claude"]),
            (
                "/bin/code",
                &["code", "/pkg/@anthropic-ai/claude-code/cli.js"],
            ),
            (
                "/bin/node",
                &[
                    "node",
                    "/unrelated/cli.js",
                    "/pkg/@anthropic-ai/claude-code/cli.js",
                ],
            ),
            (
                "/bin/node",
                &[
                    "node",
                    "--require",
                    "/pkg/@anthropic-ai/claude-code/cli.js",
                    "/unrelated/cli.js",
                ],
            ),
            (
                "/bin/node",
                &["node", "-e", "1", "/pkg/@anthropic-ai/claude-code/cli.js"],
            ),
            ("/bin/node", &["node", "/other/server/dist/bin.mjs"]),
        ] {
            assert!(!detects(executable, argv), "{executable} {argv:?}");
        }
    }

    #[test]
    fn relative_t3_development_entry_requires_the_t3_package() {
        let project = tempfile::tempdir().unwrap();
        let server = project.path().join("apps/server");
        std::fs::create_dir_all(&server).unwrap();
        let manifest = server.join("package.json");
        let argv = ["node".into(), "src/bin.ts".into()];
        for (name, expected) in [("other", false), ("t3", true)] {
            std::fs::write(&manifest, format!(r#"{{"name":"{name}"}}"#)).unwrap();
            assert_eq!(
                agent_command(Path::new("/bin/node"), &argv, || Some(server.clone())),
                expected
            );
        }
    }
}
