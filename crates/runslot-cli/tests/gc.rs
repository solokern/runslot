//! `runslot gc`: what goes, what stays, and what it will not touch.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::{Home, Ran};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MB: usize = 1_000_000;

/// A file of 1 MB that was last used some days ago.
fn cached(home: &Home, path: &str, days: u64) -> PathBuf {
    let path = home.write(path, &"x".repeat(MB));
    let then = SystemTime::now() - Duration::from_secs(days * 86_400);
    let times = fs::FileTimes::new().set_accessed(then).set_modified(then);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(times)
        .unwrap();
    path
}

fn gc(home: &Home, dir: &Path, more: &[&str]) -> Ran {
    let args = ["gc", "--json", "--dir", dir.to_str().unwrap()];
    home.run(&[&args[..], more].concat())
}

fn removed(json: &Value) -> u64 {
    json["dirs"][0]["files_removed"].as_u64().unwrap()
}

#[test]
fn the_least_recently_used_goes_first() {
    let home = Home::new();
    let files = [40, 3, 2, 1].map(|days| cached(&home, &format!("cache/d/{days}"), days));
    let dir = home.0.join("cache");
    let limits = ["--max-age-days", "30", "--max-gb", "0.0025"];
    let dry = gc(&home, &dir, &[&limits[..], &["--dry-run"]].concat()).json();
    assert_eq!((removed(&dry), &dry["dry_run"]), (2, &json!(true)));
    assert!(files.iter().all(|f| f.exists()));
    let real = gc(&home, &dir, &limits).json();
    assert_eq!(real["dirs"], dry["dirs"]);
    assert_eq!(files.map(|f| f.exists()), [false, false, true, true]);
}

#[test]
fn never_while_something_is_being_built() {
    let home = Home::new();
    let file = cached(&home, "cache/old", 40);
    let dir = home.0.join("cache");
    let holding = home.hold(&["--slot", "any"]);
    let ran = gc(&home, &dir, &["--max-gb", "0"]);
    assert_eq!((ran.code, &ran.json()["slot"]["name"]), (75, &json!("any")));
    assert!(file.exists());
    // A dry run changes nothing, so it may.
    assert_eq!(gc(&home, &dir, &["--max-gb=0", "--dry-run"]).code, 0);
    // If only `build` counts, another slot does not matter.
    drop(holding);
    home.configure("[gc]\nguard_slots = [\"build\"]");
    let _other = home.hold(&["--slot", "any"]);
    let building = home.hold(&["--slot", "build"]);
    assert_eq!(gc(&home, &dir, &["--max-gb", "0"]).code, 75);
    drop(building);
    assert_eq!(gc(&home, &dir, &["--max-gb", "0"]).code, 0);
    assert!(!file.exists());
}

