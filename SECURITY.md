# Security

## Reporting a vulnerability

Use [private vulnerability reporting](https://github.com/solokern/runslot/security/advisories/new). Please do not open a public issue. The latest release gets fixes.

## What runslot protects

Coding agents run commands in repositories that nobody has read yet, and `runslot` starts programs, reads logs and deletes files for them. So:

| Rule | How |
| --- | --- |
| No shell | `argv` goes to `exec` untouched. `runslot` never builds a command line. |
| Private state | The folder is `0700` and its files are `0600`. A folder that belongs to somebody else, is a link, leads into a place for secrets, has `..` in its path, or that others can enter is refused, before anything is created. The default folder is made private if it is not. |
| No planted files | Locks and records are opened with `O_NOFOLLOW` and `O_NONBLOCK`, and must be regular files with one name that belong to you. Records are replaced in one step. |
| Names are harmless | Slots and pools are file names, so they take lower-case letters, digits, `.`, `_` and `-`, and cannot start with a dot. |
| Nothing secret in the records | Everybody who runs `runslot status` sees the program and its first plain word, never further arguments or variables. `runslot config --show` prints the names of variables, not their values. |
| Nothing acts on your terminal | In everything that `runslot` prints, as text and as JSON, control characters, marks for the direction of text and invisible characters become `?`. In JSON they are not escaped, because whoever decodes and prints a string would have them back. |

All of this protects you from other users, from repositories and from accidents. A program that runs as you can do whatever you can, and that includes editing these files.

### The security floor

A `.runslot.toml` arrives with `git clone`, so it is not trusted.

| Key | What a repository can do |
| --- | --- |
| `slot` | Suggest one, unless you have named one of your own |
| `wait`, `timeout`, `max_load` | Lower them |
| `min_free_mem` | Raise it |
| Everything else: `state_dir`, `kill_after`, `[env]`, `[pools]`, `[sim]`, `[gc]`, also if they are empty, and any unknown key | Nothing. `runslot` stops with exit code 3 before it does anything |

The file must be a regular file of at most 64 KiB, opened without following a link. If it is broken, `runslot` stops too. It is looked for from the current folder up to the root of the repository. Outside of a repository, only the current folder counts.

A repository that names a slot of its own does not get around `runslot gc`: by default, every slot keeps it away.

### `runslot wait`

- Only regular files are read. Links, pipes, devices and folders are refused, also if they appear while waiting.
- Well-known places for secrets are refused, whatever the letter case: `.env`, `.ssh`, `.aws`, `.netrc`, private keys, keychains, and the folders in which agents keep their sign-in and sessions. Checkouts in `.claude/worktrees` and the like are fine, unless the path has `..` in it.
- The path is resolved before it is checked, so a folder with a harmless name cannot lead into one of these.
- It prints the text that you were looking for, and never anything else of the file.
- Memory does not grow with the file. At most 16 texts of up to 4 KiB each are searched for.

This list keeps agents from accidents. It is not a sandbox: `cat` still works.

### `runslot gc`

It deletes files, so it needs a folder that somebody has named, on the command line or in your own configuration, and at least one limit. These are refused with exit code 3, and then nothing is removed from any of the others either:

- `/` and everything right below it, system folders, `/usr`, `/etc`, `/System`, `/Library` and the like
- Home folders, whatever contains one, and personal folders in them, such as `Documents`, `Desktop`, `.config` and `Library`. Of `Library`, only what is in `Caches`, `Developer` and `Logs` can be cleaned
- Git checkouts, `.git`, and places for secrets
- The folder with the state of `runslot`, and whatever contains it
- Folders of other users
- Paths with `..` or a symbolic link anywhere in them. The message does not say where the link leads
- The same folder twice, or one in another, also under a different name

Inside of a cache:

- Every folder is opened from the one above it, with `openat` and `O_NOFOLLOW`. No path is looked up twice, so swapping a folder for a link in the meantime leads nowhere else. A link is removed like a file, and what it leads to stays.
- Checkouts, secrets, devices, sockets and other file systems are left alone and counted as `skipped`. So are files that only their folder gives away, such as `gh/hosts.yml`.
- Right before a file goes, it is looked at again. If it was used or replaced since it was listed, it stays.
- A lock keeps slots from being taken while files are removed, and a slot in use keeps the cleanup from starting. `--dry-run` needs no lock because it changes nothing, and it does not create the folder with the state either.

### `runslot run`

- The command has a process group of its own. After a timeout or a signal, the group gets TERM and, after a grace period, KILL. KILL is repeated for a second, because a process that is just being forked can miss it.
- The first process is not collected before the rest is gone. Until then its number cannot belong to somebody else, so no signal can hit a stranger.
- Leases and records name a process by its number and its start time. A later process with the same number does not count.
- `RUNSLOT_HELD` tells a `runslot` in the command which slots it is in. It is only believed if the process that it names holds the slot at that moment.

### `runslot sim`

It calls `xcrun simctl` from your `PATH`, without a shell, and ends it if it does not answer within a minute. It shuts down only what `runslot` has booted, unless you say `prune --all`. It never erases or deletes a simulator.

## What it does not protect from

- **Commands that do not use it.** The slots are an agreement. A build that is started without `runslot` waits for nobody.
- **Programs that leave the process group.** A program that starts a session of its own survives a timeout.
- **Changing memory.** The check happens before the start. A command that needs more later still gets it, and may push others into swapping.

## Unsafe code

Only `crates/runslot-core/src/sys` has any: `kill`, `waitid`, `sigaction`, `kqueue`, `inotify`, `openat` and its relatives, and asking the kernel about memory and processes. Every use has a comment that says why it is sound. All other modules forbid it.

## Releases

Every release has SHA-256 checksums and a signed SLSA build provenance:

```sh
gh attestation verify runslot-aarch64-apple-darwin.tar.xz --repo solokern/runslot
```

`cargo deny` checks licenses, advisories and sources on every change. The library needs `libc`, `serde` and `serde_json`, the program also `toml`.
