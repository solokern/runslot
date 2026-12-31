//! One JSON object per command. `assets/v1.output.schema.json` describes them.

#![forbid(unsafe_code)]

use crate::{
    commands::Status,
    config::{Config, Setting},
    exit::Failure,
    output::plain,
};
use runslot_core::{CleanedDir, Found, Lease, LeaseState, Name, Obstacle, Outcome, SlotStatus};
use serde::Serialize;
use serde_json::{
    Serializer, Value, json,
    ser::{CharEscape, CompactFormatter, Formatter},
};
use std::{collections::BTreeMap, ffi::OsString, io, path::Path, time::Duration};

const SCHEMA_VERSION: u32 = 1;

/// What every object starts with.
#[derive(Serialize)]
struct Document<T> {
    schema_version: u32,
    kind: &'static str,
    ok: bool,
    #[serde(flatten)]
    content: T,
}

fn document(kind: &'static str, ok: bool, content: impl Serialize) -> String {
    let document = Document {
        schema_version: SCHEMA_VERSION,
        kind,
        ok,
        content,
    };
    compact(&document) + "\n"
}

/// Any value as JSON on one line, with every string in it made [`plain`].
pub(crate) fn compact(value: &impl Serialize) -> String {
    let mut text = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut text, Plain);
    // Every key is a string and every number is finite, so this always works.
    let written = value.serialize(&mut serializer);
    let text = written.ok().and_then(|()| String::from_utf8(text).ok());
    text.unwrap_or_default()
}

/// Replaces what [`plain`] replaces, in values and in keys. Escaping it is not enough: whoever
/// decodes such a string and prints it has the character back.
struct Plain;

impl Formatter for Plain {
    fn write_string_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        writer.write_all(plain(fragment).as_bytes())
    }

    fn write_char_escape<W>(&mut self, writer: &mut W, escape: CharEscape) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        match escape {
            CharEscape::Quote | CharEscape::ReverseSolidus | CharEscape::Solidus => {
                CompactFormatter.write_char_escape(writer, escape)
            }
            // All others are control characters.
            _ => writer.write_all(b"?"),
        }
    }
}

/// A lease, and whether it still counts.
#[derive(Serialize)]
struct LeaseView<'a> {
    #[serde(flatten)]
    lease: &'a Lease,
    state: LeaseState,
}

fn views(leases: &[Lease]) -> Vec<LeaseView<'_>> {
    leases.iter().map(view).collect()
}

fn view(lease: &Lease) -> LeaseView<'_> {
    let state = lease.state();
    LeaseView { lease, state }
}

#[derive(Serialize)]
struct PoolView<'a> {
    name: &'a Name,
    leases: Vec<LeaseView<'a>>,
}

fn pools(pools: &[(Name, Vec<Lease>)]) -> Vec<PoolView<'_>> {
    pools
        .iter()
        .map(|(name, leases)| PoolView {
            name,
            leases: views(leases),
        })
        .collect()
}

pub(crate) fn status(status: &Status<'_>) -> String {
    #[derive(Serialize)]
    struct Content<'a> {
        memory: Value,
        load: [f64; 3],
        cores: usize,
        state_dir: String,
        slots: &'a [SlotStatus],
        pools: Vec<PoolView<'a>>,
    }
    let health = &status.health;
    let content = Content {
        memory: json!({
            "total_bytes": health.memory_total,
            "free_bytes": health.memory_free,
            "available_bytes": health.memory_available,
            "free_percent": rounded(health.free_percent()),
            "available_percent": rounded(health.available_percent()),
        }),
        load: health.load.map(rounded),
        cores: health.cores,
        state_dir: status.state_dir.display().to_string(),
        slots: &status.slots,
        pools: pools(&status.pools),
    };
    document("status", true, content)
}

pub(crate) fn run(config: &Config, label: &str, waited: Duration, outcome: &Outcome) -> String {
    let content = json!({
        "exit_code": outcome.exit_code,
        "signal": outcome.signal,
        "timed_out": outcome.timed_out,
        "started": outcome.not_started.is_none(),
        "command": label,
        "slots": config.slots.value,
        "waited_ms": millis(waited),
        "duration_ms": millis(outcome.duration),
    });
    document("run", outcome.exit_code == 0, content)
}

pub(crate) fn wait(
    file: &Path,
    found: Option<Found>,
    text: Option<&OsString>,
    elapsed: Duration,
) -> String {
    let content = json!({
        "file": file.display().to_string(),
        "timed_out": found.is_none(),
        "matched": text.map(|text| text.to_string_lossy()),
        "offset": found.map(|found| found.offset),
        "elapsed_ms": millis(elapsed),
    });
    document("wait", found.is_some(), content)
}

pub(crate) fn lease(lease: &Lease) -> String {
    document("lease", true, json!({ "lease": view(lease) }))
}

pub(crate) fn released(lease: &Lease, was_shut_down: bool) -> String {
    let content = json!({ "id": lease.id, "shut_down": was_shut_down });
    document("released", true, content)
}

