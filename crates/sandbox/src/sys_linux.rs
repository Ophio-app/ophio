// SPDX-License-Identifier: Apache-2.0
//! The Linux side of the system-call boundary: namespaces and the helpers that
//! enter them.
use super::*;
use std::{
    ffi::OsString,
    net::{SocketAddr, TcpStream},
    os::unix::{net::UnixStream, process::CommandExt},
    process::Command,
    time::Duration,
};

pub fn inherit(command: &mut Command, descriptors: Vec<i32>) {
    // SAFETY: only fcntl runs after fork; captured descriptors remain live through spawn.
    unsafe {
        command.pre_exec(move || {
            for fd in &descriptors {
                if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}
#[derive(Debug)]
pub struct Namespaces {
    user: File,
    mount: File,
    root: File,
    /// The sandbox's network, and the user namespace that owns it.
    net: File,
    net_user: File,
}
/// NS_GET_USERNS: a new fd for the user namespace owning a namespace.
const NS_GET_USERNS: libc::c_ulong = 0xb701;
impl Namespaces {
    pub fn root(&self) -> &File {
        &self.root
    }
    pub fn open(pid: u32) -> io::Result<Self> {
        let mount = File::open(format!("/proc/{pid}/ns/mnt"))?;
        // SAFETY: NS_GET_USERNS returns a new fd for this mount namespace's owner.
        // Bubblewrap's final user namespace can be a child of that owner.
        let user = File::from(owned(unsafe {
            libc::ioctl(mount.as_raw_fd(), NS_GET_USERNS)
        })?);
        let net = File::open(format!("/proc/{pid}/ns/net"))?;
        // SAFETY: as above, for the network namespace's owner.
        let net_user = File::from(owned(unsafe {
            libc::ioctl(net.as_raw_fd(), NS_GET_USERNS)
        })?);
        Ok(Self {
            user,
            mount,
            root: File::open(format!("/proc/{pid}/root"))?,
            net,
            net_user,
        })
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            user: self.user.try_clone()?,
            mount: self.mount.try_clone()?,
            root: self.root.try_clone()?,
            net: self.net.try_clone()?,
            net_user: self.net_user.try_clone()?,
        })
    }
    /// A TCP connection made inside the sandbox's network to the first of
    /// `addresses` that answers. A helper joins the network, as only a
    /// single-threaded process can, connects and hands the socket back; the
    /// socket keeps the sandbox's network once it is here. The helper is
    /// `shim`, run from the open file, never looked up by its path.
    pub fn connect(&self, shim: &File, addresses: &[SocketAddr]) -> io::Result<TcpStream> {
        let (ours, theirs) = UnixStream::pair()?;
        let user = self.net_user.try_clone()?;
        let net = self.net.try_clone()?;
        // The kernel opens what this names before it closes the descriptor
        // as the program starts, as it does for a program it is given as a
        // descriptor.
        let mut command = Command::new(format!("/proc/self/fd/{}", shim.as_raw_fd()));
        command.arg("connect");
        command.args(addresses.iter().map(SocketAddr::to_string));
        command
            .stdin(OwnedFd::from(theirs))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // SAFETY: only setns syscalls after fork. Files own the namespace fds until exec.
        unsafe {
            command.pre_exec(move || {
                if libc::setns(user.as_raw_fd(), libc::CLONE_NEWUSER) < 0
                    || libc::setns(net.as_raw_fd(), libc::CLONE_NEWNET) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let status = command.status()?;
        if status.code() == Some(CONNECT_REFUSED) {
            return Err(io::Error::from(io::ErrorKind::ConnectionRefused));
        }
        if !status.success() {
            return Err(io::Error::other("namespace connect helper failed"));
        }
        receive_socket(&ours)
    }
    /// The folder holding `path` inside the sandbox, held open so a later
    /// [`Namespaces::change`] reaches the mount Ophio made there whatever
    /// the agent renames or links around it afterwards. Call it only once
    /// bubblewrap has finished building the sandbox and before the agent
    /// starts: what the path leads to then is Ophio's own.
    pub fn pin(&self, path: &Path) -> io::Result<Pinned> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::Error::other("a folder at the top cannot change"));
        };
        let relative = parent.strip_prefix("/").map_err(io::Error::other)?;
        let relative = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let relative = cpath(relative)?;
        // SAFETY: open_how is plain integers; all zero is a valid start.
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64;
        how.resolve =
            libc::RESOLVE_IN_ROOT | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
        // SAFETY: a live directory descriptor, a nul-terminated path and an
        // open_how of the size passed.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                self.root.as_raw_fd(),
                relative.as_ptr(),
                &how,
                std::mem::size_of::<libc::open_how>(),
            )
        };
        Ok(Pinned {
            parent: File::from(owned(fd as i32)?),
            name: CString::new(name.as_bytes()).map_err(io::Error::other)?,
        })
    }
    /// Uncovers, or makes writable or read-only, the mount at `pinned`.
    ///
    /// A forked copy of this process joins the sandbox's namespaces and
    /// makes the one system call, naming the mount by the pinned folder and
    /// its own name, never following a link. Nothing inside the sandbox is
    /// run, so nothing the agent leaves there can stand in for Ophio.
    pub fn change(&self, pinned: &Pinned, change: Change) -> io::Result<()> {
        // mount_setattr changes only RDONLY, preserving nosuid/nodev/noexec and locked flags.
        #[repr(C)]
        struct MountAttr {
            set: u64,
            clear: u64,
            propagation: u64,
            userns: u64,
        }
        let attr = MountAttr {
            set: u64::from(change == Change::Read),
            clear: u64::from(change == Change::Write),
            propagation: 0,
            userns: 0,
        };
        let (user, mount) = (self.user.as_raw_fd(), self.mount.as_raw_fd());
        let (parent, name) = (pinned.parent.as_raw_fd(), pinned.name.as_ptr());
        // SAFETY: the child is a copy of one thread. It makes only raw system
        // calls on descriptors and memory prepared above, then _exit, which is
        // all that is safe after fork in a threaded process.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            // SAFETY: as above; joining a user namespace needs a single-threaded
            // caller, which the forked child is.
            unsafe {
                let done = libc::setns(user, libc::CLONE_NEWUSER) == 0
                    && libc::setns(mount, libc::CLONE_NEWNS) == 0
                    && if change == Change::Uncover {
                        // No lazy unmount: busy covers must fail.
                        libc::fchdir(parent) == 0 && libc::umount2(name, libc::UMOUNT_NOFOLLOW) == 0
                    } else {
                        libc::syscall(
                            libc::SYS_mount_setattr,
                            parent,
                            name,
                            libc::AT_RECURSIVE | libc::AT_SYMLINK_NOFOLLOW,
                            &attr,
                            std::mem::size_of::<MountAttr>(),
                        ) == 0
                    };
                let code = if done {
                    0
                } else {
                    (*libc::__errno_location()).clamp(1, 255)
                };
                libc::_exit(code);
            }
        }
        let mut status = 0;
        // SAFETY: waits only for the child forked above.
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        match libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)) {
            Some(0) => Ok(()),
            Some(code) => Err(io::Error::from_raw_os_error(code)),
            None => Err(io::Error::other("the namespace mount change was killed")),
        }
    }
}

