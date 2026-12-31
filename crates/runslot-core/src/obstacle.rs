//! What a command is waiting for.

#![forbid(unsafe_code)]

use crate::{Holder, Lease, Name, SlotState, SlotStatus, clock::now_ms};
use std::{fmt, time::Duration};

/// Why something cannot start yet. Trying again later may work.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Obstacle {
    /// A slot is taken.
    Slot(Box<SlotStatus>),
    /// Caches are being cleaned.
    Cleanup(Option<Box<Holder>>),
    /// Too little memory is available.
    Memory {
        /// In percent.
        available: f64,
        /// In percent.
        needed: f64,
    },
    /// The computer has too much to do.
    Load {
        /// The load average of the last minute.
        current: f64,
        /// The highest one that is fine.
        limit: f64,
    },
    /// All seats of a pool are taken.
    Pool {
        /// Which pool.
        name: Name,
        /// The number of seats.
        max: u32,
        /// Who has them.
        leases: Vec<Lease>,
    },
    /// Another simulator would be one too many, or the simulator is in use.
    Simulators {
        /// What exactly is in the way.
        why: String,
        /// Who has a lease on one.
        leases: Vec<Lease>,
    },
}

/// What came of something that may have to wait: an error, an obstacle that was still there when the
/// time was up, or success.
pub type Attempt<T> = crate::Result<Result<T, Obstacle>>;

impl fmt::Display for Obstacle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Slot(slot) => {
                write!(f, "slot {} is ", slot.name)?;
                match &slot.holder {
                    None if slot.state == SlotState::Free => f.write_str("free again"),
                    None => f.write_str("held by a program that did not leave its name"),
                    Some(holder) => match &holder.job {
                        Some(job) if slot.state == SlotState::Orphaned => write!(
                            f,
                            "still in use by pid {} ({}) in {}, whose runslot was killed",
                            job.pid, holder.command, holder.folder
                        ),
                        _ => write!(
                            f,
                            "held by pid {} ({}) in {} for {}",
                            holder.process.pid,
                            holder.command,
                            holder.folder,
                            Age::since(holder.since_ms)
                        ),
                    },
                }
            }
            Self::Cleanup(None) => f.write_str("caches are being cleaned"),
            Self::Cleanup(Some(holder)) => {
                write!(f, "pid {} is cleaning caches", holder.process.pid)
            }
            Self::Memory { available, needed } => write!(
                f,
                "{available:.1}% of the memory is available, and {needed:.1}% are needed"
            ),
            Self::Load { current, limit } => {
                write!(
                    f,
                    "the load average is {current:.1}, above the limit of {limit:.1}"
                )
            }
            Self::Pool { name, max, leases } => {
                write!(f, "all {max} of pool {name} are leased, to ")?;
                list(f, leases)
            }
            Self::Simulators { why, leases } => {
                f.write_str(why)?;
                if leases.is_empty() {
                    return Ok(());
                }
                f.write_str(". Leased to ")?;
                list(f, leases)
            }
        }
    }
}

fn list(f: &mut fmt::Formatter<'_>, leases: &[Lease]) -> fmt::Result {
    for (i, lease) in leases.iter().enumerate() {
        let comma = if i == 0 { "" } else { ", " };
        let pid = lease.owner.pid;
        let age = Age::since(lease.since_ms);
        write!(f, "{comma}pid {pid} ({}) for {age}", lease.command)?;
    }
    Ok(())
}

/// How long something has been going on, such as `35 s` or `2 h 5 min`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Age(Duration);

impl Age {
    /// The time since a moment in milliseconds since 1970.
    #[must_use]
    pub fn since(ms: u64) -> Self {
        Self(Duration::from_millis(now_ms().saturating_sub(ms)))
    }
}

impl fmt::Display for Age {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.0.as_secs();
        let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
        match (days, hours, minutes) {
            (0, 0, 0) => write!(f, "{seconds} s"),
            (0, 0, m) => write!(f, "{m} min"),
            (0, h, m) => write!(f, "{h} h {m} min"),
            (d, h, _) => write!(f, "{d} d {h} h"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages() {
        for (seconds, want) in [
            (0, "0 s"),
            (59, "59 s"),
            (60, "1 min"),
            (3 * 3600 + 5 * 60, "3 h 5 min"),
            (50 * 3600, "2 d 2 h"),
        ] {
            assert_eq!(Age(Duration::from_secs(seconds)).to_string(), want);
        }
        assert_eq!(Age::since(u64::MAX).to_string(), "0 s");
    }
}
