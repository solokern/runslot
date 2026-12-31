#![forbid(unsafe_code)]

use super::*;
use crate::exit::Kind;

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

fn ok(line: &str) -> Command {
    parse(words(line))
        .unwrap_or_else(|e| panic!("{line}: {}", e.message))
        .0
}

#[test]
fn a_whole_run() {
    let line = "run --slot a --slot=b --wait 5 --timeout=0.5 --kill-after 1 --min-free-mem 20 \
                --max-load 8 --env A=b=c --json --state-dir /s -- make --json -j4 -- x";
    let (command, common) = parse(words(line)).unwrap();
    let Command::Run(run) = command else {
        panic!("not a run");
    };
    assert_eq!(run.slots, ["a".parse().unwrap(), "b".parse().unwrap()]);
    assert_eq!(run.wait, Some(Duration::from_secs(5)));
    assert_eq!(run.timeout, Some(Duration::from_millis(500)));
    assert_eq!((run.min_free_mem, run.max_load), (Some(20.0), Some(8.0)));
    assert_eq!(run.env, [("A".into(), "b=c".into())]);
    assert_eq!(run.command, words("make --json -j4 -- x"));
    assert_eq!(common.state_dir, Some("/s".into()));
    assert!(common.json);
}

#[test]
fn a_command_may_have_a_flag_called_json() {
    assert!(!wants_json(&words("run -- jq --json")));
    assert!(wants_json(&words("run --json -- true")));
    assert!(!parse(words("run -- jq --json")).unwrap().1.json);
    let (command, common) = parse(words("--json --state-dir /s status")).unwrap();
    assert!(command == Command::Status && common.json && common.state_dir.is_some());
    assert!(is_run(&words("--json run")) && !is_run(&words("status run")));
}

#[test]
fn help_wins_over_whatever_is_missing() {
    for line in [
        "run --help",
        "lease -h",
        "wait --file x --help",
        "sim lease -h",
    ] {
        assert_eq!(ok(line), Command::Help, "{line}");
    }
    assert!(matches!(ok("run -- make --help"), Command::Run(_)));
}

#[test]
fn other_commands() {
    let gpu: Name = "gpu".parse().unwrap();
    let wait = ok("wait --file log --contains A --contains=B --new --timeout 3");
    let Command::Wait(wait) = wait else {
        panic!("not a wait");
    };
    assert_eq!(wait.texts, ["A", "B"]);
    assert!(wait.only_new && wait.timeout == Duration::from_secs(3));
    let terms = Terms {
        max: Some(2),
        pid: Some(77),
        ttl: Some(Duration::from_secs(60)),
        wait: Duration::from_secs(9),
    };
    assert_eq!(
        ok("lease acquire gpu --max 2 --pid 77 --ttl 60 --wait 9"),
        Command::Lease(Lease::Acquire {
            pool: gpu.clone(),
            terms
        })
    );
    assert_eq!(
        ok("lease prune --dry-run gpu"),
        Command::Lease(Lease::Prune {
            pool: Some(gpu),
            dry_run: true
        })
    );
    assert_eq!(
        ok("sim release X --keep-booted"),
        Command::Sim(Sim::Release {
            id: "X".to_owned(),
            keep_booted: true
        })
    );
    assert_eq!(
        ok("sim prune --all --dry-run"),
        Command::Sim(Sim::Prune {
            all: true,
            dry_run: true
        })
    );
    let Command::Gc(gc) = ok("gc --dir a --dir=b --max-gb 1.5 --max-age-days 7 --whole-entries")
    else {
        panic!("not a gc");
    };
    assert_eq!(
        (gc.dirs.len(), gc.max_gb, gc.whole_entries),
        (2, Some(1.5), true)
    );
    assert_eq!(ok("config --show --json"), Command::Config);
    assert_eq!(ok("status --state-dir=/x"), Command::Status);
    assert_eq!(ok(""), Command::Help);
}

#[test]
fn mistakes_are_explained() {
    for (line, hint) in [
        ("frobnicate", "unknown argument"),
        ("status now", "unknown argument now"),
        ("run", "no command"),
        ("run --", "no command"),
        ("run make", "put `--` before"),
        ("run --slots a -- x", "unknown option --slots"),
        ("run --slot", "needs a value"),
        ("run --slot A -- x", "lower-case"),
        ("run --slot a --no-slot -- x", "exclude each other"),
        ("run --timeout 5m -- x", "a number of seconds"),
        ("run --min-free-mem 200 -- x", "0 to 100"),
        ("run --env A -- x", "NAME=value"),
        ("wait --contains x", "no file"),
        ("wait --file x --contains=", "1 to 4096 bytes"),
        ("lease", "acquire, release, status or prune"),
        ("lease steal x", "unknown argument"),
        ("lease acquire", "no pool"),
        ("lease acquire a b", "unknown argument b"),
        ("lease acquire a --max 0", "above 0"),
        ("lease release", "no id"),
        ("lease status --dry-run", "unknown option"),
        ("sim lease x", "unknown argument x"),
        ("sim release", "no simulator"),
        ("sim status --all", "unknown option"),
        ("gc --max-gb -1", "not negative"),
        ("init --host emacs", "claude, codex, cursor or skill"),
        ("config --set", "unknown option"),
    ] {
        let failure = parse(words(line)).unwrap_err();
        assert_eq!(failure.kind, Kind::Usage, "{line}");
        assert!(
            failure.message.contains(hint),
            "{line}: {}",
            failure.message
        );
    }
}

#[test]
fn too_many_or_too_long_texts() {
    let many = "--contains x ".repeat(MAX_TEXTS + 1);
    assert!(parse(words(&format!("wait --file f {many}"))).is_err());
    let long = "x".repeat(MAX_TEXT_BYTES + 1);
    assert!(parse(words(&format!("wait --file f --contains {long}"))).is_err());
}
