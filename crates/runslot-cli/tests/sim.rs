//! `runslot sim`, with a made-up `xcrun` that remembers what is booted in files.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;

#[cfg(not(target_os = "macos"))]
#[test]
fn only_macos_has_simulators() {
    let home = common::Home::new();
    for action in ["status", "lease", "prune"] {
        let ran = home.run(&["sim", action, "--json"]);
        assert_eq!((ran.code, &ran.json()["error"]), (1, &"unsupported".into()));
        assert!(ran.err.contains("only run on macOS"), "{}", ran.err);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::common::{Home, Ran};
    use serde_json::json;
    use std::{fs, path::Path};

    const XCRUN: &str = r#"#!/bin/sh
shift
echo "$*" >> "$HOME/calls"
state() { if [ -e "$HOME/booted-$1" ]; then echo Booted; else echo Shutdown; fi; }
kind=com.apple.CoreSimulator.SimDeviceType.iPhone-17
case $1 in
    list) cat <<END ;;
{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
  {"udid": "AAA", "name": "iPhone 17", "deviceTypeIdentifier": "$kind", "state": "$(state AAA)"},
  {"udid": "BBB", "name": "iPhone 17 Pro", "deviceTypeIdentifier": "$kind", "state": "$(state BBB)"}
]}}
END
    boot) [ ! -e "$HOME/broken" ] && touch "$HOME/booted-$2" ;;
    shutdown) rm "$HOME/booted-$2" ;;
esac
"#;

    fn sim(home: &Home, args: &[&str]) -> Ran {
        let mut command = home.fake_xcrun(XCRUN);
        Ran::new(command.arg("sim").args(args).output().unwrap())
    }

    fn is_booted(home: &Home, udid: &str) -> bool {
        home.0.join(format!("booted-{udid}")).exists()
    }

    /// Leases a simulator for a process that ends at once.
    fn crash(home: &Home) {
        let mut sleep = std::process::Command::new("sleep");
        let mut owner = sleep.arg("60").spawn().unwrap();
        let ran = sim(home, &["lease", "--pid", &owner.id().to_string()]);
        assert_eq!((ran.code, &*ran.out), (0, "AAA\n"), "{}", ran.err);
        owner.kill().unwrap();
        owner.wait().unwrap();
    }

    #[test]
    fn boots_one_and_shuts_it_down() {
        let home = Home::new();
        home.configure("[sim]\nmax = 1");
        let ran = sim(&home, &["lease"]);
        assert_eq!((ran.code, &*ran.out), (0, "AAA\n"), "{}", ran.err);
        assert!(is_booted(&home, "AAA"));
        let status = sim(&home, &["status", "--json"]).json();
        assert_eq!(
            (&status["max"], &status["booted"][0]["udid"]),
            (&json!(1), &json!("AAA"))
        );
        assert_eq!(
            status["booted"][0]["lease"]["simulator"]["booted_by_runslot"],
            true
        );

        let everything = home.run(&["status"]).out;
        assert!(
            everything.contains(" (iPhone 17) is held by pid"),
            "{everything}"
        );
        let everything = home.run(&["status", "--json"]).json();
        assert_eq!(everything["pools"][0]["name"], "@simulators");

        let busy = sim(&home, &["lease", "--json"]);
        let json = busy.json();
        assert_eq!((busy.code, &json["reason"]), (75, &json!("simulators")));
        let another = sim(&home, &["lease", "--max", "2", "--device", "iPhone 17 Pro"]);
        assert_eq!(another.out, "BBB\n");

        let released = sim(&home, &["release", "AAA", "--json"]).json();
        assert_eq!(released["shut_down"], true);
        assert!(!is_booted(&home, "AAA") && is_booted(&home, "BBB"));
        assert_eq!(sim(&home, &["release", "AAA"]).code, 1);
        assert_eq!(sim(&home, &["release", "BBB", "--keep-booted"]).code, 0);
        assert!(is_booted(&home, "BBB"));
    }

    #[test]
    fn what_somebody_else_booted_is_lent_but_not_shut_down() {
        let home = Home::new();
        home.write("booted-BBB", "");
        assert_eq!(sim(&home, &["lease"]).out, "BBB\n");
        let released = sim(&home, &["release", "bbb", "--json"]).json();
        assert_eq!(released["shut_down"], false);
        assert_eq!(sim(&home, &["prune"]).out, "nothing to prune\n");
        assert!(is_booted(&home, "BBB"));
        let dry = sim(&home, &["prune", "--all", "--dry-run"]);
        assert!(dry.out.contains("would shut down BBB") && is_booted(&home, "BBB"));
        assert_eq!(sim(&home, &["prune", "--all"]).code, 0);
        assert!(!is_booted(&home, "BBB"));
    }

    #[test]
    fn a_crash_leaves_nothing_behind() {
        let home = Home::new();
        crash(&home);
        assert!(is_booted(&home, "AAA"));
        let dry = sim(&home, &["prune", "--dry-run", "--json"]).json();
        assert_eq!(
            dry["shut_down"],
            json!([{"udid": "AAA", "name": "iPhone 17"}])
        );
        assert!(is_booted(&home, "AAA"));
        assert_eq!(sim(&home, &["prune"]).code, 0);
        assert!(!is_booted(&home, "AAA"));

        // Whoever needs another one first does not have to prune.
        crash(&home);
        let ran = sim(&home, &["lease", "--max=1", "--device=BBB"]);
        assert_eq!((ran.code, &*ran.out), (0, "BBB\n"), "{}", ran.err);
        assert!(!is_booted(&home, "AAA") && is_booted(&home, "BBB"));
    }

    #[test]
    fn a_simulator_that_does_not_boot_is_not_leased() {
        let home = Home::new();
        let broken = home.write("broken", "");
        let ran = sim(&home, &["lease", "--json"]);
        assert_eq!((ran.code, &ran.json()["error"]), (1, &json!("failed")));
        fs::remove_file(broken).unwrap();
        assert_eq!(sim(&home, &["lease"]).code, 0);
        assert_eq!(sim(&home, &["lease", "--device", "Nokia"]).code, 1);
    }

    #[test]
    fn why_it_did_not_boot_is_never_lost() {
        let home = Home::new();
        // While it boots, somebody empties the state folder.
        let state = home.state_dir();
        let lose = format!(
            "boot) rm -f '{}/@simulators.pool'; exit 7 ;;",
            state.display()
        );
        let script = XCRUN.replace("    boot)", &format!("    {lose}\n    never)"));
        let mut command = home.fake_xcrun(&script);
        let ran = Ran::new(command.args(["sim", "lease", "--json"]).output().unwrap());
        let json = ran.json();
        assert_eq!((ran.code, &json["error"]), (1, &json!("failed")));
        let message = json["message"].as_str().unwrap();
        assert!(
            message.contains("simctl boot AAA: exit code 7"),
            "{message}"
        );
    }

    #[test]
    fn the_real_one_is_never_called() {
        let home = Home::new();
        assert_eq!(sim(&home, &["status"]).code, 0);
        let calls = fs::read_to_string(home.0.join("calls")).unwrap();
        assert_eq!(calls, "list devices available --json\n");
        assert!(
            !Path::new(&home.state_dir())
                .join("@simulators.pool")
                .exists()
        );
    }
}
