//! Keeps caches small: what was not used for the longest time goes first.

#![forbid(unsafe_code)]

use crate::{
    Attempt, Cleanup, Error, Name, Result, StateDir,
    protect::CacheDir,
    state::usable,
    tree::{Tree, Unit},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// What to clean, and what may stay.
#[derive(Clone, Debug, Default)]
pub struct GcSpec {
    /// The caches. Each is checked before anything is touched.
    pub dirs: Vec<PathBuf>,
    /// How much all of them may take up together, in bytes.
    pub max_bytes: Option<u64>,
    /// How long something may stay without being used.
    pub max_age: Option<Duration>,
    /// Keep or remove everything right below a cache as a whole, for caches whose files need each
    /// other.
    pub whole_entries: bool,
    /// Only say what would happen.
    pub dry_run: bool,
    /// Slots that must be free. `None` stands for all.
    pub guards: Option<Vec<Name>>,
}

/// What happened to one cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanedDir {
    /// Where it is.
    pub path: PathBuf,
    /// How much space it took up, in bytes.
    pub bytes_before: u64,
    /// How much of that was removed.
    pub bytes_removed: u64,
    /// How many files it had.
    pub files_before: u64,
    /// How many of them were removed.
    pub files_removed: u64,
    /// Checkouts, secrets, devices and other file systems in it, which are never touched.
    pub skipped: u64,
    /// Files that were to be removed but were not, because somebody used them just now or because
    /// the system said no.
    pub kept: u64,
}

/// Removes what is too old, and then what was not used for the longest time until the rest fits.
///
/// `state` is the path of the [`StateDir`]. Does not wait: a slot in use is an
/// [`Obstacle`](crate::Obstacle). A dry run needs no slot and no state, as it changes nothing.
///
/// # Errors
///
/// [`Error::Refused`] if one of the folders is not a cache. Then none of them is touched. Also if
/// the state folder is not usable, as for [`StateDir::open`].
pub fn clean(state: &Path, spec: &GcSpec) -> Attempt<Vec<CleanedDir>> {
    let state = usable(state)?;
    let locks = if spec.dry_run {
        // Not even an empty folder is left behind.
        StateDir::find(&state)?;
        None
    } else {
        Some(StateDir::open(&state)?)
    };
    let open = |path: &PathBuf| CacheDir::open(path, &state);
    let caches = spec.dirs.iter().map(open).collect::<Result<Vec<_>>>()?;
    check_overlap(&caches)?;
    let _cleanup = match &locks {
        None => None,
        Some(locks) => match Cleanup::start(locks, spec.guards.as_deref())? {
            Ok(cleanup) => Some(cleanup),
            Err(obstacle) => return Ok(Err(obstacle)),
        },
    };
    let mut trees = Vec::new();
    for cache in caches {
        let shown = cache.path.display().to_string();
        let name = cache.path.file_name().unwrap_or_default();
        let tree = Tree::scan(cache.dir, name, spec.whole_entries);
        trees.push((
            cache.path,
            tree.map_err(Error::io(format!("list {shown}")))?,
        ));
    }
    let doomed = select(&trees, spec, now());
    Ok(Ok(sweep(&trees, &doomed, spec.dry_run)))
}

/// Seconds since 1970, as in the times of files.
fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A folder in another one would be counted twice.
fn check_overlap(caches: &[CacheDir]) -> Result<()> {
    for (i, one) in caches.iter().enumerate() {
        let mut others = caches.iter().enumerate().filter(|(j, _)| *j != i);
        if let Some((_, other)) = others.find(|(_, other)| one.contains(other)) {
            return Err(Error::refused(format!(
                "{} is in {}. Name only one of them",
                other.path.display(),
                one.path.display()
            )));
        }
    }
    Ok(())
}

