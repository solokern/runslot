//! Which folders may be cleaned: caches that somebody named, and nothing that looks precious.

#![forbid(unsafe_code)]

use crate::{Error, Result, guard, sys, sys::Dir};
use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf, absolute},
};

// All lists are in lower case, and so are the paths that they are compared with.
/// Nothing in these is anybody's cache.
const SYSTEM_TREES: [&str; 14] = [
    "/system",
    "/library",
    "/applications",
    "/usr",
    "/bin",
    "/sbin",
    "/etc",
    "/private/etc",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/lib",
    "/lib64",
];
/// There are caches in these, but they are not caches themselves. Neither are the folders right
/// below the root folder, whatever their names are.
const SYSTEM_FOLDERS: [&str; 10] = [
    "/private/var",
    "/private/tmp",
    "/private/var/folders",
    "/private/var/tmp",
    "/var/lib",
    "/var/cache",
    "/var/tmp",
    "/var/log",
    "/run/user",
    "/opt/homebrew",
];
/// Folders whose children are the home folders of people.
const HOMES: [&str; 3] = ["/users", "/home", "/var/home"];
/// Folders in a home folder that hold work and settings. Caches in them are fine.
const PERSONAL: [&str; 14] = [
    "desktop",
    "documents",
    "downloads",
    "library",
    "movies",
    "music",
    "pictures",
    "public",
    "videos",
    "applications",
    ".config",
    ".local",
    ".local/share",
    ".trash",
];
/// Of all that is in `~/Library`, only these hold caches.
const LIBRARY_CACHES: [&str; 3] = ["caches", "developer", "logs"];

/// A folder that is safe to clean.
#[derive(Debug)]
pub(crate) struct CacheDir {
    pub(crate) path: PathBuf,
    pub(crate) dir: Dir,
    /// Device and inode.
    id: (u64, u64),
}

impl CacheDir {
    /// Opens a folder if it passes every check. The state folder does not have to exist.
    pub(crate) fn open(path: &Path, state: &Path) -> Result<Self> {
        let shown = path.display();
        let refuse = |why: &str| Err(Error::refused(format!("{shown} {why}")));
        if path.components().any(|part| part == Component::ParentDir) {
            return refuse("has `..` in it");
        }
        let path = &absolute(path).map_err(Error::io(format!("find {shown}")))?;
        if guard::is_secret_path(path) {
            return refuse("is a place for secrets, or a Git folder");
        }
        if let Some(link) = first_link(path) {
            // Without a word about where it leads, which may be nobody's business.
            return refuse(&format!(
                "is a symlinked path: {} is a symbolic link. Name the folder itself",
                link.display()
            ));
        }
        let home = env::var_os("HOME").map(PathBuf::from);
        let home = home.filter(|home| home.is_absolute());
        // `/home` may be a link, and then the path of the cache has the other name.
        let real_home = home.as_ref().and_then(|home| fs::canonicalize(home).ok());
        if is_system(path) || home.iter().chain(&real_home).any(|h| is_personal(path, h)) {
            return refuse("is a system, home or personal folder, not a cache");
        }
        let context = || Error::io(format!("open {shown}"));
        let dir = Dir::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("{shown} does not exist")),
            std::io::ErrorKind::NotADirectory => Error::refused(format!("{shown} is no folder")),
            _ => context()(e),
        })?;
        let itself = dir.look().map_err(context())?;
        if itself.owner != sys::user_id() {
            return refuse("belongs to another user");
        }
        // Compared by identity, because the same folder can have several paths.
        let is_above = |other: &Path| other.ancestors().any(|p| id(p) == Some(itself.id));
        if home.as_deref().is_some_and(is_above) {
            return refuse("contains your home folder");
        }
        if is_above(state)
            || path
                .ancestors()
                .any(|p| id(p).is_some() && id(p) == id(state))
        {
            return refuse("contains the state of runslot. Name the caches in it one by one");
        }
        if dir.look_at(".git".as_ref()).is_ok() {
            return refuse("is a Git checkout, not a cache");
        }
        let (path, id) = (path.clone(), itself.id);
        Ok(Self { path, dir, id })
    }

    /// True if the other one is this folder or is in it. Their paths do not tell: on most Macs,
    /// `Cache` and `cache` are the same folder.
    pub(crate) fn contains(&self, other: &Self) -> bool {
        other.path.ancestors().any(|p| id(p) == Some(self.id))
    }
}

/// Follows links, so this is who is there in the end.
fn id(path: &Path) -> Option<(u64, u64)> {
    fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()))
}

/// The first part of the path that is a link.
fn first_link(path: &Path) -> Option<&Path> {
    let mut parts: Vec<_> = path.ancestors().collect();
    parts.reverse();
    let is_link = |p: &&Path| fs::symlink_metadata(p).is_ok_and(|meta| meta.is_symlink());
    parts.into_iter().find(is_link)
}

