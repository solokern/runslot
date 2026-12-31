//! `flock` with a time limit.

#![forbid(unsafe_code)]

use crate::clock::Deadline;
use std::{
    fs::{File, TryLockError},
    io,
    ops::Deref,
    sync::mpsc,
    thread,
    time::Duration,
};

/// Longer than anybody holds a lock just to look at it.
const GLANCE: Duration = Duration::from_millis(50);
/// Long enough to be forever.
const LONGEST: Duration = Duration::from_secs(366 * 24 * 3600);

/// Whether others can have the lock at the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Shared,
    Exclusive,
}

/// A file that is locked until this is dropped.
///
/// Closing a file is not enough for that. A process that another thread is about to start has a
/// copy of every open file until it runs its program, and the lock would last for as long.
#[derive(Debug)]
pub(crate) struct Locked(File);

impl Deref for Locked {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Locks the file, or returns it if somebody is in the way.
pub(crate) fn try_lock(file: File, mode: Mode) -> io::Result<Result<Locked, File>> {
    let locked = match mode {
        Mode::Shared => file.try_lock_shared(),
        Mode::Exclusive => file.try_lock(),
    };
    match locked {
        Ok(()) => Ok(Ok(Locked(file))),
        Err(TryLockError::WouldBlock) => Ok(Err(file)),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Waits for the lock. Returns `None` after the deadline.
///
/// The kernel wakes up whoever waits in `flock`, in order and without delay, but it has no time
/// limit. So a thread waits, and this one watches the clock. If time runs out, the thread stays
/// behind and lets go of the lock as soon as it gets it.
///
/// Even without any time, this waits for as long as somebody may be looking at the lock.
pub(crate) fn lock(file: File, mode: Mode, deadline: Deadline) -> io::Result<Option<Locked>> {
    let file = match try_lock(file, mode)? {
        Ok(locked) => return Ok(Some(locked)),
        Err(file) => file,
    };
    let left = deadline.left(LONGEST).unwrap_or_default().max(GLANCE);
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("flock".to_owned())
        .stack_size(64 * 1024)
        .spawn(move || {
            let locked = match mode {
                Mode::Shared => file.lock_shared(),
                Mode::Exclusive => file.lock(),
            };
            // If nobody wants it any more, dropping it unlocks the file.
            let _ = sender.try_send(locked.map(|()| Locked(file)));
        })?;
    match receiver.recv_timeout(left) {
        Ok(result) => result.map(Some),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::time::Instant;

    fn soon() -> Deadline {
        Deadline::after(Duration::from_millis(100))
    }

    #[test]
    fn waits_until_it_is_free_or_too_late() {
        let scratch = Scratch::new();
        let open = || File::create(scratch.path().join("lock")).unwrap();
        let held = lock(open(), Mode::Exclusive, soon()).unwrap().unwrap();
        assert!(try_lock(open(), Mode::Shared).unwrap().is_err());
        assert!(lock(open(), Mode::Shared, soon()).unwrap().is_none());

        let waiting = open();
        let waiter = thread::spawn(move || {
            let deadline = Deadline::after(Duration::from_secs(20));
            let got = lock(waiting, Mode::Exclusive, deadline).unwrap();
            (got.is_some(), Instant::now())
        });
        thread::sleep(Duration::from_millis(50));
        let released = Instant::now();
        drop(held);
        let (got, at) = waiter.join().unwrap();
        assert!(got && at.duration_since(released) < Duration::from_secs(1));
    }

    #[test]
    fn a_waiter_that_gave_up_does_not_keep_the_lock() {
        let scratch = Scratch::new();
        let open = || File::create(scratch.path().join("lock")).unwrap();
        let held = lock(open(), Mode::Exclusive, soon()).unwrap().unwrap();
        assert!(lock(open(), Mode::Exclusive, soon()).unwrap().is_none());
        drop(held);
        let deadline = Deadline::after(Duration::from_secs(20));
        assert!(lock(open(), Mode::Exclusive, deadline).unwrap().is_some());
    }

    #[test]
    fn a_copy_of_the_file_does_not_keep_the_lock() {
        let scratch = Scratch::new();
        let open = || File::create(scratch.path().join("lock")).unwrap();
        let held = lock(open(), Mode::Exclusive, soon()).unwrap().unwrap();
        let _copy = held.try_clone().unwrap();
        drop(held);
        assert!(try_lock(open(), Mode::Exclusive).unwrap().is_ok());
    }

    #[test]
    fn readers_share() {
        let scratch = Scratch::new();
        let open = || File::create(scratch.path().join("lock")).unwrap();
        let one = lock(open(), Mode::Shared, soon()).unwrap();
        let two = lock(open(), Mode::Shared, soon()).unwrap();
        assert!(one.is_some() && two.is_some());
        assert!(try_lock(open(), Mode::Exclusive).unwrap().is_err());
    }
}
