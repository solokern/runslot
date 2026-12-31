//! `runslot status`, `runslot config`, and the files that settings come from.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

use common::Home;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn status_looks_and_leaves_nothing_behind() {
    let home = Home::new();
    let ran = home.run(&["status"]);
    assert_eq!(ran.code, 0);
    assert!(ran.out.starts_with("memory  ") && ran.out.contains("none was ever used"));
    assert!(!home.state_dir().exists());
    let json = home.run(&["status", "--json"]).json();
    let memory = &json["memory"];
    let bytes = |key: &str| memory[key].as_u64().unwrap();
    assert!(bytes("available_bytes") <= bytes("total_bytes") && bytes("free_bytes") > 0);
    let percent = memory["available_percent"].as_f64().unwrap();
    assert!((0.0..=100.0).contains(&percent));
    assert!(json["cores"].as_u64().unwrap() >= 1);
    assert_eq!(json["load"].as_array().unwrap().len(), 3);
}

#[test]
fn status_shows_who_has_what() {
    let home = Home::new();
    let holding = home.hold(&["--slot", "build"]);
    home.script(&["--slot", "test"], "exit 0");
    let pid = std::process::id().to_string();
    let id = home.run(&["lease", "acquire", "gpu", "--pid", &pid]).out;
    let json = home.run(&["status", "--json"]).json();
    let (build, test) = (&json["slots"][0], &json["slots"][1]);
    assert_eq!(
        (&build["name"], &build["state"]),
        (&json!("build"), &json!("held"))
    );
    assert_eq!(build["holder"]["pid"], holding.child.id());
    assert_eq!(
        (&test["name"], &test["state"]),
        (&json!("test"), &json!("free"))
    );
    let lease = &json["pools"][0]["leases"][0];
    assert_eq!(
        (&lease["id"], &lease["state"]),
        (&json!(id.trim()), &json!("live"))
    );
    let text = home.run(&["status"]).out;
    let held = format!("build is held by pid {} (sh)", holding.child.id());
    for part in [&held, "test is free", id.trim()] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn everything_in_the_state_folder_is_private() {
    let home = Home::new();
    home.script(&[], "exit 0");
    home.run(&["lease", "acquire", "gpu"]);
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(home.state_dir()), 0o700);
    let files: Vec<_> = fs::read_dir(home.state_dir()).unwrap().collect();
    assert!(files.len() >= 2);
    for file in files {
        let path = file.unwrap().path();
        assert_eq!(mode(path.clone()), 0o600, "{}", path.display());
    }
}

#[test]
fn every_setting_names_its_source() {
    let home = Home::new();
    fs::create_dir_all(home.work().join(".git")).unwrap();
    home.configure("timeout = 600\nwait = 20\n[env]\nTOKEN = \"hidden\"");
    home.write(
        "work/.runslot.toml",
        "slot = \"web\"\ntimeout = 900\nwait = 10",
    );
    let json = home.run(&["config", "--show", "--json"]).json();
    let setting = |key: &str| {
        (
            json["settings"][key]["value"].clone(),
            json["settings"][key]["source"].clone(),
        )
    };
    // The repository asked for more time than the user gives to anything.
    assert_eq!(setting("timeout"), (json!(600.0), json!("user")));
    assert_eq!(setting("wait"), (json!(10.0), json!("repo")));
    assert_eq!(setting("slots"), (json!(["web"]), json!("repo")));
    assert_eq!(setting("kill_after"), (json!(5.0), json!("default")));
    let text = home.run(&["config", "--show"]).out;
    assert!(text.contains("timeout = 600.0 (user)\n"), "{text}");
    assert!(
        text.contains("env = [TOKEN]") && !text.contains("hidden"),
        "{text}"
    );
    assert!(!json.to_string().contains("hidden"));
}

#[test]
fn a_repository_that_goes_too_far_stops_everything() {
    let home = Home::new();
    let file = home.work().join(".runslot.toml");
    for text in [
        "state_dir = \"/tmp/x\"",
        "kill_after = 1",
        "command = \"make\"",
        "[env]\nPATH = \".\"",
        "[pools]\ngpu = 9",
        "[gc]\ndirs = [\"/tmp/x\"]",
        "[sim]\nmax = 9",
        "slot = \"../x\"",
        "timeout = -1",
        "timeout = ",
    ] {
        fs::write(&file, text).unwrap();
        for args in [
            &["run", "--", "echo", "ran"][..],
            &["status"],
            &["gc", "--max-gb=1"],
        ] {
            let ran = home.run(args);
            assert_eq!((ran.code, &*ran.out), (3, ""), "{text}: {}", ran.err);
        }
    }
    fs::remove_file(&file).unwrap();
    let elsewhere = home.write("elsewhere.toml", "slot = \"web\"");
    for target in [elsewhere, home.0.join("missing")] {
        symlink(target, &file).unwrap();
        let ran = home.script(&[], "echo ran");
        assert_eq!((ran.code, &*ran.out), (3, ""), "{}", ran.err);
        fs::remove_file(&file).unwrap();
    }
}

#[test]
fn an_empty_table_of_a_repository_goes_too_far() {
    let home = Home::new();
    for table in ["env", "pools", "sim", "gc"] {
        home.write("work/.runslot.toml", &format!("[{table}]\n"));
        let ran = home.run(&["config", "--show"]);
        assert_eq!((ran.code, &*ran.out), (3, ""), "{table}: {}", ran.err);
        assert!(ran.err.contains(&format!("sets [{table}]")), "{}", ran.err);
        // The user may have one.
        home.write("work/.runslot.toml", "");
        home.configure(&format!("[{table}]"));
        assert_eq!(home.run(&["config", "--show"]).code, 0, "{table}");
        home.configure("");
    }
}

#[test]
fn a_place_for_secrets_is_never_the_state_folder() {
    let home = Home::new();
    let config = home.0.join(".config");
    symlink(&config, home.0.join("link")).unwrap();
    for state in [
        ".config/nonexistent/../gcloud/state",
        ".config/gcloud/state",
        "link/gcloud",
        "elsewhere/../state",
    ] {
        let path = home.0.join(state);
        let path = path.to_str().unwrap();
        for args in [
            &["status"][..],
            &["run", "--", "echo", "ran"],
            &["lease", "acquire", "gpu"],
            &["gc", "--max-gb=1", "--dir=/nowhere/x"],
            &["gc", "--max-gb=1", "--dir=/nowhere/x", "--dry-run"],
        ] {
            let ran = home.run(&[&["--state-dir", path], args].concat());
            assert_eq!((ran.code, &*ran.out), (3, ""), "{state}: {}", ran.err);
        }
    }
    let left: Vec<_> = fs::read_dir(&config).unwrap().collect();
    assert_eq!(left.len(), 1, "only the configuration was there: {left:?}");
    assert!(!home.0.join("elsewhere").exists());
}

#[test]
fn a_broken_file_of_the_user_is_not_ignored() {
    let home = Home::new();
    home.configure("time_out = 5");
    let ran = home.run(&["status"]);
    assert_eq!(ran.code, 3);
    assert!(ran.err.contains("unknown field `time_out`"), "{}", ran.err);
}