/// Most Macs do not tell capital letters from small ones.
fn lower(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}

fn is_system(path: &Path) -> bool {
    let path = lower(path);
    let is_homes_child = |homes: &&str| path.parent() == Some(Path::new(homes));
    // The root folder counts as one component.
    path.components().count() <= 2
        || SYSTEM_TREES.iter().any(|tree| path.starts_with(tree))
        || SYSTEM_FOLDERS
            .iter()
            .any(|folder| path == Path::new(folder))
        || HOMES.iter().any(is_homes_child)
        || path == Path::new("/var/home")
}

fn is_personal(path: &Path, home: &Path) -> bool {
    let (path, home) = (lower(path), lower(home));
    let Ok(inside) = path.strip_prefix(&home) else {
        return home.starts_with(&path);
    };
    let is_in_library = inside.strip_prefix("library").is_ok_and(|rest| {
        let first = rest.components().next();
        let first = first.map(|part| part.as_os_str().to_string_lossy().into_owned());
        !first.is_some_and(|name| LIBRARY_CACHES.contains(&name.as_str()))
    });
    inside == Path::new("") || is_in_library || PERSONAL.iter().any(|p| inside == Path::new(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::os::unix::fs::symlink;

    #[test]
    fn system_folders() {
        for path in [
            "/",
            "/tmp",
            "/anything",
            "/System/Library/Caches",
            "/Library/Caches",
            "/usr/local/cache",
            "/USR/lib",
            "/etc/x",
            "/private/etc/x",
            "/private/tmp",
            "/private/var/folders",
            "/var/cache",
            "/home/dev",
            "/Users/dev",
            "/users/Dev",
        ] {
            assert!(is_system(Path::new(path)), "{path}");
        }
        for path in [
            "/var/cache/ccache",
            "/private/tmp/x",
            "/home/dev/.ccache",
            "/Users/dev/Library/Caches/x",
            "/opt/caches/x",
        ] {
            assert!(!is_system(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn personal_folders() {
        let home = Path::new("/Users/dev");
        for path in [
            "/Users/dev",
            "/Users",
            "/users/DEV/documents",
            "/Users/dev/Library",
            "/Users/dev/Library/Mail/V10",
            "/Users/dev/Library/Application Support/x",
            "/Users/dev/.config",
            "/Users/dev/.local/share",
        ] {
            assert!(is_personal(Path::new(path), home), "{path}");
        }
        for path in [
            "/Users/dev/.cache/sccache",
            "/Users/dev/Library/Caches",
            "/Users/dev/Library/Developer/Xcode/DerivedData",
            "/Users/dev/Documents/project/target",
            "/Users/dev2/.cache",
            "/Users/dev/.ccache",
        ] {
            assert!(!is_personal(Path::new(path), home), "{path}");
        }
    }

    #[test]
    fn only_an_ordinary_cache_is_opened() {
        let scratch = Scratch::new();
        let path = |name: &str| scratch.path().join(name);
        let state = path("caches/state");
        for folder in [
            "caches/x",
            "repo/.git",
            "repo/target",
            ".ssh/x",
            "caches/state/x",
        ] {
            fs::create_dir_all(path(folder)).unwrap();
        }
        fs::write(path("file"), "").unwrap();
        symlink("caches", path("link")).unwrap();
        symlink(".ssh", path("harmless")).unwrap();
        assert!(CacheDir::open(&path("caches/x"), &state).is_ok());
        assert!(CacheDir::open(&path("repo/target"), &state).is_ok());
        for (name, why) in [
            ("caches/../caches/x", "`..`"),
            ("link", "symlinked path"),
            ("link/x", "symlinked path"),
            ("harmless", "symlinked path"),
            (".ssh/x", "secrets"),
            ("repo", "Git checkout"),
            ("repo/.git", "Git folder"),
            ("caches", "state of runslot"),
            ("caches/state", "state of runslot"),
            ("caches/state/x", "state of runslot"),
        ] {
            match CacheDir::open(&path(name), &state) {
                Err(Error::Refused(text)) => {
                    assert!(text.contains(why), "{name}: {text}");
                    let is_given_away = text.contains(".ssh") && !name.contains(".ssh");
                    assert!(!is_given_away, "{name}: {text}");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        let missing = CacheDir::open(&path("caches/none"), &state);
        assert!(matches!(missing, Err(Error::NotFound(_))));
        assert!(CacheDir::open(&path("file"), &state).is_err());
        // A state folder that is still to come counts as well.
        let later = path("caches/x/later/state");
        assert!(CacheDir::open(&path("caches/x"), &later).is_err());
        let home = env::var_os("HOME").map(PathBuf::from).unwrap();
        for folder in home.ancestors() {
            let result = CacheDir::open(folder, &state);
            assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
        }
    }
}
