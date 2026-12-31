//! `runslot run`: a slot, enough memory, and then the command.

#![forbid(unsafe_code)]

use crate::{
    args::{Common, Run},
    config::{Config, Source},
    exit::{BUSY, Failure, Result},
    json, output,
};
use runslot_core::{
    Deadline, HeldSlots, Obstacle, Outcome, RunSpec, SlotRequest, StateDir, take_slots,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

/// Tells a runslot in the command which slots it is in already.
const HELD: &str = "RUNSLOT_HELD";

pub(crate) fn run(run: Run, common: &Common) -> Result<ExitCode> {
    let mut config = Config::load(common)?;
    config.apply_flags(&run);
    let mut words = run.command.into_iter();
    let program = words.next().ok_or_else(|| Failure::usage("no command"))?;
    let args: Vec<_> = words.collect();
    let label = label_for(&program, &args);

    let start = Instant::now();
    let deadline = Deadline::after(config.wait.value);
    let mut on_wait = |obstacle: &Obstacle| output::warn(&format!("waiting: {obstacle}"));
    let mut held = match take(&config, &label, deadline, &mut on_wait)? {
        Ok(held) => held,
        Err(obstacle) => return Ok(give_up(&obstacle, &label, start.elapsed(), common.json)),
    };
    // The run around this one has passed the check already, and what it uses will not become free
    // while it waits for this one.
    let is_admitted = held.as_ref().is_some_and(HeldSlots::is_nested)
        && ![config.min_free_mem.source, config.max_load.source].contains(&Source::Flag);
    // The slot comes first: memory only counts at the moment when the command can start.
    if !is_admitted && let Some(obstacle) = config.limits().admit(deadline, &mut on_wait)? {
        return Ok(give_up(&obstacle, &label, start.elapsed(), common.json));
    }
    let waited = start.elapsed();

    let mut env = config.env_with(run.env);
    env.extend(held.iter().map(|held| (HELD.into(), held.token().into())));
    let spec = RunSpec {
        program,
        args,
        env,
        timeout: config.timeout.value,
        kill_after: config.kill_after.value,
    };
    let outcome = runslot_core::run(&spec, &mut |job| {
        held.as_mut().map_or(Ok(()), |held| held.record_job(job))
    })?;
    drop(held);
    if let Some(why) = &outcome.not_started {
        output::warn(why);
    }
    if let Some(limit) = config.timeout.value.filter(|_| outcome.timed_out) {
        let limit = limit.as_secs_f64();
        output::warn(&format!(
            "{label} did not end within {limit} s, so it was stopped"
        ));
    }
    if common.json {
        output::print_to_stderr(&json::run(&config, &label, waited, &outcome));
    }
    Ok(code(&outcome))
}

fn code(outcome: &Outcome) -> ExitCode {
    ExitCode::from(u8::try_from(outcome.exit_code).unwrap_or(u8::MAX))
}

/// `None` if no slot is needed.
fn take(
    config: &Config,
    label: &str,
    deadline: Deadline,
    on_wait: &mut dyn FnMut(&Obstacle),
) -> runslot_core::Result<std::result::Result<Option<HeldSlots>, Obstacle>> {
    if config.slots.value.is_empty() {
        return Ok(Ok(None));
    }
    let state = StateDir::open(&config.state_dir.value)?;
    let folder = env::current_dir().unwrap_or_default();
    let request = SlotRequest {
        names: config.slots.value.clone(),
        command: label.to_owned(),
        folder: folder.display().to_string(),
        inherited: env::var(HELD).ok(),
        guards: config.gc_guard_slots.clone(),
    };
    Ok(take_slots(&state, &request, deadline, on_wait)?.map(Some))
}

fn give_up(obstacle: &Obstacle, label: &str, waited: Duration, as_json: bool) -> ExitCode {
    let waited = waited.as_secs();
    output::warn(&format!(
        "{label} did not run. Gave up after {waited} s: {obstacle}"
    ));
    if as_json {
        output::print_to_stderr(&json::busy(obstacle));
    }
    ExitCode::from(BUSY)
}

/// `cargo test`, `npm run`, `sh`. Everybody who runs `runslot status` sees this, and further
/// arguments may be long, or secret.
fn label_for(program: &OsStr, args: &[OsString]) -> String {
    let name = Path::new(program).file_name().unwrap_or(program);
    let name: String = name.display().to_string().chars().take(40).collect();
    let is_word = |word: &&str| {
        let mut chars = word.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && word.len() <= 24
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ':'))
    };
    match args.first().and_then(|a| a.to_str()).filter(is_word) {
        Some(verb) => format!("{name} {verb}"),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        for (line, want) in [
            ("/usr/bin/cargo test --lib", "cargo test"),
            ("npm run test:unit", "npm run"),
            ("sh -c secret", "sh"),
            ("cat notes/a.txt", "cat"),
            ("deploy sk-0123456789012345678901234567", "deploy"),
        ] {
            let mut words = line.split(' ').map(OsString::from);
            let program = words.next().unwrap();
            assert_eq!(label_for(&program, &words.collect::<Vec<_>>()), want);
        }
    }
}
