//! Folders as open handles.
//!
//! A path is looked up again by every call that takes one, and somebody may put a link in its way
//! between two calls. Whoever deletes files has to be sure where they are, so here every step goes
//! from one open folder to a name in it, and no step follows a link.

use super::{check, errno};
use libc::{c_char, c_int};
use std::{
    ffi::{CStr, CString, OsStr, OsString},
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::{OsStrExt, OsStringExt},
    },
    path::{Component, Path},
    ptr::NonNull,
};

const FOLDER: c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
/// Enough to go through a folder. Listing the parents of a cache is not always allowed.
#[cfg(target_os = "linux")]
const PASS: c_int = libc::O_PATH;
#[cfg(target_os = "macos")]
const PASS: c_int = libc::O_SEARCH;

/// An open folder.
#[derive(Debug)]
pub(crate) struct Dir(OwnedFd);

/// What is behind a name in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
    Link,
    /// Sockets, pipes and devices.
    Other,
}

/// What is known about a name in a folder, or about the folder itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) kind: Kind,
    /// Device and inode, which tell two files apart whatever their names are.
    pub(crate) id: (u64, u64),
    pub(crate) owner: u32,
    /// The space it takes up on the disk. A file with several names counts in parts.
    pub(crate) bytes: u64,
    /// When it was last read or written, in seconds since 1970. For a folder, only writing counts:
    /// looking at what is in it is reading too, and a cleanup has to do that.
    pub(crate) last_used: i64,
}

impl Dir {
    /// Opens a folder by an absolute path. Fails if any part of the path is a link.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        // It would be looked for in the root folder.
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut dir = Self(open_at(libc::AT_FDCWD, c"/", FOLDER | PASS)?);
        for part in path.components() {
            match part {
                Component::RootDir => {}
                Component::Normal(name) => {
                    dir = Self(open_at(dir.fd(), &c_string(name)?, FOLDER | PASS)?);
                }
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
        }
        dir.open_child(OsStr::new("."))
    }

    /// Opens a folder in this one. Fails for a link.
    pub(crate) fn open_child(&self, name: &OsStr) -> io::Result<Self> {
        open_at(self.fd(), &c_string(name)?, FOLDER | libc::O_RDONLY).map(Self)
    }

    /// The names in this folder, without `.` and `..`, in no particular order.
    pub(crate) fn names(&self) -> io::Result<Vec<OsString>> {
        // The stream gets a handle of its own, because it closes it and moves its position.
        let own = self.open_child(OsStr::new("."))?;
        let stream = Stream::new(own.0)?;
        let mut names = Vec::new();
        while let Some(name) = stream.next()? {
            if name != "." && name != ".." {
                names.push(name);
            }
        }
        Ok(names)
    }

    /// Looks at a name in this folder, without following a link.
    pub(crate) fn look_at(&self, name: &OsStr) -> io::Result<Entry> {
        let name = c_string(name)?;
        let mut stat = MaybeUninit::<libc::stat>::uninit();
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        // SAFETY: the name ends with a zero byte, and `stat` has room for one `stat`.
        let result = unsafe { libc::fstatat(self.fd(), name.as_ptr(), stat.as_mut_ptr(), flags) };
        check(result)?;
        // SAFETY: the call succeeded, so the kernel has filled in `stat`.
        Ok(Entry::from(&unsafe { stat.assume_init() }))
    }

    /// Looks at this folder.
    pub(crate) fn look(&self) -> io::Result<Entry> {
        self.look_at(OsStr::new("."))
    }

    /// Removes a file or a link from this folder.
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        self.unlink(name, 0)
    }

    /// Removes an empty folder from this one.
    pub(crate) fn remove_folder(&self, name: &OsStr) -> io::Result<()> {
        self.unlink(name, libc::AT_REMOVEDIR)
    }

    fn unlink(&self, name: &OsStr, flags: c_int) -> io::Result<()> {
        let name = c_string(name)?;
        // SAFETY: the name ends with a zero byte. `unlinkat` never follows a link in the name.
        check(unsafe { libc::unlinkat(self.fd(), name.as_ptr(), flags) }).map(drop)
    }

    fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

impl From<&libc::stat> for Entry {
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_lossless,
        clippy::unnecessary_cast,
        clippy::useless_conversion,
        reason = "the width and sign of these fields differ between macOS and Linux"
    )]
    fn from(stat: &libc::stat) -> Self {
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => Kind::File,
            libc::S_IFDIR => Kind::Folder,
            libc::S_IFLNK => Kind::Link,
            _ => Kind::Other,
        };
        let names = match kind {
            Kind::Folder => 1,
            _ => (stat.st_nlink as u64).max(1),
        };
        Self {
            kind,
            id: (stat.st_dev as u64, stat.st_ino as u64),
            owner: stat.st_uid,
            // POSIX counts in blocks of 512 bytes, whatever the file system does.
            bytes: (stat.st_blocks.max(0) as u64) * 512 / names,
            last_used: match kind {
                Kind::Folder => stat.st_mtime as i64,
                _ => (stat.st_atime as i64).max(stat.st_mtime as i64),
            },
        }
    }
}

