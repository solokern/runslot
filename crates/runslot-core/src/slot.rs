//! Slots: named locks that one command at a time can hold.
//!
//! The lock is a `flock` on a file in the state folder, so the kernel lets go of it when its
//! holder ends, however that happens. The file also says who the holder is. That text is only for
//! people and for the one case that the lock does not cover: `runslot` was killed with KILL, and
//! its command goes on without it.

#![forbid(unsafe_code)]

use crate::{
    Attempt, Error, Name, Obstacle, Process, Result, StateDir, cleanup,
    clock::{Deadline, now_ms},
    guard,
    lock::{self, Locked, Mode},
    state,
};
use serde::{Deserialize, Serialize};
use std::{fs::File, io, os::unix::fs::FileExt, thread, time::Duration};

const ENDING: &str = ".slot";
/// No kernel reports the end of a process that is not a child in the same way on all systems, and
/// waiting for one that lost its supervisor is rare.
const ORPHAN_POLL: Duration = Duration::from_millis(100);

/// Who holds a slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    /// The copy of runslot that has the lock.
    #[serde(flatten)]
    pub process: Process,
    /// What it runs, shortened to the first words.
    pub command: String,
    /// Where it runs.
    pub folder: String,
    /// Since when, in milliseconds since 1970.
    pub since_ms: u64,
    /// The command itself, once it has started.
    pub job: Option<Process>,
}

/// Whether a slot can be taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotState {
    /// Nobody has it.
    Free,
    /// Somebody has the lock.
    Held,
    /// The lock is free because runslot was killed, but the command that it ran is still there.
    Orphaned,
}

/// What is known about one slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotStatus {
    /// Its name.
    pub name: Name,
    /// Whether it can be taken.
    pub state: SlotState,
    /// Who has it. `None` if it is free, or if another program than runslot locked it.
    pub holder: Option<Holder>,
}

/// What to take, and for whom.
#[derive(Clone, Debug)]
pub struct SlotRequest {
    /// All of them are taken, or none.
    pub names: Vec<Name>,
    /// See [`Holder::command`].
    pub command: String,
    /// See [`Holder::folder`].
    pub folder: String,
    /// What [`HeldSlots::token`] returned for a runslot further up, whose slots can be used here.
    pub inherited: Option<String>,
    /// Slots that keep [`Cleanup`](crate::Cleanup) away. `None` stands for all.
    pub guards: Option<Vec<Name>>,
}

/// Slots that belong to this process until this is dropped.
#[derive(Debug)]
pub struct HeldSlots {
    files: Vec<Locked>,
    holder: Holder,
    token: String,
    is_nested: bool,
    /// Keeps a cleanup from starting.
    cleanup: Option<Locked>,
}

impl HeldSlots {
    /// For the environment of the command, so that a runslot in it does not wait for this one.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// True if a runslot further up has let this one use a slot of its own.
    #[must_use]
    pub const fn is_nested(&self) -> bool {
        self.is_nested
    }

    /// Writes down which process does the work. Only once that is done may it start with it: if
    /// this process is killed, the record is all that keeps others out of the slot.
    ///
    /// # Errors
    ///
    /// If the state folder cannot be written to.
    pub fn record_job(&mut self, job: Process) -> Result<()> {
        self.holder.job = Some(job);
        self.files.iter().try_for_each(|f| write(f, &self.holder))
    }
}

impl Drop for HeldSlots {
    fn drop(&mut self) {
        // An empty file says that everything ended as it should. The locks go with the files.
        for file in self.files.drain(..) {
            let _ = file.set_len(0);
        }
        drop(self.cleanup.take());
    }
}

/// Takes all slots of the request, one after the other. `on_wait` is called before waiting.
///
/// Slots are taken in the order of their names, so two commands that need the same ones cannot
/// each hold what the other one is waiting for.
///
/// # Errors
///
/// If the state folder cannot be used. A slot that stays taken until the deadline is not an error
/// but an [`Obstacle`].
pub fn take_slots(
    state: &StateDir,
    request: &SlotRequest,
    deadline: Deadline,
    on_wait: &mut dyn FnMut(&Obstacle),
) -> Attempt<HeldSlots> {
    let process = Process::current()?;
    let mut names = request.names.clone();
    names.sort();
    names.dedup();
    let inherited = request.inherited.as_deref().unwrap_or_default();
    let mut tokens: Vec<_> = inherited
        .split(',')
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect();
    let mut held = HeldSlots {
        files: Vec::new(),
        holder: Holder {
            process,
            command: request.command.clone(),
            folder: request.folder.clone(),
            since_ms: 0,
            job: None,
        },
        token: String::new(),
        is_nested: false,
        cleanup: None,
    };
    for name in &names {
        if is_inherited(state, name, &tokens)? {
            held.is_nested = true;
            continue;
        }
        match take(state, name, deadline, on_wait)? {
            Ok(file) => {
                held.holder.since_ms = now_ms();
                write(&file, &held.holder)?;
                held.files.push(file);
            }
            Err(obstacle) => return Ok(Err(obstacle)),
        }
        tokens.push(token(name, &held.holder.process));
    }
    let guards = request.guards.as_ref();
    if !names.is_empty() && guards.is_none_or(|g| names.iter().any(|n| g.contains(n))) {
        match cleanup::wait_for_end(state, deadline, on_wait)? {
            Ok(file) => held.cleanup = Some(file),
            Err(obstacle) => return Ok(Err(obstacle)),
        }
    }
    held.token = tokens.join(",");
    Ok(Ok(held))
}

