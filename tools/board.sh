#!/bin/bash
# tools/board.sh [N] : build the fast harness and `try`, run the default board against the saved baseline.
# Save a new baseline after a verified improvement: ./target/fast/harness board --set default --save-baseline
# BOARD_TIMEOUT_MS (default 900000) is the per-case limit; the harness default (30 s) times out bundles on a loaded machine.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
cargo build --profile fast -p harness 2>&1 | grep -E "^error" -A8
cargo build --profile fast -p terser --example try 2>&1 | grep -E "^error" -A8
./target/fast/harness board --set default --compare --timeout-ms "${BOARD_TIMEOUT_MS:-900000}" 2>&1 | grep -E "pass/total|newly|FAIL default" -A4 | grep -v "pass default" | head -"${1:-30}"