/// Which units have to go, per tree.
fn select<'a>(trees: &'a [(PathBuf, Tree)], spec: &GcSpec, now: i64) -> Vec<Vec<&'a Unit>> {
    let units = trees.iter().enumerate();
    let mut units: Vec<_> = units
        .flat_map(|(i, (_, tree))| tree.units.iter().map(move |unit| (i, unit)))
        .collect();
    // The longest unused first. For equal times the largest, so that fewer have to go.
    units.sort_by_key(|(_, unit)| (unit.last_used, std::cmp::Reverse(unit.bytes)));
    let max_age = spec.max_age.map(|age| i64::try_from(age.as_secs()));
    let oldest = max_age.map(|age| now.saturating_sub(age.unwrap_or(i64::MAX)));
    let mut left: u64 = units.iter().map(|(_, unit)| unit.bytes).sum();
    let mut doomed: Vec<_> = trees.iter().map(|_| Vec::new()).collect();
    for (i, unit) in units {
        let is_too_old = oldest.is_some_and(|oldest| unit.last_used < oldest);
        // Something without a size does not make room for anything.
        let is_too_much = spec.max_bytes.is_some_and(|max| left > max) && unit.bytes > 0;
        if (is_too_old || is_too_much)
            && let Some(doomed) = doomed.get_mut(i)
        {
            left -= unit.bytes;
            doomed.push(unit);
        }
    }
    doomed
}

