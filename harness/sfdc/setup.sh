#!/bin/bash
# harness/sfdc/setup.sh [--force] : install @lwc/sfdc-lwc-compiler 15.0.11 (and the terser 5.46.2 it pins)
# into the gitignored harness/sfdc/.cache/pkg from package.json + package-lock.json, then replace
# node_modules/terser with the shim in shim/ (the real terser stays as node_modules/terser-orig).
# Nothing is downloaded outside npm. Run again with --force to rebuild from scratch.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
PKG="$HERE/.cache/pkg"
STAMP="$PKG/.setup-done"

want="$(cat "$HERE/package.json" "$HERE/package-lock.json" "$HERE/shim/index.js" "$HERE/shim/package.json" | sha256sum | cut -d' ' -f1)"
if [ "${1:-}" != "--force" ] && [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$want" ]; then
  echo "sfdc cache is up to date: $PKG"
  exit 0
fi

rm -rf "$PKG"
mkdir -p "$PKG"
cp "$HERE/package.json" "$HERE/package-lock.json" "$PKG/"
(cd "$PKG" && npm ci --no-audit --no-fund --loglevel=error)

# The package must resolve exactly one terser, and it must be 5.46.2.
TERSER="$PKG/node_modules/terser"
ver="$(node -p "require('$TERSER/package.json').version")"
if [ "$ver" != "5.46.2" ]; then
  echo "setup: node_modules/terser is $ver, expected 5.46.2" >&2
  exit 1
fi
others="$(find "$PKG/node_modules" -mindepth 2 -type d -name terser -not -path "$TERSER/*" -prune | head -5)"
if [ -n "$others" ]; then
  echo "setup: more than one terser is installed:" >&2
  echo "$others" >&2
  exit 1
fi

mv "$TERSER" "$PKG/node_modules/terser-orig"
mkdir "$TERSER"
cp "$HERE/shim/index.js" "$HERE/shim/package.json" "$TERSER/"

# The shim must load with each backend that needs no further setting.
(cd "$PKG" && TERSER_BACKEND=orig node -e "
  const t = require('terser');
  t.minify('function f(a){return a+1}', {compress: true, mangle: true}).then(r => {
    if (r.code !== 'function f(n){return n+1}') throw new Error('unexpected output ' + r.code);
  });
")

echo "$want" > "$STAMP"
echo "sfdc cache ready: $PKG (terser $ver as terser-orig, shim as terser)"
