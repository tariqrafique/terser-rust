#!/bin/bash
# tools/fz.sh [fuzz-errors args] : build the port's errcheck and run tools/fuzz-errors.mjs; the group summary goes to tools/.out/fz.txt
cd "$(dirname "$0")/.."
cargo build --profile fast -p terser --example errcheck 2>&1 | grep -E "^error" -A12
node tools/fuzz-errors.mjs "$@" > tools/.out/fz.txt 2>&1
head -3 tools/.out/fz.txt
grep -E "^[0-9]+ x " tools/.out/fz.txt | head -${FZ_LINES:-60}
