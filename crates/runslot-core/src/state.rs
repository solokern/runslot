//! The private folder that all copies of runslot share.

#![forbid(unsafe_code)]

use crate::{Error, Name, Result, guard, sys};
use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf, absolute},
};

const FOLDER_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
/// Any access for the group or for everybody.
const OTHERS: u32 = 0o077;
/// Records are short. Whoever writes more into one of these files did not mean well.
const MAX_BYTES: u64 = 256 * 1024;

/// A folder that only this user can enter, with one small file per slot and per pool.
///
/// Processes only see each other's slots and leases if they use the same folder.
#[derive(Clone, Debug)]
pub struct StateDir {
    path: PathBuf,
}

impl StateDir {
    /// `~/Library/Caches/runslot` on macOS. On Linux the first of `$XDG_RUNTIME_DIR/runslot`,
    /// `$XDG_CACHE_HOME/runslot` and `~/.cache/runslot`.
    ///
    /// # Errors
    ///
    /// If none of these variables holds an absolute path.
    pub fn default_path() -> Result<PathBuf> {
        let folder = |name| env::var_os(name).map(PathBuf::from);
        let caches = if cfg!(target_os = "macos") {
            [
                folder("HOME").map(|home| home.join("Library/Caches")),
                None,
                None,
            ]
        } else {
            [
                folder("XDG_RUNTIME_DIR"),
                folder("XDG_CACHE_HOME"),
                folder("HOME").map(|home| home.join(".cache")),
            ]
        };
        // The XDG specification says to ignore relative paths.
        let mut caches = caches.into_iter().flatten().filter(|p| p.is_absolute());
        let caches = caches.next();
        caches
            .map(|p| p.join("runslot"))
            .ok_or_else(|| Error::refused("HOME is not an absolute path, so pass --state-dir"))
    }

    /// Opens the folder and creates it if it is missing. It is made private if it is not and `path`
    /// is the default one.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] if the path is a link, a place for secrets, has `..` in it, or belongs to
    /// somebody else.
    /// Also if others can enter a folder that is not the default one: it may be shared on purpose.
    pub fn open(path: &Path) -> Result<Self> {
        let path = usable(path)?;
        let shown = path.display();
        if let Some(parent) = path.parent() {
            let context = || Error::io(format!("create {}", parent.display()));
            let mut builder = DirBuilder::new();
            builder.recursive(true).mode(FOLDER_MODE);
            builder.create(parent).map_err(context())?;
        }
        let is_new = match DirBuilder::new().mode(FOLDER_MODE).create(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(Error::io(format!("create {shown}"))(e)),
        };
        let handle = open_own_folder(&path)?;
        let meta = handle.metadata();
        let mode = meta.map_err(Error::io(format!("examine {shown}")))?.mode();
        // The umask may have taken away more than it should.
        let is_ours = is_new || Self::default_path().is_ok_and(|default| default == path);
        if is_ours && mode & 0o777 != FOLDER_MODE {
            let private = handle.set_permissions(Permissions::from_mode(FOLDER_MODE));
            private.map_err(Error::io(format!("make {shown} private")))?;
        } else if mode & OTHERS != 0 {
            return Err(open_to_others(&path));
        }
        Ok(Self { path })
    }

