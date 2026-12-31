//! Linux: `/proc` for memory and processes, `inotify` for files.

use super::{Memory, ProcessInfo, check};
use libc::pid_t;
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    time::Duration,
};

/// Where the limits of containers and services are.
const CGROUPS: &str = "/sys/fs/cgroup";

/// The memory of the computer, or of the container or service if that has less.
pub(crate) fn memory() -> io::Result<Memory> {
    let text = fs::read_to_string("/proc/meminfo")?;
    let host = parse_meminfo(&text)
        .ok_or_else(|| io::Error::other("/proc/meminfo is not in the usual format"))?;
    let own = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    // `0::/user.slice/x.service` is version 2 of cgroups. In a container it is just `0::/`.
    let own = own.lines().find_map(|line| line.strip_prefix("0::/"));
    let Some(own) = own.filter(|own| !own.contains("..")) else {
        return Ok(host);
    };
    let folder = Path::new(CGROUPS).join(own);
    let folders = folder.ancestors().take_while(|f| f.starts_with(CGROUPS));
    Ok(folders.filter_map(limit_of).fold(host, tighter))
}

/// Whichever leaves less room.
fn tighter(a: Memory, b: Memory) -> Memory {
    let total = a.total.min(b.total);
    Memory {
        total,
        free: a.free.min(b.free).min(total),
        available: a.available.min(b.available).min(total),
    }
}

/// `None` if this group has no limit of its own.
fn limit_of(group: &Path) -> Option<Memory> {
    let read = |name: &str| fs::read_to_string(group.join(name)).ok();
    let number = |name: &str| read(name)?.trim().parse::<u64>().ok();
    // Without a limit, this says `max`.
    let total = number("memory.max")?;
    let used = number("memory.current")?;
    // The page cache counts as used, but the kernel drops it when it needs to.
    let stat = read("memory.stat").unwrap_or_default();
    let cache = stat.lines().find_map(|l| l.strip_prefix("inactive_file "));
    let cache = cache.and_then(|n| n.parse().ok()).unwrap_or(0);
    let free = total.saturating_sub(used);
    Some(Memory {
        total,
        free,
        available: total.min(free + cache),
    })
}

fn parse_meminfo(text: &str) -> Option<Memory> {
    let field = |name: &str| {
        let line = text.lines().find_map(|line| line.strip_prefix(name))?;
        let kilobytes: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kilobytes * 1024)
    };
    Some(Memory {
        total: field("MemTotal:")?,
        free: field("MemFree:")?,
        available: field("MemAvailable:")?,
    })
}

/// The load averages of the last 1, 5 and 15 minutes.
pub(crate) fn load() -> io::Result<[f64; 3]> {
    let text = fs::read_to_string("/proc/loadavg")?;
    let mut numbers = text.split(' ').map_while(|n| n.parse::<f64>().ok());
    match (numbers.next(), numbers.next(), numbers.next()) {
        (Some(one), Some(five), Some(fifteen)) => Ok([one, five, fifteen]),
        _ => Err(io::Error::other("/proc/loadavg is not in the usual format")),
    }
}

/// `None` if there is no such process, or only what is left of one.
pub(crate) fn process(pid: pid_t) -> io::Result<Option<ProcessInfo>> {
    let Some(stat) = stat(pid)?.filter(|stat| !stat.has_ended()) else {
        return Ok(None);
    };
    // Time counts from the start of the computer, and a state folder may outlast that.
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    let boot = boot.split('-').next().unwrap_or_default();
    Ok(Some(ProcessInfo {
        started: format!("{boot}.{}", stat.started),
        name: stat.name,
    }))
}

/// A few fields of `/proc/<pid>/stat`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stat {
    name: String,
    state: char,
    pub(super) group: pid_t,
    /// In clock ticks since the start of the computer.
    started: u64,
}

impl Stat {
    pub(super) fn has_ended(&self) -> bool {
        matches!(self.state, 'Z' | 'X' | 'x')
    }
}

