//! iOS simulators: no more of them than this Mac can take, and none left behind.
//!
//! Every lease names one simulator. If runslot booted it, runslot also shuts it down: when the
//! lease is given back, or later, if its owner has crashed. A simulator that somebody else booted
//! is lent out, but never shut down without being told to.

#![forbid(unsafe_code)]

use crate::{
    Attempt, Deadline, Error, Lease, LeaseRequest, LeasedSimulator, Name, Obstacle, Outcome, Pool,
    Result, RunSpec, StateDir, exec,
    lease::{Bell, free_seat},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::OsString, time::Duration};

/// The service behind `simctl` may have to start first, and sometimes it hangs.
const PATIENCE: Duration = Duration::from_secs(60);
const MAX_LISTING: u64 = 16 << 20;
/// One simulator needs a few gigabytes, and so does the build that it is for.
const MEMORY_PER_SIMULATOR: u64 = 16 << 30;

/// An iOS simulator that is installed on this Mac.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Simulator {
    /// What `simctl` calls it.
    pub udid: String,
    /// What people call it.
    pub name: String,
    /// The version of iOS, such as `iOS 26.5`.
    pub runtime: String,
    /// True while it runs or starts.
    pub booted: bool,
    #[serde(skip)]
    version: Vec<u32>,
    #[serde(skip)]
    is_phone: bool,
}

/// A booted simulator, and who has it.
#[derive(Clone, Debug, Serialize)]
pub struct BootedSimulator {
    /// Which one.
    #[serde(flatten)]
    pub simulator: Simulator,
    /// Also a lease that has ended, which is how a simulator is left behind.
    pub lease: Option<Lease>,
}

/// What [`Simulators::prune`] did, or would do.
#[derive(Clone, Debug, Default)]
pub struct PrunedSimulators {
    /// Leases that had ended.
    pub leases: Vec<Lease>,
    /// Simulators that were shut down.
    pub shut_down: Vec<Simulator>,
}

/// The simulators of this Mac.
#[derive(Clone, Debug)]
pub struct Simulators {
    pool: Pool,
}

impl Simulators {
    /// Asks nothing yet.
    #[must_use]
    pub fn new(state: &StateDir) -> Self {
        let pool = Pool::new(state, Name::reserved("simulators"));
        Self { pool }
    }

    /// How many may be booted if nobody says otherwise: one for every 16 GB of memory, up to four.
    #[must_use]
    pub fn default_max(memory_total: u64) -> u32 {
        let count = (memory_total / MEMORY_PER_SIMULATOR).clamp(1, 4);
        u32::try_from(count).unwrap_or(1)
    }

    /// The leases, whether they still count or not. Asks nobody but the state folder.
    #[must_use]
    pub const fn pool(&self) -> &Pool {
        &self.pool
    }

    /// All booted simulators.
    ///
    /// # Errors
    ///
    /// If `simctl` does not work, or the state folder cannot be read.
    pub fn booted(&self) -> Result<Vec<BootedSimulator>> {
        let mut leases = self.pool.leases()?;
        let booted = list()?.into_iter().filter(|s| s.booted);
        let with_lease = booted.map(|simulator| {
            let position = leases.iter().position(|l| is_for(l, &simulator));
            let lease = position.map(|i| leases.swap_remove(i));
            BootedSimulator { simulator, lease }
        });
        Ok(with_lease.collect())
    }

    /// Leases a simulator and boots it if necessary, or waits until that is possible.
    ///
    /// `wish` is the name or the UDID of one. Without a wish, it is a booted one that nobody uses,
    /// or an iPhone with the latest iOS.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if there is no such simulator, and [`Error::Io`] if `simctl` does not
    /// work. If none is free until the deadline, that is an [`Obstacle`].
    pub fn lease(
        &self,
        request: &LeaseRequest,
        wish: Option<&str>,
        max: u32,
        deadline: Deadline,
        on_wait: &mut dyn FnMut(&Obstacle),
    ) -> Attempt<Lease> {
        let bell = Bell::new(self.pool.state())?;
        let mut has_told = false;
        loop {
            let obstacle = match self.try_lease(request, wish, max)? {
                Ok(lease) => return Ok(Ok(lease)),
                Err(obstacle) => obstacle,
            };
            if !has_told {
                on_wait(&obstacle);
                has_told = true;
            }
            if !bell.wait(deadline)? {
                return Ok(Err(obstacle));
            }
        }
    }