    /// Opens the folder if it exists, and changes nothing.
    ///
    /// # Errors
    ///
    /// As for [`StateDir::open`].
    pub fn find(path: &Path) -> Result<Option<Self>> {
        let path = usable(path)?;
        if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return Ok(None);
        }
        let meta = open_own_folder(&path)?.metadata();
        let meta = meta.map_err(Error::io(format!("examine {}", path.display())))?;
        if meta.mode() & OTHERS != 0 {
            return Err(open_to_others(&path));
        }
        Ok(Some(Self { path }))
    }

    /// Where the folder is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The names that have a file with this ending.
    pub(crate) fn names(&self, ending: &str) -> Result<Vec<Name>> {
        let context = || Error::io(format!("list {}", self.path.display()));
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path).map_err(context())? {
            let file = entry.map_err(context())?.file_name();
            let name = file.to_str().and_then(|file| file.strip_suffix(ending));
            names.extend(name.and_then(|name| name.parse().ok()));
        }
        names.sort();
        Ok(names)
    }

    /// Opens a file to lock it, and creates it if it is missing.
    pub(crate) fn open_lock(&self, file: &str) -> Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).mode(FILE_MODE);
        self.open_own_file(file, &options)
    }

    /// Opens a file for reading, if there is one.
    pub(crate) fn open_existing(&self, file: &str) -> Result<Option<File>> {
        match self.open_own_file(file, OpenOptions::new().read(true)) {
            Ok(file) => Ok(Some(file)),
            Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Replaces a file in one step, so that a reader sees either the old text or the new one. The
    /// caller holds a lock that keeps other writers away.
    pub(crate) fn replace(&self, file: &str, text: &[u8]) -> Result<()> {
        let context = || Error::io(format!("write {}", self.path.join(file).display()));
        let draft = format!("{file}.new");
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create(true)
            .truncate(true)
            .mode(FILE_MODE);
        let mut handle = self.open_own_file(&draft, &options)?;
        io::Write::write_all(&mut handle, text).map_err(context())?;
        fs::rename(self.path.join(draft), self.path.join(file)).map_err(context())
    }

    /// Refuses links, pipes, files of others and files with a second name somewhere else.
    fn open_own_file(&self, file: &str, options: &OpenOptions) -> Result<File> {
        let path = self.path.join(file);
        let shown = path.display();
        let opened = options.clone().custom_flags(sys::NO_SURPRISES).open(&path);
        let file = opened.map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => Error::refused(format!("{shown} is a symbolic link")),
            _ => Error::io(format!("open {shown}"))(e),
        })?;
        let meta = file
            .metadata()
            .map_err(Error::io(format!("examine {shown}")))?;
        if !meta.is_file() || meta.uid() != sys::user_id() || meta.nlink() > 1 {
            return Err(Error::refused(format!(
                "{shown} is not a plain file of this user, so runslot does not trust it"
            )));
        }
        if meta.mode() & OTHERS != 0 {
            let private = file.set_permissions(Permissions::from_mode(FILE_MODE));
            private.map_err(Error::io(format!("make {shown} private")))?;
        }
        Ok(file)
    }
}

/// Reads all of a small file.
pub(crate) fn read_all(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // Through `read_at`, because another handle may share the position in the file.
    let mut source = io::BufReader::new(Reading { file, offset: 0 }).take(MAX_BYTES);
    source.read_to_end(&mut bytes)?;
    Ok(bytes)
}

struct Reading<'a> {
    file: &'a File,
    offset: u64,
}

impl Read for Reading<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = std::os::unix::fs::FileExt::read_at(self.file, bytes, self.offset)?;
        self.offset += count as u64;
        Ok(count)
    }
}

/// The absolute path, unless it is a place for secrets. Creates nothing.
pub(crate) fn usable(path: &Path) -> Result<PathBuf> {
    let shown = path.display();
    // `missing/../x` leads nowhere until somebody creates `missing`, so no check could tell where.
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(Error::refused(format!("{shown} has `..` in it")));
    }
    let path = absolute(path).map_err(Error::io(format!("find {shown}")))?;
    // A folder above it may be a link. Find out where that leads before anything is created, and
    // look at all of it: `gcloud` is only a place for secrets if it ends up in `.config`.
    let real = path.ancestors().find_map(|above| {
        let missing = path.strip_prefix(above).ok()?;
        Some(fs::canonicalize(above).ok()?.join(missing))
    });
    if guard::is_secret_path(&path) || real.is_some_and(|p| guard::is_secret_path(&p)) {
        return Err(Error::refused(format!("{shown} is a place for secrets")));
    }
    Ok(path)
}

/// Refuses links, files, and folders of other users.
fn open_own_folder(path: &Path) -> Result<File> {
    let shown = path.display();
    let not_ours = || Error::refused(format!("{shown} is a link, or not a folder of this user"));
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(sys::NO_SURPRISES | libc::O_DIRECTORY)
        .open(path);
    let handle = opened.map_err(|e| match e.raw_os_error() {
        Some(libc::ELOOP | libc::ENOTDIR) => not_ours(),
        _ => Error::io(format!("open {shown}"))(e),
    })?;
    let meta = handle.metadata();
    let meta = meta.map_err(Error::io(format!("examine {shown}")))?;
    if meta.uid() == sys::user_id() {
        Ok(handle)
    } else {
        Err(not_ours())
    }
}

