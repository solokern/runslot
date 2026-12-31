//! Waits for a text in a file, woken up by the kernel.

#![forbid(unsafe_code)]

use crate::{
    Error, Result,
    clock::Deadline,
    guard,
    search::Search,
    sys::{self, Watch},
};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

/// Changes on network and shared folders, or through mapped memory, are not always reported. So
/// this also looks once a second, which costs a few system calls.
const HEARTBEAT: Duration = Duration::from_secs(1);

/// What to wait for.
#[derive(Clone, Debug)]
pub struct WaitSpec {
    /// The file. It does not have to exist yet, but its folder does.
    pub path: PathBuf,
    /// Any one of these texts will do. If there are none, the file only has to exist.
    pub texts: Vec<Vec<u8>>,
    /// Skip what is in the file at the start.
    pub only_new: bool,
}

/// What was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The position in [`WaitSpec::texts`]. `None` if there were none.
    pub text: Option<usize>,
    /// Where in the file the text starts, in bytes.
    pub offset: u64,
}

/// Waits until one of the texts is in the file. `None` stands for a timeout.
///
/// A file that is replaced or emptied in the meantime is read from its new start. However large
/// it is, only 64 KiB of it are in memory.
///
/// # Errors
///
/// [`Error::Refused`] for a path on the list of secrets, given directly or reached through a linked
/// folder, and for anything but a regular file. [`Error::NotFound`] if there is no such folder.
pub fn wait_for(spec: &WaitSpec, deadline: Deadline) -> Result<Option<Found>> {
    let shown = spec.path.display();
    let secret = || Error::refused(format!("{shown} looks like a secret file"));
    if guard::is_secret_path(&spec.path) {
        return Err(secret());
    }
    let (folder, name) = split(&spec.path)?;
    let path = folder.join(name);
    if guard::is_secret_path(&path) {
        return Err(secret());
    }
    let context = || Error::io(format!("watch {shown}"));
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(sys::NO_SURPRISES | libc::O_DIRECTORY)
        .open(&folder)
        .map_err(context())?;
    // Watching starts before looking, so nothing can happen between the two.
    let mut watch = Watch::folder(&folder, &handle).map_err(context())?;
    let mut search = Search::new(&spec.texts, 0);
    let mut current: Option<File> = None;
    let mut is_first_look = true;
    loop {
        let is_in_place = match &current {
            Some(file) => guard::leads_to(&path, file).map_err(context())?,
            None => false,
        };
        // After a rotation, the old file counts until there is a new one.
        if !is_in_place && let Some(file) = open(&path)? {
            if let Some(old) = &current
                && let Some(found) = search.scan(old, deadline).map_err(context())?
            {
                return Ok(Some(found.into()));
            }
            match watch.file(&path, &file) {
                // It is gone again.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other.map_err(context())?,
            }
            search.restart();
            if is_first_look && spec.only_new {
                let size = file.metadata().map_err(context())?.len();
                search = Search::new(&spec.texts, size);
            }
            current = Some(file);
        }
        is_first_look = false;
        if let Some(file) = &current {
            if spec.texts.is_empty() {
                return Ok(Some(Found {
                    text: None,
                    offset: 0,
                }));
            }
            if let Some(found) = search.scan(file, deadline).map_err(context())? {
                return Ok(Some(found.into()));
            }
        }
        let Some(pause) = deadline.left(HEARTBEAT) else {
            return Ok(None);
        };
        watch.wait(pause).map_err(context())?;
    }
}

impl From<crate::search::Match> for Found {
    fn from(found: crate::search::Match) -> Self {
        Self {
            text: Some(found.text),
            offset: found.offset,
        }
    }
}

/// The folder without any links in it, and the name of the file.
fn split(path: &Path) -> Result<(PathBuf, &std::ffi::OsStr)> {
    let shown = path.display();
    let name = path
        .file_name()
        .ok_or_else(|| Error::refused(format!("{shown} is not the path of a file")))?;
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    match fs::canonicalize(folder) {
        Ok(folder) => Ok((folder, name)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::NotFound(format!(
            "the folder {} does not exist",
            folder.display()
        ))),
        Err(e) => Err(Error::io(format!("find {}", folder.display()))(e)),
    }
}