    fn try_lease(&self, request: &LeaseRequest, wish: Option<&str>, max: u32) -> Attempt<Lease> {
        let mut book = self.pool.lock()?;
        let (live, ended): (Vec<_>, Vec<_>) = book.leases.iter().cloned().partition(Lease::is_live);
        let simulators = list()?;
        let plan = match choose(&simulators, &live, &ended, wish, max)? {
            Ok(plan) => plan,
            Err(why) => return Ok(Err(Obstacle::Simulators { why, leases: live })),
        };
        if let Some(left_behind) = plan.shut_down {
            shut_down(left_behind)?;
        }
        let chosen = plan.simulator;
        // What was left behind by a crash becomes the business of whoever gets it next.
        let is_ours = |lease: &Lease| is_for(lease, chosen) && booted_by_runslot(lease);
        let mut lease = request.grant("sim", free_seat(&live, max).unwrap_or(max));
        lease.simulator = Some(LeasedSimulator {
            udid: chosen.udid.clone(),
            name: chosen.name.clone(),
            booted_by_runslot: !chosen.booted || ended.iter().any(is_ours),
        });
        book.leases.retain(|lease| {
            // Others that were left behind stay on the list until somebody shuts them down.
            let is_gone = plan.shut_down.is_some_and(|s| is_for(lease, s));
            let still_runs = simulators.iter().any(|s| s.booted && is_for(lease, s));
            lease.is_live() || (still_runs && !is_gone && !is_for(lease, chosen))
        });
        book.leases.push(lease.clone());
        // Written down first: if this process is killed while booting, nothing is forgotten.
        book.save()?;
        drop(book);
        if !chosen.booted
            && let Err(e) = simctl(&["boot", &chosen.udid])
        {
            // The lease may be gone already. Why there is no simulator matters more than that.
            let _ = self.pool.release(&lease.id);
            return Err(e);
        }
        Ok(Ok(lease))
    }

    /// Gives a simulator back, by its UDID or by the id of its lease. Shuts it down if runslot
    /// booted it, unless `keep_booted` is set. The flag that is returned says whether it did.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if there is no such lease, and [`Error::Io`] if `simctl` does not work.
    pub fn release(&self, id: &str, keep_booted: bool) -> Result<(Lease, bool)> {
        let mut book = self.pool.lock()?;
        let is_it = |lease: &Lease| {
            let simulator = lease.simulator.as_ref();
            lease.id == id || simulator.is_some_and(|s| s.udid.eq_ignore_ascii_case(id))
        };
        let position = book.leases.iter().position(is_it);
        let position = position
            .ok_or_else(|| Error::NotFound(format!("no lease on a simulator is called {id}")))?;
        let lease = book.leases.remove(position);
        let has_to_go = !keep_booted && booted_by_runslot(&lease);
        let booted = if has_to_go { list()? } else { Vec::new() };
        let booted = booted.iter().find(|s| s.booted && is_for(&lease, s));
        if let Some(simulator) = booted {
            shut_down(simulator)?;
        }
        book.save()?;
        Ok((lease, booted.is_some()))
    }

    /// Shuts down what runslot booted for leases that have ended. With `all`, every simulator that
    /// has no lease, whoever booted it.
    ///
    /// # Errors
    ///
    /// If `simctl` does not work, or the state folder cannot be used.
    pub fn prune(&self, all: bool, dry_run: bool) -> Result<PrunedSimulators> {
        let mut book = self.pool.lock()?;
        let (live, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut book.leases)
            .into_iter()
            .partition(Lease::is_live);
        let is_left_behind = |s: &Simulator| {
            let is_leased = live.iter().any(|lease| is_for(lease, s));
            let is_ours = ended.iter().any(|l| is_for(l, s) && booted_by_runslot(l));
            s.booted && !is_leased && (all || is_ours)
        };
        let shut_down_now: Vec<_> = list()?.into_iter().filter(is_left_behind).collect();
        if !dry_run {
            shut_down_now.iter().try_for_each(shut_down)?;
            book.leases = live;
            book.save()?;
        }
        Ok(PrunedSimulators {
            leases: ended,
            shut_down: shut_down_now,
        })
    }
}

fn is_for(lease: &Lease, simulator: &Simulator) -> bool {
    let leased = lease.simulator.as_ref();
    leased.is_some_and(|leased| leased.udid == simulator.udid)
}

fn booted_by_runslot(lease: &Lease) -> bool {
    lease
        .simulator
        .as_ref()
        .is_some_and(|s| s.booted_by_runslot)
}

struct Plan<'a> {
    simulator: &'a Simulator,
    /// Left behind by a crash, and in the way.
    shut_down: Option<&'a Simulator>,
}

