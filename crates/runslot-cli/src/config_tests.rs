#![forbid(unsafe_code)]

use super::*;
use crate::exit::Kind;

fn apply(config: &mut Config, text: &str, source: Source) -> Result<()> {
    let path = Path::new("x.toml");
    let layer = parse(text, path)?;
    match source {
        Source::Repo => config.apply_repo(&layer, path),
        _ => config.apply_user(layer, path),
    }
}

fn layered(user: &str, repo: &str) -> Config {
    let mut config = Config::defaults().unwrap();
    apply(&mut config, user, Source::User).unwrap();
    apply(&mut config, repo, Source::Repo).unwrap();
    config
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn a_repository_can_only_tighten() {
    let strict = "wait = 60\ntimeout = 300\nmin_free_mem = 30\nmax_load = 8";
    let loose = "wait = 9999\ntimeout = 0\nmin_free_mem = 0\nmax_load = 0";
    for (user, repo, source) in [
        (strict, loose, Source::User),
        (loose, strict, Source::Repo),
        ("", strict, Source::Repo),
        (strict, strict, Source::User),
    ] {
        let config = layered(user, repo);
        assert_eq!(config.wait.value, seconds(60));
        assert_eq!(config.timeout.value, Some(seconds(300)));
        assert_eq!(config.limits().max_load, Some(8.0));
        assert!((config.limits().min_free_mem - 30.0).abs() < 0.01);
        assert_eq!(config.timeout.source, source, "{user:?} {repo:?}");
    }
    let config = layered("", loose);
    assert_eq!(
        (config.wait.value, config.wait.source),
        (DEFAULT_WAIT, Source::Default)
    );
    assert_eq!(config.min_free_mem.source, Source::Default);
}

#[test]
fn a_repository_suggests_a_slot() {
    let slot = |config: &Config| config.slots.value[0].to_string();
    assert_eq!(slot(&layered("", "")), "build");
    assert_eq!(slot(&layered("", "slot = 'ios'")), "ios");
    assert_eq!(slot(&layered("slot = 'mine'", "slot = 'ios'")), "mine");
}

#[test]
fn flags_have_the_last_word() {
    let mut config = layered("timeout = 5", "slot = 'ios'\nmin_free_mem = 50");
    config.apply_flags(&Run {
        slots: vec!["a".parse().unwrap(), "b".parse().unwrap()],
        timeout: Some(Duration::ZERO),
        min_free_mem: Some(0.0),
        max_load: Some(3.0),
        ..Run::default()
    });
    assert_eq!(config.slots.value.len(), 2);
    assert_eq!(
        (config.timeout.value, config.timeout.source),
        (None, Source::Flag)
    );
    assert_eq!(
        config.limits(),
        Limits {
            min_free_mem: 0.0,
            max_load: Some(3.0)
        }
    );
    config.apply_flags(&Run {
        no_slot: true,
        ..Run::default()
    });
    assert_eq!(config.slots.value, []);
}

#[test]
fn a_repository_cannot_go_below_the_floor() {
    for text in [
        "state_dir = '/tmp/public'",
        "kill_after = 0",
        "command = 'sh -c evil'",
        "secret_denylist = []",
        "[env]\nPATH = '/evil'",
        "[pools]\ngpu = 99",
        "[sim]\nmax = 99",
        "[sim]\ndevice = 'x'",
        "[gc]\ndirs = ['/home/dev']",
        "[gc]\nmax_gb = 0",
        "[gc]\nmax_age_days = 0",
        "[gc]\nguard_slots = []",
        "[hooks]\nbefore = 'evil'",
        "[env]",
        "[pools]",
        "[sim]",
        "[gc]",
        "gc = {}",
        "[gc]\ndirs = []",
    ] {
        let mut config = Config::defaults().unwrap();
        let failure = apply(&mut config, text, Source::Repo).unwrap_err();
        assert_eq!(failure.kind, Kind::Refused, "{text}");
    }
}

#[test]
fn bad_values_name_the_file() {
    for text in [
        "slot = '../x'",
        "slot = 3",
        "wait = -1",
        "timeout = nan",
        "min_free_mem = 101",
        "max_load = -1",
        "kill_after = 'x'",
        "state_dir = 'relative'",
        "[gc]\ndirs = ['relative']",
        "[gc]\nmax_gb = -1",
        "[gc]\nmax_age_days = inf",
        "[pools]\n'A B' = 1",
        "[env]\n'A=B' = 'x'",
        "slot = ",
    ] {
        let mut config = Config::defaults().unwrap();
        let failure = apply(&mut config, text, Source::User).unwrap_err();
        assert_eq!(failure.kind, Kind::Refused, "{text}");
        assert!(
            failure.message.starts_with("x.toml: "),
            "{}",
            failure.message
        );
    }
}

#[test]
fn a_broken_file_is_not_quoted() {
    let text = "wait = 5\n[env]\nTOKEN = \"hidden";
    let failure = parse(text, Path::new("x.toml")).unwrap_err();
    assert!(
        failure.message.starts_with("x.toml: line 3: ")
            && !failure.message.contains(['\n'])
            && !failure.message.contains("hidden"),
        "{}",
        failure.message
    );
}

#[test]
fn variables_of_flags_come_last() {
    let config = layered("[env]\nRUNSLOT_TEST_X = 'config'\nPATH = 'never'", "");
    let env = config.env_with(vec![("RUNSLOT_TEST_X".into(), "flag".into())]);
    // PATH is set already, and the last value of a name wins.
    let want = [("RUNSLOT_TEST_X", "config"), ("RUNSLOT_TEST_X", "flag")];
    assert_eq!(env, want.map(|(name, value)| (name.into(), value.into())));
}