/// `None` if there is no such process.
pub(super) fn stat(pid: pid_t) -> io::Result<Option<Stat>> {
    let gone = |e: &io::Error| {
        e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
    };
    match fs::read(format!("/proc/{pid}/stat")) {
        Ok(line) => parse_stat(&String::from_utf8_lossy(&line))
            .map(Some)
            .ok_or_else(|| io::Error::other("/proc/<pid>/stat is not in the usual format")),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `17 (name) S 1 17 ...`. The name can have spaces and parentheses in it.
fn parse_stat(line: &str) -> Option<Stat> {
    let (head, tail) = line.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    // The numbers of the fields in `man 5 proc` start at 1, and the state is field 3.
    let mut fields = tail.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let group = fields.nth(1)?.parse().ok()?;
    let started = fields.nth(16)?.parse().ok()?;
    Some(Stat {
        name: name.to_owned(),
        state,
        group,
        started,
    })
}

/// Reports changes in one folder, and to one file.
#[derive(Debug)]
pub(crate) struct Watch {
    events: File,
    file: Option<i32>,
}

impl Watch {
    /// Reports when an entry appears, goes away or gets another name.
    pub(crate) fn folder(path: &Path, _folder: &File) -> io::Result<Self> {
        // SAFETY: takes plain flags.
        let fd = check(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        // SAFETY: the kernel just returned this descriptor, and nobody else knows of it.
        let events = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        let watch = Self { events, file: None };
        let changes = libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVE
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF;
        watch.add(path, changes | libc::IN_ONLYDIR)?;
        Ok(watch)
    }

    /// Also reports when this file changes. Only one file at a time.
    pub(crate) fn file(&mut self, path: &Path, _file: &File) -> io::Result<()> {
        if let Some(old) = self.file.take() {
            // SAFETY: takes plain integers. It fails if the old file is gone, which is fine.
            let _ = unsafe { libc::inotify_rm_watch(self.events.as_raw_fd(), old) };
        }
        self.file = Some(self.add(path, libc::IN_MODIFY | libc::IN_ATTRIB)?);
        Ok(())
    }

    fn add(&self, path: &Path, changes: u32) -> io::Result<i32> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let changes = changes | libc::IN_DONT_FOLLOW;
        // SAFETY: the path ends with a zero byte.
        check(unsafe { libc::inotify_add_watch(self.events.as_raw_fd(), path.as_ptr(), changes) })
    }

    /// Sleeps until something has changed since the last call, or until `limit` has passed.
    pub(crate) fn wait(&self, limit: Duration) -> io::Result<()> {
        let mut poll = libc::pollfd {
            fd: self.events.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Rounded up, because zero would return at once, again and again.
        let limit = limit.as_micros().div_ceil(1000);
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        // SAFETY: `poll` is one live `pollfd`.
        match check(unsafe { libc::poll(&raw mut poll, 1, limit) }) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(()),
            other => other?,
        };
        // What exactly has changed does not matter, because the caller looks at the files anyway.
        let mut bytes = [0u8; 4096];
        loop {
            match (&self.events).read(&mut bytes) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;

    #[test]
    fn reads_the_usual_formats() {
        let text = "MemTotal:       16384 kB\nMemFree:  1024 kB\nMemAvailable:   4096 kB\n";
        let memory = parse_meminfo(text).unwrap();
        assert_eq!(memory.total, 16 << 20);
        assert_eq!((memory.free, memory.available), (1 << 20, 4 << 20));
        assert!(parse_meminfo("MemTotal: 5 kB\n").is_none());

        let line = "17 (a) b (c)) Z 1 16 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987 20 21";
        let stat = parse_stat(line).unwrap();
        assert_eq!((stat.name.as_str(), stat.group), ("a) b (c)", 16));
        assert_eq!(stat.started, 987);
        assert!(stat.has_ended());
        assert_eq!(parse_stat("17 (a"), None);
    }

    #[test]
    fn a_container_has_less_than_the_computer() {
        let scratch = Scratch::new();
        let write = |name: &str, text: &str| fs::write(scratch.path().join(name), text).unwrap();
        write("memory.max", "max\n");
        write("memory.current", "700\n");
        assert!(limit_of(scratch.path()).is_none());
        write("memory.max", "1000\n");
        write("memory.stat", "anon 5\ninactive_file 200\n");
        let limit = limit_of(scratch.path()).unwrap();
        assert_eq!((limit.total, limit.free, limit.available), (1000, 300, 500));
        let host = Memory {
            total: 5000,
            free: 100,
            available: 4000,
        };
        let both = tighter(host, limit);
        assert_eq!((both.total, both.free, both.available), (1000, 100, 500));
    }
}
