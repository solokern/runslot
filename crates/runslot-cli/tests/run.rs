//! `runslot run`: slots, admission, and what the command gets to see.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran, send, until, wait_for_lines};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    thread,
    time::Duration,
};

#[test]
fn the_command_does_not_notice() {
    let home = Home::new();
    let ran = home.script(&[], "echo out; echo err >&2; exit 7");
    assert_eq!((ran.code, &*ran.out, &*ran.err), (7, "out\n", "err\n"));
    assert_eq!(home.script(&[], "kill -KILL $$").code, 137);
    // Arguments are never read by a shell.
    let ran = home.run(&["run", "--", "echo", "$HOME; ls", "--json"]);
    assert_eq!(ran.out, "$HOME; ls --json\n");
}

#[test]
fn what_cannot_be_started() {
    let home = Home::new();
    assert_eq!(home.run(&["run", "--", "no-such-program"]).code, 127);
    let file = home.write("work/plain.txt", "");
    let ran = home.run(&["run", "--json", "--", file.to_str().unwrap()]);
    assert_eq!((ran.code, &ran.report()["started"]), (126, &json!(false)));
    // Nothing is left behind that others would wait for.
    assert_eq!(home.script(&["--wait", "0"], "exit 0").code, 0);
}

#[test]
fn the_report_is_the_last_line_of_stderr() {
    let home = Home::new();
    let ran = home.script(&["--slot", "b", "--slot", "a", "--json"], "echo hi; exit 3");
    assert_eq!(ran.out, "hi\n");
    let report = ran.report();
    assert_eq!(report["kind"], "run");
    assert_eq!(
        (&report["ok"], &report["exit_code"]),
        (&json!(false), &json!(3))
    );
    assert_eq!(report["slots"], json!(["b", "a"]));
    assert_eq!(report["command"], "sh");
}

#[test]
fn one_at_a_time() {
    let home = Home::new();
    let log = home.0.join("log");
    let script = format!(
        "echo start >> {0}; sleep 0.05; echo end >> {0}",
        log.display()
    );
    let args = ["run", "--slot", "x", "--", "/bin/sh", "-c", &script];
    let runs: Vec<_> = (0..6).map(|_| home.start(&args)).collect();
    for run in runs {
        assert!(run.wait_with_output().unwrap().status.success());
    }
    let lines = fs::read_to_string(&log).unwrap();
    assert_eq!(lines, "start\nend\n".repeat(6));
}

#[test]
fn whoever_waits_too_long_learns_why() {
    let home = Home::new();
    let holding = home.hold(&[]);
    let marker = home.0.join("marker");
    let script = format!("touch {}", marker.display());
    let ran = home.script(&["--wait", "0.1", "--json"], &script);
    assert_eq!((ran.code, &*ran.out), (75, ""));
    assert!(!marker.exists());
    let report = ran.report();
    assert_eq!(
        (&report["kind"], &report["reason"]),
        (&json!("busy"), &json!("slot"))
    );
    let holder = &report["slot"]["holder"];
    assert_eq!(holder["pid"], holding.child.id());
    assert_eq!(holder["job"]["pid"].to_string(), holding.job);
    assert_eq!(holder["folder"], home.work().to_str().unwrap());
    let pid = format!("held by pid {}", holding.child.id());
    assert!(
        ran.err.contains(&pid) && ran.err.contains("waiting: "),
        "{}",
        ran.err
    );
    // Other slots are free, and `--no-slot` needs none.
    assert_eq!(home.script(&["--wait=0", "--slot=other"], "exit 0").code, 0);
    assert_eq!(home.script(&["--wait=0", "--no-slot"], "exit 0").code, 0);
}

#[test]
fn the_next_one_starts_when_the_slot_is_free() {
    let home = Home::new();
    let holding = home.hold(&[]);
    let next = home.start(&["run", "--wait", "20", "--", "echo", "my turn"]);
    drop(holding);
    let ran = Ran::new(next.wait_with_output().unwrap());
    assert_eq!((ran.code, &*ran.out), (0, "my turn\n"));
}

#[test]
fn a_run_in_a_run_does_not_wait_for_itself() {
    let home = Home::new();
    let bin = env!("CARGO_BIN_EXE_runslot");
    let inner = format!("{bin} run --wait 0 -- {bin} run --wait 0 --slot more -- echo inside");
    let ran = home.script(&["--slot", "build"], &inner);
    assert_eq!((ran.code, &*ran.out), (0, "inside\n"), "{}", ran.err);
    // Nor for the memory that the one around it uses, unless it asks for that.
    home.configure("");
    let config = home.0.join(".config/runslot/config.toml");
    let greedy = format!(
        "echo 'min_free_mem = 100' > {}; {bin} run --wait 0 -- echo inside; \
         {bin} run --wait 0 --min-free-mem 100 -- echo never",
        config.display()
    );
    let ran = home.script(&[], &greedy);
    assert_eq!((ran.code, &*ran.out), (75, "inside\n"), "{}", ran.err);
    home.configure("");
    // A copied variable is no key: the one it names has ended.
    let ran = home.script(&[], "printf %s \"$RUNSLOT_HELD\"");
    let _holding = home.hold(&[]);
    let mut stranger = home.command();
    let stranger = stranger.env("RUNSLOT_HELD", ran.out);
    let output = stranger.args(["run", "--wait=0", "--", "true"]).output();
    assert_eq!(output.unwrap().status.code(), Some(75));
}