fn open_to_others(path: &Path) -> Error {
    Error::refused(format!(
        "other users can enter {}. Run chmod 700 on it, or pick another folder",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::os::unix::fs::symlink;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    fn is_refused<T>(result: &Result<T>) -> bool {
        matches!(result, Err(Error::Refused(_)))
    }

    #[test]
    fn everything_in_it_is_private() {
        let scratch = Scratch::new();
        let path = scratch.path().join("deep/state");
        assert!(StateDir::find(&path).unwrap().is_none());
        let state = StateDir::open(&path).unwrap();
        assert_eq!(mode(state.path()), 0o700);
        let file = state.open_lock("x.slot").unwrap();
        assert_eq!(mode(&path.join("x.slot")), 0o600);
        file.set_permissions(Permissions::from_mode(0o644)).unwrap();
        state.open_lock("x.slot").unwrap();
        assert_eq!(mode(&path.join("x.slot")), 0o600);
        state.replace("y.pool", b"text").unwrap();
        assert_eq!(mode(&path.join("y.pool")), 0o600);
        let text = state.open_existing("y.pool").unwrap().unwrap();
        assert_eq!(read_all(&text).unwrap(), b"text");
        assert!(state.open_existing("none").unwrap().is_none());
        assert_eq!(state.names(".slot").unwrap(), ["x".parse().unwrap()]);
        assert!(StateDir::find(&path).unwrap().is_some());
    }

    #[test]
    fn folders_that_are_not_ours_alone() {
        let scratch = Scratch::new();
        let path = |name: &str| scratch.path().join(name);
        fs::create_dir(path("shared")).unwrap();
        fs::set_permissions(path("shared"), Permissions::from_mode(0o755)).unwrap();
        assert!(is_refused(&StateDir::open(&path("shared"))));
        assert!(is_refused(&StateDir::find(&path("shared"))));
        assert_eq!(mode(&path("shared")), 0o755, "it was changed");
        symlink("shared", path("link")).unwrap();
        fs::write(path("file"), "").unwrap();
        fs::create_dir_all(path("home/.ssh")).unwrap();
        symlink("home/.ssh", path("harmless")).unwrap();
        for name in [
            "link",
            "file",
            "home/.ssh/state",
            "harmless/state",
            "missing/../state",
        ] {
            assert!(is_refused(&StateDir::open(&path(name))), "{name}");
            assert!(is_refused(&StateDir::find(&path(name))), "{name}");
        }
        assert!(!path("home/.ssh/state").exists());
        assert!(!path("missing").exists());
        // Nobody but root can own the root folder.
        if sys::user_id() != 0 {
            assert!(is_refused(&StateDir::find(Path::new("/"))));
        }
    }

    /// Neither half of such a pair gives the place away, and one of them does not exist yet.
    #[test]
    fn a_place_for_secrets_is_not_created() {
        let scratch = Scratch::new();
        let path = |name: &str| scratch.path().join(name);
        fs::create_dir_all(path(".config")).unwrap();
        symlink(".config", path("link")).unwrap();
        for name in [
            ".config/gcloud",
            ".config/gcloud/state",
            ".config/missing/../gcloud/state",
            "link/gcloud",
            "link/gcloud/state",
        ] {
            assert!(is_refused(&StateDir::open(&path(name))), "{name}");
            assert!(is_refused(&StateDir::find(&path(name))), "{name}");
            assert_eq!(fs::read_dir(path(".config")).unwrap().count(), 0, "{name}");
        }
        assert!(StateDir::open(&path("link/runslot")).is_ok());
    }

    #[test]
    fn planted_files_are_refused() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let victim = scratch.path().join("victim");
        fs::write(&victim, "precious").unwrap();
        symlink(&victim, state.path().join("a.slot")).unwrap();
        fs::hard_link(&victim, state.path().join("b.slot")).unwrap();
        fs::create_dir(state.path().join("c.slot")).unwrap();
        symlink(&victim, state.path().join("d.pool.new")).unwrap();
        for name in ["a.slot", "b.slot"] {
            assert!(is_refused(&state.open_lock(name)), "{name}");
            assert!(is_refused(&state.open_existing(name)), "{name}");
        }
        assert!(state.open_lock("c.slot").is_err());
        assert!(is_refused(&state.replace("d.pool", b"evil")));
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
    }
}
