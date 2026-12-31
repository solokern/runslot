//! What each command does, except for `run` and `sim`.

#![forbid(unsafe_code)]

use crate::{
    args::{self, Common, Terms},
    config::Config,
    exit::{BUSY, Failure, Result, TIMED_OUT},
    json,
    output::{self, plain},
    text, values,
};
use runslot_core::{
    Deadline, GcSpec, Health, LeaseRequest, Name, Obstacle, Pool, Process, SlotStatus, StateDir,
    WaitSpec, clean, slots, wait_for,
};
use std::{path::Path, process::ExitCode, time::Instant};

/// All that `runslot status` shows.
pub(crate) struct Status<'a> {
    pub(crate) health: Health,
    pub(crate) state_dir: &'a Path,
    pub(crate) slots: Vec<SlotStatus>,
    pub(crate) pools: Vec<(Name, Vec<runslot_core::Lease>)>,
}

pub(crate) fn status(common: &Common) -> Result<ExitCode> {
    let config = Config::load(common)?;
    let mut status = Status {
        health: Health::read()?,
        state_dir: &config.state_dir.value,
        slots: Vec::new(),
        pools: Vec::new(),
    };
    // Looking must not leave anything behind, so a missing folder stays missing.
    if let Some(state) = StateDir::find(status.state_dir)? {
        status.slots = slots(&state)?;
        status.pools = pools(&state)?;
        #[cfg(target_os = "macos")]
        {
            let simulators = runslot_core::Simulators::new(&state);
            let pool = simulators.pool();
            let leases = pool.leases()?;
            if !leases.is_empty() {
                status.pools.push((pool.name().clone(), leases));
            }
        }
    }
    Ok(show(common, &json::status(&status), || {
        text::status(&status)
    }))
}

fn pools(state: &StateDir) -> Result<Vec<(Name, Vec<runslot_core::Lease>)>> {
    let names = Pool::names(state)?.into_iter();
    let pools = names.map(|name| Ok((name.clone(), Pool::new(state, name).leases()?)));
    pools.collect()
}

