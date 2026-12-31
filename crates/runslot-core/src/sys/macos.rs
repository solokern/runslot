//! macOS: Mach for memory, `libproc` for processes, `kqueue` for files.

use super::{Memory, ProcessInfo, check};
use libc::{c_int, pid_t};
use std::{
    fs::File,
    io,
    mem::MaybeUninit,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    path::Path,
    ptr,
    time::Duration,
};

/// Free pages, and available ones: free or inactive, which the kernel can reuse at once or after
/// writing them out.
pub(crate) fn memory() -> io::Result<Memory> {
    let mut pages = MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    let host = Host::new();
    // SAFETY: `pages` has room for `count` integers, which is how the call measures it.
    let result = unsafe {
        libc::host_statistics64(
            host.0,
            libc::HOST_VM_INFO64,
            pages.as_mut_ptr().cast(),
            &raw mut count,
        )
    };
    if result != libc::KERN_SUCCESS {
        return Err(io::Error::other(format!("host_statistics64: {result}")));
    }
    // SAFETY: all zeroes is a valid value, and the call filled in what this kernel knows.
    let pages = unsafe { pages.assume_init() };
    // SAFETY: `sysconf` takes a plain integer.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = u64::try_from(page).map_err(io::Error::other)?;
    let free = u64::from(pages.free_count) * page;
    Ok(Memory {
        total: total_memory()?,
        free,
        available: free + u64::from(pages.inactive_count) * page,
    })
}

/// A send right to the port of this computer. Each call to `mach_host_self` adds one.
struct Host(libc::mach_port_t);

#[allow(
    deprecated,
    reason = "libc points to another crate for these two, which is a lot for two functions"
)]
impl Host {
    fn new() -> Self {
        // SAFETY: takes nothing and cannot fail.
        Self(unsafe { libc::mach_host_self() })
    }
}

#[allow(deprecated, reason = "as above")]
impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: takes nothing and cannot fail.
        let task = unsafe { libc::mach_task_self() };
        // SAFETY: gives back the right that `new` got, once.
        let _ = unsafe { mach_port_deallocate(task, self.0) };
    }
}

unsafe extern "C" {
    /// From `mach/mach_port.h`. The one call here that `libc` does not have.
    fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> c_int;
}

fn total_memory() -> io::Result<u64> {
    let mut bytes = 0u64;
    let mut size = size_of::<u64>();
    // SAFETY: the name ends with a zero byte, and `size` is the size of `bytes`.
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &raw mut size,
            ptr::null_mut(),
            0,
        )
    };
    check(result)?;
    Ok(bytes)
}

/// The load averages of the last 1, 5 and 15 minutes.
pub(crate) fn load() -> io::Result<[f64; 3]> {
    let mut load = [0.0; 3];
    // SAFETY: there is room for three numbers.
    let count = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    if count == 3 {
        Ok(load)
    } else {
        Err(io::Error::other("the load average is not known"))
    }
}

/// `None` if there is no such process, or only what is left of one.
pub(crate) fn process(pid: pid_t) -> io::Result<Option<ProcessInfo>> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = c_int::try_from(size_of::<libc::proc_bsdinfo>()).map_err(io::Error::other)?;
    // SAFETY: `info` has room for `size` bytes.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ESRCH) => Ok(None),
            _ => Err(error),
        };
    }
    // SAFETY: all zeroes is a valid value, and the kernel has replaced all of it.
    let info = unsafe { info.assume_init() };
    if info.pbi_status == libc::SZOMB {
        return Ok(None);
    }
    let name = info.pbi_comm.iter().take_while(|&&c| c != 0);
    let name: Vec<u8> = name.map(|c| c.cast_unsigned()).collect();
    Ok(Some(ProcessInfo {
        started: format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec),
        name: String::from_utf8_lossy(&name).into_owned(),
    }))
}

/// Reports changes in one folder, and to one file.
#[derive(Debug)]
pub(crate) struct Watch(OwnedFd);

impl Watch {
    /// Reports when an entry appears, goes away or gets another name.
    pub(crate) fn folder(_path: &Path, folder: &File) -> io::Result<Self> {
        // SAFETY: takes nothing. The descriptor closes itself on exec.
        let fd = check(unsafe { libc::kqueue() })?;
        // SAFETY: the kernel just returned this descriptor, and nobody else knows of it.
        let watch = Self(unsafe { OwnedFd::from_raw_fd(fd) });
        watch.add(folder.as_raw_fd())?;
        Ok(watch)
    }

    /// Also reports when this file changes, for as long as it is open.
    pub(crate) fn file(&mut self, _path: &Path, file: &File) -> io::Result<()> {
        self.add(file.as_raw_fd())
    }

    fn add(&self, fd: RawFd) -> io::Result<()> {
        let change = libc::kevent {
            ident: usize::try_from(fd).map_err(io::Error::other)?,
            filter: libc::EVFILT_VNODE,
            // Clear: a change is reported once, and not until somebody has dealt with it.
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE
                | libc::NOTE_EXTEND
                | libc::NOTE_DELETE
                | libc::NOTE_RENAME
                | libc::NOTE_LINK,
            data: 0,
            udata: ptr::null_mut(),
        };
        // SAFETY: reads one live `kevent`, and has no room to write any.
        let result = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                &raw const change,
                1,
                ptr::null_mut(),
                0,
                ptr::null(),
            )
        };
        check(result).map(drop)
    }

    /// Sleeps until something has changed since the last call, or until `limit` has passed.
    pub(crate) fn wait(&self, limit: Duration) -> io::Result<()> {
        let limit = libc::timespec {
            tv_sec: libc::time_t::try_from(limit.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: limit.subsec_nanos().into(),
        };
        let mut event = MaybeUninit::<libc::kevent>::uninit();
        // SAFETY: reads no changes, has room for one event, and `limit` is alive.
        let result = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                ptr::null(),
                0,
                event.as_mut_ptr(),
                1,
                &raw const limit,
            )
        };
        match check(result) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_for_memory_leaves_no_ports_behind() {
        unsafe extern "C" {
            fn mach_port_get_refs(
                task: libc::mach_port_t,
                name: libc::mach_port_t,
                right: u32,
                refs: *mut u32,
            ) -> c_int;
        }
        let host = Host::new();
        let references = || {
            let mut count = 0;
            // SAFETY: takes nothing and cannot fail.
            #[allow(deprecated, reason = "as above")]
            let task = unsafe { libc::mach_task_self() };
            // SAFETY: the port is ours, 0 stands for send rights, and `count` is alive.
            let result = unsafe { mach_port_get_refs(task, host.0, 0, &raw mut count) };
            assert_eq!(result, 0);
            count
        };
        let before = references();
        for _ in 0..100 {
            memory().unwrap();
        }
        // Other tests may be asking at this moment.
        assert!(references() < before + 50);
    }
}
