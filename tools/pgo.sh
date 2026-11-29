#!/bin/bash
# tools/pgo.sh : build `try` and `bench` with profile-guided optimisation into target/pgo/release/examples.
# 1. an instrumented release `try` (target/pgo-gen), 2. run on a training set: every 8th lwc-rollup input
# over 20 KB under the `tools/bench.sh` options (`module: true`, what `@rollup/plugin-terser` passes), without the four
# `tools/bench.sh` inputs, 3. merge the counts,
# 4. the release build again with them. `tools/bench.sh --pgo` then measures that build.
# Needs llvm-profdata of the toolchain's LLVM: `rustup component add llvm-tools`.
# The profile is tied to the code it was collected on: run this again after changing the port.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PROFDATA="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | awk '/^host:/ { print $2 }')/bin/llvm-profdata"
if [ ! -x "$PROFDATA" ]; then
  echo "missing $PROFDATA: rustup component add llvm-tools" >&2
  exit 1
fi
OUT="$ROOT/tools/.out/pgo"
rm -rf "$OUT"
mkdir -p "$OUT/raw"
O='{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}'
RUSTFLAGS="-Cprofile-generate=$OUT/raw" cargo build --release --target-dir target/pgo-gen -p terser --example try 2>&1 | grep -E "^error" -A8
I=harness/corpus/lwc-rollup/inputs
find $I -name '*.js' -size +20k | sort | awk 'NR % 8 == 0' \
  | grep -v -e 'card/iconSvgTemplatesDoctype-1yFPsbVS.js' -e 'viewSource/viewSource.js' -e 'primitiveInputCheckbox-zWumRL7K.js' -e 'inputAddress-CZo1fI93.js' > "$OUT/train.txt"
while read -r f; do
  # The instrumented run warns about value-profile counters on stderr; the counts are still written.
  target/pgo-gen/release/examples/try "$O" < "$f" > /dev/null 2>&1
done < "$OUT/train.txt"
"$PROFDATA" merge -o "$OUT/merged.profdata" "$OUT"/raw/*.profraw || exit 1
RUSTFLAGS="-Cprofile-use=$OUT/merged.profdata" cargo build --release --target-dir target/pgo -p terser --example try --example bench 2>&1 | grep -E "^error" -A8
echo "trained on $(wc -l < "$OUT/train.txt") inputs: target/pgo/release/examples/{try,bench}"
