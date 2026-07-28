#!/usr/bin/env bash
# Loop until Chrome Performance CDP path is green.
#
# Steps each attempt:
#   1. cargo test chrome_perf_compat
#   2. cargo test --lib (full features)
#   3. ensure demo on :PORT
#   4. chrome_perf_probe (ReportEvents + ReturnAsStream)
#   5. open Chrome DevTools frontend URL
#
# Usage:
#   ./peegui/scripts/chrome_compat_until_green.sh
#   MAX=20 PORT=9222 ./peegui/scripts/chrome_compat_until_green.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PORT="${PORT:-9222}"
MAX="${MAX:-15}"
FEATURES="server,plugin,layout"
HTTP="http://127.0.0.1:${PORT}"
EV="$ROOT/.chrome-compat-evidence"
mkdir -p "$EV"

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
export EGUI_CDP_HTTP="$HTTP"
export EGUI_CDP_PORT="$PORT"

cd "$ROOT"

run_step() {
  local name="$1"
  shift
  echo "=== $name ==="
  if "$@"; then
    echo "OK $name"
    return 0
  else
    echo "FAIL $name"
    return 1
  fi
}

ensure_demo() {
  if curl -sf "$HTTP/json/list" >/dev/null 2>&1; then
    echo "demo already up at $HTTP"
    return 0
  fi
  echo "=== starting eframe_demo on :$PORT ==="
  pkill -f 'target/debug/examples/eframe_demo' 2>/dev/null || true
  sleep 0.3
  cargo build -p peegui --example eframe_demo --features "$FEATURES"
  EGUI_CDP_PORT="$PORT" cargo run -p peegui --example eframe_demo --features "$FEATURES" \
    >"$EV/demo.log" 2>&1 &
  echo "demo_pid=$!"
  for _ in $(seq 1 50); do
    if curl -sf "$HTTP/json/list" >/dev/null 2>&1; then
      echo "demo ready"
      return 0
    fi
    sleep 0.2
  done
  echo "FAIL demo did not bind $HTTP"
  tail -30 "$EV/demo.log" || true
  return 1
}

attempt=0
while (( attempt < MAX )); do
  attempt=$((attempt + 1))
  stamp=$(date +%Y%m%d-%H%M%S)
  log="$EV/attempt-${attempt}-${stamp}.log"
  echo ""
  echo "======== chrome-compat attempt $attempt/$MAX ========"

  set +e
  {
    run_step "chrome_perf_compat" \
      cargo test -p peegui --features server --test chrome_perf_compat -- --nocapture \
      && run_step "lib tests" \
        cargo test -p peegui --features "$FEATURES" --lib -- --nocapture \
      && ensure_demo \
      && run_step "chrome_perf_probe" \
        cargo run -p peegui --example chrome_perf_probe --features server
  } >"$log" 2>&1
  rc=$?
  set -e
  cat "$log"

  if (( rc == 0 )); then
    DT="devtools://devtools/bundled/inspector.html?ws=127.0.0.1:${PORT}/devtools/page/egui-target"
    echo "=== open Chrome DevTools ==="
    echo "  $DT"
    if [[ -x "$CHROME" ]]; then
      open -a "Google Chrome" "$DT" 2>/dev/null || true
    fi
    echo "CHROME_COMPAT_GREEN attempt=$attempt"
    echo "green $stamp" | tee "$EV/green.txt"
    exit 0
  fi

  echo "attempt $attempt failed rc=$rc; log=$log"
  sleep 1
done

echo "CHROME_COMPAT_GAVE_UP after $MAX attempts"
exit 1