fn c_string(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(io::Error::from)
}

fn open_at(folder: RawFd, name: &CStr, flags: c_int) -> io::Result<OwnedFd> {
    // SAFETY: the name ends with a zero byte. Nothing is created, so there is no mode to pass.
    let fd = check(unsafe { libc::openat(folder, name.as_ptr(), flags) })?;
    // SAFETY: the kernel just returned this descriptor, and nobody else knows of it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A folder that is being listed.
struct Stream(NonNull<libc::DIR>);

impl Stream {
    fn new(folder: OwnedFd) -> io::Result<Self> {
        // SAFETY: the descriptor is an open folder.
        let stream = unsafe { libc::fdopendir(folder.as_raw_fd()) };
        let stream = NonNull::new(stream).ok_or_else(io::Error::last_os_error)?;
        // From here on the stream owns the descriptor, and `closedir` closes it.
        let _ = std::os::fd::IntoRawFd::into_raw_fd(folder);
        Ok(Self(stream))
    }

    fn next(&self) -> io::Result<Option<OsString>> {
        let errno = errno();
        // The end and an error look the same, except for errno.
        // SAFETY: a valid pointer to this thread's errno.
        unsafe { *errno = 0 };
        // SAFETY: the stream is open until `self` is dropped, and only this thread uses it.
        let entry = unsafe { libc::readdir(self.0.as_ptr()) };
        if entry.is_null() {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(0) => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: `readdir` returned an entry, which stays valid until the next call. Only the
        // address is taken, because the entry may be shorter than its type.
        let name: *const c_char = unsafe { (&raw const (*entry).d_name).cast() };
        // SAFETY: the kernel ends the name with a zero byte.
        let name = unsafe { CStr::from_ptr(name) };
        Ok(Some(OsString::from_vec(name.to_bytes().to_vec())))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the stream is open, and nobody uses it after this.
        let _ = unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn lists_and_removes() {
        let scratch = Scratch::new();
        let root = scratch.path();
        fs::write(root.join("a"), vec![1; 10_000]).unwrap();
        fs::create_dir(root.join("b")).unwrap();
        symlink("a", root.join("c")).unwrap();
        let dir = Dir::open(root).unwrap();
        for _ in 0..2 {
            let mut names = dir.names().unwrap();
            names.sort();
            assert_eq!(names, ["a", "b", "c"]);
        }
        let kind = |name: &str| dir.look_at(name.as_ref()).unwrap().kind;
        assert_eq!(
            [kind("a"), kind("b"), kind("c")],
            [Kind::File, Kind::Folder, Kind::Link]
        );
        assert!(dir.look_at("a".as_ref()).unwrap().bytes >= 10_000);
        assert!(dir.remove_file("b".as_ref()).is_err());
        dir.remove_folder("b".as_ref()).unwrap();
        dir.remove_file("c".as_ref()).unwrap();
        // The link is gone, and what it led to is not.
        assert_eq!(dir.names().unwrap(), ["a"]);
    }

    #[test]
    fn a_link_anywhere_in_the_path_is_an_error() {
        let scratch = Scratch::new();
        let root = scratch.path();
        fs::create_dir_all(root.join("real/inner")).unwrap();
        symlink("real", root.join("link")).unwrap();
        assert!(Dir::open(&root.join("real/inner")).is_ok());
        assert!(Dir::open(&root.join("link")).is_err());
        assert!(Dir::open(&root.join("link/inner")).is_err());
        assert!(Dir::open(&root.join("real/../real")).is_err());
        for relative in ["", ".", "tmp", "usr/bin"] {
            let error = Dir::open(Path::new(relative)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{relative:?}");
        }
        let dir = Dir::open(root).unwrap();
        assert!(dir.open_child("link".as_ref()).is_err());
        assert!(dir.open_child("real".as_ref()).is_ok());
    }

    #[test]
    fn a_file_with_two_names_counts_once() {
        let scratch = Scratch::new();
        fs::write(scratch.path().join("a"), vec![1; 64 * 1024]).unwrap();
        let dir = Dir::open(scratch.path()).unwrap();
        let alone = dir.look_at("a".as_ref()).unwrap().bytes;
        fs::hard_link(scratch.path().join("a"), scratch.path().join("b")).unwrap();
        let shared = dir.look_at("a".as_ref()).unwrap().bytes;
        assert_eq!(shared * 2, alone);
    }
}
