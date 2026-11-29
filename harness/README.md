# Harness

Byte-exact comparison of the Rust `minify` stub (later, the port) against terser **5.46.2**, the version `@lwc/sfdc-lwc-compiler` 15.0.11 pins (`harness/sfdc` runs that package).

Node runs only here and in `oracle/`. The Rust crate does not embed a JS engine.

```
node harness/extract-compress.mjs   # rebuild compress fixtures from the v5.46.2 tag
node harness/lwc/build-sample.mjs    # rebuild the LWC sample
node harness/fetch-bundles.mjs       # download pinned bundles
node harness/lwc-rollup/build.mjs    # rebuild the rollup minify corpus
node harness/oracle.mjs              # write harness/expected
cargo run -p harness -- board        # compare Rust minify to those bytes
node harness/sfdc/compare.mjs        # the port vs the terser inside @lwc/sfdc-lwc-compiler (harness/sfdc/README.md)
```

## Option sets

The objects below are what both the oracle and the board pass through. `compress`, `lwc`, and `bundles` use `roundtrip`, `mangle`, and `default`. `lwc-rollup` uses only `lwc-rollup`. `fixture` is only for `test/compress` cases.

| Set | terser options | Who |
| --- | --- | --- |
| `roundtrip` | `{ compress: false, mangle: false }` | `compress`, `lwc`, and `bundles` |
| `mangle` | `{ compress: false, mangle: true }` | `compress`, `lwc`, and `bundles` |
| `default` | `{}` (terser's own defaults: compress on, mangle on) | `compress`, `lwc`, and `bundles` |
| `fixture` | the compress test's own options, translated below | `test/compress` cases only |
| `lwc-rollup` | `{ compress: true, mangle: true, sourceMap: false, format: { wrap_func_args: false } }`, the object `@lwc/sfdc-lwc-compiler` 15.0.11 passes to terser's `minify` (`dist/compiler/plugins/minify.js`, `minifyWithTerser`): no `module`, no `toplevel` | `lwc-rollup` inputs only |

`mangle: true` is the same as `mangle: {}` inside terser (`defaults()` treats `true` as `{}`).

Comparison is the UTF-8 bytes of the output string. There is no whitespace normalization and no AST comparison. When terser throws, or when its parser aborts the process, the oracle stores a canonical error record and the board compares that text the same way:

```
name\nmessage\nline\ncol\n
```

`line` and `col` are empty when the exception has neither. Named sets run in a worker with a 192MB heap. Bundles use 4GB. The `lwc-rollup` set uses 1024MB. If a worker dies (a crash or the 180 s limit) the oracle stores an `Abort` record with a fixed message; terser 5.46.2 has none, and `corpus/skip-abort.txt` is empty. (Under 5.51.4 nine `test/compress/typescript` inputs made the default parser allocate until the worker died; 5.46.2 has no TypeScript support and no such tests.) Two runs of `node harness/oracle.mjs` produced identical files. A Rust error is canonicalized as `error\n<message>\n\n\n`, so the unimplemented stub does not match a terser `SyntaxError`.

## Compress fixtures

`node harness/extract-compress.mjs` clones terser at `b9290807ec0590629da03aa190641effbd98210d` (tag `v5.46.2`) into the gitignored directory `oracle/.cache/terser` and reads `test/compress/*.js`. Parsing and printing use `oracle/node_modules/terser`, which is the published 5.46.2 tarball. `main.js` and `lib/` in that tarball match the tag byte for byte, except that the tarball ships one file nothing imports (`lib/compress/import-export.js`).

The test files are not plain JSON. `test/compress.js` parses each file with terser's parser. A case is a top-level labeled block. Assignments become options; nested labels are the source and the expectation.

### Extraction

| Runner field | Corpus |
| --- | --- |
| Block `input` | Source text inside the braces, including comments. Not a reprint. |
| Template `input` / `bad_input` | The cooked template string (`segments[0].value`), which is what `parse()` receives. |
| `expect` | Printed with the case's output options, after the same directive fixup the runner applies. Stored for reference. |
| `expect_exact` | The string or joined array of strings, unchanged. |
| `expect_stdout` | String (runner appends `\n`), `true`, or `{kind:"error",name,message}`. Not part of the byte board. |
| `expect_error` | The object literal (`name`, `message`, `line`, `col`). |
| `prepend_code`, `node_version`, `no_mozilla_ast`, `reminify`, `only`, `module` | Stored. `module` is recorded but the runner never passes it into `parse` / `Compressor`; reparsed `import`/`export` still matches the suite because this terser build accepts them in scripts. |
| `output = ...` | One case (`template-string.js`) assigns `output`. The runner ignores it and uses `beautify` / `format` only. Stored as `ignored_output`. |

Counts from the current extract: **2617 / 2617** cases, **0 skipped**, 167 files, 57 `bad_input` cases, 2368 cases with `expect` or `expect_exact`. (The v5.51.4 suite had 2681 cases in 171 files; the 64 more are the typescript, import source/defer, big_int, yield and dynamic-import cases of the commits between the tags.) A previous local attempt stopped at 2678 because three cases put a function in the options. Those are extracted. The function source is in `exprs` and as `{ "__terser_type": "Function", "source" }` inside `fixture`:

- `compress/properties/mangle_nth_identifier`
- `compress/pure_funcs/func`
- `compress/rename/mangle_catch_nth_identifier`

`RegExp` options use `{ "__terser_type": "RegExp", "source", "flags" }`.

### Fixture pipeline

`fixture` does **not** call `minify()`. `test/compress.js` drives `Compressor` directly. `harness/lib/compress-runner.mjs` repeats that sequence:

1. `parse(input, test.parse)`.
2. `figure_out_scope(mangle)` (what `as_toplevel` does before compress).
3. If `mangle.properties.keep_quoted` and it is not `"strict"`, `reserve_quoted_keys` on the reserved list (created if missing).
4. If `rename` is set, `figure_out_scope` + `expand_names`. Public `minify()` in 5.46.2 has this behind `if (0 && options.rename)`, so it never runs there. The fixture set still runs it, because the suite does.
5. `new Compressor(options, { false_by_default, mangle_options })`.
   - `false_by_default` is true when `options.defaults` is omitted or false, and false when `defaults: true`.
   - `minify()`'s compressor does the opposite when `defaults` is omitted (every default pass stays on). The corpus `fixture.compress` object therefore writes `"defaults": false` when the test omitted it, so a later Rust port can honor the flag the way `Compressor` does.
6. `figure_out_scope`, then if `mangle` is set: normalize `mangle.cache.props` (only keys starting with `$`, with the `$` stripped), `compute_char_frequency`, `mangle_names`, `mangle_private_properties`, and `mangle_properties` when `mangle.properties` is set. Annotated props are discovered on the post-compress tree, which is `mangle_properties`'s default. `minify()` instead captures them before compress.
7. Print with `OutputStream(test.beautify || test.format || {})`.

`OutputStream` fills its own defaults when a key is missing: `beautify: false`, `comments: "some"`, `ecma: 5`, `semicolons: true`, `quote_style: 0`, `ascii_only: false`, `width: 80`, and the rest of the list in `lib/output.js`. `shorthand` turns on when `ecma > 5`.

The oracle evaluates `exprs` with `new Function("return(" + expr + ")")()`, the same way the runner evaluates assignments. That is what keeps `pure_funcs` and `nth_identifier` functions working. The Rust board passes the tagged `fixture` JSON into `Options::compress_test` (test/compress.js's sequence: `rename` runs `expand_names`, annotated properties are found after compress) and does not eval JavaScript: `board.rs` `KNOWN_FUNCTIONS` maps the exact source of each of the three functions to a `"port"` marker (`const:foo`, `index:zyxwvutsrq`, `first_arg_print_lacks:a`) that the Rust side implements. A function not in the table stays unmarked and is ignored.

### Reparse vs the handwritten expect

2362 of the 2368 cases with an expect produce that expect when the extracted string is parsed and run through the pipeline. The other six are `@__PURE__` comments whose attachment changes when the block body is parsed as a program instead of as a statement inside the test file. They are listed in `corpus/compress/reparse-mismatches.json`. They are still corpus cases. The oracle's `fixture` bytes are whatever the pipeline emits for the extracted string, not a copy of the handwritten `expect`.

### Reminify

The runner's `reminify()` (on unless the case sets `reminify = false`, which one case does) is not a byte oracle. After `expect_stdout` matches, it minifies the input with every object in `test/ufuzz.json` and checks that stdout still matches. It copies `keep_fnames` / `keep_classnames` / `keep_fargs` off the case first. The board does not score it. The nine sets are:

1. `{ compress: false, mangle: false, output: { beautify: true, braces: true }, rename: true }`
2. `{ compress: false }`
3. `{ mangle: false }`
4. `{}`
5. `{ toplevel: true }`
6. `{ compress: { passes: 1e6, unsafe: true }, toplevel: true }`
7. `{ compress: { arguments: true, keep_fargs: false, passes: 1e6, sequences: 1e6, unsafe: true, unsafe_Function: true, unsafe_math: true, unsafe_proto: true, unsafe_regexp: true } }`
8. `{ safari10: true }`
9. `{ compress: { reduce_funcs: false } }`

`expect_stdout` and `node_version` only gate that sandbox check (`semver` against the oracle's Node). They do not change the bytes `fixture` must match.

### Mocha

`corpus/compress/mocha-inventory.json` lists `test/mocha/*.js` (file, `describe` titles, `it(` count). Nothing in there is executed or scored yet.

## Other corpora

LWC: `corpus/lwc/README.md`.

sfdc: `harness/sfdc/README.md`. The port against the terser inside `@lwc/sfdc-lwc-compiler` 15.0.11 (5.46.2) on LWC components, with `corpus/sfdc-candidates` as the committed set. It is not part of the board. `corpus/default-args` holds the default-parameter inputs the candidates found, which `tools/default-args.sh` runs.

LWC rollup bundles are described in `corpus/lwc-rollup/README.md`. `node harness/lwc-rollup/build.mjs` rebuilds that corpus (its inputs are the strings `@rollup/plugin-terser` gets, which come from rollup with `module: true`; the board does not minify them with that option). The board scores the `lwc-rollup` set on unique input sha256 values. The manifest keeps every chunk. `node harness/oracle.mjs` rewrites all of `expected/`; to refresh only the rollup records after a change to the set, delete `expected/lwc-rollup` and run it with `ORACLE_RESUME=1`, which skips every record that already exists. The same 779 chunks are checked by `tools/rollup-check.py` with the release `try`.

Bundles (`node harness/fetch-bundles.mjs`, sources gitignored):

| id | package | file |
| --- | --- | --- |
| `bundles/react-dom-production` | `react-dom@18.3.1` | `umd/react-dom.production.min.js` |
| `bundles/lodash` | `lodash@4.17.21` | `lodash.js` |
| `bundles/three` | `three@0.160.1` | `build/three.js` |

sha256 pins are in `corpus/bundles/manifest.json`. The board scores `roundtrip`, `mangle`, and `default` for LWC and these bundles.

## Running the board

```
cargo build --profile fast -p harness
./target/fast/harness board --set roundtrip
./target/fast/harness board --set roundtrip --failed
./target/fast/harness board --case compress/arguments/issue_687
./target/fast/harness board --save-baseline
./target/fast/harness board --compare
```

`--corpus`, `--set`, and `--filter` narrow the run. `--save-baseline` replaces only the (corpus, set) groups the run scored in `harness/.board-cache/baseline.tsv` and keeps the rest, with a `git <corpus> <set> <sha>` line per group, so `--set default --save-baseline` and `--set fixture --save-baseline` keep one baseline each; `--compare` reads the entries of the groups it runs. `--failed` reruns ids written to gitignored `harness/.board-cache/failed.tsv` by the previous invocation. Each case is timed out independently (`--timeout-ms`, default 30s) and a panic in one case does not abort the process. Failures are bucketed by the token at the first differing byte. The dev and `fast` profiles keep dependency code optimized and emit line tables only, and linking uses the toolchain's lld when it is present.

## Board id

`cargo run -p harness -- board` prints one board. The id is `<git short sha>-<corpus manifest hash>` (12 hex chars each). The hash covers every committed corpus file plus the pinned bundle bytes, path-sorted. A dirty worktree appends `-dirty`.

Failures print the first differing byte and a short escaped window. Each corpus/option-set group prints at most 8 failures and the hidden count.
