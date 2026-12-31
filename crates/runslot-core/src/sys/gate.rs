//! Holds a new process back until this one has taken note of it.
//!
//! `Command::spawn` returns when the program runs already. Whatever is written down after that comes
//! too late for a fast program, and never if this process is killed in between. So the new process
//! says who it is, and waits for an answer before it turns into the program.

use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{self, Child, Command},
    thread,
};

/// Starts the command, and calls `note` with its process id before its program runs.
///
/// The program never runs if `note` fails, or if this process ends before `note` is done. Whether
/// the program can be run at all only turns out after `note`.
pub(crate) fn spawn_noted<E>(
    mut command: Command,
    note: impl FnOnce(u32) -> Result<(), E>,
) -> Result<io::Result<Child>, E> {
    let (ours, theirs) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(e) => return Ok(Err(e)),
    };
    let ours_there = ours.as_raw_fd();
    let wait_for_answer = move || {
        // SAFETY: this is the copy that the new process has, and nothing in there uses it. With it,
        // the new process would keep its own line open and not notice the end of this one.
        let _ = unsafe { libc::close(ours_there) };
        (&theirs).write_all(&process::id().to_ne_bytes())?;
        (&theirs).read_exact(&mut [0])
    };
    // SAFETY: between `fork` and `exec`, only async-signal-safe functions are allowed. These are
    // `close`, `getpid`, `write` and `read`, and neither they nor their errors allocate memory.
    let _ = unsafe { command.pre_exec(wait_for_answer) };
    // `spawn` returns after the answer, so somebody else has to call it.
    thread::scope(move |scope| {
        // The command goes with the thread, and `theirs` with the command. So if there is no new
        // process, reading ends as well.
        let spawning = thread::Builder::new()
            .name("spawn".to_owned())
            .spawn_scoped(scope, move || command.spawn());
        let spawning = match spawning {
            Ok(spawning) => spawning,
            Err(e) => return Ok(Err(e)),
        };
        let mut id = [0; size_of::<u32>()];
        let noted = match (&ours).read_exact(&mut id) {
            Ok(()) => note(u32::from_ne_bytes(id)),
            // There is no new process, and `spawn` knows why.
            Err(_) => Ok(()),
        };
        // If the new process has been killed in the meantime, nobody needs the answer.
        let _ = match noted {
            Ok(()) => (&ours).write_all(&[1]),
            // Closing would not do: another process that is just being started may have a copy.
            Err(_) => ours.shutdown(Shutdown::Both),
        };
        let child = spawning.join();
        let child = child.unwrap_or_else(|_| Err(io::Error::other("starting it failed")));
        noted.map(|()| child)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Process, testing::Scratch};
    use std::{os::unix::process::ExitStatusExt, path::Path, time::Duration};

    fn touch(path: &Path) -> Command {
        let mut command = Command::new("touch");
        command.arg(path);
        command
    }

    #[test]
    fn nothing_happens_before_the_note() {
        let scratch = Scratch::new();
        let marker = scratch.path().join("marker");
        let mut noted = None;
        let child = spawn_noted(touch(&marker), |pid| {
            noted = Some(Process::find(pid)?);
            thread::sleep(Duration::from_millis(100));
            assert!(!marker.exists());
            Ok::<_, crate::Error>(())
        });
        let mut child = child.unwrap().unwrap();
        assert_eq!(noted.unwrap().pid, child.id());
        assert!(child.wait().unwrap().success());
        assert!(marker.exists());
    }

    #[test]
    fn the_program_is_still_the_process_that_was_noted() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let mut noted = None;
        let child = spawn_noted(command, |pid| {
            noted = Some(Process::find(pid)?);
            Ok::<_, crate::Error>(())
        });
        let mut child = child.unwrap().unwrap();
        let noted = noted.unwrap();
        assert_eq!(noted.name().as_deref(), Some("sleep"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!noted.is_alive());
    }

    #[test]
    fn what_cannot_be_noted_never_runs() {
        let scratch = Scratch::new();
        let marker = scratch.path().join("marker");
        let mut noted = 0;
        let result = spawn_noted(touch(&marker), |pid| {
            noted = pid;
            Err("disk full")
        });
        assert_eq!(result.unwrap_err(), "disk full");
        // It has ended and was collected, so nothing can come later.
        assert!(Process::find(noted).is_err());
        assert!(!marker.exists());
    }

    #[test]
    fn a_program_that_does_not_exist() {
        let result = spawn_noted(Command::new("no-such-program"), |_| Ok::<_, ()>(()));
        let error = result.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn killed_before_it_could_run() {
        let scratch = Scratch::new();
        let marker = scratch.path().join("marker");
        let child = spawn_noted(touch(&marker), |pid| {
            let pid = pid.to_string();
            let kill = Command::new("kill").args(["-KILL", &pid]).status();
            kill.map(drop)
        });
        let status = child.unwrap().unwrap().wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(!marker.exists());
    }
}
