//! Pools: a limited number of seats, each leased to a process until it ends.
//!
//! A slot is held by the runslot that runs a command. A lease outlives the command that asked for
//! it, so it names another process as its owner. Once that process is gone, the lease is worth
//! nothing, and nobody has to clean up after a crash.

#![forbid(unsafe_code)]

use crate::{
    Attempt, Error, Name, Obstacle, Process, Result, StateDir,
    clock::{Deadline, now_ms},
    guard,
    lock::{self, Locked, Mode},
    state,
    sys::{self, Watch},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::hash_map::RandomState,
    fs::{File, OpenOptions},
    hash::BuildHasher,
    io,
    os::unix::fs::OpenOptionsExt,
    time::Duration,
};

const ENDING: &str = ".pool";
/// Pools are locked for the time of a small read and write, and simulators for that of a listing.
const PATIENCE: Duration = Duration::from_secs(30);
/// A released seat wakes up whoever waits. An owner that ends does not, so this looks for that.
const OWNER_POLL: Duration = Duration::from_secs(1);

/// The right to use one of several equal things.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    /// For giving it back. No two leases ever have the same.
    pub id: String,
    /// The lowest free number when it was given out, starting at 1. Good for telling ports or
    /// devices apart.
    pub seat: u32,
    /// The lease ends with this process.
    pub owner: Process,
    /// The name of the owner's program.
    pub command: String,
    /// In milliseconds since 1970.
    pub since_ms: u64,
    /// The lease also ends at this time, in milliseconds since 1970.
    pub expires_ms: Option<u64>,
    /// Which simulator it is for, in the pool of simulators.
    pub simulator: Option<LeasedSimulator>,
}

/// The simulator behind a lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedSimulator {
    /// What `simctl` calls it.
    pub udid: String,
    /// What people call it.
    pub name: String,
    /// Runslot booted it, so runslot shuts it down.
    pub booted_by_runslot: bool,
}

/// Whether a lease still counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaseState {
    /// Its owner runs.
    Live,
    /// Its time is up.
    Expired,
    /// Its owner has ended.
    Orphaned,
}

impl Lease {
    /// Whether it still counts at this moment.
    #[must_use]
    pub fn state(&self) -> LeaseState {
        if self.expires_ms.is_some_and(|end| end <= now_ms()) {
            LeaseState::Expired
        } else if self.owner.is_alive() {
            LeaseState::Live
        } else {
            LeaseState::Orphaned
        }
    }

    /// True if its seat is taken.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.state() == LeaseState::Live
    }
}

/// For whom, and for how long.
#[derive(Clone, Debug)]
pub struct LeaseRequest {
    /// The lease ends with this process.
    pub owner: Process,
    /// It ends after this time as well.
    pub ttl: Option<Duration>,
}

impl LeaseRequest {
    /// The lease for this seat.
    pub(crate) fn grant(&self, pool: &str, seat: u32) -> Lease {
        let since_ms = now_ms();
        let salt = RandomState::new().hash_one((since_ms, std::process::id(), seat));
        let ttl = self.ttl.map(|ttl| u64::try_from(ttl.as_millis()));
        Lease {
            id: format!("{pool}-{seat}-{:08x}", salt >> 32),
            seat,
            owner: self.owner.clone(),
            command: self.owner.name().unwrap_or_default(),
            since_ms,
            expires_ms: ttl.map(|ttl| since_ms.saturating_add(ttl.unwrap_or(u64::MAX))),
            simulator: None,
        }
    }
}

/// Some number of equal seats. How many there are is up to whoever asks for one.
#[derive(Clone, Debug)]
pub struct Pool {
    state: StateDir,
    name: Name,
}

impl Pool {
    /// A pool with this name, whether or not it was ever used.
    #[must_use]
    pub fn new(state: &StateDir, name: Name) -> Self {
        let state = state.clone();
        Self { state, name }
    }

