//! Processes that cannot be mistaken for a later one with the same number.

#![forbid(unsafe_code)]

use crate::{Error, Result, sys};
use serde::{Deserialize, Serialize};

/// A process, named by its number and by when it started.
///
/// Numbers are used again after a while. A record that only had the number would keep a slot or a
/// lease alive for whoever gets that number next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    /// The process id.
    pub pid: u32,
    /// When it started, as the kernel tells it. Only good for comparing.
    pub started: String,
}

impl Process {
    /// This process.
    ///
    /// # Errors
    ///
    /// If the kernel does not say when it started.
    pub fn current() -> Result<Self> {
        Self::find(std::process::id())
    }

    /// The process that started this one.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if it has ended in the meantime.
    pub fn parent() -> Result<Self> {
        Self::find(std::os::unix::process::parent_id())
    }

    /// The running process with this number.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if there is none.
    pub fn find(pid: u32) -> Result<Self> {
        let info = look(pid).map_err(Error::io(format!("look at process {pid}")))?;
        let info = info.ok_or_else(|| Error::NotFound(format!("no process {pid} is running")))?;
        let started = info.started;
        Ok(Self { pid, started })
    }

    /// True while it runs. A process that has ended and was not collected yet does not count.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        match look(self.pid) {
            Ok(info) => info.is_some_and(|info| info.started == self.started),
            // Not being allowed to look is no proof that nobody is there.
            Err(_) => true,
        }
    }

    /// The name of its program, such as `zsh`, for people to read.
    #[must_use]
    pub fn name(&self) -> Option<String> {
        let info = look(self.pid).ok().flatten()?;
        (info.started == self.started).then_some(info.name)
    }
}

fn look(pid: u32) -> std::io::Result<Option<sys::ProcessInfo>> {
    match i32::try_from(pid) {
        Ok(pid) if pid > 0 => sys::process(pid),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn lives_until_it_ends() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let process = Process::find(child.id()).unwrap();
        assert!(process.is_alive());
        assert_eq!(process.name().as_deref(), Some("sleep"));
        assert_ne!(process, Process::current().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!process.is_alive());
        assert!(matches!(
            Process::find(process.pid),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn a_zombie_does_not_live() {
        let mut child = Command::new("true").spawn().unwrap();
        while !sys::has_exited(&child).unwrap() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(Process::find(child.id()).is_err());
        child.wait().unwrap();
    }

    #[test]
    fn somebody_else_with_the_same_number() {
        let mut process = Process::current().unwrap();
        process.started.push('1');
        assert!(!process.is_alive());
        assert_eq!(process.name(), None);
        for pid in [0, u32::MAX] {
            assert!(Process::find(pid).is_err());
        }
    }
}
