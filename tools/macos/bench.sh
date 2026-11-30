#!/bin/bash
# Measurement harness v0: run a scene headless a few times, print one Markdown row per run.
# Usage: tools/macos/bench.sh <scene> <game folder> [--runs N] [--seconds S]
#          BENCH_PROFILES=<dir> holds <scene>/data.clean (copied fresh per run, passed as
#          BAREMETAL_DATA_DIR) and optionally <scene>/keys (its content is passed as BAREMETAL_KEYS).
#          Runs use run-native.sh --headless with its default switches. Defaults: 3 runs, 280 s.
#        tools/macos/bench.sh --rows <scene> <headless|windowed> <log> [<log> ...]   rows from existing logs
#        tools/macos/bench.sh --self-test
# Every number comes from run-summary.sh (--compare of a log with itself, and its frame-rate
# block), except draws recorded and peak memory, which only the log's "native draws so far" lines hold.
# shortcut: p10 fps is the 10th percentile of the frame-rate block's rows (at most about 40 per
#   run, each spanning many frames), not of every 64-frame window; use more rows when this matters.
# shortcut: peak memory is the largest footprint_mb (process footprint) on those lines, sampled
#   every 64 frames, not a continuous reading; n/a when the log has none.
# shortcut: "n/a" for seconds to world when the log has no world-frame line (needs BAREMETAL_CAPTURE_WORLD).
set -u
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd)

row() { # <scene> <mode> <log>: one table row; appends the median fps to $meds
  local cmp fps esc nopipe
  cmp=$("$here/run-summary.sh" --compare "$3" "$3") || return 1
  # The "before" column is the third field from the end; names may hold spaces.
  get() { printf '%s\n' "$cmp" | awk -v k="$1" 'substr($0, 1, length(k) + 1) == k " " { print $(NF - 2); exit }'; }
  fps=$("$here/run-summary.sh" "$3" | awk '/^  frame .* fps$/ { print $(NF - 1) }' | sort -n |
    awk '{ v[NR] = $1 } END { if (NR) print v[int(0.1 * (NR - 1)) + 1]; else print "n/a" }')
  esc=$(printf '\033')
  # recorded, no_pipeline and footprint_mb from the "native draws so far" lines (peak = largest).
  nopipe=$(sed "s/${esc}\\[[0-9;]*m//g" "$3" | awk '/native draws so far/ {
      if (match($0, / recorded=[0-9]+/)) rec = substr($0, RSTART + 10, RLENGTH - 10)
      if (match($0, / no_pipeline=[0-9]+/)) np = substr($0, RSTART + 13, RLENGTH - 13)
      if (match($0, / footprint_mb=[0-9]+/)) { m = substr($0, RSTART + 14, RLENGTH - 14) + 0; if (m > peak) peak = m }
    } END { printf "%s %s %s", rec + 0, np + 0, peak ? peak " MB" : "n/a" }')
  set -- "$1" "$2" "$3" $nopipe # $4 recorded, $5 no_pipeline, $6.. peak memory
  local med world refused gpu ended pct
  med=$(get "fps median"); world=$(get "first world frame (s)"); refused=$(get "refused (unique reason+shader)")
  gpu=$(printf '%s\n' "$cmp" | awk '/^GPU errors: / { n += $(NF - 2) } END { print n + 0 }')
  ended=$(printf '%s\n' "$cmp" | awk '/^ended / { sub(/^ended +/, ""); sub(/ +(same|changed)$/, ""); L = length($0); for (k = 1; 2 * k < L; k++) if (substr($0, 1, k) == substr($0, L - k + 1) && substr($0, k + 1, L - 2 * k) ~ /^ +$/) { print substr($0, 1, k); exit } }')
  pct=$(awk -v a="$5" -v b="$4" 'BEGIN { printf "%.1f", b ? 100 * a / b : 0 }')
  printf '| %s | %s | %s | %s | %s | %s | %s | %s (%s%%) | %s | %s | %s %s |\n' "$(get commit)" "$1" "$2" "${med:--}" "$fps" \
    "${world:--}" "${refused:--}" "$5" "$pct" "$gpu" "${ended:--}" "$6" "${7:-}" | sed 's/ n\/a  *|$/ n\/a |/; s/-  *|/- |/'
  meds="$meds ${med:--}"
}

