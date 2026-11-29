#!/bin/bash
# tools/bench.sh [--runs N] [--opts JSON] [--min] [--excl] [--pgo] [FILE...] : the port (release `bench` example) and the
# terser oracle (`tools/bench.mjs`) on each file, in-process, median of N runs after a warm-up;
# one row per file with both times, the ratio and the phase medians. No files: the PERF.md set.
# --pgo: the profile-guided build of `tools/pgo.sh` (run that first) instead of the plain release build.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
ARGS=()
PORT_ARGS=()
FILES=()
while [ $# -gt 0 ]; do
  case "$1" in
    --runs|-n|--opts) ARGS+=("$1" "$2"); shift 2 ;;
    --excl|--min) PORT_ARGS+=("$1"); shift ;;
    --pgo) PGO=1; shift ;;
    *) FILES+=("$1"); shift ;;
  esac
done
if [ ${#FILES[@]} -eq 0 ]; then
  I=harness/corpus/lwc-rollup/inputs
  FILES=(
    $I/lbc/lightning/card/iconSvgTemplatesDoctype-1yFPsbVS.js
    $I/lbc-recipes/c/viewSource/viewSource.js
    $I/lbc/lightning/primitiveInputCheckbox/primitiveInputCheckbox-zWumRL7K.js
    $I/lbc/lightning/inputAddress/inputAddress-CZo1fI93.js
  )
fi
BENCH=./target/release/examples/bench
if [ -n "$PGO" ]; then
  BENCH=./target/pgo/release/examples/bench
  [ -x $BENCH ] || { echo "no $BENCH: run tools/pgo.sh" >&2; exit 1; }
else
  cargo build --release -p terser --example bench 2>&1 | grep -E "^error" -A8
fi
OUT=tools/.out
mkdir -p $OUT
$BENCH --json "${PORT_ARGS[@]}" "${ARGS[@]}" "${FILES[@]}" > $OUT/bench-port.jsonl || exit 1
node tools/bench.mjs --json "${ARGS[@]}" "${FILES[@]}" > $OUT/bench-terser.jsonl || exit 1
python3 - $OUT/bench-port.jsonl $OUT/bench-terser.jsonl <<'EOF'
import json, sys, os
port = [json.loads(l) for l in open(sys.argv[1])]
ters = [json.loads(l) for l in open(sys.argv[2])]
print(f"{'bytes':>9} {'port ms':>9} {'terser ms':>9} {'ratio':>6}  file")
for p, t in zip(port, ters):
    same = "" if p["out"] == t["out"] else f"  (output {p['out']} vs {t['out']} B)"
    print(f"{p['bytes']:>9} {p['ms']:>9.1f} {t['ms']:>9.1f} {p['ms']/t['ms']:>6.2f}  {os.path.basename(p['file'])}{same}")
    print("          port:   " + " ".join(f"{k}={v:.1f}" for k, v in p["phases"].items()))
    print("          terser: " + " ".join(f"{k}={v:.1f}" for k, v in t["phases"].items()))
EOF