fn sweep(trees: &[(PathBuf, Tree)], doomed: &[Vec<&Unit>], dry_run: bool) -> Vec<CleanedDir> {
    let sweep_one = |((path, tree), doomed): (&(PathBuf, Tree), &Vec<&Unit>)| {
        // One file that cannot be removed is no reason to keep the others.
        let is_removed = |unit: &&&Unit| dry_run || tree.remove(unit).unwrap_or(false);
        let removed: Vec<&Unit> = doomed.iter().filter(is_removed).copied().collect();
        if !dry_run {
            tree.remove_empty_folders(removed.iter().copied());
        }
        let files = |units: &[&Unit]| units.iter().map(|unit| unit.files).sum();
        let files_removed = files(&removed);
        CleanedDir {
            path: path.clone(),
            bytes_before: tree.units.iter().map(|unit| unit.bytes).sum(),
            bytes_removed: removed.iter().map(|unit| unit.bytes).sum(),
            files_before: tree.units.iter().map(|unit| unit.files).sum(),
            files_removed,
            skipped: tree.skipped,
            kept: files(doomed) - files_removed,
        }
    };
    trees.iter().zip(doomed).map(sweep_one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{sys::Dir, testing::Scratch};
    use std::{
        fs::{self, File, FileTimes},
        os::unix::fs::symlink,
        path::Path,
    };

    const KB: usize = 1024;

    fn age(path: &Path, days: u64) {
        let time = SystemTime::now() - Duration::from_secs(days * 86_400);
        let times = FileTimes::new().set_accessed(time).set_modified(time);
        File::open(path).unwrap().set_times(times).unwrap();
    }

    struct Cache {
        scratch: Scratch,
        state: StateDir,
    }

    impl Cache {
        fn new() -> Self {
            let scratch = Scratch::new();
            fs::create_dir(scratch.path().join("cache")).unwrap();
            let state = StateDir::open(&scratch.path().join("state")).unwrap();
            Self { scratch, state }
        }

        fn root(&self) -> PathBuf {
            self.scratch.path().join("cache")
        }

        /// A file of 64 KB that was last used some days ago.
        fn file(&self, name: &str, days: u64) -> PathBuf {
            let path = self.root().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, vec![1; 64 * KB]).unwrap();
            age(&path, days);
            path
        }

        fn spec(&self) -> GcSpec {
            GcSpec {
                dirs: vec![self.root()],
                ..GcSpec::default()
            }
        }

        fn clean(&self, spec: &GcSpec) -> CleanedDir {
            clean(self.state.path(), spec).unwrap().unwrap().remove(0)
        }

        fn scan(&self, whole_entries: bool) -> Tree {
            let root = Dir::open(&self.root()).unwrap();
            Tree::scan(root, "cache".as_ref(), whole_entries).unwrap()
        }

        fn names(&self) -> Vec<String> {
            let mut names = Vec::new();
            let mut folders = vec![self.root()];
            while let Some(folder) = folders.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() {
                        folders.push(entry.path());
                    }
                    let path = entry.path();
                    let path = path.strip_prefix(self.root()).unwrap();
                    names.push(path.display().to_string());
                }
            }
            names.sort();
            names
        }
    }

    #[test]
    fn the_least_recently_used_go_first() {
        let cache = Cache::new();
        cache.file("a/old", 9);
        cache.file("a/older", 10);
        cache.file("b/oldest", 11);
        cache.file("c/new", 0);
        let mut spec = cache.spec();
        spec.max_bytes = Some(130 * KB as u64);
        spec.dry_run = true;
        let planned = cache.clean(&spec);
        assert_eq!(cache.names().len(), 7, "a dry run removes nothing");
        spec.dry_run = false;
        let done = cache.clean(&spec);
        assert_eq!(done, planned);
        assert_eq!((done.files_before, done.files_removed), (4, 2));
        assert_eq!(done.bytes_removed * 2, done.bytes_before);
        // The folder that became empty is gone as well.
        assert_eq!(cache.names(), ["a", "a/old", "c", "c/new"]);
        assert_eq!(cache.clean(&spec).files_removed, 0);
        spec.max_bytes = Some(0);
        cache.clean(&spec);
        assert!(cache.names().is_empty() && cache.root().exists());
    }

    #[test]
    fn age_alone_is_enough() {
        let cache = Cache::new();
        cache.file("new", 1);
        cache.file("old", 8);
        // Reading counts as using, even if nothing was written for long.
        let read = cache.file("read", 8);
        let times = FileTimes::new().set_accessed(SystemTime::now());
        File::open(read).unwrap().set_times(times).unwrap();
        let mut spec = cache.spec();
        spec.max_age = Some(Duration::from_secs(7 * 86_400));
        assert_eq!(cache.clean(&spec).files_removed, 1);
        assert_eq!(cache.names(), ["new", "read"]);
    }

    #[test]
    fn the_limit_is_for_all_caches_together() {
        let cache = Cache::new();
        let other = cache.scratch.path().join("other");
        fs::create_dir(&other).unwrap();
        cache.file("a", 5);
        cache.file("b", 1);
        fs::rename(cache.file("c", 3), other.join("c")).unwrap();
        let mut spec = cache.spec();
        spec.dirs.push(other.clone());
        spec.max_bytes = Some(70 * KB as u64);
        let done = clean(cache.state.path(), &spec).unwrap().unwrap();
        assert_eq!((done[0].files_removed, done[1].files_removed), (1, 1));
        assert_eq!(cache.names(), ["b"]);
        assert!(!other.join("c").exists() && other.exists());
        spec.dirs = vec![cache.root(), cache.scratch.path().join("cache/")];
        assert!(matches!(
            clean(cache.state.path(), &spec),
            Err(Error::Refused(_))
        ));
    }

    #[test]
    fn links_are_removed_and_never_followed() {
        let cache = Cache::new();
        let outside = cache.scratch.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("precious"), vec![1; 64 * KB]).unwrap();
        age(&outside.join("precious"), 99);
        symlink(&outside, cache.root().join("folder")).unwrap();
        symlink(outside.join("precious"), cache.root().join("file")).unwrap();
        cache.file("a", 9);
        for whole_entries in [false, true] {
            let mut spec = cache.spec();
            spec.max_bytes = Some(0);
            // The links are new, and what they lead to does not matter.
            spec.max_age = Some(Duration::from_secs(86_400));
            spec.whole_entries = whole_entries;
            cache.clean(&spec);
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_folder_that_becomes_a_link_is_not_followed() {
        let cache = Cache::new();
        let outside = cache.scratch.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("x"), "precious").unwrap();
        cache.file("inner/x", 9);
        let tree = cache.scan(false);
        // Between the listing and the removal, somebody puts a link in the way.
        fs::rename(cache.root().join("inner"), cache.root().join("moved")).unwrap();
        symlink(&outside, cache.root().join("inner")).unwrap();
        assert!(!tree.remove(&tree.units[0]).unwrap());
        assert!(outside.join("x").exists());
        assert!(cache.root().join("moved/x").exists());
    }

    #[test]
    fn what_was_used_just_now_stays() {
        let cache = Cache::new();
        let used = cache.file("used", 9);
        let replaced = cache.file("replaced", 9);
        let tree = cache.scan(false);
        age(&used, 0);
        let new = cache.file("new", 9);
        fs::rename(new, &replaced).unwrap();
        for unit in &tree.units {
            assert!(!tree.remove(unit).unwrap());
        }
        assert_eq!(cache.names(), ["replaced", "used"]);
    }

    #[test]
    fn checkouts_and_secrets_in_a_cache_stay() {
        let cache = Cache::new();
        for name in ["repo/.git/HEAD", "repo/src/main.rs", "keys/.env", "keys/x"] {
            cache.file(name, 99);
        }
        cache.file("deep/entry/.git", 99);
        for whole_entries in [true, false] {
            let mut spec = cache.spec();
            spec.max_bytes = Some(0);
            spec.whole_entries = whole_entries;
            let done = cache.clean(&spec);
            assert_eq!(done.skipped, 3);
            assert_eq!(done.files_removed, u64::from(!whole_entries));
        }
        let names = cache.names();
        assert!(names.contains(&"repo/src/main.rs".to_owned()));
        assert!(names.contains(&"keys/.env".to_owned()));
        assert!(names.contains(&"deep/entry/.git".to_owned()));
        assert!(!names.contains(&"keys/x".to_owned()));
    }

    #[test]
    fn a_name_is_judged_together_with_its_folder() {
        let cache = Cache::new();
        let secrets = [
            "a/gh/hosts.yml",
            "b/.config/gcloud/cred.db",
            "c/GH/Hosts.yml",
        ];
        for name in secrets
            .iter()
            .chain(&["a/gh/x", "b/.config/x", "c/hosts.yml"])
        {
            cache.file(name, 99);
        }
        let mut spec = cache.spec();
        spec.max_bytes = Some(0);
        for (whole_entries, removed) in [(true, 0), (false, 3)] {
            spec.whole_entries = whole_entries;
            let done = cache.clean(&spec);
            assert_eq!((done.skipped, done.files_removed), (3, removed));
        }
        assert!(secrets.iter().all(|name| cache.root().join(name).exists()));
        // The name of the cache itself counts, too.
        for (folder, name) in [("gh", "hosts.yml"), (".config", "gcloud/cred.db")] {
            let root = cache.scratch.path().join("tools").join(folder);
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), "secret").unwrap();
            spec.dirs = vec![root.clone()];
            for whole_entries in [true, false] {
                spec.whole_entries = whole_entries;
                assert_eq!(cache.clean(&spec).skipped, 1, "{folder}");
            }
            assert!(root.join(name).exists());
        }
    }

    #[test]
    fn a_secret_that_comes_after_the_scan_stays() {
        let cache = Cache::new();
        cache.file("entry/gh/x", 9);
        let tree = cache.scan(true);
        let late = cache.file("entry/gh/hosts.yml", 9);
        assert!(tree.remove(&tree.units[0]).is_err());
        assert!(late.exists());
    }

    #[test]
    fn one_folder_with_two_names_is_counted_once() {
        let cache = Cache::new();
        cache.file("inner/a", 9);
        let mut spec = cache.spec();
        let other = cache.scratch.path().join("CACHE");
        // Only where capital letters make no difference, as on most Macs.
        if other.exists() {
            for name in [other.clone(), other.join("inner"), other.join("INNER")] {
                spec.dirs = vec![cache.root(), name];
                let result = clean(cache.state.path(), &spec);
                assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
            }
        }
        spec.dirs = vec![cache.root().join("inner"), cache.root()];
        let result = clean(cache.state.path(), &spec);
        assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
    }

    #[test]
    fn whole_entries_stay_or_go_together() {
        let cache = Cache::new();
        cache.file("a/1", 9);
        cache.file("a/deep/2", 1);
        cache.file("b/1", 5);
        cache.file("b/deep/2", 5);
        age(&cache.root().join("a"), 9);
        for folder in ["b", "b/deep"] {
            age(&cache.root().join(folder), 5);
        }
        let mut spec = cache.spec();
        spec.whole_entries = true;
        spec.max_bytes = Some(200 * KB as u64);
        let done = cache.clean(&spec);
        assert_eq!((done.files_before, done.files_removed), (4, 2));
        assert_eq!(cache.names(), ["a", "a/1", "a/deep", "a/deep/2"]);
    }

    #[test]
    fn one_bad_folder_stops_everything() {
        let cache = Cache::new();
        cache.file("a", 9);
        let mut spec = cache.spec();
        spec.max_bytes = Some(0);
        spec.dirs.push("/".into());
        assert!(matches!(
            clean(cache.state.path(), &spec),
            Err(Error::Refused(_))
        ));
        assert_eq!(cache.names(), ["a"]);
    }
}
