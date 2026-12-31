//! Names that others have chosen: nothing in them acts on a terminal, as text or as JSON.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran, wait_for_lines};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Red text, the same with one C1 character, text from right to left in three ways, DEL, a line of
/// its own, and a character without any width.
const EVIL: &str =
    "a\u{1b}[31mb\u{9b}31mc\u{202e}d\u{61c}e\u{2066}f\u{7f}g\nh\u{200b}i\u{85}j\u{feff}k";
const SHOWN: &str = "a?[31mb?31mc?d?e?f?g?h?i?j?k";

/// Checks everything that was printed, and that the name was printed at all.
fn check(ran: &Ran, code: i32, what: &str) {
    check_harmless(ran, code, what);
    assert!(ran.out.contains(SHOWN), "{what}: {:?}", ran.out);
}

fn check_harmless(ran: &Ran, code: i32, what: &str) {
    assert_eq!(ran.code, code, "{what}: {:?} {:?}", ran.out, ran.err);
    for text in [&ran.out, &ran.err] {
        // The characters that are in the name, and all other ones of their kind.
        let bad = |c: char| (c.is_control() && c != '\n') || (EVIL.contains(c) && !c.is_ascii());
        assert!(!text.contains(bad), "{what}: {text:?}");
        // An escaped one comes back as soon as somebody decodes it. Nobody decodes the notation of
        // Rust, `\u{1b}`, which some messages have.
        let mut escapes = text.split("\\u").skip(1);
        assert!(
            escapes.all(|rest| rest.starts_with('{')),
            "{what}: {text:?}"
        );
    }
}

/// Runs it twice: once for people, and once for programs.
fn check_both(home: &Home, args: &[&str], code: i32) {
    let text = home.run(args);
    check(&text, code, &format!("{args:?}"));
    let json = home.run(&[&["--json"], args].concat());
    check(&json, code, &format!("{args:?} as JSON"));
    json.json();
}

