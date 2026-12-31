# Working on runslot

A coordinator for builds, logs, leases and caches on one computer. Rust 2024, two crates: `crates/runslot-core` (library) and `crates/runslot-cli` (the `runslot` program). Read [ARCHITECTURE.md](ARCHITECTURE.md) before a change that spans modules.

## Commands

```sh
cargo test --workspace                                  # about 5 seconds
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
scripts/check-hygiene.sh                                # personal data, file length, unsafe, schema
benches/run.sh                                          # the numbers in the README, below a minute
```

All but the last must pass before a commit. macOS and Linux differ in almost everything that `sys` does, so run the tests on both. On a Mac with Docker:

```sh
docker run --rm -v "$PWD":/src:ro -e CARGO_TARGET_DIR=/tmp/target -w /src rust:1-alpine cargo test --workspace
```

## Rules

- The exit code of the command is sacred. Nothing in this program may panic, and no failure of its own may hide it.
- `runslot-core` never prints and never exits.
- `unsafe` only in `crates/runslot-core/src/sys/`, with a `// SAFETY:` comment.
- At most 500 lines per file.
- Never poll for what the kernel can report. Where it cannot, say so in a comment.
- Never identify a process by its number alone. Use `Process`.
- Never remove a file by its path in `gc`. Go through `sys::Dir`.
- A new key in `.runslot.toml` is a security decision. See the security floor in [SECURITY.md](SECURITY.md).
- Tests never touch the real state folder or the real `xcrun`. `Home` in `tests/common` takes care of the first, `fake_xcrun` of the second.

## Where things are

| To change | Look at |
| --- | --- |
| What a command waits for, and the words for it | `crates/runslot-core/src/obstacle.rs` |
| Folders that `gc` refuses | `crates/runslot-core/src/protect.rs` |
| Files that `wait` refuses | `crates/runslot-core/src/guard.rs` |
| What a repository may set | `check_floor` in `crates/runslot-cli/src/config.rs` |
| Text output | `crates/runslot-cli/src/text.rs` |
| JSON output | `crates/runslot-cli/src/json.rs`, `assets/v1.output.schema.json` and its copy in `schemas/` |
| Flags and help | `crates/runslot-cli/src/args.rs`, `assets/help.txt`, quoted in the README |
| The snippet for other projects | `crates/runslot-cli/assets/agent-guide.md`, quoted in the README |
