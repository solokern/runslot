#!/usr/bin/env bash
# Measures runslot and prints Markdown. Takes about 40 seconds, needs no network.
# See benches/README.md.
#
#   benches/run.sh                  build a release binary and measure it
#   RUNSLOT=/path/to/runslot ...    measure this one instead
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

if [[ -z ${RUNSLOT-} ]]; then
  cargo build --release --locked --quiet
  RUNSLOT=$PWD/target/release/runslot
fi
out=$(mktemp -d "${TMPDIR:-/tmp}/runslot-bench.XXXXXX")
trap 'rm -rf "$out"' EXIT
# Your own configuration and other agents must not change the numbers.
unset XDG_RUNTIME_DIR XDG_CACHE_HOME XDG_CONFIG_HOME RUNSLOT_HELD
export HOME=$out
python3 benches/measure.py "$RUNSLOT" "$out"
