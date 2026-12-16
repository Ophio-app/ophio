// SPDX-License-Identifier: Apache-2.0
//! On a Mac, the processes a run's sandbox holds. A program that starts a
//! session of its own leaves the agent's process group, but never the sandbox
//! the system put it in. The run's profile lets its programs look up one name
//! no other profile names, and the system answers, for any process, whether
//! its sandbox allows that: so the run's processes are found wherever they
//! went, and ended with the run.
// The system's sandbox and process tables are read through its C library.
#![allow(unsafe_code)]
use rustix::{
    io::Errno,
    process::{Pid, Signal},
};
use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    /// Whether the sandbox of process `pid` allows `operation` on the filter
    /// given after `kind`: 0 if it does, 1 if it does not, -1 if it can't be
    /// told. A process outside any sandbox is allowed everything.
    fn sandbox_check(pid: libc::pid_t, operation: *const c_char, kind: c_int, ...) -> c_int;
    /// Added to the filter kind so that a refusal isn't written to the
    /// system's log as if a program had tried it.
    static SANDBOX_CHECK_NO_REPORT: c_int;
}

/// The filter kind for a Mach service's name (`SANDBOX_FILTER_GLOBAL_NAME`).
const GLOBAL_NAME: c_int = 2;
/// A process that has exited and not been reaped (`SZOMB` in `<sys/proc.h>`).
const ZOMBIE: u32 = 5;

/// The name a run's profile alone allows, and one beside it no profile
/// allows. A process outside any sandbox is allowed both, and one in another
/// sandbox neither, or both where that sandbox allows every name.
#[derive(Debug)]
pub(crate) struct Marker {
    allowed: CString,
    refused: CString,
}

impl Marker {
    pub(crate) fn new(name: &str) -> Option<Self> {
        Some(Self {
            allowed: CString::new(name).ok()?,
            refused: CString::new(format!("{name}.refused")).ok()?,
        })
    }

    fn holds(&self, pid: libc::pid_t) -> bool {
        // SAFETY: a plain integer the system library exports.
        let kind = GLOBAL_NAME | unsafe { SANDBOX_CHECK_NO_REPORT };
        let check = |name: &CString| {
            // SAFETY: both strings are nul-terminated and outlive the call; the
            // filter for a global name is one string, as passed.
            unsafe { sandbox_check(pid, c"mach-lookup".as_ptr(), kind, name.as_ptr()) }
        };
        check(&self.allowed) == 0 && check(&self.refused) == 1
    }

    /// The live processes the run's sandbox holds, the companion's own
    /// children and those that left them alike.
    #[cfg(test)]
    pub(crate) fn members(&self) -> std::io::Result<Vec<Pid>> {
        Ok(others()?
            .into_iter()
            .filter(|&pid| alive(pid) && self.holds(pid))
            .filter_map(Pid::from_raw)
            .collect())
    }

    /// Kills every live process the run's sandbox holds. Whether any was
    /// found: those killed may not have exited yet, so the caller looks again.
    ///
    /// Each is killed as soon as it is found, not after the whole table is
    /// read: a program that forks and lets its parent exit, over and over,
    /// has a new id by then, and the old one is gone. One born just after the
    /// table was read is missed by that reading, so none is taken as none
    /// only after several readings in a row.
    pub(crate) fn kill(&self) -> std::io::Result<bool> {
        let mut found = false;
        for _ in 0..3 {
            found |= self.kill_once()?;
        }
        Ok(found)
    }

