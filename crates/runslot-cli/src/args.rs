//! The command line.

#![forbid(unsafe_code)]

use crate::{
    exit::{Failure, Result},
    init::Host,
    values,
};
use runslot_core::Name;
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    time::Duration,
};

/// How long `wait` waits if nobody says otherwise. An agent that waits forever is stuck forever.
const DEFAULT_FILE_WAIT: Duration = Duration::from_secs(600);
const MAX_TEXTS: usize = 16;
const MAX_TEXT_BYTES: usize = 4096;

/// What to do.
#[derive(Debug, PartialEq)]
pub(crate) enum Command {
    Status,
    Run(Run),
    Wait(Wait),
    Lease(Lease),
    Sim(Sim),
    Gc(Gc),
    Init(Option<Host>),
    Config,
    Schema,
    AgentGuide,
    Help,
    Version,
}

/// What every command takes.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Common {
    pub(crate) json: bool,
    pub(crate) state_dir: Option<PathBuf>,
}

/// `runslot run [options] -- <cmd> [args...]`
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Run {
    pub(crate) slots: Vec<Name>,
    pub(crate) no_slot: bool,
    pub(crate) wait: Option<Duration>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) kill_after: Option<Duration>,
    pub(crate) min_free_mem: Option<f64>,
    pub(crate) max_load: Option<f64>,
    pub(crate) env: Vec<(OsString, OsString)>,
    pub(crate) command: Vec<OsString>,
}

/// `runslot wait --file <path> [--contains <text>]...`
#[derive(Debug, PartialEq)]
pub(crate) struct Wait {
    pub(crate) file: PathBuf,
    pub(crate) texts: Vec<OsString>,
    pub(crate) only_new: bool,
    /// Zero stands for "no limit".
    pub(crate) timeout: Duration,
}

/// For whom a lease is.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Terms {
    pub(crate) max: Option<u32>,
    pub(crate) pid: Option<u32>,
    pub(crate) ttl: Option<Duration>,
    pub(crate) wait: Duration,
}

/// `runslot lease ...`
#[derive(Debug, PartialEq)]
pub(crate) enum Lease {
    Acquire { pool: Name, terms: Terms },
    Release { id: String },
    Status { pool: Option<Name> },
    Prune { pool: Option<Name>, dry_run: bool },
}

/// `runslot sim ...`
#[derive(Debug, PartialEq)]
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "understood everywhere, but only macOS has simulators"
    )
)]
pub(crate) enum Sim {
    Status,
    Lease {
        device: Option<String>,
        terms: Terms,
    },
    Release {
        id: String,
        keep_booted: bool,
    },
    Prune {
        all: bool,
        dry_run: bool,
    },
}

/// `runslot gc [options]`
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Gc {
    pub(crate) dirs: Vec<PathBuf>,
    pub(crate) max_gb: Option<f64>,
    pub(crate) max_age_days: Option<f64>,
    pub(crate) whole_entries: bool,
    pub(crate) dry_run: bool,
}

/// Whether this is `runslot run`, whose stdout belongs to the command even if it never starts.
pub(crate) fn is_run(args: &[OsString]) -> bool {
    args.iter()
        .find(|arg| !is_flag(arg))
        .is_some_and(|arg| arg == "run")
}

/// Whether errors should be JSON too, decided before the rest is understood.
pub(crate) fn wants_json(args: &[OsString]) -> bool {
    let own = args.iter().take_while(|arg| *arg != "--");
    own.into_iter().any(|arg| arg == "--json")
}

pub(crate) fn parse(args: Vec<OsString>) -> Result<(Command, Common)> {
    let mut args = Args {
        rest: args.into_iter(),
        common: Common::default(),
        wants_help: false,
    };
    let command = command(&mut args);
    if args.wants_help {
        return Ok((Command::Help, args.common));
    }
    Ok((command?, args.common))
}

