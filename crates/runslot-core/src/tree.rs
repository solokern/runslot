//! What is in a cache: a compact list of its files, and safe ways to remove some of them.

#![forbid(unsafe_code)]

use crate::{
    guard,
    sys::{Dir, Entry, Kind},
};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    io,
    path::Path,
};

/// Deeper than any cache. Every level has a folder open while its content is listed.
const MAX_DEPTH: usize = 128;

/// Something that is kept or removed as a whole: a file, or in some caches a folder.
#[derive(Clone, Debug)]
pub(crate) struct Unit {
    /// The position of its folder in [`Tree::folders`].
    folder: usize,
    name: OsString,
    entry: Entry,
    /// The space it takes up, with everything in it.
    pub(crate) bytes: u64,
    /// The number of files in it.
    pub(crate) files: u64,
    /// In seconds since 1970.
    pub(crate) last_used: i64,
}

/// A folder of the cache, found again by going down from the root.
#[derive(Debug)]
struct Folder {
    /// The root has none.
    parent: Option<usize>,
    name: OsString,
}

/// Everything in a cache that may be removed.
#[derive(Debug)]
pub(crate) struct Tree {
    root: Dir,
    folders: Vec<Folder>,
    pub(crate) units: Vec<Unit>,
    /// Checkouts, secrets, devices and other file systems, which are left alone.
    pub(crate) skipped: u64,
    device: u64,
}

impl Tree {
    /// Lists a cache. With `whole_entries`, everything right below its root is one unit.
    pub(crate) fn scan(root: Dir, whole_entries: bool) -> io::Result<Self> {
        let device = root.look()?.id.0;
        let handle = root.open_child(OsStr::new("."))?;
        let mut tree = Self {
            root,
            folders: vec![Folder {
                parent: None,
                name: OsString::new(),
            }],
            units: Vec::new(),
            skipped: 0,
            device,
        };
        if whole_entries {
            tree.scan_entries(&handle)?;
        } else {
            tree.scan_files(&handle, 0, 0)?;
        }
        Ok(tree)
    }

    fn scan_files(&mut self, dir: &Dir, folder: usize, depth: usize) -> io::Result<()> {
        for (name, entry) in self.list(dir)? {
            if entry.kind != Kind::Folder {
                self.units.push(Unit {
                    folder,
                    name,
                    entry,
                    bytes: entry.bytes,
                    files: 1,
                    last_used: entry.last_used,
                });
                continue;
            }
            let Some(child) = self.enter(dir, &name, depth)? else {
                continue;
            };
            self.folders.push(Folder {
                parent: Some(folder),
                name,
            });
            self.scan_files(&child, self.folders.len() - 1, depth + 1)?;
        }
        Ok(())
    }

    fn scan_entries(&mut self, dir: &Dir) -> io::Result<()> {
        for (name, entry) in self.list(dir)? {
            let mut unit = Unit {
                folder: 0,
                name,
                entry,
                bytes: entry.bytes,
                files: 1,
                last_used: entry.last_used,
            };
            if entry.kind == Kind::Folder {
                let Some(child) = self.enter(dir, &unit.name, 0)? else {
                    continue;
                };
                unit.files = 0;
                let skipped = self.skipped;
                self.add_up(&child, &mut unit, 1)?;
                // Something in it has to stay, and so the whole entry does.
                if self.skipped > skipped {
                    continue;
                }
            }
            self.units.push(unit);
        }
        Ok(())
    }

    fn add_up(&mut self, dir: &Dir, unit: &mut Unit, depth: usize) -> io::Result<()> {
        for (name, entry) in self.list(dir)? {
            unit.bytes += entry.bytes;
            unit.last_used = unit.last_used.max(entry.last_used);
            if entry.kind != Kind::Folder {
                unit.files += 1;
            } else if let Some(child) = self.enter(dir, &name, depth)? {
                self.add_up(&child, unit, depth + 1)?;
            }
        }
        Ok(())
    }

