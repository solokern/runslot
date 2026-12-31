//! `runslot sim`, which only macOS has.

#![forbid(unsafe_code)]

use crate::{
    args::{Common, Sim},
    exit::Result,
};
use std::process::ExitCode;

#[cfg(not(target_os = "macos"))]
pub(crate) fn sim(_: Sim, _: &Common) -> Result<ExitCode> {
    use crate::exit::{Failure, Kind};
    Err(Failure {
        kind: Kind::Unsupported,
        message: "iOS simulators only run on macOS. `runslot lease` works everywhere".to_owned(),
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn sim(sim: Sim, common: &Common) -> Result<ExitCode> {
    use crate::{
        commands::{busy, on_wait, request, show, tell_owner},
        config::Config,
        json,
        output::plain,
        text,
    };
    use runslot_core::{Deadline, Health, Simulators, StateDir};

    let config = Config::load(common)?;
    let state = StateDir::open(&config.state_dir.value)?;
    let simulators = Simulators::new(&state);
    let max = || -> Result<u32> {
        Ok(match config.sim_max.value {
            Some(max) => max,
            None => Simulators::default_max(Health::read()?.memory_total),
        })
    };
    Ok(match sim {
        Sim::Status => {
            let (max, booted) = (max()?, simulators.booted()?);
            let json = json::simulators(max, &booted);
            show(common, &json, || text::simulators(max, &booted))
        }
        Sim::Lease { device, terms } => {
            let max = terms.max.map_or_else(max, Ok)?;
            let device = device.as_deref().or(config.sim_device.value.as_deref());
            let deadline = Deadline::after(terms.wait);
            let request = request(&terms)?;
            let mut on_wait = |obstacle: &_| on_wait(&terms, obstacle);
            match simulators.lease(&request, device, max, deadline, &mut on_wait)? {
                Ok(lease) => {
                    tell_owner(&lease, &terms);
                    let udid = lease.simulator.as_ref().map_or("", |s| s.udid.as_str());
                    let json = json::lease(&lease);
                    show(common, &json, || format!("{}\n", plain(udid)))
                }
                Err(obstacle) => busy(&obstacle, common),
            }
        }
        Sim::Release { id, keep_booted } => {
            let (lease, was_shut_down) = simulators.release(&id, keep_booted)?;
            let how = if was_shut_down { " and shut down" } else { "" };
            let json = json::released(&lease, was_shut_down);
            show(common, &json, || format!("released{how} {}\n", plain(&id)))
        }
        Sim::Prune { all, dry_run } => {
            let pruned = simulators.prune(all, dry_run)?;
            let names: Vec<_> = pruned
                .shut_down
                .iter()
                .map(|s| (&*s.udid, &*s.name))
                .collect();
            let json = json::pruned(&pruned.leases, &names, dry_run);
            show(common, &json, || {
                text::pruned(&pruned.leases, &names, dry_run)
            })
        }
    })
}
