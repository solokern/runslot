//! Finding, reading and parsing one configuration file.

#![forbid(unsafe_code)]

use crate::exit::{Failure, Result};
use runslot_core::{Name, open_regular};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

const REPO_FILE: &str = ".runslot.toml";
const MAX_BYTES: u64 = 64 * 1024;

/// One configuration file. A misspelled key is an error, not a silent default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layer {
    pub(crate) slot: Option<Name>,
    pub(crate) wait: Option<f64>,
    pub(crate) timeout: Option<f64>,
    pub(crate) kill_after: Option<f64>,
    pub(crate) min_free_mem: Option<f64>,
    pub(crate) max_load: Option<f64>,
    pub(crate) state_dir: Option<PathBuf>,
    #[serde(default)]
    pub(crate) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) pools: BTreeMap<Name, u32>,
    #[serde(default)]
    pub(crate) sim: SimLayer,
    #[serde(default)]
    pub(crate) gc: GcLayer,
}

/// `[sim]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SimLayer {
    pub(crate) max: Option<u32>,
    pub(crate) device: Option<String>,
}

impl SimLayer {
    pub(crate) const fn is_set(&self) -> bool {
        self.max.is_some() || self.device.is_some()
    }
}

/// `[gc]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GcLayer {
    #[serde(default)]
    pub(crate) dirs: Vec<PathBuf>,
    pub(crate) max_gb: Option<f64>,
    pub(crate) max_age_days: Option<f64>,
    pub(crate) guard_slots: Option<Vec<Name>>,
}

impl GcLayer {
    pub(crate) const fn is_set(&self) -> bool {
        !self.dirs.is_empty()
            || self.max_gb.is_some()
            || self.max_age_days.is_some()
            || self.guard_slots.is_some()
    }
}

pub(crate) fn parse(text: &str, path: &Path) -> Result<Layer> {
    toml::from_str(text).map_err(|e| Failure::refused(format!("{}: {e}", path.display())))
}

/// `$XDG_CONFIG_HOME/runslot/config.toml` or `~/.config/runslot/config.toml`, on macOS as well.
pub(crate) fn user_file() -> Option<PathBuf> {
    let config = folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(".config")))?;
    Some(config.join("runslot/config.toml"))
}

fn folder(variable: &str) -> Option<PathBuf> {
    let path = env::var_os(variable).map(PathBuf::from);
    path.filter(|p| p.is_absolute())
}

/// An absolute path, also one that starts with `~/`.
pub(crate) fn home_path(path: PathBuf) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => Some(folder("HOME")?.join(rest)),
        Err(_) => path.is_absolute().then_some(path),
    }
}

/// The nearest `.runslot.toml`, up to the root of the repository. Outside of a repository only the
/// current folder counts, so nobody can plant a file in `/tmp`.
pub(crate) fn find_repo_file(folder: &Path) -> Option<PathBuf> {
    // A broken link must be refused, not skipped.
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    let mut nearest = None;
    for parent in folder.ancestors() {
        let file = parent.join(REPO_FILE);
        if nearest.is_none() && exists(&file) {
            nearest = Some(file);
        }
        if exists(&parent.join(".git")) {
            return nearest;
        }
    }
    nearest.filter(|file| file.parent() == Some(folder))
}

/// The user may link this file into a dotfiles repository, so links are fine.
pub(crate) fn read_user(path: &Path) -> Result<Option<String>> {
    match File::open(path) {
        Ok(file) => read(file, path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(path, &e.to_string())),
    }
}

/// A link could make the error message for bad TOML quote some other file.
pub(crate) fn read_repo(path: &Path) -> Result<String> {
    let file = open_regular(path).map_err(|e| Failure::refused(e.to_string()))?;
    read(file, path)
}

fn read(file: File, path: &Path) -> Result<String> {
    let mut text = String::new();
    let read = file.take(MAX_BYTES + 1).read_to_string(&mut text);
    match read {
        Err(e) => Err(unreadable(path, &e.to_string())),
        Ok(size) if size as u64 > MAX_BYTES => Err(unreadable(path, "it is larger than 64 KiB")),
        Ok(_) => Ok(text),
    }
}

fn unreadable(path: &Path, why: &str) -> Failure {
    Failure::refused(format!("cannot read {}: {why}", path.display()))
}