fn command(args: &mut Args) -> Result<Command> {
    let first = args.next()?;
    Ok(match first.as_ref().map(|arg| arg.to_str()) {
        None => Command::Help,
        Some(Some("status")) => args.done(Command::Status)?,
        Some(Some("run")) => run(args)?,
        Some(Some("wait")) => wait(args)?,
        Some(Some("lease")) => lease(args)?,
        Some(Some("sim")) => sim(args)?,
        Some(Some("gc")) => gc(args)?,
        Some(Some("init")) => init(args)?,
        Some(Some("config")) => config(args)?,
        Some(Some("agent-guide")) => args.done(Command::AgentGuide)?,
        Some(Some("--schema")) => args.done(Command::Schema)?,
        Some(Some("help" | "--help" | "-h")) => args.done(Command::Help)?,
        Some(Some("--version" | "-V")) => args.done(Command::Version)?,
        _ => return Err(unknown(&first.unwrap_or_default())),
    })
}

fn run(args: &mut Args) -> Result<Command> {
    let mut run = Run::default();
    while let Some(arg) = args.next()? {
        match &arg {
            _ if arg == "--" => {
                run.command = args.rest.by_ref().collect();
                break;
            }
            _ if arg == "--no-slot" => run.no_slot = true,
            _ => {
                if let Some(name) = args.value(&arg, "--slot")? {
                    run.slots.push(plain_text(&name, "--slot")?.parse()?);
                } else if let Some(time) = args.value(&arg, "--wait")? {
                    run.wait = Some(parsed(&time, "--wait", values::seconds)?);
                } else if let Some(time) = args.value(&arg, "--timeout")? {
                    run.timeout = Some(parsed(&time, "--timeout", values::seconds)?);
                } else if let Some(time) = args.value(&arg, "--kill-after")? {
                    run.kill_after = Some(parsed(&time, "--kill-after", values::seconds)?);
                } else if let Some(limit) = args.value(&arg, "--min-free-mem")? {
                    run.min_free_mem = Some(parsed(&limit, "--min-free-mem", values::percent)?);
                } else if let Some(limit) = args.value(&arg, "--max-load")? {
                    run.max_load = Some(parsed(&limit, "--max-load", values::amount)?);
                } else if let Some(pair) = args.value(&arg, "--env")? {
                    run.env.push(variable(&pair)?);
                } else if is_flag(&arg) {
                    return Err(unknown(&arg));
                } else {
                    return Err(Failure::usage(format!(
                        "put `--` before the command: runslot run -- {}",
                        arg.display()
                    )));
                }
            }
        }
    }
    if run.no_slot && !run.slots.is_empty() {
        return Err(Failure::usage("--slot and --no-slot exclude each other"));
    }
    if run.command.is_empty() {
        return Err(Failure::usage(
            "no command: runslot run [options] -- <cmd> [args...]",
        ));
    }
    Ok(Command::Run(run))
}

fn wait(args: &mut Args) -> Result<Command> {
    let mut file = None;
    let mut wait = Wait {
        file: PathBuf::new(),
        texts: Vec::new(),
        only_new: false,
        timeout: DEFAULT_FILE_WAIT,
    };
    while let Some(arg) = args.next()? {
        if arg == "--new" {
            wait.only_new = true;
        } else if let Some(path) = args.value(&arg, "--file")? {
            file = Some(PathBuf::from(path));
        } else if let Some(text) = args.value(&arg, "--contains")? {
            if text.is_empty() || text.len() > MAX_TEXT_BYTES {
                let why = format!("--contains takes 1 to {MAX_TEXT_BYTES} bytes");
                return Err(Failure::usage(why));
            }
            wait.texts.push(text);
        } else if let Some(time) = args.value(&arg, "--timeout")? {
            wait.timeout = parsed(&time, "--timeout", values::seconds)?;
        } else {
            return Err(unknown(&arg));
        }
    }
    if wait.texts.len() > MAX_TEXTS {
        let why = format!("--contains can be given {MAX_TEXTS} times at most");
        return Err(Failure::usage(why));
    }
    let usage = "no file: runslot wait --file <path> --contains <text>";
    wait.file = file.ok_or_else(|| Failure::usage(usage))?;
    Ok(Command::Wait(wait))
}