    /// The names of all pools that were ever used.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be read.
    pub fn names(state: &StateDir) -> Result<Vec<Name>> {
        state.names(ENDING)
    }

    /// The pool that a lease id belongs to.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if no id looks like that.
    pub fn of_lease(state: &StateDir, id: &str) -> Result<Self> {
        // From the right, because the name of a pool may have dashes in it.
        let name = id.rsplitn(3, '-').nth(2).and_then(|name| name.parse().ok());
        let name =
            name.ok_or_else(|| Error::NotFound(format!("{id:?} is not the id of a lease")))?;
        Ok(Self::new(state, name))
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// All leases that are written down, also those that do not count any more.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be read.
    pub fn leases(&self) -> Result<Vec<Lease>> {
        let file = self.file(ENDING);
        let Some(handle) = self.state.open_existing(&file)? else {
            return Ok(Vec::new());
        };
        let shown = self.state.path().join(file).display().to_string();
        let text = state::read_all(&handle).map_err(Error::io(format!("read {shown}")))?;
        if text.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&text).map_err(|e| {
            Error::refused(format!(
                "{shown} does not hold leases ({e}). Delete it if nobody uses this pool"
            ))
        })
    }

    /// Takes a seat if fewer than `max` are taken, or waits for one.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be used. A pool that stays full until the deadline is not an
    /// error but an [`Obstacle`].
    pub fn acquire(
        &self,
        request: &LeaseRequest,
        max: u32,
        deadline: Deadline,
        on_wait: &mut dyn FnMut(&Obstacle),
    ) -> Attempt<Lease> {
        // Before the first look, so that no release goes unnoticed.
        let bell = Bell::new(&self.state)?;
        let mut has_told = false;
        loop {
            let mut book = self.lock()?;
            book.leases.retain(Lease::is_live);
            if let Some(seat) = free_seat(&book.leases, max) {
                let lease = request.grant(self.name.as_str(), seat);
                book.leases.push(lease.clone());
                book.save()?;
                return Ok(Ok(lease));
            }
            let obstacle = Obstacle::Pool {
                name: self.name.clone(),
                max,
                leases: std::mem::take(&mut book.leases),
            };
            drop(book);
            if !has_told {
                on_wait(&obstacle);
                has_told = true;
            }
            if !bell.wait(deadline)? {
                return Ok(Err(obstacle));
            }
        }
    }

    /// Gives a seat back.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if there is no such lease, for example because it has ended.
    pub fn release(&self, id: &str) -> Result<Lease> {
        let mut book = self.lock()?;
        let position = book.leases.iter().position(|lease| lease.id == id);
        let position = position.ok_or_else(|| {
            Error::NotFound(format!(
                "there is no lease {id}. It may have ended on its own"
            ))
        })?;
        let lease = book.leases.remove(position);
        book.save()?;
        Ok(lease)
    }

    /// Forgets the leases that do not count any more, and returns them. Nobody has to call this:
    /// they do not take up a seat.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be used.
    pub fn prune(&self, dry_run: bool) -> Result<Vec<Lease>> {
        let mut book = self.lock()?;
        let (live, ended) = std::mem::take(&mut book.leases)
            .into_iter()
            .partition(Lease::is_live);
        book.leases = live;
        if !dry_run && !Vec::is_empty(&ended) {
            book.save()?;
        }
        Ok(ended)
    }

    /// Keeps all others from changing this pool.
    pub(crate) fn lock(&self) -> Result<Book<'_>> {
        let name = self.file(".pool-lock");
        let path = self.state.path().join(&name);
        let context = || Error::io(format!("lock {}", path.display()));
        loop {
            let file = self.state.open_lock(&name)?;
            let locked = lock::lock(file, Mode::Exclusive, Deadline::after(PATIENCE));
            let Some(file) = locked.map_err(context())? else {
                return Err(context()(io::ErrorKind::TimedOut.into()));
            };
            if guard::leads_to(&path, &file).map_err(context())? {
                return Ok(Book {
                    leases: self.leases()?,
                    pool: self,
                    _lock: file,
                });
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) const fn state(&self) -> &StateDir {
        &self.state
    }

    fn file(&self, ending: &str) -> String {
        format!("{}{ending}", self.name)
    }
}

/// The leases of a pool, for whoever may change them.
pub(crate) struct Book<'a> {
    pub(crate) leases: Vec<Lease>,
    pool: &'a Pool,
    _lock: Locked,
}