fn open(path: &Path) -> Result<Option<File>> {
    match guard::open_regular(path) {
        Ok(file) => Ok(Some(file)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::{io::Write, os::unix::fs::symlink, thread, time::Instant};

    fn spec(path: PathBuf, text: &str) -> WaitSpec {
        WaitSpec {
            path,
            texts: vec![text.as_bytes().to_vec()],
            only_new: false,
        }
    }

    fn long() -> Deadline {
        Deadline::after(Duration::from_secs(20))
    }

    fn short() -> Deadline {
        Deadline::after(Duration::from_millis(150))
    }

    /// Runs `write` while somebody waits, and returns what they found and how long after.
    fn meanwhile(spec: WaitSpec, write: impl FnOnce()) -> (Option<Found>, Duration) {
        let waiter = thread::spawn(move || (wait_for(&spec, long()).unwrap(), Instant::now()));
        thread::sleep(Duration::from_millis(100));
        assert!(!waiter.is_finished(), "it did not wait");
        write();
        let written = Instant::now();
        let (found, at) = waiter.join().unwrap();
        (found, at.saturating_duration_since(written))
    }

    #[test]
    fn a_line_wakes_the_waiter_at_once() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        fs::write(&path, "compiling\n").unwrap();
        // The heartbeat would take up to a second. The best of a few is not disturbed by others.
        let best = (0..5).map(|_| {
            fs::write(&path, "compiling\n").unwrap();
            let mut log = OpenOptions::new().append(true).open(&path).unwrap();
            let (found, delay) = meanwhile(spec(path.clone(), "DONE"), || {
                log.write_all(b"DONE\n").unwrap();
            });
            assert_eq!(found.unwrap().offset, 10);
            delay
        });
        let best = best.min().unwrap();
        assert!(best < Duration::from_millis(100), "{best:?}");
    }

    #[test]
    fn files_that_come_later_or_are_replaced() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        let found = |offset| {
            Some(Found {
                text: Some(0),
                offset,
            })
        };
        let created = meanwhile(spec(path.clone(), "DONE"), || {
            fs::write(&path, "DONE").unwrap();
        });
        assert_eq!(created.0, found(0));
        fs::write(&path, "old").unwrap();
        let replaced = meanwhile(spec(path.clone(), "DONE"), || {
            fs::rename(&path, scratch.path().join("log.1")).unwrap();
            fs::write(&path, "new: DONE").unwrap();
        });
        assert_eq!(replaced.0, found(5));
        fs::write(&path, "a long line of the first run").unwrap();
        let emptied = meanwhile(spec(path.clone(), "DONE"), || {
            fs::write(&path, "DONE").unwrap();
        });
        assert_eq!(emptied.0, found(0));
    }

    #[test]
    fn the_end_of_a_rotated_file_counts() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        fs::write(&path, "going\n").unwrap();
        let (found, _) = meanwhile(spec(path.clone(), "DONE"), || {
            let mut log = OpenOptions::new().append(true).open(&path).unwrap();
            fs::rename(&path, scratch.path().join("log.1")).unwrap();
            log.write_all(b"DONE\n").unwrap();
        });
        assert_eq!(found.unwrap().offset, 6);
    }

    #[test]
    fn old_text_can_be_skipped() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        fs::write(&path, "DONE\n").unwrap();
        let mut spec = spec(path.clone(), "DONE");
        assert!(wait_for(&spec, short()).unwrap().is_some());
        spec.only_new = true;
        assert_eq!(wait_for(&spec, short()).unwrap(), None);
        let (found, _) = meanwhile(spec, || {
            let mut log = OpenOptions::new().append(true).open(&path).unwrap();
            log.write_all(b"DONE\n").unwrap();
        });
        assert_eq!(found.unwrap().offset, 5);
    }

    #[test]
    fn without_a_text_the_file_only_has_to_exist() {
        let scratch = Scratch::new();
        let mut spec = spec(scratch.path().join("log"), "");
        spec.texts.clear();
        assert_eq!(wait_for(&spec, short()).unwrap(), None);
        fs::write(&spec.path, "").unwrap();
        assert!(wait_for(&spec, short()).unwrap().is_some());
    }

    #[test]
    fn refuses_what_is_not_an_ordinary_log() {
        let scratch = Scratch::new();
        let path = |name: &str| scratch.path().join(name);
        fs::create_dir(path(".ssh")).unwrap();
        fs::write(path(".ssh/x"), "DONE").unwrap();
        fs::write(path("log"), "DONE").unwrap();
        symlink(".ssh", path("harmless")).unwrap();
        symlink("log", path("link")).unwrap();
        symlink("nothing", path("broken")).unwrap();
        let mkfifo = std::process::Command::new("mkfifo")
            .arg(path("pipe"))
            .status();
        assert!(mkfifo.unwrap().success());
        for name in [
            ".ssh/x",
            "harmless/x",
            "link",
            "broken",
            "pipe",
            ".env",
            ".",
            "..",
        ] {
            let result = wait_for(&spec(path(name), "DONE"), short());
            assert!(
                matches!(result, Err(Error::Refused(_))),
                "{name}: {result:?}"
            );
        }
        let missing = wait_for(&spec(path("no/log"), "DONE"), short());
        assert!(matches!(missing, Err(Error::NotFound(_))));
        // A link that appears while waiting is no better.
        let spec = spec(path("late"), "DONE");
        let waiter = thread::spawn(move || wait_for(&spec, long()));
        thread::sleep(Duration::from_millis(50));
        symlink("log", path("late")).unwrap();
        assert!(matches!(waiter.join().unwrap(), Err(Error::Refused(_))));
    }
}
