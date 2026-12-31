//! Promises to other programs and to readers: the JSON Schema, the help and the documents.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;
use common::Home;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf};

fn root(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

/// The part of JSON Schema that our schema uses. An unknown keyword is an error, so that no rule
/// is ever skipped without notice. So is a property that the schema does not describe.
fn check(schema: &Value, value: &Value, defs: &Value) -> Result<(), String> {
    for (keyword, rule) in schema.as_object().unwrap() {
        let ok = match keyword.as_str() {
            "$schema" | "$id" | "$defs" | "title" | "description" => true,
            "$ref" => {
                let name = rule.as_str().unwrap().strip_prefix("#/$defs/").unwrap();
                check(&defs[name], value, defs)?;
                true
            }
            "const" => value == rule,
            "enum" => rule.as_array().unwrap().contains(value),
            "type" => match rule {
                Value::Array(types) => types.iter().any(|t| has_type(value, t)),
                one => has_type(value, one),
            },
            "minimum" => value.as_f64().is_none_or(|v| v >= rule.as_f64().unwrap()),
            "required" => {
                let names = rule.as_array().unwrap();
                value.is_null()
                    || names
                        .iter()
                        .all(|n| value.get(n.as_str().unwrap()).is_some())
            }
            "properties" => {
                let rules = rule.as_object().unwrap();
                for (name, value) in value.as_object().into_iter().flatten() {
                    let rule = rules.get(name).ok_or(format!("{name} is not described"))?;
                    check(rule, value, defs).map_err(|e| format!("{name}: {e}"))?;
                }
                true
            }
            "items" => {
                for item in value.as_array().into_iter().flatten() {
                    check(rule, item, defs)?;
                }
                true
            }
            "oneOf" => {
                let all = rule.as_array().unwrap().iter();
                all.filter(|s| check(s, value, defs).is_ok()).count() == 1
            }
            other => return Err(format!("the test does not know {other}")),
        };
        if !ok {
            return Err(format!("{keyword} {rule} does not hold for {value}"));
        }
    }
    Ok(())
}

fn has_type(value: &Value, name: &Value) -> bool {
    match name.as_str().unwrap() {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        other => panic!("unknown type {other}"),
    }
}

fn schema() -> Value {
    serde_json::from_str(&Home::new().run(&["--schema"]).out).unwrap()
}

#[test]
fn the_printed_schema_is_the_published_one() {
    let printed = Home::new().run(&["--schema"]).out;
    let published = fs::read_to_string(root("schemas/v1.output.schema.json")).unwrap();
    assert!(
        printed == published,
        "copy assets/v1.output.schema.json to schemas/"
    );
}

#[test]
fn every_kind_of_output_follows_the_schema() {
    let home = Home::new();
    let schema = schema();
    home.write("work/a.log", "DONE");
    home.write("cache/x", "x");
    let cache = home.0.join("cache");
    let gc = [
        "gc",
        "--json",
        "--max-gb=0",
        "--dir",
        cache.to_str().unwrap(),
    ];
    let acquire = ["lease", "acquire", "gpu", "--json", "--ttl=60"];
    let mut outputs = vec![home.run(&["status", "--json"]).json()];
    outputs.push(home.script(&["--json", "--timeout=5"], "exit 1").report());
    outputs.push(home.script(&["--json"], "kill -9 $$").report());
    outputs.push(
        home.script(&["--json", "--min-free-mem=100", "--wait=0"], "")
            .report(),
    );
    let lease = home.run(&acquire).json();
    let id = lease["lease"]["id"].as_str().unwrap().to_owned();
    outputs.push(lease);
    home.run(&["lease", "acquire", "gpu", "--max=2"]);
    outputs.push(
        home.run(&["lease", "acquire", "gpu", "--max=2", "--json"])
            .json(),
    );
    let holding = home.hold(&["--slot", "x"]);
    for args in [
        &["wait", "--file=a.log", "--contains=DONE", "--json"][..],
        &["wait", "--file=a.log", "--json"],
        &[
            "wait",
            "--file=a.log",
            "--contains=x",
            "--timeout=0.01",
            "--json",
        ],
        &["wait", "--file=.env", "--json"],
        &["status", "--json"],
        &["lease", "status", "--json"],
        &["lease", "release", "--json", &id],
        &["lease", "release", "--json", &id],
        &["lease", "prune", "--json"],
        &gc,
        &["config", "--show", "--json"],
        &["--json", "--nope"],
    ] {
        outputs.push(home.run(args).json());
    }
    drop(holding);
    outputs.push(home.run(&gc).json());
    if cfg!(target_os = "macos") {
        let list = "{\"devices\": {\"x.iOS-26-5\": [{\"udid\": \"A\", \"name\": \"a\", \
                    \"deviceTypeIdentifier\": \"x.iPhone-17\", \"state\": \"Booted\"}]}}";
        let script = format!("#!/bin/sh\necho '{list}'");
        for action in ["lease", "status", "prune", "lease"] {
            let mut command = home.fake_xcrun(&script);
            let output = command.args(["sim", action, "--json"]).output().unwrap();
            outputs.push(common::Ran::new(output).json());
        }
    } else {
        outputs.push(home.run(&["sim", "status", "--json"]).json());
    }
    let mut seen = BTreeSet::new();
    for value in outputs {
        let result = check(&schema, &value, &schema["$defs"]);
        assert_eq!(result, Ok(()), "{value}");
        seen.insert(value["kind"].as_str().unwrap().to_owned());
    }
    let kinds = schema["oneOf"].as_array().unwrap().len();
    let without_macos = usize::from(!cfg!(target_os = "macos"));
    assert_eq!(seen.len(), kinds - without_macos, "{seen:?}");
}

#[test]
fn the_schema_rejects_what_it_should() {
    let home = Home::new();
    let schema = schema();
    let good = home.run(&["status", "--json"]).json();
    for (key, bad) in [
        ("schema_version", json!(2)),
        ("kind", json!("run")),
        ("cores", json!(0)),
        ("ok", json!("yes")),
        ("surprise", json!(1)),
    ] {
        let mut value = good.clone();
        value[key] = bad;
        assert!(check(&schema, &value, &schema["$defs"]).is_err(), "{value}");
    }
}

#[test]
fn documents_quote_the_real_output() {
    let home = Home::new();
    let guide = home.run(&["agent-guide"]).out;
    let readme = fs::read_to_string(root("README.md")).unwrap();
    let llms = fs::read_to_string(root("llms.txt")).unwrap();
    assert!(
        readme.contains(guide.trim()),
        "README.md: update the agent snippet"
    );
    let help = home.run(&["--help"]).out;
    assert!(help.lines().count() <= 40 && help.lines().all(|l| l.len() <= 100));
    assert_eq!(home.run(&[]).out, help);
    assert_eq!(home.run(&["gc", "--help"]).out, help);
    let is_flag = |word: &&str| word.starts_with("--") && word.len() > 2;
    let ends = |c: char| !c.is_ascii_lowercase() && c != '-';
    let flags: BTreeSet<_> = help.split(ends).filter(is_flag).collect();
    assert!(flags.len() > 25, "{flags:?}");
    for text in [&readme, &llms] {
        for flag in &flags {
            assert!(text.contains(flag), "{flag} is missing");
        }
        for command in [
            "run",
            "status",
            "wait",
            "lease",
            "sim",
            "gc",
            "init",
            "config",
            "agent-guide",
        ] {
            assert!(text.contains(&format!("runslot {command}")), "{command}");
        }
    }
}

#[test]
fn every_host_gets_the_rules() {
    let home = Home::new();
    let guide = home.run(&["agent-guide"]).out;
    for (host, place, start) in [
        ("claude", "CLAUDE.md", "## Heavy commands"),
        ("codex", "AGENTS.md", "## Heavy commands"),
        ("cursor", ".cursor/rules/runslot.mdc", "---\ndescription: "),
        ("skill", "runslot/SKILL.md", "---\nname: runslot\n"),
    ] {
        let ran = home.run(&["init", "--host", host]);
        assert_eq!(ran.code, 0);
        assert!(
            ran.out.starts_with(start) && ran.out.contains(&guide),
            "{host}"
        );
        assert!(ran.err.contains(place), "{}", ran.err);
    }
    assert_eq!(home.run(&["init"]).out, guide);
    assert_eq!(home.run(&["init", "--host", "emacs"]).code, 2);
    assert_eq!(fs::read_dir(home.work()).unwrap().count(), 0);
}

#[test]
fn every_exit_code_of_runslot_is_documented() {
    let readme = fs::read_to_string(root("README.md")).unwrap();
    for code in [1, 2, 3, 75, 124, 126, 127] {
        assert!(readme.contains(&format!("| `{code}` |")), "{code}");
    }
}
