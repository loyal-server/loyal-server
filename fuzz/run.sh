#!/usr/bin/env bash
# Runs fuzz targets, each for SECONDS, from the seeds here and what earlier runs
# found. Without TARGET, runs all of them, one after another. SANITIZER is
# address unless it says otherwise, such as none.
#
#   fuzz/run.sh SECONDS [TARGET...]
set -euo pipefail
cd "$(dirname "$0")"
seconds=${1:?SECONDS}
shift
targets=${*:-$(cargo fuzz list)}
# macOS links one dependency, a library of its own, only with this.
[ "$(uname -s)" != Darwin ] || export RUSTFLAGS="${RUSTFLAGS:-} -Clink-arg=-undefined -Clink-arg=dynamic_lookup"
for target in $targets; do
    mkdir -p "corpus/$target" "seeds/$target"
    echo "== $target, $seconds seconds"
    cargo fuzz run -s "${SANITIZER:-address}" "$target" "corpus/$target" "seeds/$target" -- \
        -max_total_time="$seconds" -timeout=10
done
