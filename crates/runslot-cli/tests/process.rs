//! Timeouts, cancellation and process groups.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran, is_alive, send, wait_for_lines};
use serde_json::json;
use std::{
    os::unix::process::CommandExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn a_timeout_ends_the_whole_group() {
    let home = Home::new();
    let list = home.0.join("pids");
    let script = format!(
        "sleep 60 & echo $! > {0}; sleep 60 & echo $! >> {0}; echo started; wait",
        list.display()
    );
    let start = Instant::now();
    let ran = home.script(&["--timeout", "0.7"], &script);
    assert_eq!((ran.code, &*ran.out), (124, "started\n"));
    assert!(ran.err.contains("did not end within 0.7 s"), "{}", ran.err);
    // Everything obeyed TERM, so there was no reason to use up the grace period.
    assert!(start.elapsed() < Duration::from_secs(4));
    for pid in wait_for_lines(&list, 2) {
        assert!(!is_alive(&pid));
    }
}

#[test]
fn what_ignores_term_is_killed() {
    let home = Home::new();
    let list = home.0.join("pids");
    // The leader leaves at once. Its child ignores TERM and must go all the same.
    let script = format!(
        "/bin/sh -c 'trap \"\" TERM; echo $$ > {}; while :; do sleep 1; done' & wait",
        list.display()
    );
    let start = Instant::now();
    let ran = home.script(&["--timeout=0.7", "--kill-after=0.5", "--json"], &script);
    let report = ran.report();
    assert_eq!((ran.code, &report["exit_code"]), (124, &json!(124)));
    assert_eq!(
        (&report["timed_out"], &report["signal"]),
        (&json!(true), &json!(null))
    );
    // The time does not include the grace period.
    assert!(report["duration_ms"].as_u64().unwrap() < 1100, "{report}");
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!is_alive(&wait_for_lines(&list, 1)[0]));
}

#[test]
fn no_grace_period_means_kill_at_once() {
    let home = Home::new();
    let list = home.0.join("pids");
    let script = format!(
        "trap '' TERM; /bin/sh -c 'trap \"\" TERM; echo $$ > {0}; while :; do sleep 1; done' & \
         while :; do sleep 1; done",
        list.display()
    );
    let start = Instant::now();
    let ran = home.script(&["--timeout=0.5", "--kill-after=0"], &script);
    assert_eq!(ran.code, 124);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(!is_alive(&wait_for_lines(&list, 1)[0]));
}

#[test]
fn a_stopped_command_still_ends() {
    let home = Home::new();
    let list = home.0.join("pids");
    let script = format!("echo $$ > {}; kill -STOP $$; sleep 60", list.display());
    let start = Instant::now();
    let ran = home.script(&["--timeout", "0.5"], &script);
    assert_eq!(ran.code, 124);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "TERM waited for KILL"
    );
    assert!(!is_alive(&wait_for_lines(&list, 1)[0]));
}

/// `cargo test &` in a script passes on an ignored INT, and runslot rightly leaves it ignored.
fn is_ignored_here(signal: &str) -> bool {
    let script = format!("kill {signal} $$");
    let sh = Command::new("/bin/sh").args(["-c", &script]).status();
    sh.unwrap().success()
}

#[test]
fn cancelling_runslot_cancels_the_command() {
    let home = Home::new();
    for (signal, number) in [("-TERM", 15), ("-INT", 2), ("-HUP", 1)] {
        if is_ignored_here(signal) {
            continue;
        }
        let list = home.0.join(format!("pids{signal}"));
        // `exec` because a shell in the background may ignore INT for its children.
        let script = format!("echo $$ > {}; exec sleep 60", list.display());
        let child = home.start(&["run", "--json", "--", "/bin/sh", "-c", &script]);
        let pid = &wait_for_lines(&list, 1)[0];
        send(signal, child.id());
        let ran = Ran::new(child.wait_with_output().unwrap());
        assert_eq!(ran.code, 128 + number);
        assert_eq!(ran.report()["signal"], number);
        assert!(!is_alive(pid));
        assert_eq!(home.script(&["--wait", "0"], "exit 0").code, 0);
    }
}

#[test]
fn nohup_is_respected() {
    let home = Home::new();
    let script = format!(
        "trap '' HUP; exec {} run -- /bin/sh -c 'kill -HUP $PPID; sleep 0.3; exit 6'",
        env!("CARGO_BIN_EXE_runslot")
    );
    let mut sh = Command::new("/bin/sh");
    sh.env("HOME", &home.0)
        .args(["-c", &script])
        .process_group(0);
    assert_eq!(sh.output().unwrap().status.code(), Some(6));
}

#[test]
fn a_parent_that_ignores_its_children_does_no_harm() {
    // An ignored SIGCHLD is inherited, and would make every exit code disappear.
    let home = Home::new();
    let script = format!(
        "trap '' CHLD; exec {} run -- /bin/sh -c 'exit 6'",
        env!("CARGO_BIN_EXE_runslot")
    );
    let mut sh = Command::new("/bin/sh");
    sh.env("HOME", &home.0).args(["-c", &script]);
    assert_eq!(sh.output().unwrap().status.code(), Some(6));
}

#[test]
fn zero_means_no_limit() {
    let home = Home::new();
    home.configure("timeout = 0.2");
    assert_eq!(home.script(&[], "sleep 0.6").code, 124);
    assert_eq!(home.script(&["--timeout", "0"], "sleep 0.6").code, 0);
}
