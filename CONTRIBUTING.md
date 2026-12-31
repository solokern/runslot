# Contributing

The most useful bug reports say what `runslot status --json` printed, and what you expected. Remove private paths first.

## Before a pull request

```sh
scripts/check-hygiene.sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

CI runs the same on macOS and Linux, as a static build and with Rust 1.89.

## Rules

- No file above 500 lines.
- No `unsafe` outside of `crates/runslot-core/src/sys/`, and a `// SAFETY:` comment on each use there.
- No `unwrap`, `expect`, `panic!` or indexing outside of tests. A panic would leave a command running that nobody watches.
- A new dependency needs a reason that is longer than its code.
- Fix a bug together with a test that fails without the fix. If the bug is a race, repeat the test under load before you trust it.
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org).

[ARCHITECTURE.md](ARCHITECTURE.md) explains how the parts fit together.

## Changing the JSON

Edit `crates/runslot-cli/assets/v1.output.schema.json` and copy it to `schemas/`. New fields are fine. Anything else needs a new `schema_version`. A test compares every kind of output with the schema, and fails for fields that it does not describe.

## Releasing

1. Set the version in `Cargo.toml`, in `[workspace.package]` and for `runslot-core` in `[workspace.dependencies]`.
2. Draft the section with `git cliff --unreleased --tag vX.Y.Z --prepend CHANGELOG.md`, then edit it for readers.
3. Run `benches/run.sh` and update the tables in the README if the numbers moved.
4. Merge, then push the tag `vX.Y.Z`. [`dist`](https://axodotdev.github.io/cargo-dist) builds four targets, checksums, attestations, the installer and the Homebrew formula. That last step needs the secret `HOMEBREW_TAP_TOKEN`.
5. `cargo publish -p runslot-core`, then `cargo publish -p runslot`.

`.github/workflows/release.yml` is generated. Change `dist-workspace.toml` and run `dist generate`.

Contributions are licensed under MIT and Apache-2.0, like the rest.