#[test]
fn a_command_that_lost_its_runslot_keeps_the_slot() {
    let home = Home::new();
    let holding = home.hold(&[]);
    send("-KILL", holding.child.id());
    let mut ran = home.script(&["--wait", "0", "--json"], "exit 0");
    until("the end of runslot", || {
        // Not even while runslot is on its way out may somebody else have the slot.
        assert_eq!((ran.code, &*ran.out), (75, ""), "{}", ran.err);
        let is_over = ran.report()["slot"]["state"] == "orphaned";
        if !is_over {
            ran = home.script(&["--wait", "0", "--json"], "exit 0");
        }
        is_over
    });
    assert!(ran.err.contains("whose runslot was killed"), "{}", ran.err);
    let next = home.start(&["run", "--wait", "20", "--", "true"]);
    send("-KILL", holding.job.parse().unwrap());
    assert!(next.wait_with_output().unwrap().status.success());
}

/// The kernel lets go of the lock, and wakes up whoever waits for it, before the process that had
/// it counts as dead.
#[test]
fn whoever_waits_is_not_fooled_by_a_dying_runslot() {
    let home = Home::new();
    for _ in 0..10 {
        let holding = home.hold(&[]);
        let mut next = home.start(&["run", "--wait", "20", "--", "true"]);
        let mut lines = BufReader::new(next.stderr.take().unwrap()).lines();
        let mut line = || lines.next().map(Result::unwrap).unwrap_or_default();
        let held = line();
        assert!(held.contains("is held by pid"), "{held}");
        send("-KILL", holding.child.id());
        let orphaned = line();
        send("-KILL", holding.job.parse().unwrap());
        assert!(orphaned.contains("whose runslot was killed"), "{orphaned}");
        assert!(next.wait().unwrap().success());
    }
}

#[test]
fn killed_at_any_moment_runslot_leaves_no_command_without_a_slot() {
    let home = Home::new();
    let pid = home.0.join("pid");
    let script = format!("echo $$ > {}; exec sleep 60", pid.display());
    for round in 0..40 {
        let _ = fs::remove_file(&pid);
        let mut runslot = home.start(&["run", "--", "/bin/sh", "-c", &script]);
        thread::sleep(Duration::from_micros(200 * round));
        send("-KILL", runslot.id());
        runslot.wait().unwrap();
        let mut ran = home.script(&["--wait", "0", "--json"], "exit 0");
        until("an answer", || {
            // A command that has not started yet keeps the lock until it notices.
            let is_held = ran.code == 75 && ran.report()["slot"]["state"] == "held";
            if is_held {
                ran = home.script(&["--wait", "0", "--json"], "exit 0");
            }
            !is_held
        });
        if ran.code == 75 {
            let job = &ran.report()["slot"]["holder"]["job"]["pid"];
            send("-KILL", job.as_u64().unwrap().try_into().unwrap());
        } else {
            thread::sleep(Duration::from_millis(20));
            assert!(!pid.exists(), "it runs without a slot, round {round}");
        }
    }
}

#[test]
fn too_little_memory_or_too_much_load() {
    let home = Home::new();
    // No computer has all of its memory available.
    let ran = home.script(&["--min-free-mem=100", "--wait=0", "--json"], "exit 0");
    let report = ran.report();
    assert_eq!((ran.code, &report["reason"]), (75, &json!("memory")));
    assert!(ran.err.contains("100.0% are needed"), "{}", ran.err);
    // The slot is free again at once.
    assert_eq!(home.script(&["--wait=0"], "exit 0").code, 0);
    assert_eq!(home.script(&["--max-load=10000"], "exit 0").code, 0);
}

#[test]
fn variables_for_commands() {
    let home = Home::new();
    home.configure("[env]\nCACHE = \"from user\"\nKEPT = \"from user\"");
    let mut command = home.command();
    command.env("KEPT", "from outside");
    command.args(["run", "--env", "FLAG=a=b", "--", "/bin/sh", "-c"]);
    let ran = command.arg("echo \"$CACHE, $KEPT, $FLAG\"").output();
    assert_eq!(Ran::new(ran.unwrap()).out, "from user, from outside, a=b\n");
}

#[test]
fn a_slot_is_free_as_soon_as_its_command_ends() {
    let home = Home::new();
    // Whatever goes on in the background, a daemon for example, is not what the slot is for.
    let pid = home.0.join("pid");
    let script = format!("sleep 30 >&- 2>&- & echo $! > {}", pid.display());
    assert_eq!(home.script(&[], &script).code, 0);
    assert_eq!(home.script(&["--wait", "0"], "exit 0").code, 0);
    send("-KILL", wait_for_lines(&pid, 1)[0].parse().unwrap());
}

#[test]
fn state_folders_that_cannot_be_trusted() {
    let home = Home::new();
    let elsewhere = home.0.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let link = home.0.join("link");
    symlink(&elsewhere, &link).unwrap();
    let shared = home.0.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    for bad in [&link, &shared, &home.0.join(".ssh/x"), Path::new("/")] {
        let ran = home.script(&["--state-dir", bad.to_str().unwrap()], "echo ran");
        assert_eq!(
            (ran.code, &*ran.out),
            (3, ""),
            "{}: {}",
            bad.display(),
            ran.err
        );
    }
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}
