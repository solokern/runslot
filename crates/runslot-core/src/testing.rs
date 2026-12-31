//! A folder of its own for every test, and a process to watch.

#![forbid(unsafe_code)]

use crate::Process;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::Duration,
};

/// A `sleep` that has started. On Linux, a new process can have the name of its parent for a moment.
pub(crate) fn sleeper() -> Child {
    let child = Command::new("sleep").arg("30").spawn().unwrap();
    let name = || Process::find(child.id()).unwrap().name();
    while name().as_deref() != Some("sleep") {
        thread::sleep(Duration::from_millis(2));
    }
    child
}

pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("runslot-core-{}-{id}", std::process::id());
        // The path has no links in it, which macOS otherwise has in `/var`.
        let path = std::env::temp_dir().canonicalize().unwrap().join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