table() { # <scene> <mode> <log>...: header, a row per log, then the spread of the medians
  local scene=$1 mode=$2 log
  shift 2
  meds=""
  echo '| commit | scene | mode | median fps | p10 fps | seconds to world | refused programs | draws without a pipeline | GPU errors | ended | peak memory |'
  echo '|---|---|---|---|---|---|---|---|---|---|---|'
  for log in "$@"; do row "$scene" "$mode" "$log" || return 1; done
  # shellcheck disable=SC2086
  printf '\nspread: median fps %s\n' "$(printf '%s\n' $meds | awk '$1 != "-" { if (!n++ || $1 < lo) lo = $1; if (!m++ || $1 > hi) hi = $1 } END { if (n) print lo "-" hi; else print "n/a" }')"
}

self_test() {
  local f out
  f=$(mktemp) || exit 1
  {
    echo "# fake header"; echo "# commit abc1234"
    # 9 frame points 64 frames apart: seven 2 s windows (32 fps) and one 4 s window (16 fps).
    i=0
    for t in 0 2 4 6 8 10 12 14 18; do
      i=$((i + 1))
      printf '2026-01-01T00:00:%02d.000000Z  INFO baremetal_gpu::native::glue: frame presented frame=%d\n' "$t" $((i * 64))
      [ "$t" = 4 ] && echo '2026-01-01T00:00:04.500000Z  INFO baremetal_gpu::capture: the world'"'"'s first frame (x) frame=192 draws=2048'
    done
    echo '2026-01-01T00:00:18.100000Z  INFO baremetal_gpu::native::glue: native draws so far frame=576 recorded=1000 encoded=990 no_pipeline=10 footprint_mb=300'
    echo '2026-01-01T00:00:18.200000Z  INFO baremetal_gpu::native::glue: native draws so far frame=640 recorded=2000 encoded=1990 no_pipeline=20 footprint_mb=321'
    echo '2026-01-01T00:00:18.300000Z  WARN baremetal_gpu::native::shaders: title shader refused; its work is dropped shader="v1" reason=nope'
    echo "# stopped by --seconds"; echo "# exit code 143"
  } > "$f"
  out=$(table house headless "$f")
  rm -f "$f"
  echo "$out" | grep -qF '| abc1234 | house | headless | 32.0 | 16.0 | 4.5 | 1 | 20 (1.0%) | 0 | time limit | 321 MB |' || { echo "$out"; echo "self-test FAIL: row"; exit 1; }
  echo "$out" | grep -qF 'spread: median fps 32.0-32.0' || { echo "$out"; echo "self-test FAIL: spread"; exit 1; }
  echo "self-test ok"
}

case "${1:-}" in
  --self-test) self_test; exit ;;
  --rows)
    [ $# -ge 4 ] || { echo "usage: $0 --rows <scene> <headless|windowed> <log> [<log> ...]" >&2; exit 2; }
    shift; table "$@"; exit ;;
  -h|--help|"") sed -n 2,7p "$0"; exit 0 ;;
esac

scene=$1; game=${2:-}; shift 2 2>/dev/null
runs=3; secs=280
while [ $# -gt 0 ]; do
  case "$1" in
    --runs) runs=${2:?}; shift 2 ;;
    --seconds) secs=${2:?}; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[ -d "$game" ] || { echo "usage: $0 <scene> <game folder> [--runs N] [--seconds S]" >&2; exit 2; }
[ -d "${BENCH_PROFILES:-}/$scene/data.clean" ] || { echo "BENCH_PROFILES=<dir> must hold $scene/data.clean" >&2; exit 2; }
logs=()
for i in $(seq 1 "$runs"); do
  tmp=$(mktemp -d) || exit 1
  cp -R "$BENCH_PROFILES/$scene/data.clean/." "$tmp/"
  keys=""; [ -f "$BENCH_PROFILES/$scene/keys" ] && keys=$(tr -d '[:space:]' < "$BENCH_PROFILES/$scene/keys")
  out=$(BAREMETAL_DATA_DIR="$tmp" ${keys:+BAREMETAL_KEYS="$keys"} "$here/run-native.sh" --headless --seconds "$secs" "$game")
  rm -rf "$tmp"
  log=$(printf '%s\n' "$out" | sed -n 's/^Log: //p' | tail -1)
  [ -f "$here/../../$log" ] || { echo "run $i left no log" >&2; exit 1; }
  logs+=("$here/../../$log")
done
table "$scene" headless "${logs[@]}"