#[test]
fn links_are_never_followed() {
    let home = Home::new();
    let precious = cached(&home, "precious/photo", 400);
    let dir = home.0.join("cache");
    cached(&home, "cache/old", 40);
    symlink(precious.parent().unwrap(), dir.join("folder")).unwrap();
    symlink(&precious, dir.join("file")).unwrap();
    let ran = gc(&home, &dir, &["--max-gb", "0"]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(precious.exists() && !dir.join("old").exists());
    // Neither at the top nor on the way there.
    symlink(&home.0, home.0.join("link")).unwrap();
    for bad in ["cache/folder", "link/precious"] {
        assert_eq!(
            gc(&home, &home.0.join(bad), &["--max-gb=0"]).code,
            3,
            "{bad}"
        );
    }
    assert!(precious.exists());
}

#[test]
fn what_is_not_a_cache_is_refused() {
    let home = Home::new();
    let inside = cached(&home, "cache/old", 40);
    for folder in [
        ".ssh",
        ".aws",
        "repo/.git",
        "Documents",
        ".config",
        "cache/.gnupg",
    ] {
        fs::create_dir_all(home.0.join(folder)).unwrap();
    }
    let at_home = |path: &str| home.0.join(path).to_str().unwrap().to_owned();
    let mut bad = [
        ".ssh",
        ".aws",
        "repo/.git",
        "repo",
        "Documents",
        ".config",
        "",
    ]
    .map(at_home);
    bad.sort();
    let more = ["cache/../cache", "cache/.gnupg", "cache/old"].map(at_home);
    let fixed = [
        "/", "/usr", "/etc", "/tmp", "/Users", "/home", "/var", "cache",
    ]
    .map(String::from);
    let state = home.state_dir();
    let state = [state.to_str().unwrap().to_owned()];
    for bad in bad.iter().chain(&more).chain(&fixed).chain(&state) {
        let ran = home.run(&["gc", "--max-gb=0", "--dir", bad]);
        // On some systems, not all of the fixed ones exist.
        let is_fine = ran.code == 3 || (ran.code == 1 && fixed.contains(bad));
        assert!(is_fine, "{bad}: {} {}", ran.code, ran.err);
    }
    // One bad folder, and the good one stays as it is, too.
    let good = at_home("cache");
    let both = home.run(&["gc", "--max-gb=0", "--dir", &good, "--dir", "/usr"]);
    assert_eq!(both.code, 3);
    assert!(inside.exists());
}

#[test]
fn limits_come_from_flags_or_from_the_user() {
    let home = Home::new();
    let dir = home.0.join("cache");
    let old = cached(&home, "cache/old", 40);
    assert_eq!(home.run(&["gc"]).code, 2);
    assert_eq!(gc(&home, &dir, &[]).code, 2);
    home.configure("[gc]\ndirs = [\"~/cache\"]\nmax_age_days = 30");
    let ran = home.run(&["gc"]);
    assert!(
        ran.code == 0 && ran.out.contains("removed 1 of 1 files"),
        "{}",
        ran.out
    );
    assert!(!old.exists());
}

#[test]
fn a_dry_run_leaves_nothing_behind() {
    let home = Home::new();
    let old = cached(&home, "cache/old", 40);
    let dir = home.0.join("cache");
    let dry = gc(&home, &dir, &["--max-gb=0", "--dry-run"]);
    assert_eq!((dry.code, removed(&dry.json())), (0, 1), "{}", dry.err);
    assert!(old.exists() && !home.state_dir().exists());
    // Even without a state folder, whatever would contain it is off limits.
    let around = home.state_dir();
    let around = around.parent().unwrap();
    fs::create_dir_all(around).unwrap();
    assert_eq!(gc(&home, around, &["--max-gb=0", "--dry-run"]).code, 3);
    assert_eq!(fs::read_dir(around).unwrap().count(), 0);
}

#[test]
fn a_link_does_not_say_where_it_leads() {
    let home = Home::new();
    fs::create_dir(home.0.join(".ssh")).unwrap();
    symlink(home.0.join(".ssh"), home.0.join("cache")).unwrap();
    let ran = gc(&home, &home.0.join("cache"), &["--max-gb=0"]);
    assert_eq!(ran.code, 3);
    assert!(ran.err.contains("symlinked path"), "{}", ran.err);
    assert!(!format!("{}{}", ran.out, ran.err).contains(".ssh"));
}

#[test]
fn secrets_with_an_ordinary_name_stay() {
    let home = Home::new();
    let dir = home.0.join("cache");
    let secrets = ["gh/hosts.yml", ".config/gcloud/cred.db", "a/gh/hosts.yml"]
        .map(|name| cached(&home, &format!("cache/{name}"), 400));
    let ordinary = cached(&home, "cache/ansible/hosts.yml", 400);
    let whole = gc(&home, &dir, &["--max-gb=0", "--whole-entries"]).json();
    assert_eq!(whole["dirs"][0]["skipped"], 3, "{whole}");
    assert!(secrets.iter().all(|f| f.exists()) && !ordinary.exists());
    let files = gc(&home, &dir, &["--max-gb=0", "--max-age-days=1"]).json();
    assert_eq!(
        (removed(&files), &files["dirs"][0]["skipped"]),
        (0, &json!(3))
    );
    assert!(secrets.iter().all(|f| f.exists()));
}

#[test]
fn checkouts_and_secrets_in_a_cache_stay() {
    let home = Home::new();
    let dir = home.0.join("cache");
    let checkout = cached(&home, "cache/dep/file", 40);
    fs::create_dir(checkout.with_file_name(".git")).unwrap();
    let secret = cached(&home, "cache/tool/.env", 40);
    let json = gc(&home, &dir, &["--max-gb", "0"]).json();
    assert_eq!(json["dirs"][0]["skipped"], 2, "{json}");
    assert!(checkout.exists() && secret.exists());
}
