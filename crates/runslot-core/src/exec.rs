//! Runs one command in its own process group.

#![forbid(unsafe_code)]

use crate::{
    Error, Process, Result,
    sys::{self, Group, Signals, Wake},
};
use std::{
    ffi::OsString,
    io::{self, IsTerminal},
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// The exit code for a run that hit its time limit, as in GNU `timeout`.
const TIMED_OUT: i32 = 124;
const NOT_EXECUTABLE: i32 = 126;
const NOT_FOUND: i32 = 127;
/// Whoever cancels a run may be about to kill this process too, so it does not linger.
const CANCEL_GRACE: Duration = Duration::from_secs(3);
/// How long to insist on KILL. The kernel may need a moment to clear away what it has ended.
const KILL_GRACE: Duration = Duration::from_secs(1);
/// The kernel reports the exit of a process, not of a group, so an ending group is polled.
const GROUP_POLL: Duration = Duration::from_millis(15);

/// What to run, and for how long.
#[derive(Clone, Debug)]
pub struct RunSpec {
    /// The program, looked up in `PATH`. Never a shell command line.
    pub program: OsString,
    /// Its arguments, passed on untouched.
    pub args: Vec<OsString>,
    /// Added to the environment that this process has.
    pub env: Vec<(OsString, OsString)>,
    /// The time limit. `None` waits forever.
    pub timeout: Option<Duration>,
    /// How long the group may take to end after TERM before it gets KILL.
    pub kill_after: Duration,
}

/// How a command ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The command's own code, 128+N when signal N ended it, 124 after a timeout, and 126 or 127
    /// if it could not be started.
    pub exit_code: i32,
    /// The signal that ended the command, or that cancelled the run.
    pub signal: Option<i32>,
    /// The time limit was reached.
    pub timed_out: bool,
    /// Why the command could not be started.
    pub not_started: Option<String>,
    /// Up to the exit, the timeout or the cancellation, without the time that cleaning up took.
    pub duration: Duration,
}

/// Runs the command and waits for it. Its input and output are those of this process.
///
/// `on_start` learns which process it is, before that does anything. If `on_start` fails, or if this
/// process is killed before it is done, the command never runs. Only after that does it turn out
/// whether the command can be started.
///
/// Signal handlers belong to the whole process, so a second call waits until the first is done.
/// While a call is active, HUP, INT, QUIT and TERM cancel the command instead of this process.
///
/// # Errors
///
/// If `on_start` fails, or if supervising does. The command is ended first. A command that cannot be
/// started is an [`Outcome`] with code 126 or 127.
pub fn run(spec: &RunSpec, on_start: &mut dyn FnMut(Process) -> Result<()>) -> Result<Outcome> {
    // A background group that reads from the terminal is stopped, and would hang.
    let input = if io::stdin().is_terminal() {
        Stdio::null()
    } else {
        Stdio::inherit()
    };
    supervise(spec, input, Stdio::inherit(), |command| {
        sys::spawn_noted(command, |pid| {
            // Somebody may have killed it already, and then there is nothing to write down.
            Process::find(pid).map_or(Ok(()), on_start)
        })
    })
}

/// Runs a program and returns what it prints, up to `max_bytes`.
#[cfg(target_os = "macos")]
pub(crate) fn capture(spec: &RunSpec, max_bytes: u64) -> Result<(Outcome, Vec<u8>)> {
    use std::{io::Read, sync::mpsc, thread};

    let (sender, receiver) = mpsc::sync_channel(1);
    let outcome = supervise(spec, Stdio::null(), Stdio::piped(), |mut command| {
        let mut child = command.spawn();
        let output = child.as_mut().ok().and_then(|child| child.stdout.take());
        if let Some(output) = output {
            thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = output.take(max_bytes).read_to_end(&mut bytes);
                let _ = sender.send(bytes);
            });
        }
        Ok(child)
    })?;
    if outcome.not_started.is_some() {
        return Ok((outcome, Vec::new()));
    }
    // Something that the program left running may keep the pipe open.
    let bytes = receiver.recv_timeout(Duration::from_secs(2));
    let bytes = bytes.map_err(io::Error::other);
    let bytes = bytes.map_err(Error::io(format!("read from {}", spec.program.display())))?;
    Ok((outcome, bytes))
}

fn supervise(
    spec: &RunSpec,
    input: Stdio,
    output: Stdio,
    spawn: impl FnOnce(Command) -> Result<io::Result<Child>>,
) -> Result<Outcome> {
    let mut signals = Signals::install().map_err(Error::io("watch for signals"))?;
    let start = Instant::now();
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .envs(spec.env.iter().map(|(name, value)| (name, value)))
        .stdin(input)
        .stdout(output)
        .process_group(0);
    let mut job = match spawn(command)? {
        Ok(leader) => Job::new(leader),
        Err(e) => {
            return Ok(Outcome {
                exit_code: match e.kind() {
                    io::ErrorKind::NotFound => NOT_FOUND,
                    _ => NOT_EXECUTABLE,
                },
                signal: None,
                timed_out: false,
                not_started: Some(format!("cannot run {}: {e}", spec.program.display())),
                duration: start.elapsed(),
            });
        }
    };
    let outcome = job.wait(spec, &mut signals, start);
    if outcome.is_err() {
        // Leave nothing running that nobody is watching.
        let _ = job.end(&mut signals, libc::SIGTERM, CANCEL_GRACE);
    }
    outcome.map_err(Error::io("supervise the command"))
}

/// The command, which leads a process group.
///
/// The group has the process id of its leader. The leader is not collected before everything else
/// is done, because until then the kernel gives that id to nobody else, and every signal to it
/// reaches this group or nobody.
struct Job {
    leader: Child,
    group: Option<Group>,
}

