//! Cleaning caches and using them exclude each other.
//!
//! Whoever holds a slot shares one more lock, and a cleanup needs that lock for itself. So a
//! cleanup cannot start during a build, and a build that comes during a cleanup waits for its end.

#![forbid(unsafe_code)]

use crate::{
    Attempt, Error, Holder, Name, Obstacle, Process, SlotState, SlotStatus, StateDir,
    clock::{Deadline, now_ms},
    lock::{self, Locked, Mode},
    slot::{read, slots, write},
};
use std::time::Duration;

const CLEANUP: &str = "cleanup.lock";

/// Waits until nobody is cleaning up, and keeps others from starting to.
pub(crate) fn wait_for_end(
    state: &StateDir,
    deadline: Deadline,
    on_wait: &mut dyn FnMut(&Obstacle),
) -> Attempt<Locked> {
    let context = || Error::io("wait for the cleanup");
    let file = state.open_lock(CLEANUP)?;
    let file = match lock::try_lock(file, Mode::Shared).map_err(context())? {
        Ok(file) => return Ok(Ok(file)),
        Err(file) => file,
    };
    on_wait(&Obstacle::Cleanup(read(&file).map(Box::new)));
    let file = lock::lock(file, Mode::Shared, deadline).map_err(context())?;
    Ok(file.ok_or(Obstacle::Cleanup(None)))
}

/// Keeps slots from being taken while files are being removed.
#[derive(Debug)]
pub struct Cleanup {
    file: Locked,
}

impl Cleanup {
    /// Starts if no slot is in use, or none of `guards`. Does not wait.
    ///
    /// Until this is dropped, whoever wants one of these slots has to wait.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be used.
    pub fn start(state: &StateDir, guards: Option<&[Name]>) -> Attempt<Self> {
        let context = Error::io("lock the cleanup");
        let is_guard = |name: &Name| guards.is_none_or(|g| g.contains(name));
        let in_use = |slot: &SlotStatus| slot.state != SlotState::Free && is_guard(&slot.name);
        let file = state.open_lock(CLEANUP)?;
        let locked = lock::lock(file, Mode::Exclusive, Deadline::after(Duration::ZERO));
        // Even with the lock, a slot can be in use: by a program that locks the file on its own, or
        // by a command that lost its runslot.
        let slot = slots(state)?.into_iter().find(in_use);
        let Some(file) = locked.map_err(context)? else {
            let holder = state.open_existing(CLEANUP)?.and_then(|file| read(&file));
            return Ok(Err(match slot {
                Some(slot) => Obstacle::Slot(Box::new(slot)),
                None => Obstacle::Cleanup(holder.map(Box::new)),
            }));
        };
        if let Some(slot) = slot {
            return Ok(Err(Obstacle::Slot(Box::new(slot))));
        }
        write(
            &file,
            &Holder {
                process: Process::current()?,
                command: "runslot gc".to_owned(),
                folder: String::new(),
                since_ms: now_ms(),
                job: None,
            },
        )?;
        Ok(Ok(Self { file }))
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = self.file.set_len(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HeldSlots, SlotRequest, take_slots, testing::Scratch};

    fn name(name: &str) -> Name {
        name.parse().unwrap()
    }

    fn request(names: &[&str]) -> SlotRequest {
        SlotRequest {
            names: names.iter().map(|n| name(n)).collect(),
            command: "cargo test".to_owned(),
            folder: "/work".to_owned(),
            inherited: None,
            guards: None,
        }
    }

    fn try_take(state: &StateDir, request: &SlotRequest) -> Result<HeldSlots, Obstacle> {
        let deadline = Deadline::after(Duration::from_millis(50));
        take_slots(state, request, deadline, &mut |_| {}).unwrap()
    }

    #[test]
    fn cleaning_and_building_exclude_each_other() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let build = try_take(&state, &request(&["build"])).unwrap();
        let Err(Obstacle::Slot(slot)) = Cleanup::start(&state, None).unwrap() else {
            panic!("build is in use");
        };
        assert_eq!(slot.name, name("build"));
        drop(build);

        let cleanup = Cleanup::start(&state, None).unwrap().unwrap();
        assert!(matches!(
            Cleanup::start(&state, None).unwrap(),
            Err(Obstacle::Cleanup(Some(holder))) if holder.command == "runslot gc"
        ));
        let result = try_take(&state, &request(&["build"]));
        assert!(matches!(result, Err(Obstacle::Cleanup(_))));
        // Without a slot there is nothing to protect.
        assert!(try_take(&state, &request(&[])).is_ok());
        drop(cleanup);
        assert!(try_take(&state, &request(&["build"])).is_ok());
    }

    #[test]
    fn only_guards_keep_the_cleanup_away() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let guards = vec![name("build")];
        let with_guards = |names: &[&str]| SlotRequest {
            guards: Some(guards.clone()),
            ..request(names)
        };
        let server = try_take(&state, &with_guards(&["server"])).unwrap();
        assert!(Cleanup::start(&state, Some(&guards)).unwrap().is_ok());
        let build = try_take(&state, &with_guards(&["build"])).unwrap();
        assert!(Cleanup::start(&state, Some(&guards)).unwrap().is_err());
        drop((server, build));
        // Another program may lock the file without a word.
        let file = state.open_lock("build.slot").unwrap();
        let _locked = lock::try_lock(file, Mode::Exclusive).unwrap().unwrap();
        let Err(Obstacle::Slot(slot)) = Cleanup::start(&state, Some(&guards)).unwrap() else {
            panic!("build is locked");
        };
        assert_eq!((slot.state, slot.holder), (SlotState::Held, None));
    }
}
