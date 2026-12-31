//! A home folder of its own for every test, and ways to run the binary in it.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "not every test file uses everything"
)]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

pub struct Home(pub PathBuf);

pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Ran {
    pub fn new(output: Output) -> Self {
        Self {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    /// The one line that every command but `run` prints with `--json`.
    pub fn json(&self) -> Value {
        assert_eq!(self.out.lines().count(), 1, "{}{}", self.out, self.err);
        serde_json::from_str(&self.out).unwrap()
    }

    /// The last line of stderr, which is where the report of a run goes.
    pub fn report(&self) -> Value {
        serde_json::from_str(self.err.lines().last().unwrap()).unwrap()
    }
}

impl Home {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("runslot-test-{}-{id}", std::process::id());
        let folder = std::env::temp_dir().canonicalize().unwrap().join(name);
        fs::create_dir_all(folder.join("work")).unwrap();
        // The tests must not depend on how much memory this computer has to spare.
        let home = Self(folder);
        home.configure("");
        home
    }

    /// Writes the user's configuration.
    pub fn configure(&self, text: &str) {
        let text = format!("min_free_mem = 0\n{text}");
        self.write(".config/runslot/config.toml", &text);
    }

    /// The current folder of every command.
    pub fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    pub fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    pub fn state_dir(&self) -> PathBuf {
        let caches = if cfg!(target_os = "macos") {
            "Library/Caches"
        } else {
            ".cache"
        };
        self.0.join(caches).join("runslot")
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_runslot"));
        command
            .env("HOME", &self.0)
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("RUNSLOT_HELD")
            .stdin(Stdio::null())
            .current_dir(self.work());
        command
    }

    pub fn run(&self, args: &[&str]) -> Ran {
        Ran::new(self.command().args(args).output().unwrap())
    }

    pub fn script(&self, options: &[&str], script: &str) -> Ran {
        self.run(&with_script(options, script))
    }

    /// Starts something that goes on while the test does something else.
    pub fn start(&self, args: &[&str]) -> Child {
        let mut command = self.command();
        let command = command.args(args);
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().unwrap()
    }

    /// Starts a run that keeps its slots until the returned guard is dropped.
    pub fn hold(&self, options: &[&str]) -> Holding {
        let ready = self.0.join("holding");
        let _ = fs::remove_file(&ready);
        let script = format!("echo $$ > {}; exec sleep 60", ready.display());
        let child = self.start(&with_script(options, &script));
        let job = wait_for_lines(&ready, 1).remove(0);
        Holding { child, job }
    }

    /// Puts a script named `xcrun` in front of the real one.
    pub fn fake_xcrun(&self, script: &str) -> Command {
        use std::os::unix::fs::PermissionsExt;
        let xcrun = self.write("bin/xcrun", script);
        fs::set_permissions(&xcrun, fs::Permissions::from_mode(0o755)).unwrap();
        let mut command = self.command();
        command.env("PATH", format!("{}/bin:/usr/bin:/bin", self.0.display()));
        command
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Holding {
    pub child: Child,
    /// The process id of the command.
    pub job: String,
}

impl Drop for Holding {
    fn drop(&mut self) {
        send("-TERM", self.child.id());
        let _ = self.child.wait();
    }
}

fn with_script<'a>(options: &[&'a str], script: &'a str) -> Vec<&'a str> {
    [&["run"], options, &["--", "/bin/sh", "-c", script]].concat()
}

/// Sends a signal such as `-TERM`. Whether the process still exists does not matter.
pub fn send(signal: &str, pid: u32) {
    let mut kill = Command::new("kill");
    let kill = kill.args([signal, &pid.to_string()]).stderr(Stdio::null());
    let _ = kill.status().unwrap();
}

/// A zombie is dead. Nobody may have collected it yet.
pub fn is_alive(pid: &str) -> bool {
    if cfg!(target_os = "linux") {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        return stat
            .rsplit_once(") ")
            .is_some_and(|(_, state)| !state.starts_with('Z'));
    }
    let ps = Command::new("ps").args(["-o", "stat=", "-p", pid]).output();
    let state = String::from_utf8(ps.unwrap().stdout).unwrap();
    // `E` stands for one that has ended and that the kernel is clearing away.
    !state.trim().is_empty() && !state.contains(['Z', 'E'])
}

/// Waits for `count` lines in a file that a script writes.
pub fn wait_for_lines(path: &Path, count: usize) -> Vec<String> {
    let mut lines = Vec::new();
    until("the lines", || {
        let text = fs::read_to_string(path).unwrap_or_default();
        lines = text.lines().map(String::from).collect();
        text.ends_with('\n') && lines.len() >= count
    });
    lines
}

pub fn until(what: &str, mut is_so: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{what} never came"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
