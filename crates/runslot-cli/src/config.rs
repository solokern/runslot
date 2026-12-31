//! Layered settings: defaults, the user's file, the repository's file, then flags.
//!
//! The repository's file arrives with a `git clone`, so it is not trusted. It can suggest a slot
//! and ask for tighter limits. See [`check_floor`] and [`tighter`].

#![forbid(unsafe_code)]

use crate::{
    args::{Common, Run},
    exit::{Failure, Result},
    layer::{Layer, find_repo_file, home_path, parse, read_repo, read_user, user_file},
    values,
};
use runslot_core::{Limits, Name, StateDir};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

/// All that a repository may set.
const REPO_KEYS: &str = "slot, wait, timeout, min_free_mem and max_load";
const DEFAULT_SLOT: &str = "build";
const DEFAULT_WAIT: Duration = Duration::from_secs(1800);
const DEFAULT_KILL_AFTER: Duration = Duration::from_secs(5);
const DEFAULT_MIN_FREE_MEM: f64 = 10.0;

/// Where a value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Default,
    User,
    Repo,
    Flag,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Default => "default",
            Self::User => "user",
            Self::Repo => "repo",
            Self::Flag => "flag",
        })
    }
}

/// A value that remembers which layer set it.
#[derive(Clone, Debug)]
pub(crate) struct Setting<T> {
    pub(crate) value: T,
    pub(crate) source: Source,
}

impl<T> Setting<T> {
    const fn new(value: T) -> Self {
        Self {
            value,
            source: Source::Default,
        }
    }

    fn set(&mut self, value: Option<T>, source: Source) {
        if let Some(value) = value {
            *self = Self { value, source };
        }
    }
}

/// The settings in effect.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    /// None if `--no-slot` was given.
    pub(crate) slots: Setting<Vec<Name>>,
    pub(crate) wait: Setting<Duration>,
    pub(crate) timeout: Setting<Option<Duration>>,
    pub(crate) kill_after: Setting<Duration>,
    pub(crate) min_free_mem: Setting<f64>,
    pub(crate) max_load: Setting<Option<f64>>,
    pub(crate) state_dir: Setting<PathBuf>,
    /// For every command, unless the environment has the variable already.
    pub(crate) env: BTreeMap<String, String>,
    /// How many seats a pool has. Others have one.
    pub(crate) pools: BTreeMap<Name, u32>,
    /// `None` stands for a number that depends on the memory.
    pub(crate) sim_max: Setting<Option<u32>>,
    pub(crate) sim_device: Setting<Option<String>>,
    pub(crate) gc_dirs: Vec<PathBuf>,
    pub(crate) gc_max_gb: Setting<Option<f64>>,
    pub(crate) gc_max_age_days: Setting<Option<f64>>,
    /// `None` stands for every slot.
    pub(crate) gc_guard_slots: Option<Vec<Name>>,
    /// The files that were read.
    pub(crate) user_file: Option<PathBuf>,
    pub(crate) repo_file: Option<PathBuf>,
}

impl Config {
    fn defaults() -> Result<Self> {
        Ok(Self {
            slots: Setting::new(vec![DEFAULT_SLOT.parse()?]),
            wait: Setting::new(DEFAULT_WAIT),
            timeout: Setting::new(None),
            kill_after: Setting::new(DEFAULT_KILL_AFTER),
            min_free_mem: Setting::new(DEFAULT_MIN_FREE_MEM),
            max_load: Setting::new(None),
            state_dir: Setting::new(PathBuf::new()),
            env: BTreeMap::new(),
            pools: BTreeMap::new(),
            sim_max: Setting::new(None),
            sim_device: Setting::new(None),
            gc_dirs: Vec::new(),
            gc_max_gb: Setting::new(None),
            gc_max_age_days: Setting::new(None),
            gc_guard_slots: None,
            user_file: None,
            repo_file: None,
        })
    }