    /// The names in a folder that may be removed or looked into.
    fn list(&mut self, dir: &Dir) -> io::Result<Vec<(OsString, Entry)>> {
        let mut entries = Vec::new();
        for name in dir.names()? {
            // Whatever goes away in the meantime needs no cleaning.
            let Some(entry) = unless_gone(dir.look_at(&name))? else {
                continue;
            };
            let is_strange = entry.kind == Kind::Other || entry.id.0 != self.device;
            if is_strange || guard::is_secret_path(Path::new(&name)) {
                self.skipped += 1;
            } else {
                entries.push((name, entry));
            }
        }
        Ok(entries)
    }

    /// Opens a folder, unless it is a checkout: the files of a repository are not a cache, even if
    /// somebody cloned it into one.
    fn enter(&mut self, dir: &Dir, name: &OsStr, depth: usize) -> io::Result<Option<Dir>> {
        let Some(child) = unless_gone(dir.open_child(name))? else {
            return Ok(None);
        };
        if depth >= MAX_DEPTH || child.look_at(OsStr::new(".git")).is_ok() {
            self.skipped += 1;
            return Ok(None);
        }
        Ok(Some(child))
    }

    /// Removes a unit, unless it was used or replaced since it was listed. True if it is gone.
    pub(crate) fn remove(&self, unit: &Unit) -> io::Result<bool> {
        let Some(dir) = unless_gone(self.open(unit.folder))? else {
            return Ok(false);
        };
        let Some(now) = unless_gone(dir.look_at(&unit.name))? else {
            return Ok(false);
        };
        if now.id != unit.entry.id || now.last_used > unit.entry.last_used {
            return Ok(false);
        }
        if now.kind == Kind::Folder {
            self.remove_folder(&dir, &unit.name)?;
        } else {
            dir.remove_file(&unit.name)?;
        }
        Ok(true)
    }

    /// Removes a folder and everything in it. The scan has made sure that all of it may go.
    fn remove_folder(&self, dir: &Dir, name: &OsStr) -> io::Result<()> {
        let child = dir.open_child(name)?;
        if child.look()?.id.0 != self.device {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        for name in child.names()? {
            if child.look_at(&name)?.kind == Kind::Folder {
                self.remove_folder(&child, &name)?;
            } else {
                child.remove_file(&name)?;
            }
        }
        dir.remove_folder(name)
    }

    /// Removes the folders that these units have left empty, but never the root.
    pub(crate) fn remove_empty_folders<'a>(&self, removed: impl Iterator<Item = &'a Unit>) {
        let mut folders: HashSet<usize> = HashSet::new();
        for unit in removed {
            let mut next = Some(unit.folder);
            while let Some(folder) = next.filter(|folder| folders.insert(*folder)) {
                next = self.folders.get(folder).and_then(|f| f.parent);
            }
        }
        let mut folders: Vec<_> = folders.into_iter().collect();
        // A folder is always listed before what is in it.
        folders.sort_unstable_by(|a, b| b.cmp(a));
        for folder in folders {
            if let Some(Folder {
                parent: Some(parent),
                name,
            }) = self.folders.get(folder)
                && let Ok(dir) = self.open(*parent)
            {
                // This fails for a folder with something in it, which is the point.
                let _ = dir.remove_folder(name);
            }
        }
    }

    /// Goes down from the root, one folder at a time, and never through a link.
    fn open(&self, folder: usize) -> io::Result<Dir> {
        let mut names = Vec::new();
        let mut next = self.folders.get(folder);
        while let Some(Folder {
            parent: Some(parent),
            name,
        }) = next
        {
            names.push(name);
            next = self.folders.get(*parent);
        }
        let root = self.root.open_child(OsStr::new("."))?;
        let mut names = names.into_iter().rev();
        names.try_fold(root, |dir, name| dir.open_child(name))
    }
}

/// Treats "not found" and "not a folder any more" as an answer.
fn unless_gone<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
