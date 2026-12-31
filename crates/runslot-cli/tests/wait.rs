//! `runslot wait`: what it finds, how fast, and what it refuses to read.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[test]
fn says_which_text_came_first() {
    let home = Home::new();
    home.write("work/a.log", "ok\nBUILD FAILED\nBUILD SUCCEEDED\n");
    let args = ["wait", "--file", "a.log", "--contains", "BUILD SUCCEEDED"];
    let both = [&args[..], &["--contains", "BUILD FAILED"]].concat();
    let ran = home.run(&both);
    assert_eq!((ran.code, &*ran.out), (0, "BUILD FAILED\n"));
    let json = home.run(&[&both[..], &["--json"]].concat()).json();
    assert_eq!(
        (&json["matched"], &json["offset"]),
        (&json!("BUILD FAILED"), &json!(3))
    );
}

#[test]
fn a_new_line_ends_the_wait_at_once() {
    let home = Home::new();
    let log = home.write("work/a.log", "old DONE\n");
    let wait = home.start(&["wait", "--file", "a.log", "--contains", "DONE", "--new"]);
    // Long enough to be asleep by then.
    thread::sleep(Duration::from_millis(400));
    let mut file = OpenOptions::new().append(true).open(log).unwrap();
    file.write_all(b"DO").unwrap();
    thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    file.write_all(b"NE\n").unwrap();
    let ran = Ran::new(wait.wait_with_output().unwrap());
    assert_eq!((ran.code, &*ran.out), (0, "DONE\n"));
    // It looks once per second anyway. Less than that proves that the kernel woke it up.
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[test]
fn a_file_that_does_not_exist_yet() {
    let home = Home::new();
    let wait = home.start(&["wait", "--file", "later.log", "--contains", "DONE"]);
    thread::sleep(Duration::from_millis(200));
    home.write("work/later.log", "DONE");
    assert!(wait.wait_with_output().unwrap().status.success());
}

#[test]
fn too_late() {
    let home = Home::new();
    home.write("work/a.log", "nothing\n");
    let ran = home.run(&[
        "wait",
        "--file=a.log",
        "--contains=x",
        "--timeout=0.1",
        "--json",
    ]);
    let json = ran.json();
    assert_eq!((ran.code, &json["timed_out"]), (124, &json!(true)));
    assert_eq!(
        (&json["ok"], &json["matched"]),
        (&json!(false), &json!(null))
    );
}

#[test]
fn what_is_no_log_is_refused() {
    let home = Home::new();
    let log = home.write("work/a.log", "DONE");
    std::os::unix::fs::symlink(&log, home.work().join("link.log")).unwrap();
    let fifo = home.work().join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    home.write("work/.env", "DONE");
    home.write(".ssh/config", "DONE");
    home.write(".claude/history.jsonl", "DONE");
    fs::create_dir(home.work().join("folder")).unwrap();
    for file in [
        "link.log",
        "fifo",
        ".env",
        "../.ssh/config",
        "../.ssh/id_new",
        "../.claude/history.jsonl",
        "../.claude/worktrees/../history.jsonl",
        "folder",
        "/dev/zero",
    ] {
        let ran = home.run(&["wait", "--file", file, "--contains", "DONE", "--timeout=5"]);
        assert_eq!((ran.code, &*ran.out), (3, ""), "{file}: {}", ran.err);
    }
    // Agents keep whole checkouts in there.
    let log = home.write(".claude/worktrees/x/a.log", "DONE");
    let ran = home.run(&["wait", "--file", log.to_str().unwrap(), "--contains=DONE"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
}