    /// Reads all layers for the current folder.
    pub(crate) fn load(common: &Common) -> Result<Self> {
        let mut config = Self::defaults()?;
        if let Some(path) = user_file()
            && let Some(text) = read_user(&path)?
        {
            config.apply_user(parse(&text, &path)?, &path)?;
            config.user_file = Some(path);
        }
        let folder = env::current_dir()
            .map_err(|e| Failure::refused(format!("cannot tell the current folder: {e}")))?;
        if let Some(path) = find_repo_file(&folder) {
            config.apply_repo(&parse(&read_repo(&path)?, &path)?, &path)?;
            config.repo_file = Some(path);
        }
        config.state_dir.set(common.state_dir.clone(), Source::Flag);
        if config.state_dir.source == Source::Default {
            config.state_dir.value = StateDir::default_path()?;
        }
        Ok(config)
    }

    fn apply_user(&mut self, layer: Layer, path: &Path) -> Result<()> {
        let wrong = |key: &'static str| {
            move |want: &'static str| {
                Failure::refused(format!("{}: {key} takes {want}", path.display()))
            }
        };
        let user = Source::User;
        let limits = Shared::check(&layer, path)?;
        self.slots.set(limits.slot.map(|slot| vec![slot]), user);
        self.wait.set(limits.wait, user);
        self.timeout.set(limits.timeout.map(unless_zero), user);
        self.min_free_mem.set(limits.min_free_mem, user);
        self.max_load.set(limits.max_load.map(unless_any), user);
        let kill_after = layer.kill_after.map(values::to_seconds).transpose();
        self.kill_after
            .set(kill_after.map_err(wrong("kill_after"))?, user);
        let folder = |path: PathBuf, key| home_path(path).ok_or_else(|| wrong(key)("a full path"));
        let state_dir = layer.state_dir.map(|p| folder(p, "state_dir"));
        self.state_dir.set(state_dir.transpose()?, user);
        self.env = layer.env.unwrap_or_default();
        if self
            .env
            .keys()
            .any(|name| name.is_empty() || name.contains(['=', '\0']))
        {
            return Err(wrong("env")("names without `=`"));
        }
        self.pools = layer.pools.unwrap_or_default();
        let (sim, gc) = (layer.sim.unwrap_or_default(), layer.gc.unwrap_or_default());
        self.sim_max.set(sim.max.map(Some), user);
        self.sim_device.set(sim.device.map(Some), user);
        let dirs = gc.dirs.into_iter().map(|p| folder(p, "gc.dirs"));
        self.gc_dirs = dirs.collect::<Result<_>>()?;
        let max_gb = gc.max_gb.map(values::to_amount).transpose();
        let max_gb = max_gb.map_err(wrong("gc.max_gb"))?;
        self.gc_max_gb.set(max_gb.map(Some), user);
        let max_age = gc.max_age_days.map(values::to_days).transpose();
        let max_age = max_age.map_err(wrong("gc.max_age_days"))?;
        self.gc_max_age_days.set(max_age.map(Some), user);
        self.gc_guard_slots = gc.guard_slots;
        Ok(())
    }

    /// Whatever a repository asks for, no limit gets looser than it was.
    fn apply_repo(&mut self, layer: &Layer, path: &Path) -> Result<()> {
        check_floor(layer, path)?;
        let limits = Shared::check(layer, path)?;
        // A suggestion. Somebody who has named a slot of their own wants that one.
        if self.slots.source == Source::Default {
            self.slots
                .set(limits.slot.map(|slot| vec![slot]), Source::Repo);
        }
        tighter(&mut self.wait, limits.wait, |new, old| new < old);
        let timeout = limits.timeout.map(unless_zero);
        tighter(&mut self.timeout, timeout, is_lower_limit);
        tighter(&mut self.min_free_mem, limits.min_free_mem, |new, old| {
            new > old
        });
        let max_load = limits.max_load.map(unless_any);
        tighter(&mut self.max_load, max_load, is_lower_limit);
        Ok(())
    }

    /// The flags of `runslot run`. They come from whoever runs it, so they may do anything.
    pub(crate) fn apply_flags(&mut self, run: &Run) {
        let slots = (run.no_slot || !run.slots.is_empty()).then(|| run.slots.clone());
        self.slots.set(slots, Source::Flag);
        self.wait.set(run.wait, Source::Flag);
        self.timeout.set(run.timeout.map(unless_zero), Source::Flag);
        self.kill_after.set(run.kill_after, Source::Flag);
        self.min_free_mem.set(run.min_free_mem, Source::Flag);
        self.max_load
            .set(run.max_load.map(unless_any), Source::Flag);
    }

    pub(crate) const fn limits(&self) -> Limits {
        Limits {
            min_free_mem: self.min_free_mem.value,
            max_load: self.max_load.value,
        }
    }

    /// The variables for a command, the ones of `--env` last.
    pub(crate) fn env_with(&self, flags: Vec<(OsString, OsString)>) -> Vec<(OsString, OsString)> {
        let own = self
            .env
            .iter()
            .filter(|(name, _)| env::var_os(name).is_none());
        let own = own.map(|(name, value)| (name.into(), value.into()));
        own.chain(flags).collect()
    }

    pub(crate) fn seats(&self, pool: &Name) -> u32 {
        self.pools.get(pool).copied().unwrap_or(1)
    }
}

