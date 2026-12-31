//! Process groups, and waiting for a leader without giving up its number.

use super::check;
use libc::{c_int, pid_t};
use std::{io, mem::MaybeUninit, process::Child};

/// The process group that a child leads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Group(pid_t);

impl Group {
    /// The group of a child that was started with `process_group(0)`.
    ///
    /// `None` for ids that `kill` would read as "my own group" or "every process".
    pub(crate) fn led_by(child: &Child) -> Option<Self> {
        let id = pid_t::try_from(child.id()).ok()?;
        (id > 1).then_some(Self(id))
    }

    /// Signals every member. True if there was one that could be signalled.
    ///
    /// Only call this while the leader has not been collected: until then its number, which is
    /// also that of the group, cannot belong to anybody else.
    pub(crate) fn signal(self, signal: c_int) -> bool {
        // SAFETY: `kill` takes plain integers and has no memory effects. `led_by` made sure that
        // the id is above 1, so the negated value names exactly one group.
        unsafe { libc::kill(-self.0, signal) == 0 }
    }

    /// True while a member still runs. Members that have ended but were not collected, such as the
    /// leader, do not count.
    #[cfg(target_os = "macos")]
    pub(crate) fn has_members(self) -> bool {
        // Signal 0 only asks. macOS refuses it when nobody but zombies would get it.
        self.signal(0)
    }

    /// True while a member still runs. Members that have ended but were not collected, such as the
    /// leader, do not count.
    #[cfg(target_os = "linux")]
    pub(crate) fn has_members(self) -> bool {
        // Linux accepts signals for zombies, so signal 0 finds the leader for as long as it is one.
        if !self.signal(0) {
            return false;
        }
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return true;
        };
        processes.flatten().any(|entry| {
            let pid = entry.file_name().to_str().and_then(|n| n.parse().ok());
            let stat = pid.and_then(|pid| super::linux::stat(pid).ok().flatten());
            stat.is_some_and(|stat| stat.group == self.0 && !stat.has_ended())
        })
    }
}

/// True once a child has ended. It stays a zombie, so that its number stays taken, until somebody
/// calls `Child::wait`.
pub(crate) fn has_exited(child: &Child) -> io::Result<bool> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    let options = libc::WEXITED | libc::WNOWAIT | libc::WNOHANG;
    // SAFETY: `info` has room for one `siginfo_t`. The other arguments are plain integers.
    let result = unsafe { libc::waitid(libc::P_PID, child.id(), info.as_mut_ptr(), options) };
    check(result)?;
    // SAFETY: all zeroes is a valid value, and the kernel may have replaced it with another one.
    let info = unsafe { info.assume_init() };
    // Without an event, this is still zero. macOS also reports a child that was merely stopped,
    // although nobody asked for that.
    let is_end = matches!(
        info.si_code,
        libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
    );
    Ok(is_end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::process::CommandExt, process::Command, thread, time::Duration};

    #[test]
    fn a_leader_that_has_ended_keeps_its_number() {
        let mut child = Command::new("true").process_group(0).spawn().unwrap();
        while !has_exited(&child).unwrap() {
            thread::sleep(Duration::from_millis(2));
        }
        // Asking does not collect it, and a zombie is not a member.
        assert!(has_exited(&child).unwrap());
        assert!(!Group::led_by(&child).unwrap().has_members());
        assert!(child.wait().unwrap().success());
        assert!(has_exited(&child).is_err());
    }

    #[test]
    fn a_stopped_leader_has_not_ended() {
        let mut child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = Group::led_by(&child).unwrap();
        assert!(group.signal(libc::SIGSTOP));
        thread::sleep(Duration::from_millis(100));
        assert!(!has_exited(&child).unwrap());
        assert!(group.signal(libc::SIGKILL));
        child.wait().unwrap();
    }

    #[test]
    fn a_running_leader_is_a_member() {
        let mut child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = Group::led_by(&child).unwrap();
        assert!(!has_exited(&child).unwrap());
        assert!(group.has_members());
        assert!(group.signal(libc::SIGKILL));
        child.wait().unwrap();
    }
}
