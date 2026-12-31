# runslot: one heavy build at a time, however many agents share the computer

**Put `runslot run --` in front of every build and test. Commands take turns, start only when there is enough memory, and never leave a slot behind.**

[![CI](https://github.com/solokern/runslot/actions/workflows/ci.yml/badge.svg)](https://github.com/solokern/runslot/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/runslot.svg)](https://crates.io/crates/runslot)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](rust-toolchain.toml)

Five coding agents in five worktrees start five builds, and a laptop with 16 GB of memory begins to swap. Each build would take two minutes alone. Together they take twenty, or the system kills one of them. `runslot` is a small Rust program for macOS and Linux that makes them take turns. It has no daemon and no setup, and it works with Claude Code, Codex, Cursor, Aider and anything else that can run a command.

## What it does

| Problem | Command |
| --- | --- |
| Parallel builds fight for memory | `runslot run -- cargo test` waits for its turn and for free memory, then runs the command |
| Nobody knows who is blocking whom | `runslot status` shows memory, load, and who holds which slot, in milliseconds |
| Agents poll logs with `sleep 5` | `runslot wait --file build.log --contains 'BUILD DONE'` returns within milliseconds of the line |
| Two agents use the same emulator, port or test database | `runslot lease acquire emulator` hands out numbered seats |
| Crashed agents leave iOS simulators running | `runslot sim lease` boots at most one, and shuts down what was left behind |
| Build caches fill the disk | `runslot gc` removes what was not used for longest, and never during a build |

## Before and after

**Before:** the second agent starts its build into a full memory, or looks for a lock file that a crash has left behind.

**After:** it waits, and says for whom.

```
$ runslot run --wait 600 -- cargo test
runslot: waiting: slot build is held by pid 74803 (xcodebuild test) in ~/code/web for 2 min
```

When the first build ends, the kernel wakes up the second one. If that takes longer than `--wait`, the command does not run, and the exit code 75 says so:

```
runslot: cargo test did not run. Gave up after 600 s: slot build is held by pid 74803 (xcodebuild test) in ~/code/web for 12 min
```

`runslot status` shows everything at once:

```
memory  18.5% available, 1.2% free, of 16 GiB
load    13.98 15.08 12.76 on 10 cores
slots   build is held by pid 74803 (xcodebuild test) in ~/code/web for 2 min
lease   emulator-1-0596d9de is held by pid 74794 (claude) for 8 min
```

## Install

```sh
brew install solokern/tap/runslot
```

```sh
cargo install runslot --locked
```

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/solokern/runslot/releases/latest/download/runslot-installer.sh | sh
```

One program of less than 1 MB that needs nothing else, for macOS and Linux on arm64 and x86_64. The Linux build is static. Every release has SHA-256 checksums and a [build provenance](SECURITY.md#releases) that you can verify.

## Tell your agent

`runslot init` prints this for `AGENTS.md`. `runslot init --host claude`, `codex`, `cursor` and `skill` print it in the form that each of them needs, and say where it belongs. `runslot agent-guide` prints only the text.

````markdown
## Heavy commands

Other agents work on this computer too. `runslot` makes heavy commands take turns, so that they do not run out of memory together:

```sh
runslot run --timeout 900 -- cargo test
```

- Run every build, test suite and other heavy command through `runslot run`. It waits for its turn and for enough memory. Output and exit code are the command's own.
- Exit code 75 means that something else was in the way for too long and that the command did not run. The message says what it was. Try again later. Do not end the other process, and do not use `--no-slot` or another `--slot` to get around it.
- Exit code 124 means that the time limit was reached. The command and everything it started have been stopped.
- Everything after `--` is one program with its arguments. For pipes or `&&`, use `-- sh -c '...'`.
- Never poll a log with `sleep`. This returns as soon as one of the texts is written: `runslot wait --file build.log --contains 'BUILD SUCCEEDED' --contains 'BUILD FAILED' --timeout 900`
- For something that you need for longer than one command, such as an emulator or a test database, take a lease. `runslot lease acquire emulator --pid $PPID` prints an id, and `runslot lease release <id>` gives it back. With `--pid $PPID`, the lease ends with you and not with the shell.
- For an iOS simulator, `runslot sim lease --pid $PPID` boots one if necessary and prints its UDID. `runslot sim release <udid>` when you are done.
- `runslot status` shows who holds what, and how much memory is available.
````

## Benchmark

Measured by [`benches/run.sh`](benches/run.sh) on an Apple M4 with 16 GB of memory. [How it is measured](benches/README.md).

| Command | Fastest | Median | 95th percentile | Peak memory |
| --- | ---: | ---: | ---: | ---: |
| `true`, a program that does nothing | 1.3 ms | 1.6 ms | 3.3 ms | 1.1 MB |
| **`runslot status --json`** | 2.0 ms | 2.4 ms | 5.3 ms | 2.0 MB |
| **`runslot run --slot bench -- true`** | 3.0 ms | 3.5 ms | 7.4 ms | 1.9 MB |

| From the line in the log to the end of the wait | Fastest | Median | Slowest |
| --- | ---: | ---: | ---: |
| **`runslot wait --file build.log --contains 'BUILD DONE'`** | 0.3 ms | 0.5 ms | 17.0 ms |
| `until grep -q 'BUILD DONE' build.log; do sleep 5; done` | 11.8 ms | 2,391.3 ms | 4,778.5 ms |

- A log of 100 MB with the text at its end: 85 ms, 1.9 MB of memory
- Program, macOS: 952 KB, runslot 0.1.0, Darwin arm64

These are times of whole processes. On a computer that is busy with other builds, everything takes longer, `true` included: in another round, the medians were 2.8 ms for `true`, 4.1 ms for `runslot status` and 6.0 ms for `runslot run`.

On Linux, in a virtual machine on the same computer, the medians are 0.3 ms for `true`, 0.5 ms for `flock`, 0.5 ms for `runslot status` and 0.8 ms for `runslot run`, with 0.9 MB of memory. `runslot wait` takes 3.8 ms, most of which is the kernel [clearing away the `inotify` handle](benches/README.md).

## Usage

```
runslot - share one computer between many builds and agents

  runslot run [options] -- <cmd> [args...]       wait for a slot and for memory, then run it
  runslot status [--json]                        memory, load, who holds which slot or lease
  runslot wait --file <path> --contains <text>   until a text is in a log: --new, --timeout 600
  runslot lease acquire <pool> [lease options]   take a seat in a pool, prints the lease id
  runslot lease release <id>                     give it back. Also: status, prune [--dry-run]
  runslot sim lease [--device <name>]            a booted iOS simulator, prints its UDID (macOS)
  runslot sim release <udid> [--keep-booted]     also: status, prune [--all] [--dry-run]
  runslot gc [options]                           remove what caches did not use for longest
  runslot init [--host <name>]                   rules for claude, codex, cursor, or a skill
  runslot config --show                          settings in effect, and who set them
  runslot agent-guide, runslot --schema          the same rules as plain text; JSON Schema

Options of run
  --slot <name>          only one command at a time per slot, can be repeated (build)
  --no-slot              only wait for memory
  --wait <sec>           how long to wait for the slot and for memory (1800)
  --timeout <sec>        stop the command and all it started after this time (0: never)
  --kill-after <sec>     grace between TERM and KILL (5)
  --min-free-mem <pct>   memory that must be available (10)
  --max-load <n>         highest load average to start at (0: any)
  --env <NAME=value>     a variable for the command, can be repeated
Options of lease acquire and sim lease
  --max <n>              seats in the pool, or booted simulators (1)
  --pid <pid>            the lease ends with this process (the shell that calls runslot)
  --ttl <sec>            it also ends after this time;  --wait <sec>  for a free seat (0)
Options of gc
  --dir <path>           a cache, can be repeated;  --dry-run  only say what would go
  --max-gb <n>, --max-age-days <n>               what may stay
  --whole-entries        keep or remove each direct child as a whole
Everywhere: --json, --state-dir <dir>, -h, --help, -V, --version

Exit code: the command's own. 75 something was in the way for too long and nothing ran.
124 timeout. From runslot itself: 1 failed or not found, 2 usage, 3 refused by a safety rule.
```

### How does `runslot run` decide when to start?

1. It takes the slots, `build` unless you name others with `--slot`. A slot is a lock of the kernel, so it is free as soon as its holder is gone, whether that ended, crashed or was killed.
2. It waits until `--min-free-mem` percent of the memory are available, 10 by default, and the load average is not above `--max-load`, if you set that. "Available" is what programs can get without swapping: free and inactive pages on macOS, `MemAvailable` on Linux, and in a container what is left of its limit.
3. It runs the command in a process group of its own. Input, output and exit code are those of the command. Only a terminal is not passed on as its input, so a question that nobody will answer ends at once instead of hanging.

`--wait` limits steps 1 and 2 together. `--timeout` limits step 3: the whole group gets TERM, and KILL if any of it is still there after `--kill-after` seconds. `--no-slot` skips step 1.

A `runslot run` inside of a `runslot run` does not wait for the slots that it is already in, nor for the memory that the outer one uses. So a `Makefile` can use `runslot`, and `runslot run -- make` still works.

### How does `runslot wait` work?

It asks the kernel to be told about changes, with `kqueue` on macOS and `inotify` on Linux, and reads only what is new. The file may not exist yet, may be emptied and may be replaced by a new one. `--contains` can be repeated, and the text that comes first in the file ends the wait and is printed. Give it the text of a failure too:

```sh
runslot wait --file build.log --contains 'BUILD SUCCEEDED' --contains 'BUILD FAILED' --timeout 900
```

What is already in the file counts, unless you add `--new`. Without `--contains`, it waits until the file exists. The limit is 600 seconds, and `--timeout 0` means none.

### When do I need a lease instead of a slot?

A slot lasts for one command. A lease lasts for as long as a process of your choice:

```sh
id=$(runslot lease acquire emulator --max 2 --pid "$PPID" --wait 60)
# ... several commands ...
runslot lease release "$id"
```

The lease ends when that process ends, so a crash never blocks a seat. Process numbers are used again after a while, so `runslot` also compares when the process started. `--ttl` adds a time limit. With `--json`, you also get the number of the seat, which is good for choosing a port: `$((5432 + seat))`. `runslot lease status` lists all leases, and `runslot lease prune` forgets those that have ended, which nobody has to do.

### iOS simulators (macOS)

```sh
udid=$(runslot sim lease --device 'iPhone 17' --pid "$PPID")
xcodebuild test -destination "id=$udid" ...
runslot sim release "$udid"
```

`runslot sim lease` prefers a simulator that is booted and that nobody uses, and boots one otherwise. By default, one may be booted for every 16 GB of memory, at least one and at most four. `--max` or `max` in the configuration changes that. A simulator that you booted yourself is lent out but not shut down. `runslot sim prune` shuts down what crashed agents have left behind, and `runslot sim prune --all` every simulator without a lease. Both take `--dry-run`. `runslot sim status` shows what is booted and for whom.

### Cleaning caches

```sh
runslot gc --dir ~/Library/Developer/Xcode/DerivedData --whole-entries --max-gb 20 --max-age-days 14
```

Everything that was not used for `--max-age-days` goes, and then the least recently used until the rest fits into `--max-gb`. `--whole-entries` keeps or removes each direct child as a whole, for caches whose files need each other. `--dry-run` only counts.

While any slot is held, nothing is removed and the exit code is 75. A build that starts during a cleanup waits for its end. Links are never followed. System folders, home folders, personal folders, Git checkouts and places for secrets are [refused](SECURITY.md#runslot-gc) with exit code 3.

### One build cache for all worktrees

```toml
# ~/.config/runslot/config.toml
[env]
CARGO_TARGET_DIR = "/home/dev/.cache/shared-target"

[gc]
dirs = ["~/.cache/shared-target"]
max_gb = 30
```

`[env]` gives variables to every command that `runslot run` starts, unless they are set already. `--env NAME=value` does the same for one command. The slot makes sure that only one build writes to the shared folder at a time. This works for `CCACHE_DIR` and `GRADLE_USER_HOME` too, and for Xcode with a flag:

```sh
runslot run --timeout 1800 -- xcodebuild test -scheme App -derivedDataPath ~/Library/Caches/app-build
```

### Exit codes

The exit code of `runslot run` is that of the command. `runslot` adds a few of its own:

| Code | Meaning |
| --- | --- |
| `0` | Done, found, or acquired |
| `1` | Failed, or there is no such thing |
| `2` | Wrong usage of `runslot` |
| `3` | Refused by a safety rule or a configuration file |
| `75` | Something was in the way for too long: a slot, memory, load, a full pool. Nothing was started or changed, so try again later |
| `124` | The time limit of the command, or of `runslot wait`, was reached |
| `126` | The command exists but cannot be executed |
| `127` | The command was not found |
| 128+N | Signal N ended the command |

### JSON

Every command takes `--json` and prints one line. For `runslot run`, stdout belongs to the command, so the report is the last line of stderr. Characters that a terminal would act on or not show are replaced by `?` in every string. Formatted and shortened:

```json
{
  "schema_version": 1,
  "kind": "run",
  "ok": true,
  "command": "cargo test",
  "slots": ["build"],
  "waited_ms": 48211,
  "duration_ms": 93480,
  "exit_code": 0,
  "signal": null,
  "started": true,
  "timed_out": false
}
```

`runslot --schema` prints the [JSON Schema](schemas/v1.output.schema.json) that describes every field. Within version 1, fields can be added but never change.

## Configuration

None is needed. Later layers win: defaults, `~/.config/runslot/config.toml`, `.runslot.toml` in the repository, flags. `runslot config --show` prints the result and where each value comes from.

```toml
# ~/.config/runslot/config.toml
wait = 3600
timeout = 1800          # 0 or absent: none
kill_after = 10
min_free_mem = 20
max_load = 16
# state_dir = "~/somewhere/private"

[pools]                 # seats, 1 if not listed
emulator = 2

[sim]
max = 1
device = "iPhone 17"

[gc]
dirs = ["~/Library/Developer/Xcode/DerivedData"]
max_gb = 20
max_age_days = 14
guard_slots = ["build"] # absent: every slot keeps gc away
```

```toml
# .runslot.toml, committed to a repository
slot = "web"
timeout = 900
min_free_mem = 25
```

### The security floor

A repository's `.runslot.toml` comes from whoever wrote the repository. It can suggest a slot, and it can tighten `wait`, `timeout`, `min_free_mem` and `max_load`. A looser value than yours has no effect. Anything else in it, such as a folder to clean, a variable or a command, stops `runslot` with exit code 3 before anything has started. So does a file that is broken or a symbolic link. [SECURITY.md](SECURITY.md) has the details.

## Questions

### Why not `flock`, `pueue` or a `sleep` loop?

| | Waits for memory | Says who is in the way | After a crash | Also stops hanging commands | Needs |
| --- | --- | --- | --- | --- | --- |
| `flock build.lock cargo test` | No | No | The kernel frees the lock | No, only with `timeout` | util-linux, which macOS does not have |
| `pueue add -- cargo test` | No | Yes | The daemon goes on | No | A daemon |
| A lock file and `sleep 5` | No | If you write it down | Blocked until somebody removes the file | No | A script |
| `runslot run -- cargo test` | Yes | Yes | The kernel frees the lock | Yes, with everything they started | One program |

`pueue` is the better choice for a queue that you fill in the evening and look at in the morning.

### What happens if an agent or `runslot` itself is killed?

The kernel gives the slot back. If only `runslot` was killed, with KILL, and its command goes on, the next one still waits for that command, because `runslot` has written down which process it is.

### Does it need a daemon?

No. The state is a private folder with a few small files: `~/Library/Caches/runslot` on macOS, and `$XDG_RUNTIME_DIR/runslot`, `$XDG_CACHE_HOME/runslot` or `~/.cache/runslot` on Linux. `--state-dir` or `state_dir` changes that. Agents with different folders do not see each other.

### Does it work across containers or computers?

No. It coordinates the processes of one user on one computer. Containers can share a state folder, but a process in one of them does not see those in another, and would take their leases for ended.

### Can one build use several slots?

Yes, `--slot build --slot simulator`. They are always taken in the same order, so two commands cannot wait for each other.

### Can two builds run at the same time?

Give them different slots, for example with `slot = "web"` in the `.runslot.toml` of one repository. The memory check still holds for both.

### Can I use it as a library?

Yes, as [`runslot-core`](crates/runslot-core). It never prints and never exits.

## More

[Architecture](ARCHITECTURE.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [llms.txt](llms.txt)

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer.