/// What [`Namespaces::change`] does to a mount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Uncover,
    Write,
    Read,
}

/// A folder inside a sandbox, held open, and the name of a mount in it.
#[derive(Debug)]
pub struct Pinned {
    parent: File,
    name: CString,
}

/// Whether bubblewrap has finished building the sandbox of process `pid`.
/// It drops its last capability just before it waits to be let go, so a
/// process with none left has nothing more to mount.
pub fn built(pid: u32) -> io::Result<bool> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    Ok(without_capabilities(&status))
}
fn without_capabilities(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
        == Some(0)
}

/// The connect helper's exit status when nothing answered.
const CONNECT_REFUSED: i32 = 3;

/// In the sandbox's network: connects to the first of `args`, loopback
/// addresses, that answers, and sends the socket back over stdin.
pub fn connect_helper(args: Vec<OsString>) -> io::Result<i32> {
    let addresses = (args.iter())
        .map(|a| a.to_str().and_then(|a| a.parse::<SocketAddr>().ok()))
        .collect::<Option<Vec<_>>>()
        .filter(|a| !a.is_empty() && a.iter().all(|a| a.ip().is_loopback()))
        .ok_or_else(|| io::Error::other("invalid connect request"))?;
    let connected = addresses
        .iter()
        .find_map(|a| TcpStream::connect_timeout(a, Duration::from_millis(2400)).ok());
    let Some(stream) = connected else {
        return Ok(CONNECT_REFUSED);
    };
    // SAFETY: stdin is the socket the companion handed this helper.
    let back = unsafe { std::os::unix::net::UnixStream::from_raw_fd(0) };
    send_socket(&back, &stream)?;
    Ok(0)
}

/// Sends `stream`'s descriptor over `to` with one byte beside it.
fn send_socket(to: &UnixStream, stream: &TcpStream) -> io::Result<()> {
    let fd = stream.as_raw_fd();
    let mut byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // SAFETY: CMSG_SPACE only computes a size.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: a zeroed msghdr is valid; every pointer set below outlives sendmsg.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;
    // SAFETY: the control buffer holds one header with room for one descriptor.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<i32>(), fd);
    }
    // SAFETY: a valid socket and message, as built above.
    if unsafe { libc::sendmsg(to.as_raw_fd(), &message, 0) } != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The descriptor sent with [`send_socket`], as a stream.
fn receive_socket(from: &UnixStream) -> io::Result<TcpStream> {
    let mut byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // SAFETY: CMSG_SPACE only computes a size.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: a zeroed msghdr is valid; every pointer set below outlives recvmsg.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;
    from.set_read_timeout(Some(Duration::from_secs(5)))?;
    // SAFETY: a valid socket and message, as built above. The helper has
    // exited, so what it sent is already queued.
    if unsafe { libc::recvmsg(from.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) } != 1 {
        return Err(io::Error::other("the connect helper sent nothing back"));
    }
    // SAFETY: the kernel filled the control buffer; each header is checked
    // before its descriptor is taken.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        if header.is_null()
            || (*header).cmsg_level != libc::SOL_SOCKET
            || (*header).cmsg_type != libc::SCM_RIGHTS
            || message.msg_flags & libc::MSG_CTRUNC != 0
        {
            return Err(io::Error::other("the connect helper sent no socket"));
        }
        let fd = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<i32>());
        Ok(TcpStream::from(owned(fd)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sandbox_is_built_once_its_process_has_no_capabilities_left() {
        let status = |effective: &str| {
            format!(
                "Name:\tbwrap\nCapInh:\t0000000000000000\nCapPrm:\t000001ffffffffff\nCapEff:\t{effective}\nCapBnd:\t0000000000000000\n"
            )
        };
        assert!(!without_capabilities(&status("000001ffffffffff")));
        assert!(!without_capabilities(&status("0000000000200000")));
        assert!(without_capabilities(&status("0000000000000000")));
        assert!(!without_capabilities("Name:\tbwrap\n"));
        assert!(!without_capabilities(&status("nonsense")));
    }
}
