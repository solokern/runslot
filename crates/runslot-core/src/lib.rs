//! The library behind [`runslot`](https://github.com/solokern/runslot).
//!
//! It coordinates processes that share one computer and know nothing of each other: a slot is a
//! kernel lock that one command at a time can hold, a lease is a seat in a pool that ends with its
//! owner, and all state is a private folder of small files. There is no service in the background.
//!
//! The library never prints and never exits: messages and exit codes belong to the caller. What
//! may take a while takes a [`Deadline`], and a callback that learns about the [`Obstacle`].
//!
//! ```
//! use runslot_core::{Deadline, SlotRequest, StateDir, take_slots};
//! use std::time::Duration;
//!
//! # let folder = std::env::temp_dir().canonicalize()?.join(format!("doc-{}", std::process::id()));
//! let state = StateDir::open(&folder)?;
//! let request = SlotRequest {
//!     names: vec!["build".parse()?],
//!     command: "make".to_owned(),
//!     folder: "/work".to_owned(),
//!     inherited: None,
//!     guards: None,
//! };
//! let deadline = Deadline::after(Duration::from_secs(60));
//! match take_slots(&state, &request, deadline, &mut |obstacle| eprintln!("{obstacle}"))? {
//!     Ok(held) => drop(held), // The work goes before this.
//!     Err(obstacle) => eprintln!("gave up: {obstacle}"),
//! }
//! # std::fs::remove_dir_all(folder)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! `unsafe` code exists only in the private `sys` module. Every other module forbids it.

mod cleanup;
mod clock;
mod error;
mod exec;
mod gc;
mod guard;
mod health;
mod lease;
mod lock;
mod name;
mod obstacle;
mod process;
mod protect;
mod search;
#[cfg(target_os = "macos")]
mod sim;
mod slot;
mod state;
#[allow(
    unsafe_code,
    reason = "signals, new processes, process groups, file events and folder handles have no safe API in std"
)]
mod sys;
#[cfg(test)]
mod testing;
mod tree;
mod wait;

pub use cleanup::Cleanup;
pub use clock::Deadline;
pub use error::{Error, Result};
pub use exec::{Outcome, RunSpec, run};
pub use gc::{CleanedDir, GcSpec, clean};
pub use guard::{is_secret_path, open_regular};
pub use health::{Health, Limits};
pub use lease::{Lease, LeaseRequest, LeaseState, LeasedSimulator, Pool};
pub use name::{InvalidName, Name};
pub use obstacle::{Age, Attempt, Obstacle};
pub use process::Process;
#[cfg(target_os = "macos")]
pub use sim::{BootedSimulator, PrunedSimulators, Simulator, Simulators};
pub use slot::{HeldSlots, Holder, SlotRequest, SlotState, SlotStatus, slots, take_slots};
pub use state::StateDir;
pub use wait::{Found, WaitSpec, wait_for};
