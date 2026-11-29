#!/bin/bash
# tools/default-args.sh [PATTERN] : terser (T) vs the port (R) on every harness/corpus/default-args input,
# with the sfdc compiler's options (no module flag). Informational: it lists the known default-parameter
# differences (harness/corpus/default-args/README.md) and always exits 0; it is in no gate.
# An input with a top-level console.log call is also run (source, T and R) to show what each output does.
# Uses target/fast/examples/try (target/release if there is no fast one).
cd "$(dirname "$0")/.."
O='{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}'
PAT="${1:-.}"
TRY=target/fast/examples/try
[ -x "$TRY" ] || TRY=target/release/examples/try
same=0; diff=0
for f in harness/corpus/default-args/*.js; do
  id="$(basename "$f" .js)"
  echo "$id" | grep -qE "$PAT" || continue
  T="$(node tools/terser.mjs "$O" < "$f")"
  R="$("$TRY" "$O" < "$f")"
  if [ "$T" = "$R" ]; then same=$((same+1)); echo "SAME $id"; else diff=$((diff+1)); echo "DIFF $id"; echo "  T: $T"; echo "  R: $R"; fi
  if grep -q '^console\.log(' "$f"; then
    echo "  source prints: $(node "$f" 2>&1 | head -1)"
    echo "  T prints:      $(printf '%s' "$T" | node 2>&1 | head -1)"
    echo "  R prints:      $(printf '%s' "$R" | node 2>&1 | head -1)"
  fi
done
echo "same $same, diff $diff"
