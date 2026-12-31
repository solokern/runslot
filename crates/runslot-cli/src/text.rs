//! The same as `json`, for people.

#![forbid(unsafe_code)]

use crate::{commands::Status, config::Config, json, output::plain};
use runslot_core::{Age, CleanedDir, Lease, LeaseState, Name, Obstacle, SlotState, SlotStatus};
use std::fmt::Write as _;

const GIB: u64 = 1 << 30;
const GB: u64 = 1_000_000_000;

pub(crate) fn status(status: &Status<'_>) -> String {
    let health = &status.health;
    let mut text = format!(
        "memory  {:.1}% available, {:.1}% free, of {} GiB\n",
        health.available_percent(),
        health.free_percent(),
        ratio(health.memory_total, GIB, 0),
    );
    let [one, five, fifteen] = health.load;
    let cores = health.cores;
    let _ = writeln!(
        text,
        "load    {one:.2} {five:.2} {fifteen:.2} on {cores} cores"
    );
    let mut label = "slots ";
    for slot in &status.slots {
        let _ = writeln!(text, "{label}  {}", slot_line(slot));
        label = "      ";
    }
    if !status
        .slots
        .iter()
        .any(|slot| slot.state != SlotState::Free)
        && status.slots.is_empty()
    {
        text.push_str("slots   none was ever used\n");
    }
    for line in lease_lines(&status.pools) {
        let _ = writeln!(text, "lease   {line}");
    }
    text
}

fn slot_line(slot: &SlotStatus) -> String {
    if slot.state == SlotState::Free {
        return format!("{} is free", slot.name);
    }
    // The same words as in the message for whoever has to wait.
    let obstacle = Obstacle::Slot(Box::new(slot.clone())).to_string();
    plain(obstacle.strip_prefix("slot ").unwrap_or(&obstacle))
}

pub(crate) fn leases(pools: &[(Name, Vec<Lease>)]) -> String {
    let lines = lease_lines(pools);
    if lines.is_empty() {
        return "no leases\n".to_owned();
    }
    lines.join("\n") + "\n"
}

fn lease_lines(pools: &[(Name, Vec<Lease>)]) -> Vec<String> {
    let all = pools.iter().flat_map(|(_, leases)| leases);
    all.map(lease_line).collect()
}

fn lease_line(lease: &Lease) -> String {
    let (pid, name) = (lease.owner.pid, &lease.command);
    let id = match &lease.simulator {
        Some(simulator) => format!("{} ({})", lease.id, simulator.name),
        None => lease.id.clone(),
    };
    let age = Age::since(lease.since_ms);
    plain(&match lease.state() {
        LeaseState::Live => format!("{id} is held by pid {pid} ({name}) for {age}"),
        LeaseState::Expired => format!("{id} of pid {pid} ({name}) has expired"),
        LeaseState::Orphaned => format!("{id} has ended with pid {pid} ({name})"),
    })
}

/// The simulators are pairs of UDID and name.
pub(crate) fn pruned(leases: &[Lease], shut_down: &[(&str, &str)], dry_run: bool) -> String {
    let (removed, stopped) = if dry_run {
        ("would remove", "would shut down")
    } else {
        ("removed", "shut down")
    };
    let mut text = String::new();
    for lease in leases {
        let _ = writeln!(text, "{removed} {}", lease_line(lease));
    }
    for (udid, name) in shut_down {
        let _ = writeln!(text, "{}", plain(&format!("{stopped} {udid} ({name})")));
    }
    if text.is_empty() {
        text.push_str("nothing to prune\n");
    }
    text
}

#[cfg(target_os = "macos")]
pub(crate) fn simulators(max: u32, booted: &[runslot_core::BootedSimulator]) -> String {
    let mut text = format!("{} booted, and {max} may be\n", booted.len());
    for one in booted {
        let simulator = &one.simulator;
        let lease = one.lease.as_ref();
        let lease = lease.map_or("no lease".to_owned(), lease_line);
        let (name, udid, runtime) = (&simulator.name, &simulator.udid, &simulator.runtime);
        let line = plain(&format!("{udid}  {name}, {runtime}: {lease}"));
        let _ = writeln!(text, "{line}");
    }
    text
}

pub(crate) fn cleaned(done: &[CleanedDir], dry_run: bool) -> String {
    let removed = if dry_run { "would remove" } else { "removed" };
    let mut text = String::new();
    for dir in done {
        let _ = write!(
            text,
            "{}: {removed} {} of {} files, {} of {} GB",
            plain(&dir.path.display().to_string()),
            dir.files_removed,
            dir.files_before,
            ratio(dir.bytes_removed, GB, 2),
            ratio(dir.bytes_before, GB, 2),
        );
        if dir.kept > 0 {
            let _ = write!(text, ", {} are in use or cannot be removed", dir.kept);
        }
        if dir.skipped > 0 {
            let _ = write!(text, ", left {} alone", dir.skipped);
        }
        text.push('\n');
    }
    text
}

pub(crate) fn config(config: &Config) -> String {
    let mut text = String::new();
    for (name, file) in [("user", &config.user_file), ("repo", &config.repo_file)] {
        let file = file.as_ref().map(|file| plain(&file.display().to_string()));
        let _ = writeln!(text, "{name} file: {}", file.as_deref().unwrap_or("none"));
    }
    for (key, setting) in json::settings(config) {
        let value = setting.get("value").filter(|value| !value.is_null());
        let value = value.map_or("not set".to_owned(), json::compact);
        let source = setting.get("source").and_then(|source| source.as_str());
        let _ = writeln!(text, "{key} = {value} ({})", source.unwrap_or_default());
    }
    let names: Vec<_> = config.env.keys().map(String::as_str).collect();
    // The values may be secret.
    let _ = writeln!(text, "env = [{}]", plain(&names.join(", ")));
    for (pool, seats) in &config.pools {
        let _ = writeln!(text, "pool {pool} = {seats}");
    }
    for dir in &config.gc_dirs {
        let _ = writeln!(text, "gc dir {}", plain(&dir.display().to_string()));
    }
    match &config.gc_guard_slots {
        None => text.push_str("gc waits for every slot\n"),
        Some(slots) => {
            let slots: Vec<_> = slots.iter().map(Name::as_str).collect();
            let _ = writeln!(text, "gc guard slots = [{}]", slots.join(", "));
        }
    }
    text
}

#[allow(
    clippy::cast_precision_loss,
    reason = "an f64 is exact up to 8 petabytes, and this is rounded anyway"
)]
fn ratio(bytes: u64, unit: u64, digits: usize) -> String {
    format!("{:.digits$}", bytes as f64 / unit as f64)
}
