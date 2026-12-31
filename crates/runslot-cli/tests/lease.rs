//! `runslot lease`: seats, owners and time limits.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran, is_alive, send, until};
use serde_json::json;
use std::{fs, process::Command};

/// Somebody to own a lease.
fn owner() -> std::process::Child {
    let owner = Command::new("sleep").arg("60").spawn().unwrap();
    if cfg!(target_os = "linux") {
        // For a moment, a new process can still have the name of this test.
        let name = format!("/proc/{}/comm", owner.id());
        until("sleep", || fs::read_to_string(&name).unwrap() == "sleep\n");
    }
    owner
}

#[test]
fn a_seat_for_a_process() {
    let home = Home::new();
    let mut owner = owner();
    let pid = owner.id().to_string();
    let acquire = ["lease", "acquire", "gpu", "--pid", &pid];
    let ran = home.run(&acquire);
    let id = ran.out.trim();
    assert!(
        ran.code == 0 && id.starts_with("gpu-1-"),
        "{}{}",
        ran.out,
        ran.err
    );
    assert!(
        ran.err.contains(&format!("pid {pid} (sleep)")),
        "{}",
        ran.err
    );

    // One seat unless somebody says otherwise.
    let busy = home.run(&[&acquire[..], &["--json"]].concat());
    let json = busy.json();
    assert_eq!((busy.code, &json["reason"]), (75, &json!("pool")));
    assert_eq!(json["leases"][0]["id"], id);
    let second = home.run(&[&acquire[..], &["--max=2", "--json"]].concat());
    assert_eq!(second.json()["lease"]["seat"], 2);

    assert_eq!(home.run(&["lease", "release", id]).code, 0);
    assert_eq!(home.run(&["lease", "release", id]).code, 1);
    let left = home.run(&["lease", "status", "gpu", "--json"]).json();
    assert_eq!(left["pools"][0]["leases"].as_array().unwrap().len(), 1);

    // A crash of the owner is all it takes to free the other seat.
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(!is_alive(&pid));
    let status = home.run(&["lease", "status"]).out;
    assert!(status.contains("has ended with pid"), "{status}");
    assert_eq!(home.run(&["lease", "acquire", "gpu"]).code, 0);
}

#[test]
fn a_release_lets_the_next_one_in() {
    let home = Home::new();
    let id = home.run(&["lease", "acquire", "port"]).out;
    let next = home.start(&["lease", "acquire", "port", "--wait", "20"]);
    assert_eq!(home.run(&["lease", "release", id.trim()]).code, 0);
    let ran = Ran::new(next.wait_with_output().unwrap());
    assert!(ran.code == 0 && ran.out != id, "{}", ran.err);
}

#[test]
fn the_shell_is_the_owner_unless_somebody_else_is() {
    let home = Home::new();
    let bin = env!("CARGO_BIN_EXE_runslot");
    let mut sh = home.command();
    let mut script = Command::new("/bin/sh");
    script.env("HOME", &home.0).current_dir(home.work());
    let line = format!("{bin} lease acquire db; {bin} lease acquire db; echo $?");
    let ran = Ran::new(script.args(["-c", &line]).output().unwrap());
    assert!(ran.out.ends_with("\n75\n"), "{}", ran.out);
    assert!(ran.err.contains("Use --pid"), "{}", ran.err);
    // The shell has ended, and the lease with it.
    let again = sh.args(["lease", "acquire", "db"]).output().unwrap();
    assert!(again.status.success());
    let gone = home.run(&["lease", "acquire", "db", "--pid", "2147483647"]);
    assert_eq!(gone.code, 1);
}

#[test]
fn leases_end_with_their_time() {
    let home = Home::new();
    home.configure("[pools]\nports = 2");
    let acquire = |ttl| home.run(&["lease", "acquire", "ports", "--ttl", ttl]);
    // These outlast the next calls, however long a busy computer takes to start them.
    let ids = ["600", "600"].map(|ttl| acquire(ttl).out);
    assert_eq!(acquire("600").code, 75);
    for id in ids {
        assert_eq!(home.run(&["lease", "release", id.trim()]).code, 0);
    }
    assert_eq!(acquire("0.01").code, 0);
    until("the end of the lease", || {
        let dry = home.run(&["lease", "prune", "--dry-run", "--json"]).json();
        dry["leases"].as_array().unwrap().len() == 1
    });
    let pruned = home.run(&["lease", "prune", "ports", "--json"]).json();
    assert_eq!(pruned["leases"][0]["state"], "expired");
    assert_eq!(home.run(&["lease", "prune"]).out, "nothing to prune\n");
    assert_eq!(home.run(&["lease", "status"]).out, "no leases\n");
}

#[test]
fn many_at_once_get_different_seats() {
    let home = Home::new();
    let mut owner = owner();
    let pid = owner.id().to_string();
    let args = [
        "lease", "acquire", "many", "--max=5", "--json", "--pid", &pid,
    ];
    let all: Vec<_> = (0..10).map(|_| home.start(&args)).collect();
    let mut seats = Vec::new();
    for one in all {
        let ran = Ran::new(one.wait_with_output().unwrap());
        if ran.code == 0 {
            seats.push(ran.json()["lease"]["seat"].as_u64().unwrap());
        } else {
            assert_eq!(ran.code, 75);
        }
    }
    seats.sort_unstable();
    assert_eq!(seats, [1, 2, 3, 4, 5]);
    send("-KILL", owner.id());
    owner.wait().unwrap();
}