fn lease(args: &mut Args) -> Result<Command> {
    let action = args.action("acquire, release, status or prune")?;
    let mut terms = Terms::default();
    let mut word = None;
    let mut dry_run = false;
    while let Some(arg) = args.next()? {
        match (action.as_str(), arg.to_str()) {
            ("prune", Some("--dry-run")) => dry_run = true,
            ("acquire", _) if args.term(&arg, &mut terms)? => {}
            (_, Some(name)) if !is_flag(&arg) && word.is_none() => word = Some(name.to_owned()),
            _ => return Err(unknown(&arg)),
        }
    }
    let pool = |word: String| -> Result<Name> { Ok(word.parse()?) };
    let missing =
        |what: &str| Failure::usage(format!("no {what}: runslot lease {action} <{what}>"));
    Ok(Command::Lease(match action.as_str() {
        "acquire" => Lease::Acquire {
            pool: pool(word.ok_or_else(|| missing("pool"))?)?,
            terms,
        },
        "release" => Lease::Release {
            id: word.ok_or_else(|| missing("id"))?,
        },
        "status" => Lease::Status {
            pool: word.map(pool).transpose()?,
        },
        "prune" => Lease::Prune {
            pool: word.map(pool).transpose()?,
            dry_run,
        },
        _ => return Err(unknown(action.as_ref())),
    }))
}

fn sim(args: &mut Args) -> Result<Command> {
    let action = args.action("status, lease, release or prune")?;
    let mut terms = Terms::default();
    let mut word = None;
    let (mut device, mut keep_booted, mut all, mut dry_run) = (None, false, false, false);
    while let Some(arg) = args.next()? {
        match (action.as_str(), arg.to_str()) {
            ("release", Some("--keep-booted")) => keep_booted = true,
            ("prune", Some("--all")) => all = true,
            ("prune", Some("--dry-run")) => dry_run = true,
            ("release", Some(id)) if !is_flag(&arg) && word.is_none() => word = Some(id.to_owned()),
            ("lease", _) if args.term(&arg, &mut terms)? => {}
            ("lease", _) => match args.value(&arg, "--device")? {
                Some(name) => device = Some(plain_text(&name, "--device")?),
                None => return Err(unknown(&arg)),
            },
            _ => return Err(unknown(&arg)),
        }
    }
    Ok(Command::Sim(match action.as_str() {
        "status" => Sim::Status,
        "lease" => Sim::Lease { device, terms },
        "release" => Sim::Release {
            id: word.ok_or_else(|| {
                Failure::usage("no simulator: runslot sim release <udid or lease id>")
            })?,
            keep_booted,
        },
        "prune" => Sim::Prune { all, dry_run },
        _ => return Err(unknown(action.as_ref())),
    }))
}

fn gc(args: &mut Args) -> Result<Command> {
    let mut gc = Gc::default();
    while let Some(arg) = args.next()? {
        if arg == "--dry-run" {
            gc.dry_run = true;
        } else if arg == "--whole-entries" {
            gc.whole_entries = true;
        } else if let Some(dir) = args.value(&arg, "--dir")? {
            gc.dirs.push(dir.into());
        } else if let Some(limit) = args.value(&arg, "--max-gb")? {
            gc.max_gb = Some(parsed(&limit, "--max-gb", values::amount)?);
        } else if let Some(limit) = args.value(&arg, "--max-age-days")? {
            gc.max_age_days = Some(parsed(&limit, "--max-age-days", values::days)?);
        } else {
            return Err(unknown(&arg));
        }
    }
    Ok(Command::Gc(gc))
}

fn init(args: &mut Args) -> Result<Command> {
    let mut host = None;
    while let Some(arg) = args.next()? {
        match args.value(&arg, "--host")? {
            Some(name) => host = Some(parsed(&name, "--host", Host::parse)?),
            None => return Err(unknown(&arg)),
        }
    }
    Ok(Command::Init(host))
}

fn config(args: &mut Args) -> Result<Command> {
    while let Some(arg) = args.next()? {
        if arg != "--show" {
            return Err(unknown(&arg));
        }
    }
    Ok(Command::Config)
}

