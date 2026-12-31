//! How busy this computer is, and whether that leaves room for more.

#![forbid(unsafe_code)]

use crate::{Error, Obstacle, Result, clock::Deadline, sys};
use std::{thread, time::Duration};

/// Neither memory nor load reports when it crosses a line, so this looks again after a while.
const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);

/// Memory and load at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Health {
    /// The memory of the computer, or of the container if that has less, in bytes.
    pub memory_total: u64,
    /// Memory that nobody uses, in bytes.
    pub memory_free: u64,
    /// Memory that a new program could get without swapping, in bytes. On macOS, that is free and
    /// inactive memory. On Linux, it is `MemAvailable`.
    pub memory_available: u64,
    /// The load averages of the last 1, 5 and 15 minutes.
    pub load: [f64; 3],
    /// How many threads can run at the same time.
    pub cores: usize,
}

impl Health {
    /// Asks the kernel. Starts no other program.
    ///
    /// # Errors
    ///
    /// If the kernel does not answer.
    pub fn read() -> Result<Self> {
        let memory = sys::memory().map_err(Error::io("read the memory statistics"))?;
        Ok(Self {
            memory_total: memory.total,
            memory_free: memory.free,
            memory_available: memory.available,
            load: sys::load().map_err(Error::io("read the load average"))?,
            cores: thread::available_parallelism().map_or(1, usize::from),
        })
    }

    /// Available memory in percent of all memory.
    #[must_use]
    pub fn available_percent(&self) -> f64 {
        self.percent(self.memory_available)
    }

    /// Free memory in percent of all memory.
    #[must_use]
    pub fn free_percent(&self) -> f64 {
        self.percent(self.memory_free)
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "an f64 is exact up to 8 petabytes, and this is a percentage"
    )]
    fn percent(&self, bytes: u64) -> f64 {
        bytes as f64 * 100.0 / self.memory_total.max(1) as f64
    }
}

/// How much room there has to be.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limits {
    /// The least memory that has to be available, in percent. Zero turns this off.
    pub min_free_mem: f64,
    /// The highest load average of the last minute. `None` turns this off.
    pub max_load: Option<f64>,
}

impl Limits {
    /// What is in the way, if anything is.
    #[must_use]
    pub fn check(&self, health: &Health) -> Option<Obstacle> {
        let available = health.available_percent();
        if available < self.min_free_mem {
            let needed = self.min_free_mem;
            return Some(Obstacle::Memory { available, needed });
        }
        let [current, ..] = health.load;
        let limit = self.max_load.filter(|&limit| current > limit)?;
        Some(Obstacle::Load { current, limit })
    }

    /// Waits until there is room. `on_wait` is called once, before waiting.
    ///
    /// Returns what was still in the way when the time was up.
    ///
    /// # Errors
    ///
    /// If the kernel does not say how busy it is.
    pub fn admit(
        &self,
        deadline: Deadline,
        on_wait: &mut dyn FnMut(&Obstacle),
    ) -> Result<Option<Obstacle>> {
        if self.min_free_mem <= 0.0 && self.max_load.is_none() {
            return Ok(None);
        }
        let mut pause = FIRST_PAUSE;
        let mut has_told = false;
        loop {
            let Some(obstacle) = self.check(&Health::read()?) else {
                return Ok(None);
            };
            if !has_told {
                on_wait(&obstacle);
                has_told = true;
            }
            let Some(pause_now) = deadline.left(pause) else {
                return Ok(Some(obstacle));
            };
            thread::sleep(pause_now);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUSY: Health = Health {
        memory_total: 1000,
        memory_free: 20,
        memory_available: 150,
        load: [12.0, 1.0, 1.0],
        cores: 8,
    };

    #[test]
    fn this_computer_makes_sense() {
        let health = Health::read().unwrap();
        assert!(health.memory_total > 64 << 20);
        assert!(health.memory_free <= health.memory_available);
        assert!(health.memory_available <= health.memory_total);
        assert!(health.load.iter().all(|l| *l >= 0.0) && health.cores > 0);
        assert!((0.0..=100.0).contains(&health.available_percent()));
    }

    #[test]
    fn limits() {
        let limits = |min_free_mem, max_load| Limits {
            min_free_mem,
            max_load,
        };
        assert!(limits(0.0, None).check(&BUSY).is_none());
        assert!(limits(15.0, Some(12.0)).check(&BUSY).is_none());
        let memory = limits(15.1, None).check(&BUSY).unwrap();
        assert_eq!(
            memory.to_string(),
            "15.0% of the memory is available, and 15.1% are needed"
        );
        let load = limits(10.0, Some(11.5)).check(&BUSY).unwrap();
        assert_eq!(
            load.to_string(),
            "the load average is 12.0, above the limit of 11.5"
        );
    }

    #[test]
    fn gives_up_when_the_time_is_up() {
        let impossible = Limits {
            min_free_mem: 101.0,
            max_load: None,
        };
        let mut told = 0;
        let deadline = Deadline::after(Duration::from_millis(400));
        let result = impossible.admit(deadline, &mut |_| told += 1).unwrap();
        assert!(matches!(result, Some(Obstacle::Memory { .. })));
        assert_eq!(told, 1);
    }
}
