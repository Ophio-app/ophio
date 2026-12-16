// SPDX-License-Identifier: Apache-2.0
//! Keeps a sandboxed agent from connecting to Unix sockets made outside its
//! sandbox, with Landlock.
//!
//! A sandbox that can read the person's files can see the sockets among
//! them: Docker's, an SSH agent's or connection-sharing socket, GnuPG's
//! agent. Reading a socket's folder is all `connect` needs, and the program
//! listening behind it acts as the person. Landlock's `RESOLVE_UNIX` right
//! (ABI 9) refuses `connect` and addressed `sendmsg` to every pathname socket
//! a process outside the agent's Landlock domain made, and nothing else:
//! sockets the agent's own programs make keep working.
//!
//! A ruleset that handles any filesystem right also refuses, as Landlock
//! always has, every rename or link from one folder to another, unless a
//! rule grants it: the ruleset here grants that beneath `/`, so moves are as
//! they were without it. Sockets Øphio puts in the sandbox on purpose, such as
//! its tool bridge's, are granted by name.
use std::{ffi::CString, io, os::unix::ffi::OsStrExt, path::PathBuf};

/// Landlock's right to link or rename a file into another folder.
const REFER: u64 = 1 << 13;
/// Landlock's right to reach a pathname Unix socket.
const RESOLVE_UNIX: u64 = 1 << 16;
/// The first Landlock ABI with [`RESOLVE_UNIX`].
const RESOLVE_UNIX_ABI: i64 = 9;
const CREATE_RULESET_VERSION: u32 = 1 << 0;
const RULE_PATH_BENEATH: libc::c_int = 1;

/// The start of `struct landlock_ruleset_attr`, as far as ABI 6. The kernel
/// takes a shorter one than its own, with the rest as zero.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`, which the kernel declares packed.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// Whether this computer's kernel can keep an agent from the sockets made
/// outside its sandbox: Landlock enabled, at ABI 9 or later.
pub fn sockets_can_be_shut() -> bool {
    // SAFETY: the version query reads no attribute; a null pointer and a
    // zero size are how it is asked.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    abi >= RESOLVE_UNIX_ABI
}

/// Makes the program `command` starts unable to connect to any Unix socket
/// made outside it and the programs it starts, other than the sockets at
/// `given`. Starting it fails if this can't be done; a socket in `given`
/// that isn't there when it starts is left out.
pub fn shut_sockets(command: &mut tokio::process::Command, given: Vec<PathBuf>) {
    let given: Vec<CString> = given
        .into_iter()
        .filter_map(|path| CString::new(path.as_os_str().as_bytes()).ok())
        .collect();
    // SAFETY: only prctl, open, close and the Landlock system calls run
    // after fork, on attributes on this stack and names made before it;
    // nothing allocates.
    unsafe {
        command.pre_exec(move || {
            let attr = RulesetAttr {
                handled_access_fs: REFER | RESOLVE_UNIX,
                handled_access_net: 0,
                scoped: 0,
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            let ruleset = libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            );
            if ruleset < 0 {
                return Err(io::Error::last_os_error());
            }
            let ruleset = ruleset as libc::c_int;
            let fail = |error: io::Error| {
                libc::close(ruleset);
                Err(error)
            };
            let add = |path: &std::ffi::CStr, allowed_access: u64| -> io::Result<bool> {
                let fd = libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
                if fd < 0 {
                    return Ok(false);
                }
                let rule = PathBeneathAttr {
                    allowed_access,
                    parent_fd: fd,
                };
                let added = libc::syscall(
                    libc::SYS_landlock_add_rule,
                    ruleset,
                    RULE_PATH_BENEATH,
                    &rule as *const PathBeneathAttr,
                    0u32,
                );
                let failed = io::Error::last_os_error();
                libc::close(fd);
                if added < 0 { Err(failed) } else { Ok(true) }
            };
            // Moves between folders, everywhere, as without Landlock.
            match add(c"/", REFER) {
                Ok(true) => {}
                Ok(false) => return fail(io::Error::last_os_error()),
                Err(e) => return fail(e),
            }
            for socket in &given {
                if let Err(e) = add(socket, RESOLVE_UNIX) {
                    return fail(e);
                }
            }
            let restricted = libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0u32);
            let failed = io::Error::last_os_error();
            libc::close(ruleset);
            if restricted < 0 {
                return Err(failed);
            }
            Ok(())
        });
    }
}