struct Args {
    rest: std::vec::IntoIter<OsString>,
    common: Common,
    wants_help: bool,
}

impl Args {
    /// The next argument that is not one of [`Common`]. With `--help`, nothing else counts.
    fn next(&mut self) -> Result<Option<OsString>> {
        while let Some(arg) = self.rest.next() {
            if arg == "--json" {
                self.common.json = true;
            } else if arg == "--help" || arg == "-h" {
                self.wants_help = true;
                return Ok(None);
            } else if let Some(dir) = self.value(&arg, "--state-dir")? {
                self.common.state_dir = Some(dir.into());
            } else {
                return Ok(Some(arg));
            }
        }
        Ok(None)
    }

    /// Makes sure that nothing else follows.
    fn done(&mut self, command: Command) -> Result<Command> {
        match self.next()? {
            Some(arg) => Err(unknown(&arg)),
            None => Ok(command),
        }
    }

    /// The word after `lease` or `sim`.
    fn action(&mut self, choices: &str) -> Result<String> {
        let action = self.next()?.and_then(|arg| arg.into_string().ok());
        action.ok_or_else(|| Failure::usage(format!("what to do is missing: {choices}")))
    }

    /// The value, if `arg` is this flag, as in `--flag value` or `--flag=value`.
    fn value(&mut self, arg: &OsStr, flag: &str) -> Result<Option<OsString>> {
        if arg == flag {
            let value = self.rest.next();
            return value
                .map(Some)
                .ok_or_else(|| Failure::usage(format!("{flag} needs a value")));
        }
        let bytes = arg.as_encoded_bytes();
        let value = bytes
            .strip_prefix(flag.as_bytes())
            .and_then(|v| v.strip_prefix(b"="));
        Ok(value.map(|v| std::os::unix::ffi::OsStringExt::from_vec(v.to_vec())))
    }

    /// Understands the flags that all leases have. True if this was one of them.
    fn term(&mut self, arg: &OsStr, terms: &mut Terms) -> Result<bool> {
        if let Some(max) = self.value(arg, "--max")? {
            terms.max = Some(parsed(&max, "--max", values::count)?);
        } else if let Some(pid) = self.value(arg, "--pid")? {
            terms.pid = Some(parsed(&pid, "--pid", values::count)?);
        } else if let Some(time) = self.value(arg, "--ttl")? {
            terms.ttl = Some(parsed(&time, "--ttl", values::seconds)?);
        } else if let Some(time) = self.value(arg, "--wait")? {
            terms.wait = parsed(&time, "--wait", values::seconds)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

fn is_flag(arg: &OsStr) -> bool {
    arg.as_encoded_bytes().starts_with(b"-")
}

fn unknown(arg: &OsStr) -> Failure {
    let what = if is_flag(arg) { "option" } else { "argument" };
    let arg = arg.display();
    Failure::usage(format!("unknown {what} {arg}. See runslot --help"))
}

/// Turns the value of a flag into something else, or says what it should have been.
fn parsed<T>(
    value: &OsStr,
    flag: &str,
    parse: impl Fn(&str) -> std::result::Result<T, &'static str>,
) -> Result<T> {
    let parsed = value.to_str().ok_or("text").and_then(parse);
    let shown = value.display();
    parsed.map_err(|want| Failure::usage(format!("{flag} takes {want}, not {shown:?}")))
}

fn plain_text(value: &OsStr, flag: &str) -> Result<String> {
    parsed(value, flag, |value| Ok(value.to_owned()))
}

/// Splits `NAME=value`.
fn variable(pair: &OsStr) -> Result<(OsString, OsString)> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut parts = pair.as_bytes().splitn(2, |b| *b == b'=');
    match (parts.next(), parts.next()) {
        (Some(name), Some(value)) if !name.is_empty() => Ok((
            OsString::from_vec(name.to_vec()),
            OsString::from_vec(value.to_vec()),
        )),
        _ => Err(Failure::usage("--env takes NAME=value")),
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