    fn kill_once(&self) -> std::io::Result<bool> {
        let mut found = false;
        // The system lists the newest first, so a program forking away is
        // looked at moments after the reading.
        for pid in others()? {
            // Its sandbox is asked last, just before the signal, so an id
            // freed and taken by another program meanwhile is very unlikely
            // to be signalled.
            if !(alive(pid) && self.holds(pid)) {
                continue;
            }
            let Some(pid) = Pid::from_raw(pid) else {
                continue;
            };
            found = true;
            match rustix::process::kill_process(pid, Signal::KILL) {
                Ok(()) | Err(Errno::SRCH) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(found)
    }
}

/// Every process on the computer but the companion itself.
fn others() -> std::io::Result<Vec<libc::pid_t>> {
    let own = std::process::id();
    let mut pids = all_processes()?;
    pids.retain(|&pid| pid > 0 && u32::try_from(pid).ok() != Some(own));
    Ok(pids)
}

/// Every process on the computer, by id.
fn all_processes() -> std::io::Result<Vec<libc::pid_t>> {
    let mut pids = vec![0 as libc::pid_t; 2048];
    loop {
        let capacity = c_int::try_from(std::mem::size_of_val(pids.as_slice()))
            .map_err(std::io::Error::other)?;
        // SAFETY: the pointer and size describe `pids`, which outlives the call.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), capacity) };
        let count = usize::try_from(count).map_err(|_| std::io::Error::last_os_error())?;
        if count < pids.len() {
            pids.truncate(count);
            return Ok(pids);
        }
        if pids.len() >= 1 << 20 {
            return Err(std::io::Error::other("Too many processes to read"));
        }
        let doubled = pids.len() * 2;
        pids.resize(doubled, 0);
    }
}

/// Whether `pid` is a process that hasn't exited. One that has gone, or
/// can't be read, is taken for gone: a live one of the companion's own user
/// can be read.
fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: an all-zero proc_bsdinfo is valid: it holds only integers and
    // byte arrays.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let Ok(size) = c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()) else {
        return false;
    };
    // SAFETY: the pointer and size describe `info`, which outlives the call.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    read == size && info.pbi_status != ZOMBIE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::BufRead,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    fn name() -> String {
        format!("app.ophio.test.{}.{:?}", std::process::id(), Instant::now())
            .replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "")
    }

    /// Starts `line` under a profile that allows `name`, and returns the id of
    /// a sleeper it detached into a session of its own.
    fn detached_in(name: &str) -> (std::process::Child, Pid) {
        let profile = format!(
            "(version 1)(deny default)(import \"system.sb\")(allow process-fork process-exec)\
             (allow file-read*)(allow mach-lookup (global-name \"{name}\"))"
        );
        let mut leader = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c"])
            .arg("/usr/bin/perl -e 'use POSIX; if (fork) { exit 0 } POSIX::setsid(); print \"$$\\n\"; STDOUT->flush; sleep 60' &")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(leader.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let pid = Pid::from_raw(line.trim().parse().unwrap()).unwrap();
        (leader, pid)
    }

    #[test]
    fn a_process_that_left_its_session_is_found_by_its_sandbox_and_ended() {
        let name = name();
        let marker = Marker::new(&name).unwrap();
        let (mut leader, stray) = detached_in(&name);
        leader.wait().unwrap();
        assert!(marker.members().unwrap().contains(&stray));
        // Another run's marker doesn't find it, and nor does this one find
        // a program outside any sandbox.
        let other = Marker::new(&format!("{name}.other")).unwrap();
        assert!(!other.members().unwrap().contains(&stray));
        let mut outside = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let outsider = Pid::from_raw(i32::try_from(outside.id()).unwrap()).unwrap();
        assert!(!marker.members().unwrap().contains(&outsider));
        let deadline = Instant::now() + Duration::from_secs(5);
        while marker.kill().unwrap() {
            assert!(Instant::now() < deadline, "the stray outlived its kill");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!marker.members().unwrap().contains(&stray));
        assert!(
            outside.try_wait().unwrap().is_none(),
            "the outsider was ended"
        );
        outside.kill().unwrap();
        outside.wait().unwrap();
    }

    /// A program that forks and lets its parent exit, again and again, has a
    /// new id every moment; each is killed as soon as it is seen.
    #[test]
    fn a_program_that_keeps_forking_away_from_its_id_is_still_ended() {
        let name = name();
        let marker = Marker::new(&name).unwrap();
        let profile = format!(
            "(version 1)(deny default)(import \"system.sb\")(allow process-fork process-exec)\
             (allow file-read*)(allow mach-lookup (global-name \"{name}\"))"
        );
        // The name in its script lets the system's own list find it; it stops
        // by itself after half a minute, should the test fail.
        let mut leader = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c"])
            .arg(format!("/usr/bin/perl -e 'use POSIX; POSIX::setsid(); my $end = time + 30; while (time < $end) {{ fork && exit }} # {name}' &"))
            .spawn()
            .unwrap();
        leader.wait().unwrap();
        let running = || {
            Command::new("/usr/bin/pgrep")
                .args(["-f", &name])
                .output()
                .unwrap()
                .status
                .success()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !running() {
            assert!(Instant::now() < deadline, "the loop never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while marker.kill().unwrap() {
            assert!(Instant::now() < deadline, "the loop outlived its kill");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(!running(), "the loop was taken for ended while it ran");
    }

    #[test]
    fn a_sandbox_that_allows_every_name_is_not_taken_for_the_run_s() {
        let name = name();
        let marker = Marker::new(&name).unwrap();
        let mut open = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(allow default)", "/bin/sleep", "30"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let pid = Pid::from_raw(i32::try_from(open.id()).unwrap()).unwrap();
        assert!(!marker.members().unwrap().contains(&pid));
        open.kill().unwrap();
        open.wait().unwrap();
    }
}