/// All slots that were ever used, by name.
///
/// # Errors
///
/// If the state folder cannot be read.
pub fn slots(state: &StateDir) -> Result<Vec<SlotStatus>> {
    let names = state.names(ENDING)?;
    names.iter().map(|name| look(state, name)).collect()
}

fn token(name: &Name, holder: &Process) -> String {
    format!("{name}={}@{}", holder.pid, holder.started)
}

/// True if a runslot further up has the slot, and has started this one.
fn is_inherited(state: &StateDir, name: &Name, tokens: &[String]) -> Result<bool> {
    let prefix = format!("{name}=");
    if !tokens.iter().any(|token| token.starts_with(&prefix)) {
        return Ok(false);
    }
    // The variable may have outlived that runslot, so what counts is who has the lock now.
    let status = look(state, name)?;
    let holder = status.holder.filter(|_| status.state == SlotState::Held);
    Ok(holder.is_some_and(|holder| tokens.contains(&token(name, &holder.process))))
}

fn take(
    state: &StateDir,
    name: &Name,
    deadline: Deadline,
    on_wait: &mut dyn FnMut(&Obstacle),
) -> Attempt<Locked> {
    let file_name = format!("{name}{ENDING}");
    let path = state.path().join(&file_name);
    let context = || Error::io(format!("lock {}", path.display()));
    loop {
        let file = state.open_lock(&file_name)?;
        let file = match lock::try_lock(file, Mode::Exclusive).map_err(context())? {
            Ok(file) => file,
            Err(file) => {
                on_wait(&Obstacle::Slot(Box::new(look(state, name)?)));
                match lock::lock(file, Mode::Exclusive, deadline).map_err(context())? {
                    Some(file) => file,
                    None => return Ok(Err(Obstacle::Slot(Box::new(look(state, name)?)))),
                }
            }
        };
        // Somebody may have emptied the state folder while this was waiting.
        if !guard::leads_to(&path, &file).map_err(context())? {
            continue;
        }
        let Some(orphan) = orphan(&file) else {
            return Ok(Ok(file));
        };
        // The lock stays with this process, so there is no race for the slot afterwards.
        let status = SlotStatus {
            name: name.clone(),
            state: SlotState::Orphaned,
            holder: Some(orphan.clone()),
        };
        let obstacle = Obstacle::Slot(Box::new(status));
        on_wait(&obstacle);
        while orphan.job.as_ref().is_some_and(Process::is_alive) {
            let Some(pause) = deadline.left(ORPHAN_POLL) else {
                return Ok(Err(obstacle));
            };
            thread::sleep(pause);
        }
        return Ok(Ok(file));
    }
}

fn look(state: &StateDir, name: &Name) -> Result<SlotStatus> {
    let file_name = format!("{name}{ENDING}");
    let status = |state, holder| SlotStatus {
        name: name.clone(),
        state,
        holder,
    };
    let Some(file) = state.open_existing(&file_name)? else {
        return Ok(status(SlotState::Free, None));
    };
    // Reading comes first. Trying the lock is only for files that do not name a living holder,
    // because for that instant nobody else could take the slot.
    if let Some(holder) = read(&file)
        && holder.process.is_alive()
    {
        return Ok(status(SlotState::Held, Some(holder)));
    }
    let context = Error::io(format!(
        "look at {}",
        state.path().join(&file_name).display()
    ));
    Ok(match lock::try_lock(file, Mode::Shared).map_err(context)? {
        Ok(file) => match orphan(&file) {
            Some(holder) => status(SlotState::Orphaned, Some(holder)),
            None => status(SlotState::Free, None),
        },
        // Its holder is just writing its name, or it is not runslot.
        Err(file) => {
            let holder = read(&file).filter(|holder| holder.process.is_alive());
            status(SlotState::Held, holder)
        }
    })
}

/// The last holder, if it left without a word and its command still runs.
///
/// Whoever asks has the lock, so the holder is gone. It may still look alive: a process that is
/// killed loses its locks a moment before it ends.
fn orphan(file: &Locked) -> Option<Holder> {
    read(file).filter(|holder| holder.job.as_ref().is_some_and(Process::is_alive))
}

/// Half a text, or none at all, is as good as an unknown holder.
pub(crate) fn read(file: &File) -> Option<Holder> {
    serde_json::from_slice(&state::read_all(file).ok()?).ok()
}

