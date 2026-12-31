# Changelog

All notable changes. Versions follow [Semantic Versioning](https://semver.org).

## 0.1.0 - 2026-12-31

First release.

### Added

- `runslot run -- <cmd>` waits for a slot and for enough memory, then runs the command. Slots are locks of the kernel, so a crash never leaves one behind, and a command that has lost its `runslot` still keeps its slot.
- `--timeout` and `--kill-after` end the whole process group. The exit code is 124, as with GNU `timeout`. If the slot or the memory does not come within `--wait`, nothing runs and the exit code is 75.
- `runslot status` shows memory, load, slots and leases with their holders.
- `runslot wait` returns when a text appears in a file. It is woken up by the kernel, follows files that are created, emptied or replaced, and refuses links, pipes and places for secrets.
- `runslot lease` hands out the numbered seats of a pool. A lease ends with its owner, told from a later process with the same number by its start time, or after `--ttl`.
- `runslot sim` leases booted iOS simulators on macOS, limits how many there are, and shuts down those that a crash has left behind.
- `runslot gc` removes what caches did not use for longest. It never runs during a build, never follows links, and refuses folders that are not caches.
- `--json` for every command, with a versioned schema that `runslot --schema` prints.
- `runslot init` and `runslot agent-guide` print the rules for coding agents.
- Settings in `~/.config/runslot/config.toml` and `.runslot.toml`, with a security floor: a repository can suggest a slot and tighten limits, and nothing else.