pub(crate) fn leases(all: &[(Name, Vec<Lease>)]) -> String {
    document("leases", true, json!({ "pools": pools(all) }))
}

/// The simulators are pairs of UDID and name.
pub(crate) fn pruned(leases: &[Lease], shut_down: &[(&str, &str)], dry_run: bool) -> String {
    let shut_down = shut_down.iter();
    let shut_down = shut_down.map(|(udid, name)| json!({ "udid": udid, "name": name }));
    let content = json!({
        "dry_run": dry_run,
        "leases": views(leases),
        "shut_down": shut_down.collect::<Value>(),
    });
    document("pruned", true, content)
}

#[cfg(target_os = "macos")]
pub(crate) fn simulators(max: u32, booted: &[runslot_core::BootedSimulator]) -> String {
    #[derive(Serialize)]
    struct Booted<'a> {
        #[serde(flatten)]
        simulator: &'a runslot_core::Simulator,
        lease: Option<LeaseView<'a>>,
    }
    let booted = booted.iter().map(|one| Booted {
        simulator: &one.simulator,
        lease: one.lease.as_ref().map(view),
    });
    let booted: Vec<_> = booted.collect();
    document("simulators", true, json!({ "max": max, "booted": booted }))
}

pub(crate) fn cleaned(done: &[CleanedDir], dry_run: bool) -> String {
    let dirs = done.iter().map(|dir| {
        json!({
            "path": dir.path.display().to_string(),
            "bytes_before": dir.bytes_before,
            "bytes_removed": dir.bytes_removed,
            "files_before": dir.files_before,
            "files_removed": dir.files_removed,
            "skipped": dir.skipped,
            "kept": dir.kept,
        })
    });
    let content = json!({ "dry_run": dry_run, "dirs": dirs.collect::<Value>() });
    document("gc", true, content)
}

/// Something is in the way: exit code 75.
pub(crate) fn busy(obstacle: &Obstacle) -> String {
    let (reason, slot, leases) = match obstacle {
        Obstacle::Slot(slot) => ("slot", Some(slot), &[][..]),
        Obstacle::Cleanup(_) => ("cleanup", None, &[][..]),
        Obstacle::Memory { .. } => ("memory", None, &[][..]),
        Obstacle::Load { .. } => ("load", None, &[][..]),
        Obstacle::Pool { leases, .. } => ("pool", None, &leases[..]),
        Obstacle::Simulators { leases, .. } => ("simulators", None, &leases[..]),
        _ => ("other", None, &[][..]),
    };
    let content = json!({
        "reason": reason,
        "message": obstacle.to_string(),
        "slot": slot,
        "leases": views(leases),
    });
    document("busy", false, content)
}

pub(crate) fn failure(failure: &Failure) -> String {
    let content = json!({ "error": failure.kind.name(), "message": failure.message });
    document("error", false, content)
}

pub(crate) fn config(config: &Config) -> String {
    let settings: BTreeMap<_, _> = settings(config).into_iter().collect();
    let shown = |path: &Option<std::path::PathBuf>| path.as_ref().map(|p| p.display().to_string());
    let content = json!({
        "user_file": shown(&config.user_file),
        "repo_file": shown(&config.repo_file),
        "settings": settings,
        "env": config.env.keys().collect::<Vec<_>>(),
        "pools": config.pools,
        "gc_dirs": config.gc_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "gc_guard_slots": config.gc_guard_slots,
    });
    document("config", true, content)
}

/// Every setting that one of the layers has decided, with its key in the file. Times are in
/// seconds, and `null` stands for "no limit".
pub(crate) fn settings(config: &Config) -> [(&'static str, Value); 11] {
    fn entry<T>(setting: &Setting<T>, show: impl Fn(&T) -> Value) -> Value {
        json!({ "value": show(&setting.value), "source": setting.source.to_string() })
    }
    let seconds = |time: &Duration| json!(time.as_secs_f64());
    [
        ("slots", entry(&config.slots, |v| json!(v))),
        ("wait", entry(&config.wait, seconds)),
        (
            "timeout",
            entry(&config.timeout, |v| json!(v.map(|t| t.as_secs_f64()))),
        ),
        ("kill_after", entry(&config.kill_after, seconds)),
        ("min_free_mem", entry(&config.min_free_mem, |v| json!(v))),
        ("max_load", entry(&config.max_load, |v| json!(v))),
        (
            "state_dir",
            entry(&config.state_dir, |v| json!(v.display().to_string())),
        ),
        ("sim_max", entry(&config.sim_max, |v| json!(v))),
        ("sim_device", entry(&config.sim_device, |v| json!(v))),
        ("gc_max_gb", entry(&config.gc_max_gb, |v| json!(v))),
        (
            "gc_max_age_days",
            entry(&config.gc_max_age_days, |v| json!(v)),
        ),
    ]
}

fn rounded(number: f64) -> f64 {
    (number * 100.0).round() / 100.0
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}