/// Picks a simulator, or says why there is none at the moment.
fn choose<'a>(
    simulators: &'a [Simulator],
    live: &[Lease],
    ended: &[Lease],
    wish: Option<&str>,
    max: u32,
) -> Result<std::result::Result<Plan<'a>, String>> {
    let is_leased = |s: &Simulator| live.iter().any(|lease| is_for(lease, s));
    let is_wanted = |s: &&Simulator| match wish {
        Some(wish) => s.name == wish || s.udid.eq_ignore_ascii_case(wish),
        None => s.is_phone,
    };
    let mut wanted: Vec<_> = simulators.iter().filter(is_wanted).collect();
    if wanted.is_empty() {
        let what = wish.map_or("for an iPhone".to_owned(), |wish| {
            format!("called {wish:?}")
        });
        return Err(Error::NotFound(format!(
            "there is no iOS simulator {what}. `xcrun simctl list devices available` shows all"
        )));
    }
    wanted.retain(|s| !is_leased(s));
    // Booted ones first, then those with the latest system. Otherwise in the order of the list.
    wanted.sort_by(|a, b| (b.booted, &b.version).cmp(&(a.booted, &a.version)));
    let limit = usize::try_from(max).unwrap_or(usize::MAX);
    let Some(&simulator) = wanted.first() else {
        return Ok(Err(format!("{} is leased", wish.unwrap_or("every iPhone"))));
    };
    if live.len() >= limit {
        return Ok(Err(format!(
            "{} of {max} simulators are leased",
            live.len()
        )));
    }
    // One that is leased but not booted is about to be.
    let busy = simulators.iter().filter(|s| s.booted || is_leased(s));
    let busy = busy.count();
    if simulator.booted || busy < limit {
        let shut_down = None;
        return Ok(Ok(Plan {
            simulator,
            shut_down,
        }));
    }
    let left_behind = simulators.iter().find(|s| {
        let is_ours = ended.iter().any(|l| is_for(l, s) && booted_by_runslot(l));
        s.booted && !is_leased(s) && is_ours
    });
    if left_behind.is_some() && busy == limit {
        return Ok(Ok(Plan {
            simulator,
            shut_down: left_behind,
        }));
    }
    Ok(Err(format!(
        "{busy} simulators are booted, and the limit is {max}. `runslot sim prune --all` shuts \
         down those without a lease"
    )))
}

/// The part of `simctl list --json` that matters.
#[derive(Deserialize)]
struct Listing {
    devices: BTreeMap<String, Vec<Device>>,
}

#[derive(Deserialize)]
struct Device {
    udid: String,
    name: String,
    state: String,
    #[serde(default, rename = "deviceTypeIdentifier")]
    kind: String,
}

/// All iOS simulators that can be used.
fn list() -> Result<Vec<Simulator>> {
    parse(&simctl(&["list", "devices", "available", "--json"])?)
}

fn parse(text: &[u8]) -> Result<Vec<Simulator>> {
    let listing: Listing = serde_json::from_slice(text)
        .map_err(|e| Error::io("understand what simctl prints")(e.into()))?;
    let mut all = Vec::new();
    for (runtime, devices) in listing.devices {
        // `com.apple.CoreSimulator.SimRuntime.iOS-26-5`
        let Some((_, version)) = runtime.rsplit_once(".iOS-") else {
            continue;
        };
        let version: Vec<u32> = version.split('-').filter_map(|n| n.parse().ok()).collect();
        let shown: Vec<_> = version.iter().map(u32::to_string).collect();
        all.extend(devices.into_iter().map(|device| Simulator {
            booted: matches!(device.state.as_str(), "Booted" | "Booting"),
            is_phone: device.kind.contains(".iPhone"),
            udid: device.udid,
            name: device.name,
            runtime: format!("iOS {}", shown.join(".")),
            version: version.clone(),
        }));
    }
    Ok(all)
}

fn shut_down(simulator: &Simulator) -> Result<()> {
    simctl(&["shutdown", &simulator.udid]).map(drop)
}

/// Runs `xcrun simctl`, and ends it if it hangs. What it complains about goes to stderr.
fn simctl(args: &[&str]) -> Result<Vec<u8>> {
    let spec = RunSpec {
        program: "xcrun".into(),
        args: ["simctl"].iter().chain(args).map(OsString::from).collect(),
        env: Vec::new(),
        timeout: Some(PATIENCE),
        kill_after: Duration::from_secs(2),
    };
    let (outcome, output) = exec::capture(&spec, MAX_LISTING)?;
    let Outcome {
        exit_code,
        not_started,
        ..
    } = outcome;
    if exit_code == 0 {
        return Ok(output);
    }
    let why = match (not_started, exit_code) {
        (Some(why), _) => format!("{why}. It comes with Xcode"),
        (None, 124) => format!("no answer within {} seconds", PATIENCE.as_secs()),
        (None, code) => format!("exit code {code}"),
    };
    let what = format!("xcrun simctl {}", args.join(" "));
    Err(Error::io(format!("run {what}"))(std::io::Error::other(why)))
}

#[cfg(test)]
#[path = "sim_tests.rs"]
mod tests;