impl Book<'_> {
    pub(crate) fn save(&self) -> Result<()> {
        let text = serde_json::to_vec(&self.leases).map_err(io::Error::from);
        let text = text.map_err(Error::io("write down the leases"))?;
        self.pool.state.replace(&self.pool.file(ENDING), &text)
    }
}

/// The lowest number that nobody has.
pub(crate) fn free_seat(leases: &[Lease], max: u32) -> Option<u32> {
    let is_full = u32::try_from(leases.len()).is_ok_and(|taken| taken >= max);
    let mut seats = 1..=max;
    seats.find(|seat| !is_full && leases.iter().all(|lease| lease.seat != *seat))
}

/// Rings when something in the state folder changes.
pub(crate) struct Bell {
    watch: Watch,
    _folder: File,
}

impl Bell {
    pub(crate) fn new(state: &StateDir) -> Result<Self> {
        let path = state.path();
        let context = || Error::io(format!("watch {}", path.display()));
        let folder = OpenOptions::new()
            .read(true)
            .custom_flags(sys::NO_SURPRISES | libc::O_DIRECTORY)
            .open(path)
            .map_err(context())?;
        Ok(Self {
            watch: Watch::folder(path, &folder).map_err(context())?,
            _folder: folder,
        })
    }

    /// Returns false once the deadline has passed, and otherwise when it is worth another look.
    pub(crate) fn wait(&self, deadline: Deadline) -> Result<bool> {
        let Some(pause) = deadline.left(OWNER_POLL) else {
            return Ok(false);
        };
        let rang = self.watch.wait(pause);
        rang.map_err(Error::io("wait for a change of the state folder"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scratch, sleeper};
    use std::{thread, time::Instant};

    fn pool(scratch: &Scratch) -> Pool {
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        Pool::new(&state, "a-pool".parse().unwrap())
    }

    fn for_me() -> LeaseRequest {
        LeaseRequest {
            owner: Process::current().unwrap(),
            ttl: None,
        }
    }

    fn try_acquire(
        pool: &Pool,
        request: &LeaseRequest,
        max: u32,
    ) -> std::result::Result<Lease, Obstacle> {
        let deadline = Deadline::after(Duration::ZERO);
        pool.acquire(request, max, deadline, &mut |_| {}).unwrap()
    }

    #[test]
    fn seats_are_limited_and_numbered() {
        let scratch = Scratch::new();
        let pool = pool(&scratch);
        assert_eq!(pool.leases().unwrap(), []);
        let one = try_acquire(&pool, &for_me(), 2).unwrap();
        let two = try_acquire(&pool, &for_me(), 2).unwrap();
        assert_eq!((one.seat, two.seat), (1, 2));
        assert_ne!(one.id, two.id);
        let Err(Obstacle::Pool { max, leases, .. }) = try_acquire(&pool, &for_me(), 2) else {
            panic!("the pool is full");
        };
        assert_eq!((max, leases.len()), (2, 2));
        assert!(try_acquire(&pool, &for_me(), 0).is_err());

        let state = &pool.state;
        assert_eq!(Pool::of_lease(state, &one.id).unwrap().name(), pool.name());
        assert_eq!(pool.release(&one.id).unwrap(), one);
        assert!(matches!(pool.release(&one.id), Err(Error::NotFound(_))));
        let three = try_acquire(&pool, &for_me(), 2).unwrap();
        // The seat is used again, and the id is not.
        assert_eq!(three.seat, 1);
        assert_ne!(three.id, one.id);
        assert_eq!(Pool::names(state).unwrap(), [pool.name().clone()]);
        for id in ["", "x", "a-1", "../x-1-0", "A-1-0"] {
            assert!(Pool::of_lease(state, id).is_err(), "{id}");
        }
    }

    #[test]
    fn a_lease_ends_with_its_owner_or_its_time() {
        let scratch = Scratch::new();
        let pool = pool(&scratch);
        let mut owner = sleeper();
        let request = LeaseRequest {
            owner: Process::find(owner.id()).unwrap(),
            ttl: None,
        };
        let lease = try_acquire(&pool, &request, 1).unwrap();
        assert_eq!(
            (lease.command.as_str(), lease.state()),
            ("sleep", LeaseState::Live)
        );
        assert!(try_acquire(&pool, &for_me(), 1).is_err());
        owner.kill().unwrap();
        owner.wait().unwrap();
        assert_eq!(pool.leases().unwrap()[0].state(), LeaseState::Orphaned);
        assert_eq!(pool.prune(true).unwrap().len(), 1);
        assert_eq!(pool.prune(false).unwrap().len(), 1);
        assert_eq!(pool.leases().unwrap(), []);

        let lasting = |ttl| LeaseRequest {
            ttl: Some(ttl),
            ..for_me()
        };
        // Two leases, because a busy computer can use up any short time before the next line.
        let long = try_acquire(&pool, &lasting(Duration::from_secs(600)), 1).unwrap();
        assert!(long.is_live());
        pool.release(&long.id).unwrap();
        let lease = try_acquire(&pool, &lasting(Duration::from_millis(1)), 1).unwrap();
        thread::sleep(Duration::from_millis(5));
        assert_eq!(lease.state(), LeaseState::Expired);
        // Nobody had to clean up.
        assert!(try_acquire(&pool, &for_me(), 1).is_ok());
    }

    #[test]
    fn a_release_wakes_whoever_waits() {
        let scratch = Scratch::new();
        let pool = pool(&scratch);
        let mut best = Duration::MAX;
        // The best of a few is not disturbed by whatever else this computer does.
        for _ in 0..5 {
            let lease = try_acquire(&pool, &for_me(), 1).unwrap();
            let waiter = thread::spawn({
                let pool = pool.clone();
                move || {
                    let deadline = Deadline::after(Duration::from_secs(20));
                    let lease = pool.acquire(&for_me(), 1, deadline, &mut |_| {});
                    (lease.unwrap().unwrap(), Instant::now())
                }
            });
            thread::sleep(Duration::from_millis(60));
            let released = Instant::now();
            pool.release(&lease.id).unwrap();
            let (lease, at) = waiter.join().unwrap();
            best = best.min(at.duration_since(released));
            pool.release(&lease.id).unwrap();
        }
        // The next look on its own would come after a second.
        assert!(best < Duration::from_millis(200), "{best:?}");
    }

    #[test]
    fn many_at_once_never_exceed_the_limit() {
        let scratch = Scratch::new();
        let pool = pool(&scratch);
        let threads: Vec<_> = (0..12)
            .map(|_| {
                let pool = pool.clone();
                thread::spawn(move || try_acquire(&pool, &for_me(), 5).ok())
            })
            .collect();
        let granted = threads.into_iter().filter_map(|t| t.join().unwrap());
        let mut seats: Vec<_> = granted.map(|lease| lease.seat).collect();
        seats.sort_unstable();
        assert_eq!(seats, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_broken_file_is_not_an_empty_pool() {
        let scratch = Scratch::new();
        let pool = pool(&scratch);
        std::fs::write(pool.state.path().join("a-pool.pool"), "[{").unwrap();
        assert!(matches!(pool.leases(), Err(Error::Refused(_))));
        assert!(matches!(pool.prune(false), Err(Error::Refused(_))));
        std::fs::write(pool.state.path().join("a-pool.pool"), "").unwrap();
        assert_eq!(pool.leases().unwrap(), []);
    }
}