pub(crate) fn write(file: &File, holder: &Holder) -> Result<()> {
    let text = serde_json::to_vec(holder).map_err(io::Error::from);
    // Emptying the file first would leave a moment in which it names nobody. Others would look at it
    // then, and it would stay like that if this process was killed.
    let written = text.and_then(|text| {
        file.write_all_at(&text, 0)?;
        file.set_len(text.len() as u64)
    });
    written.map_err(Error::io("write down who holds the slot"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::process::{Child, Command};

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

    fn try_take(
        state: &StateDir,
        request: &SlotRequest,
    ) -> std::result::Result<HeldSlots, Obstacle> {
        let deadline = Deadline::after(Duration::from_millis(50));
        take_slots(state, request, deadline, &mut |_| {}).unwrap()
    }

    fn ended() -> Process {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let process = Process::find(child.id()).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        process
    }

    /// Leaves behind what a runslot leaves that was killed with KILL.
    fn abandon(state: &StateDir, slot: &str, job: Process) {
        let mut held = try_take(state, &request(&[slot])).unwrap();
        held.holder.process = ended();
        held.record_job(job).unwrap();
        // Without the usual goodbye. The locks go when the files are closed.
        held.files.clear();
    }

    struct Job(Child);

    impl Drop for Job {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn one_at_a_time() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let held = try_take(&state, &request(&["b", "a", "b"])).unwrap();
        for slot in slots(&state).unwrap() {
            assert_eq!(slot.state, SlotState::Held);
            let holder = slot.holder.unwrap();
            assert_eq!(holder.process, Process::current().unwrap());
            assert_eq!((holder.command.as_str(), holder.job), ("cargo test", None));
        }
        let Err(Obstacle::Slot(slot)) = try_take(&state, &request(&["a", "c"])) else {
            panic!("a is taken");
        };
        assert_eq!(slot.name, name("a"));
        // Nothing is left of the attempt.
        drop(try_take(&state, &request(&["c"])).unwrap());
        drop(held);
        // The attempt that gave up still gets the lock of `a`, and lets go of it at once.
        let is_free = |s: &SlotStatus| s.state == SlotState::Free && s.holder.is_none();
        let deadline = Deadline::after(Duration::from_secs(20));
        while !slots(&state).unwrap().iter().all(is_free) {
            thread::sleep(deadline.left(Duration::from_millis(2)).unwrap());
        }
        assert_eq!(slots(&state).unwrap().len(), 3);
    }

    #[test]
    fn a_command_may_use_the_slots_it_runs_in() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let outer = try_take(&state, &request(&["a"])).unwrap();
        let mut inner = request(&["a", "b"]);
        inner.inherited = Some(outer.token().to_owned());
        let held = try_take(&state, &inner).unwrap();
        assert_eq!(held.files.len(), 1);
        assert!(held.token().starts_with(outer.token()));
        drop(held);
        // The inner one must not have let go of what it did not take.
        assert_eq!(slots(&state).unwrap()[0].state, SlotState::Held);
        // A token of the past opens nothing.
        drop(outer);
        let other = try_take(&state, &request(&["a"])).unwrap();
        inner.inherited = Some(format!("a=1@0,{}x", other.token()));
        assert!(try_take(&state, &inner).is_err());
    }

    #[test]
    fn a_command_without_its_runslot_keeps_the_slot() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let mut job = Job(Command::new("sleep").arg("30").spawn().unwrap());
        abandon(&state, "a", Process::find(job.0.id()).unwrap());
        assert_eq!(slots(&state).unwrap()[0].state, SlotState::Orphaned);
        assert!(try_take(&state, &request(&["a"])).is_err());
        assert!(crate::Cleanup::start(&state, None).unwrap().is_err());
        // The failed attempts have not wiped the record.
        assert_eq!(slots(&state).unwrap()[0].state, SlotState::Orphaned);

        let waiter = thread::spawn({
            let state = state.clone();
            move || {
                let deadline = Deadline::after(Duration::from_secs(20));
                take_slots(&state, &request(&["a"]), deadline, &mut |_| {}).unwrap()
            }
        });
        thread::sleep(Duration::from_millis(50));
        job.0.kill().unwrap();
        job.0.wait().unwrap();
        assert!(waiter.join().unwrap().is_ok());
    }

    #[test]
    fn a_holder_without_the_lock_is_as_good_as_dead() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        let job = Job(Command::new("sleep").arg("30").spawn().unwrap());
        let mut held = try_take(&state, &request(&["a"])).unwrap();
        held.record_job(Process::find(job.0.id()).unwrap()).unwrap();
        // Killed, and the kernel has closed its files, but it has not ended yet.
        held.files.clear();
        let Err(Obstacle::Slot(slot)) = try_take(&state, &request(&["a"])) else {
            panic!("the command still runs");
        };
        assert_eq!(slot.state, SlotState::Orphaned);
        drop(job);
        assert!(try_take(&state, &request(&["a"])).is_ok());
    }

    #[test]
    fn a_dead_holder_is_no_holder() {
        let scratch = Scratch::new();
        let state = StateDir::open(&scratch.path().join("state")).unwrap();
        abandon(&state, "a", ended());
        assert_eq!(slots(&state).unwrap()[0].state, SlotState::Free);
        std::fs::write(state.path().join("a.slot"), "{ half a rec").unwrap();
        assert_eq!(slots(&state).unwrap()[0].state, SlotState::Free);
        assert!(try_take(&state, &request(&["a"])).is_ok());
    }
}
