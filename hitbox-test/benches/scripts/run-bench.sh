#!/usr/bin/env bash
# One timing run of a criterion bench, saved as a criterion baseline.
#
# Usage: run-bench.sh <label> <package> <bench> [--features <list>] [<filter>]
#   <label>    baseline name, for example r1; also names the log file
#   <package>  workspace member that owns the bench, for example hitbox-test
#   <bench>    bench target, for example backend_format
#   <filter>   criterion filter: time only the benchmarks whose name contains it
#
# Examples:
#   run-bench.sh r1 hitbox-test backend_format
#   run-bench.sh rkyv-r1 hitbox-test backend_format --features rkyv_format rkyv
#   run-bench.sh r1 hitbox-http predicate_performance
#
# The run is pinned to one core (BENCH_CORE, default 2). On Linux the script refuses to
# start on battery, without the `performance` governor or with a 1-minute load above 1.5;
# set BENCH_FORCE=1 to run anyway. Logs go to <target>/bench-runs/<bench>/<label>.log: the
# commit, toolchain, CPU and crate versions, then the bench output.
#
# Run it twice with different labels and compare the two baselines: rows whose two runs
# differ by more than a few percent were disturbed.
set -eu -o pipefail

USAGE='usage: run-bench.sh <label> <package> <bench> [--features <list>] [<filter>]'
LABEL=${1:?$USAGE}
PACKAGE=${2:?$USAGE}
BENCH=${3:?$USAGE}
shift 3
FEATURES=()
if [[ "${1:-}" == --features ]]; then
    FEATURES=(--features "${2:?$USAGE}")
    shift 2
fi
FILTER=()
[[ $# -gt 0 ]] && FILTER=("$1")

CORE=${BENCH_CORE:-2}
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
OUT=$TARGET/bench-runs/$BENCH
cd "$ROOT"
mkdir -p "$OUT"

cargo bench -p "$PACKAGE" "${FEATURES[@]}" --bench "$BENCH" --no-run

refuse() {
    echo "not a clean machine: $1" >&2
    [[ "${BENCH_FORCE:-}" == 1 ]] || exit 1
}
if [[ "$(uname -s)" == Linux ]]; then
    gov=/sys/devices/system/cpu/cpu$CORE/cpufreq/scaling_governor
    if compgen -G '/sys/class/power_supply/A*/online' >/dev/null; then
        grep -qx 1 /sys/class/power_supply/A*/online || refuse "on battery"
    fi
    if [[ -r $gov && "$(cat "$gov")" != performance ]]; then
        refuse "governor is $(cat "$gov")"
    fi
    # The build above raises the load: give it up to 15 minutes to settle
    for _ in $(seq 90); do
        awk '{ exit !($1 <= 1.5) }' /proc/loadavg && break
        sleep 10
    done
    awk '{ exit !($1 <= 1.5) }' /proc/loadavg || refuse "load $(cut -d' ' -f1 /proc/loadavg)"
fi

PIN=()
command -v taskset >/dev/null && PIN=(taskset -c "$CORE")

{
    echo "commit: $(git rev-parse HEAD)$(git diff --quiet || echo ' (modified)')"
    echo "rustc: $(rustc --version)"
    echo "cpu: $(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2- || uname -m)"
    # Cargo.lock isn't committed, so record the versions this run resolved
    echo "crates: $(awk '/^name = /{n=$3} /^version = /{gsub(/"/,"",n); gsub(/"/,"",$3);
        if (n ~ /^(postcard|rmp-serde|bincode|serde_json|ron|rkyv|serde|moka|redis|feoxdb|tokio|jaq-core)$/) printf "%s %s, ", n, $3}' \
        "$ROOT/Cargo.lock")"
    echo "bench: $PACKAGE/$BENCH ${FEATURES[*]} ${FILTER[*]}"
    echo "core: $CORE, started $(date -u +%FT%TZ)"
} | tee "$OUT/$LABEL.log"
"${PIN[@]}" cargo bench -p "$PACKAGE" "${FEATURES[@]}" --bench "$BENCH" -- \
    --save-baseline "$LABEL" "${FILTER[@]}" >>"$OUT/$LABEL.log" 2>&1
echo "done: $OUT/$LABEL.log"