pub(crate) fn wait(wait: &args::Wait, common: &Common) -> Result<ExitCode> {
    let start = Instant::now();
    let spec = WaitSpec {
        path: wait.file.clone(),
        texts: wait
            .texts
            .iter()
            .map(|text| text.as_encoded_bytes().to_vec())
            .collect(),
        only_new: wait.only_new,
    };
    let deadline = match wait.timeout {
        limit if limit.is_zero() => Deadline::never(),
        limit => Deadline::after(limit),
    };
    let found = wait_for(&spec, deadline)?;
    let text = found.and_then(|found| wait.texts.get(found.text?));
    let elapsed = start.elapsed();
    if common.json {
        output::print(&json::wait(&wait.file, found, text, elapsed));
    }
    if found.is_none() {
        let file = wait.file.display();
        let limit = wait.timeout.as_secs_f64();
        output::warn(&format!("nothing in {file} matched within {limit} s"));
        return Ok(ExitCode::from(TIMED_OUT));
    }
    if !common.json {
        // Which one it was matters if there were several.
        let text = text.map_or(wait.file.as_os_str(), |text| text);
        output::print(&format!("{}\n", plain(&text.display().to_string())));
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn lease(lease: args::Lease, common: &Common) -> Result<ExitCode> {
    let config = Config::load(common)?;
    let state = StateDir::open(&config.state_dir.value)?;
    match lease {
        args::Lease::Acquire { pool, terms } => acquire(&config, &state, pool, &terms, common),
        args::Lease::Release { id } => {
            let lease = Pool::of_lease(&state, &id)?.release(&id)?;
            let json = json::released(&lease, false);
            Ok(show(common, &json, || format!("released {}\n", plain(&id))))
        }
        args::Lease::Status { pool } => {
            let pools = match pool {
                Some(name) => vec![(name.clone(), Pool::new(&state, name).leases()?)],
                None => pools(&state)?,
            };
            Ok(show(common, &json::leases(&pools), || text::leases(&pools)))
        }
        args::Lease::Prune { pool, dry_run } => {
            let names = pool.map_or_else(|| Pool::names(&state), |name| Ok(vec![name]))?;
            let mut ended = Vec::new();
            for name in names {
                ended.extend(Pool::new(&state, name).prune(dry_run)?);
            }
            let json = json::pruned(&ended, &[], dry_run);
            Ok(show(common, &json, || text::pruned(&ended, &[], dry_run)))
        }
    }
}

fn acquire(
    config: &Config,
    state: &StateDir,
    pool: Name,
    terms: &Terms,
    common: &Common,
) -> Result<ExitCode> {
    let max = terms.max.unwrap_or_else(|| config.seats(&pool));
    let deadline = Deadline::after(terms.wait);
    let request = request(terms)?;
    let pool = Pool::new(state, pool);
    match pool.acquire(&request, max, deadline, &mut |obstacle| {
        on_wait(terms, obstacle);
    })? {
        Ok(lease) => {
            let json = json::lease(&lease);
            tell_owner(&lease, terms);
            Ok(show(common, &json, || format!("{}\n", plain(&lease.id))))
        }
        Err(obstacle) => Ok(busy(&obstacle, common)),
    }
}

/// For whom the lease is: the process of `--pid`, or whoever started this one.
pub(crate) fn request(terms: &Terms) -> Result<LeaseRequest> {
    let owner = match terms.pid {
        Some(pid) => Process::find(pid),
        None => Process::parent(),
    };
    let ttl = terms.ttl;
    Ok(LeaseRequest { owner: owner?, ttl })
}

/// Without any time to wait, the message at the end says it all.
pub(crate) fn on_wait(terms: &Terms, obstacle: &Obstacle) {
    if !terms.wait.is_zero() {
        output::warn(&format!("waiting: {obstacle}"));
    }
}

/// Agents often start a new shell for every command, and a lease that ends with such a shell is
/// gone before it was of any use.
pub(crate) fn tell_owner(lease: &runslot_core::Lease, terms: &Terms) {
    let (pid, name) = (lease.owner.pid, &lease.command);
    let hint = match terms.pid {
        Some(_) => "",
        None => ", which started this command. Use --pid to tie it to another process",
    };
    output::warn(&format!("the lease ends with pid {pid} ({name}){hint}"));
}

pub(crate) fn busy(obstacle: &Obstacle, common: &Common) -> ExitCode {
    output::warn(&obstacle.to_string());
    if common.json {
        output::print(&json::busy(obstacle));
    }
    ExitCode::from(BUSY)
}

pub(crate) fn gc(gc: args::Gc, common: &Common) -> Result<ExitCode> {
    let config = Config::load(common)?;
    let dirs = if gc.dirs.is_empty() {
        config.gc_dirs
    } else {
        gc.dirs
    };
    if dirs.is_empty() {
        return Err(Failure::usage(
            "no cache to clean: use --dir, or set dirs in [gc] in your configuration",
        ));
    }
    let max_gb = gc.max_gb.or(config.gc_max_gb.value);
    let max_age_days = gc.max_age_days.or(config.gc_max_age_days.value);
    if max_gb.is_none() && max_age_days.is_none() {
        return Err(Failure::usage(
            "what may stay? Use --max-gb or --max-age-days, or set them in [gc]",
        ));
    }
    let spec = GcSpec {
        dirs,
        max_bytes: max_gb.map(values::gb_to_bytes),
        max_age: max_age_days.map(values::days_to_time),
        whole_entries: gc.whole_entries,
        dry_run: gc.dry_run,
        guards: config.gc_guard_slots,
    };
    match clean(&config.state_dir.value, &spec)? {
        Ok(done) => Ok(show(common, &json::cleaned(&done, spec.dry_run), || {
            text::cleaned(&done, spec.dry_run)
        })),
        Err(obstacle) => Ok(busy(&obstacle, common)),
    }
}

pub(crate) fn config(common: &Common) -> Result<ExitCode> {
    let config = Config::load(common)?;
    Ok(show(common, &json::config(&config), || {
        text::config(&config)
    }))
}

pub(crate) fn show(common: &Common, json: &str, text: impl FnOnce() -> String) -> ExitCode {
    if common.json {
        output::print(json);
    } else {
        output::print(&text());
    }
    ExitCode::SUCCESS
}