fn evil_folder(home: &Home, parent: &str) -> PathBuf {
    let folder = home.0.join(parent).join(EVIL);
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn the_folder_of_a_build() {
    let home = Home::new();
    let folder = evil_folder(&home, "work");
    let ready = home.0.join("ready");
    let script = format!("echo ready > {}; exec sleep 60", ready.display());
    let mut command = home.command();
    let command = command.args(["run", "--slot=x", "--", "/bin/sh", "-c", &script]);
    let mut child = command.current_dir(folder).spawn().unwrap();
    wait_for_lines(&ready, 1);
    check_both(&home, &["status"], 0);
    // Whoever has to wait for it reads the same, this time on stderr.
    let busy = home.script(&["--slot=x", "--wait=0", "--json"], "");
    let json = busy.report()["message"].as_str().unwrap().to_owned();
    assert!(busy.code == 75 && json.contains(SHOWN), "{json:?}");
    assert!(!busy.err.contains('\u{1b}'), "{:?}", busy.err);
    common::send("-TERM", child.id());
    child.wait().unwrap();
}

#[test]
fn the_name_of_a_program() {
    let home = Home::new();
    let ran = home.run(&["run", "--json", "--", &format!("./{EVIL}")]);
    assert_eq!((ran.code, &*ran.out), (127, ""));
    assert_eq!(ran.report()["command"], SHOWN);
    assert!(!ran.err.contains(['\u{1b}', '\u{9b}', '\u{202e}']));
}

#[test]
fn a_cache_that_is_cleaned() {
    let home = Home::new();
    let folder = evil_folder(&home, "cache");
    fs::write(folder.join("x"), "x").unwrap();
    let dir = ["gc", "--max-gb=0", "--dir", text(&folder)];
    check_both(&home, &[&dir[..], &["--dry-run"]].concat(), 0);
    check_both(&home, &dir, 0);
    // Refusals quote it as well, on stdout only as JSON.
    let missing = folder.join("none");
    let ran = home.run(&["gc", "--json", "--max-gb=0", "--dir", text(&missing)]);
    check(&ran, 1, "a missing folder");
}

#[test]
fn a_log_and_what_is_in_it() {
    let home = Home::new();
    let log = evil_folder(&home, "work").join("a.log");
    fs::write(&log, format!("before\n{EVIL}\nafter\n")).unwrap();
    let wait = ["wait", "--timeout=0.05", "--file"];
    let harmless = home.write("work/a.log", &fs::read_to_string(&log).unwrap());
    // The text that was found.
    let found = [&wait[..], &[text(&harmless), "--contains", EVIL]].concat();
    check_both(&home, &found, 0);
    // The file, if there is no text to look for.
    check_both(&home, &[&wait[..], &[text(&log)]].concat(), 0);
    // The file, in the report of a timeout.
    let late = [&wait[..], &[text(&log), "--contains=never", "--json"]].concat();
    check(&home.run(&late), 124, "a timeout");
}

#[test]
fn the_configuration() {
    let home = Home::new();
    let escaped = EVIL.chars().map(|c| format!("\\U{:08X}", c as u32));
    let evil = escaped.collect::<Vec<_>>().concat();
    home.configure(&format!(
        "[env]\n\"{evil}\" = \"x\"\n[sim]\ndevice = \"{evil}\"\n[gc]\ndirs = [\"/{evil}\"]"
    ));
    let state = home.0.join(EVIL);
    let folder = evil_folder(&home, "work");
    fs::write(folder.join(".runslot.toml"), "wait = 5").unwrap();
    for json in [None, Some("--json")] {
        let mut command = home.command();
        command.args(["config", "--show", "--state-dir", text(&state)]);
        let output = command.args(json).current_dir(&folder).output().unwrap();
        let ran = Ran::new(output);
        check(&ran, 0, "config --show");
        // The file of the repository, the state, the simulator, the variable and the cache.
        assert_eq!(ran.out.matches(SHOWN).count(), 5, "{}", ran.out);
    }
    // A file that cannot be read is an error with its name in it.
    fs::write(folder.join(".runslot.toml"), format!("{EVIL:?} = 1")).unwrap();
    let mut command = home.command();
    let command = command.args(["status", "--json"]).current_dir(&folder);
    check(&Ran::new(command.output().unwrap()), 3, "a broken file");
}

#[test]
fn the_folder_with_the_state() {
    let home = Home::new();
    let state = home.0.join(EVIL);
    let status = ["status", "--json", "--state-dir", text(&state)];
    check(&home.run(&status), 0, "status");
}

#[test]
fn an_unknown_lease() {
    let home = Home::new();
    for json in [&[][..], &["--json"]] {
        let ran = home.run(&[&["lease", "release", EVIL], json].concat());
        check_harmless(&ran, 1, "lease release");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_simulator() {
    let home = Home::new();
    let list = serde_json::json!({"devices": {"x.iOS-26-5": [{
        "udid": EVIL, "name": EVIL, "deviceTypeIdentifier": "x.iPhone-17", "state": "Booted",
    }]}});
    home.write("list.json", &list.to_string());
    let sim = |args: &[&str]| {
        let mut command = home.fake_xcrun("#!/bin/sh\ncat \"$HOME/list.json\"");
        Ran::new(command.arg("sim").args(args).output().unwrap())
    };
    for json in [&[][..], &["--json"]] {
        check(&sim(&[&["status"], json].concat()), 0, "sim status");
        check(&sim(&[&["lease"], json].concat()), 0, "sim lease");
        check(&home.run(&[&["status"], json].concat()), 0, "status");
        // As JSON, this names the lease.
        let release = sim(&[&["release", EVIL], json].concat());
        check_harmless(&release, 0, "sim release");
        let prune = ["prune", "--all", "--dry-run"];
        check(&sim(&[&prune, json].concat()), 0, "sim prune");
    }
}