impl Job {
    fn new(leader: Child) -> Self {
        Self {
            group: Group::led_by(&leader),
            leader,
        }
    }

    fn wait(
        &mut self,
        spec: &RunSpec,
        signals: &mut Signals,
        start: Instant,
    ) -> io::Result<Outcome> {
        let ended = |exit_code, signal, timed_out, duration| Outcome {
            exit_code,
            signal,
            timed_out,
            not_started: None,
            duration,
        };
        loop {
            if sys::has_exited(&self.leader)? {
                let duration = start.elapsed();
                let status = self.leader.wait()?;
                let signal = status.signal();
                let code = status.code().unwrap_or(128 + signal.unwrap_or(0));
                return Ok(ended(code, signal, false, duration));
            }
            let duration = start.elapsed();
            let left = spec.timeout.map(|limit| limit.saturating_sub(duration));
            if left.is_some_and(|left| left.is_zero()) {
                self.end(signals, libc::SIGTERM, spec.kill_after)?;
                return Ok(ended(TIMED_OUT, None, true, duration));
            }
            if let Wake::Cancel(signal) = signals.wait(left)? {
                let duration = start.elapsed();
                self.end(signals, signal, spec.kill_after.min(CANCEL_GRACE))?;
                return Ok(ended(128 + signal, Some(signal), false, duration));
            }
        }
    }

    /// Asks the whole group to end, kills whatever is left after `grace`, and then collects the
    /// leader.
    fn end(&mut self, signals: &mut Signals, signal: i32, grace: Duration) -> io::Result<()> {
        let Some(group) = self.group else {
            return self.leader.kill();
        };
        group.signal(signal);
        // A stopped process only notices the signal once it continues.
        group.signal(libc::SIGCONT);
        if grace.is_zero() || !self.wait_for_group(group, signals, grace)? {
            let start = Instant::now();
            while start.elapsed() < KILL_GRACE {
                // Nobody can refuse KILL, but a process that is just being forked can miss it.
                group.signal(libc::SIGKILL);
                if self.wait_for_group(group, signals, GROUP_POLL)? {
                    break;
                }
            }
        }
        self.leader.try_wait().map(drop)
    }

    /// True once nothing in the group runs any more. A second Ctrl-C gives up early.
    fn wait_for_group(
        &self,
        group: Group,
        signals: &mut Signals,
        limit: Duration,
    ) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            if sys::has_exited(&self.leader)? && !group.has_members() {
                return Ok(true);
            }
            let left = limit.saturating_sub(start.elapsed());
            if left.is_zero()
                || signals.wait(Some(left.min(GROUP_POLL)))? == Wake::Cancel(libc::SIGINT)
            {
                return Ok(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(script: &str) -> Job {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).stdout(Stdio::piped());
        Job::new(command.process_group(0).spawn().unwrap())
    }

    /// Waits until the script says that it is ready.
    fn read_line(job: &mut Job) -> String {
        let mut line = String::new();
        let output = job.leader.stdout.take().unwrap();
        io::BufRead::read_line(&mut io::BufReader::new(output), &mut line).unwrap();
        line.trim().to_owned()
    }

    #[test]
    fn a_group_outlives_its_leader_until_it_is_ended() {
        for grace in [Duration::ZERO, Duration::from_millis(100)] {
            let mut signals = Signals::install().unwrap();
            // The leader obeys TERM at once, and the other member never does.
            let script = "(trap '' TERM; echo ready; while :; do sleep 1; done) & wait";
            // Not noticing the end takes all of the time in every round. A busy computer is only
            // slow in some of them.
            let is_noticed = (0..5).any(|_| {
                let mut job = start(script);
                assert_eq!(read_line(&mut job), "ready");
                let group = job.group.unwrap();
                let start = Instant::now();
                job.end(&mut signals, libc::SIGTERM, grace).unwrap();
                assert!(!group.has_members(), "{grace:?}");
                start.elapsed() < KILL_GRACE
            });
            assert!(is_noticed, "{grace:?}");
        }
    }

    #[test]
    fn what_keeps_forking_is_killed_too() {
        let mut signals = Signals::install().unwrap();
        let mut job = start("trap '' TERM; echo ready; while :; do sleep 5 & sleep 0.002; done");
        assert_eq!(read_line(&mut job), "ready");
        std::thread::sleep(Duration::from_millis(30));
        job.end(&mut signals, libc::SIGTERM, Duration::ZERO)
            .unwrap();
        assert!(!job.group.unwrap().has_members());
    }

    #[test]
    fn ending_what_has_ended_neither_fails_nor_waits() {
        let mut signals = Signals::install().unwrap();
        let mut job = start("exit 3");
        while !sys::has_exited(&job.leader).unwrap() {
            signals.wait(Some(GROUP_POLL)).unwrap();
        }
        let start = Instant::now();
        job.end(&mut signals, libc::SIGTERM, Duration::from_secs(9))
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(job.leader.wait().unwrap().code(), Some(3));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn captures_output() {
        let spec = |script: &str| RunSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![("NAME".into(), "value".into())],
            timeout: Some(Duration::from_secs(20)),
            kill_after: Duration::ZERO,
        };
        let (outcome, output) = capture(&spec("echo $NAME; exit 4"), 100).unwrap();
        assert_eq!((outcome.exit_code, output.as_slice()), (4, &b"value\n"[..]));
        let (_, output) = capture(&spec("echo 123456789"), 5).unwrap();
        assert_eq!(output, b"12345");
    }
}
