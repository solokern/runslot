//! How a simulator is chosen. `tests/sim.rs` of the command line runs all of it with a made-up
//! `xcrun`.

#![forbid(unsafe_code)]

use super::*;
use crate::Process;

/// In the order of the names of the systems, as `simctl` does it.
const LISTING: &str = r#"{"devices": {
  "com.apple.CoreSimulator.SimRuntime.iOS-18-6": [
    {"udid": "OLD", "name": "iPhone 16", "state": "Shutdown",
     "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-16"}],
  "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
    {"udid": "PAD", "name": "iPad Air", "state": "Shutdown",
     "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-Air"},
    {"udid": "NEW", "name": "iPhone 17", "state": "Shutdown", "isAvailable": true,
     "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17"},
    {"udid": "PRO", "name": "iPhone 17 Pro", "state": "Shutdown",
     "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro"}],
  "com.apple.CoreSimulator.SimRuntime.watchOS-26-5": [
    {"udid": "WATCH", "name": "Watch", "state": "Booted"}]
}}"#;

fn listed(booted: &[&str]) -> Vec<Simulator> {
    let mut all = parse(LISTING.as_bytes()).unwrap();
    for simulator in &mut all {
        simulator.booted = booted.contains(&simulator.udid.as_str());
    }
    all
}

fn lease(udid: &str, booted_by_runslot: bool) -> Lease {
    let request = LeaseRequest {
        owner: Process::current().unwrap(),
        ttl: None,
    };
    let mut lease = request.grant("sim", 1);
    lease.simulator = Some(LeasedSimulator {
        udid: udid.to_owned(),
        name: udid.to_owned(),
        booted_by_runslot,
    });
    lease
}

/// What would be leased, and what would be shut down for it.
fn plan(
    booted: &[&str],
    live: &[Lease],
    ended: &[Lease],
    wish: Option<&str>,
    max: u32,
) -> std::result::Result<(String, Option<String>), String> {
    let all = listed(booted);
    let plan = choose(&all, live, ended, wish, max).unwrap()?;
    let shut_down = plan.shut_down.map(|s| s.udid.clone());
    Ok((plan.simulator.udid.clone(), shut_down))
}

fn only(udid: &str) -> (String, Option<String>) {
    (udid.to_owned(), None)
}

#[test]
fn only_ios_is_listed() {
    let all = parse(LISTING.as_bytes()).unwrap();
    let udids: Vec<_> = all.iter().map(|s| s.udid.as_str()).collect();
    assert_eq!(udids, ["OLD", "PAD", "NEW", "PRO"]);
    assert_eq!(all[2].runtime, "iOS 26.5");
    assert!(parse(b"[]").is_err());
}

#[test]
fn an_iphone_with_the_latest_system_unless_one_runs_already() {
    assert_eq!(plan(&[], &[], &[], None, 1), Ok(only("NEW")));
    assert_eq!(plan(&["OLD"], &[], &[], None, 1), Ok(only("OLD")));
    assert_eq!(plan(&[], &[], &[], Some("iPad Air"), 1), Ok(only("PAD")));
    assert_eq!(plan(&[], &[], &[], Some("pro"), 1), Ok(only("PRO")));
    let all = listed(&[]);
    let nothing = choose(&all, &[], &[], Some("Nokia"), 1);
    assert!(matches!(nothing, Err(Error::NotFound(_))));
}

#[test]
fn no_more_than_the_limit() {
    let live = [lease("NEW", true)];
    // One that is about to boot counts already.
    for booted in [&[][..], &["NEW"]] {
        assert!(plan(booted, &live, &[], None, 1).is_err());
        assert_eq!(plan(booted, &live, &[], None, 2), Ok(only("PRO")));
        assert!(plan(booted, &live, &[], Some("NEW"), 2).is_err());
    }
    // Somebody else booted this one, and it is not what was asked for.
    let why = plan(&["OLD"], &[], &[], Some("PRO"), 1).unwrap_err();
    assert!(why.contains("sim prune --all"), "{why}");
}

#[test]
fn what_a_crash_left_behind_makes_room() {
    let ended = [lease("OLD", true)];
    let swapped = Ok(("PRO".to_owned(), Some("OLD".to_owned())));
    assert_eq!(plan(&["OLD"], &[], &ended, Some("PRO"), 1), swapped);
    // Not if runslot did not boot it.
    let ended = [lease("OLD", false)];
    assert!(plan(&["OLD"], &[], &ended, Some("PRO"), 1).is_err());
}

#[test]
fn small_computers_get_one() {
    let gib = 1 << 30;
    let limits = [8, 16, 24, 36, 512].map(|memory| Simulators::default_max(memory * gib));
    assert_eq!(limits, [1, 1, 1, 2, 4]);
}