/// The keys that both files may have, checked. A zero for `timeout` or `max_load` means no limit.
struct Shared {
    slot: Option<Name>,
    wait: Option<Duration>,
    timeout: Option<Duration>,
    min_free_mem: Option<f64>,
    max_load: Option<f64>,
}

impl Shared {
    fn check(layer: &Layer, path: &Path) -> Result<Self> {
        let wrong = |key: &'static str| {
            move |want| Failure::refused(format!("{}: {key} takes {want}", path.display()))
        };
        let seconds = |number: Option<f64>| number.map(values::to_seconds).transpose();
        let max_load = layer.max_load.map(values::to_amount).transpose();
        let min_free_mem = layer.min_free_mem.map(values::to_percent).transpose();
        Ok(Self {
            slot: layer.slot.clone(),
            wait: seconds(layer.wait).map_err(wrong("wait"))?,
            timeout: seconds(layer.timeout).map_err(wrong("timeout"))?,
            min_free_mem: min_free_mem.map_err(wrong("min_free_mem"))?,
            max_load: max_load.map_err(wrong("max_load"))?,
        })
    }
}

/// Zero stands for "no limit", as in GNU `timeout`.
fn unless_zero(limit: Duration) -> Option<Duration> {
    (!limit.is_zero()).then_some(limit)
}

/// The same for a load.
fn unless_any(limit: f64) -> Option<f64> {
    (limit > 0.0).then_some(limit)
}

fn tighter<T: Copy>(setting: &mut Setting<T>, new: Option<T>, is_tighter: impl Fn(T, T) -> bool) {
    let new = new.filter(|new| is_tighter(*new, setting.value));
    setting.set(new, Source::Repo);
}

/// `None` is no limit at all, which every limit is lower than.
fn is_lower_limit<T: PartialOrd>(new: Option<T>, old: Option<T>) -> bool {
    match (new, old) {
        (Some(new), Some(old)) => new < old,
        (new, old) => new.is_some() && old.is_none(),
    }
}

/// The security floor: what a repository may never decide, whatever else changes here. Folders that
/// are cleaned or trusted, variables of commands, and who gets how much of something shared. An
/// empty table is refused as well: there is no reason to have one.
fn check_floor(layer: &Layer, path: &Path) -> Result<()> {
    let off_limits = [
        ("state_dir", layer.state_dir.is_some()),
        ("kill_after", layer.kill_after.is_some()),
        ("[env]", layer.env.is_some()),
        ("[pools]", layer.pools.is_some()),
        ("[sim]", layer.sim.is_some()),
        ("[gc]", layer.gc.is_some()),
    ];
    let Some((key, _)) = off_limits.into_iter().find(|(_, is_set)| *is_set) else {
        return Ok(());
    };
    Err(Failure::refused(format!(
        "{} sets {key}, which only your own configuration or a flag may do. A repository can set {REPO_KEYS}",
        path.display()
    )))
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
