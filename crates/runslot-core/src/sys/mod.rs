//! The only module with `unsafe` code. Each file covers one thing that std has no safe API for.
//!
//! | File | What |
//! | --- | --- |
//! | `dir` | Folders as handles: `openat`, `fstatat`, `unlinkat` |
//! | `gate` | A process that waits until it has been noted: `pre_exec` and a socket pair |
//! | `group` | Process groups: `kill`, `waitid` |
//! | `signals` | Signals as readable bytes: `sigaction` and a socket pair |
//! | `macos` | Mach memory statistics, `proc_pidinfo`, `kqueue` |
//! | `linux` | `inotify`. Memory and processes come from `/proc`, without `unsafe` |
//!
//! Everything goes through `libc`, so no struct layout or constant is written down here. What std
//! covers stays in std: `File::lock` (flock), `Command::process_group` (setpgid) and
//! `FileExt::read_at` (pread).

mod dir;
mod gate;
mod group;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod signals;

pub(crate) use dir::{Dir, Entry, Kind};
pub(crate) use gate::spawn_noted;
pub(crate) use group::{Group, has_exited};
pub(crate) use signals::{Signals, Wake};

#[cfg(target_os = "linux")]
pub(crate) use linux::{Watch, load, memory, process};
#[cfg(target_os = "macos")]
pub(crate) use macos::{Watch, load, memory, process};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("runslot supports macOS and Linux");

use libc::c_int;
use std::io;

/// Never follow a link in the last component, and never wait for a pipe to be written to.
pub(crate) const NO_SURPRISES: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;

/// Memory of this computer, in bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Memory {
    pub(crate) total: u64,
    pub(crate) free: u64,
    pub(crate) available: u64,
}

/// What the kernel knows about a running process.
#[derive(Clone, Debug)]
pub(crate) struct ProcessInfo {
    /// Differs between two processes that had the same number one after the other.
    pub(crate) started: String,
    pub(crate) name: String,
}

/// The effective user id of this process.
pub(crate) fn user_id() -> u32 {
    // SAFETY: `geteuid` takes nothing, cannot fail and has no side effects.
    unsafe { libc::geteuid() }
}

/// Turns the usual "-1 and errno" into a `Result`.
fn check(result: c_int) -> io::Result<c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Where this thread keeps its errno.
fn errno() -> *mut c_int {
    #[cfg(target_os = "macos")]
    // SAFETY: takes nothing and always returns this thread's errno.
    unsafe {
        libc::__error()
    }
    #[cfg(target_os = "linux")]
    // SAFETY: takes nothing and always returns this thread's errno.
    unsafe {
        libc::__errno_location()
    }
}
