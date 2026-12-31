# Architecture

`runslot` answers three questions of an agent: "may I start?", "is it done?" and "who has it?".

```
runslot run ─▶ config ─▶ slots ─▶ shared lock against gc ─▶ memory and load ─▶ process group ─▶ exit code
                          │                                                         │
                          ▼                                                         ▼
                  state folder: build.slot  ◀──── who holds it, which process does the work
                                emulator.pool, emulator.pool-lock
                                cleanup.lock
```

There is no daemon. Everything that has to be known is in the locks of the kernel and in a few small files.

## Crates

| Crate | Job | Rules |
| --- | --- | --- |
| `runslot-core` | Locks, leases, waiting, cleaning, running | Never prints, never exits, never panics |
| `runslot` (`crates/runslot-cli`) | Arguments, configuration files, text, JSON, exit codes | No `unsafe`, no knowledge of the system |

### `runslot-core`

| Module | Job |
| --- | --- |
| `state` | The private folder: checks it, opens files in it, replaces them in one step |
| `lock` | `flock` with a time limit |
| `slot` | Slots: one command at a time. Finds commands that have lost their `runslot` |
| `cleanup` | The lock that builds share and that `gc` needs for itself |
| `lease` | Pools with a number of seats, each leased to a process |
| `sim` | iOS simulators on top of a pool. macOS only |
| `health` | Memory, load, and waiting for enough of it |
| `exec` | Runs a command in its own process group, with a time limit |
| `wait`, `search` | Watches a file, and finds texts in what is new |
| `gc`, `tree`, `protect` | What goes, how it is removed, and which folders are off limits |
| `guard` | Which files may be opened at all |
| `process` | A process, told from a later one with the same number |
| `obstacle` | What something is waiting for, with the words for people |
| `sys` | The only `unsafe` code, with one file for macOS and one for Linux |

## Decisions

**The kernel holds the slot.** A lock file that says "taken" stays behind after a crash, and then somebody has to decide whether it is stale. A `flock` cannot be stale. The text in the file is there to tell people who the holder is, and for the one case below.

**A command can outlive its `runslot`.** With KILL, `runslot` has no chance to end its command. The lock is free then, but the build still runs. So the file also names the process that does the work. Whoever gets the lock next looks for it, keeps the lock, and waits for its end. That `runslot` may still look alive then, because the kernel lets go of its locks a moment before it ends. So having the lock is the proof that it is gone, not the list of processes.

**A command is written down before it runs.** Otherwise a fast command could look for its own `runslot` in the file before that is in there, and a `runslot` that is killed right after the start would leave a command that nobody knows of. So the new process says who it is, and turns into the command once it hears that this is in the file. If `runslot` ends before that, so does the new process.

**A thread waits for the lock.** `flock` has no time limit, and trying again and again would be slow and unfair. So a thread sleeps in the kernel, which wakes it up in order and without delay, and the main thread watches the clock.

**Unlocking is explicit.** Closing a file would do, if it were not for processes that are being started at the same moment. Until such a process runs its program, it has a copy of every open file.

**Memory comes after the slot.** The other way round, five waiting builds would all see enough memory at the same moment, and start one after the other whether or not it is still there.

**A lease names its owner.** The shell of an agent often lives for one command only, so a lease cannot simply end with whoever asked for it. It names a process and when that has started. Nobody has to watch it: a lease counts for as long as somebody who looks finds the owner alive.

**`gc` and builds share one lock.** Taking every slot would leave out slots that nobody has used yet. Instead, whoever holds a slot shares `cleanup.lock`, and `gc` wants it for itself. It does not wait, because a cleanup can always come later.

**`gc` walks with descriptors, not with paths.** A path can lead somewhere else each time that it is looked up. A folder that is open stays the same folder. Everything below it is opened, checked and removed relative to that.

**When something was used.** The later one of reading and writing. For a folder only writing, because `gc` itself has to read it. File systems without access times fall back to the time of writing.

**Simulators are written down before they boot.** If `runslot` is killed in between, the record is still there, and the next `sim lease` or `sim prune` finds the simulator.

**Waiting for a file watches the folder too.** The file may not exist yet, or be replaced by a new one. After a rotation, the old file counts until there is a new one, because the program that writes it may not have noticed. Once per second, it looks without being woken up, for file systems that report nothing.

**Searching goes on where it stopped.** Several texts are searched for at the same time, byte by byte, with the state kept between two looks. So a text that arrives in two pieces is found, and nothing is read twice. If a file gets shorter, or its last bytes are not what they were, it is a new file.

**Exit code 75.** `EX_TEMPFAIL` in `sysexits.h`: try again later. An agent can tell "the tests have failed" from "the tests have not run".
