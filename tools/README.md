# Port tools

Run from anywhere; each script finds the repo root itself. Scratch output goes to `tools/.out/` (ignored).

| Tool | Use |
| --- | --- |
| `tools/board.sh [N]` | Build the fast harness and `try`, run the default board against the saved baseline. Save a new baseline after a verified improvement with `./target/fast/harness board --set default --save-baseline`. |
| `tools/cmp.sh '<js>' ['<opts>']` | terser (`T:`) vs the port (`R:`) on a snippet, using `target/fast/examples/try`. |
| `node tools/terser.mjs '<opts>' < in.js` | The terser 5.46.2 oracle on stdin. |
| `tools/rollup-diff.sh <in.js> [mangle]` | First difference under the lwc-rollup options (mangling off unless `mangle`). Uses the release `try`. |
| `python3 tools/rollup-check.py [MAXSIZE]` | Every lwc-rollup input (779 chunks, 319 MB) up to MAXSIZE bytes vs its expected output under the lwc-rollup options, failures by size; where terser threw, the port must throw the same error (none does now). `ROLLUP_TIMEOUT` is the per-input limit in seconds. Release `try`; the full set takes about 10 s on four cores. |
| `node tools/sweep-compress.mjs [--all] [--expects] [--dir D] [--opts JSON]` | Every input of terser's own `test/compress` cases, minified with one option set (the lwc-rollup options unless `--opts`) instead of each case's own, terser vs the port: how many outputs are identical and which are not. `--all` adds the 339 LWC modules, the three bundles and the 14 `default-args` inputs (2973 inputs); `--expects` adds each case's expected text as an input; `--dir D` adds the `.js` files under D. Uses the fast `try`. |
| `node tools/walk-order.mjs [out.json]` | terser's walk, transform and `walk()`-helper visit orders on snippets covering every node kind. `cargo test -p parser --test walk_order` compares them with the `ast` traversals; regenerate the committed copy with `node tools/walk-order.mjs parser/tests/walk_order.json`. |
| `node tools/size.mjs [out.json]` | terser's `size()` (lib/size.js) of every node of a snippet set. `cargo test -p compress --lib size` compares it with `compress/src/size.rs`; regenerate the committed copy with `node tools/size.mjs compress/tests/size.json`. `--files a.js ...` for other inputs (run the test with `SIZE_JSON=<that output>`), `--code '<js>'` for the size of each statement. |
| `node tools/terser-aware.mjs < in.js` and `target/release/examples/try_aware < in.js` | The compressor output of a mangled lwc-rollup build, printed with the original names (terser with the mangle phase skipped; the port's `compress` with mangle options, then `codegen::print`). terser's sizes count a mangleable symbol as one character, so this differs from the mangling-off output; an input whose two outputs match here differs only in the mangler. Build with `cargo build --release -p terser --example try_aware`. |
| `node tools/builtins.mjs > scope/src/builtins.txt` | terser `propmangle.js` `find_builtins` (domprops and the standard globals' own property names in the oracle's Node), the names `mangle.properties` keeps unless `builtins: true`. |
| `tools/repros.sh [PATTERN]` | Regression repros, most of them the lwc-rollup triage ones (`compress/TRIAGE.md`): terser 5.46.2 (the oracle) vs the port, fast `try`. The triage entries use the older rollup object with `module` and mangling off (`rm_` entries: on); the entries after them name their own options. |
| `tools/default-args.sh [PATTERN]` | The default-parameter inputs in `harness/corpus/default-args` (known port differences, `README.md` there): terser vs the port, and what each output prints. Informational: always exits 0, in no gate. |
| `node harness/sfdc/compare.mjs [--lbc \| --dir D]` | The port vs the terser inside `@lwc/sfdc-lwc-compiler` 15.0.11 on LWC components, byte and compile-status differences (`harness/sfdc/README.md`). |
| `node tools/reduce.mjs <file> '<opts>' DIFF DIFF` | Greedy removal of top-level statements while the outputs still differ. Removing a declaration makes its name an undeclared global, which can change the diff. |
| `tools/trace-diff.sh <in.js> ['<opts>'] [--opt] [--all] [-C N]` | First divergent compressor decision between terser and the port (see "Trace diff"). Options default to lwc-rollup with mangling off. Uses the newer of the release and fast `try`. |
| `tools/pgo.sh` | Build `try` and `bench` with profile-guided optimisation into `target/pgo/release/examples`: an instrumented build is run on every 8th lwc-rollup input over 20 KB (not the four bench inputs) and the release build repeated with those counts. About 17% fewer instructions and 9% less wall time than the plain release build at 2.5 MB. Needs `rustup component add llvm-tools`; run again after changing the port. `tools/bench.sh --pgo` measures that build. |
| `tools/bench.sh [--runs N] [--opts JSON] [--min] [--excl] [--pgo] [FILE...]` | Speed of the port vs terser, in-process, median of N runs (default 10) after a warm-up, lwc-rollup options by default; one row per file with both medians, the ratio and each side's phase medians. No files: the four `PERF.md` inputs (67 KB to 2.5 MB). See "Benchmark". |

Builds: `cargo build --profile fast -p terser --example try` (quick) and `cargo build --release -p terser --example try` (lwc-rollup inputs). Build the harness separately from `try`.

lwc-rollup options: `{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}`, exactly what `@lwc/sfdc-lwc-compiler` 15.0.11 passes to terser's `minify` (`dist/compiler/plugins/minify.js`), with no `module` and no `toplevel`. `rollup-check.py`, `rollup-diff.sh`, `trace-diff.sh`, `terser-aware.mjs`, `sweep-compress.mjs` and the board set `lwc-rollup` use it. `bench.sh`, `pgo.sh` and the triage entries of `repros.sh` keep the object with `"module":true` that `@rollup/plugin-terser` passes for an es bundle (speed numbers and the triage repros are comparable with the earlier ones).

## Trace diff

`tools/trace-diff.sh` runs an instrumented terser and the port with `TERSER_TRACE=<file>` set, each writing one JSON line per compressor decision (`tools/.out/trace-terser.jsonl`, `tools/.out/trace-port.jsonl`), and prints the first decision where they part, with context, the other side's attempts at the same candidate, and where the logs agree again.

- terser: `tools/trace/setup.sh` copies `oracle/node_modules/terser` to `tools/.cache/terser-trace` (ignored), links its dependencies and applies `tools/trace/patch.mjs`; `tools/trace/terser-trace.mjs` runs it. The oracle itself is never edited.
- port: `compress/src/trace.rs` (`trace!`, `reserve` / `fill`). The environment is read once; unset, each call site is one branch.
- Code is printed with `print_to_string()` / `codegen::print_fragment`; over 240 characters it is cut to head…tail plus ` #<bytes>:<fnv1a32>`, the same on both sides.

| Event | Where (terser / port) | Fields |
| --- | --- | --- |
| `pass` | `Compressor.compress` / `compress` | `n` |
| `collapse` | `tighten-body.js` `collapse`, per candidate / `tighten.rs` `collapse_statements` | `cand`, `ok` (`get_lhs` gave an lhs), `abort`, `replaced`, `value_def`, `why` |
| `drop_unused` | `AST_Scope.drop_unused` / `transform` | `t`, `code` (scope before), `out` (after, `=` when unchanged) |
| `inline` | `inline_into_symbolref` / `eval.rs` around `inline_ref` | `name`, `single` (`def.single_use`), `out` (replacement or null) |
| `inline_call` | `inline_into_call` / `call.rs` `optimize` | `how` (`const_return`, `identity`, `flatten`, `drop_empty`, `inline_annotation`), `call`, `out` |
| `opt` (`--opt`) | `Compressor.before` around `node.optimize` / `transform` around `after_descend` + optimize | `t`, `code`, `out`, only when the print changed |

Compared by default: pass starts, collapses that replaced something, inlines that produced a value, inlined calls, optimize results, and drop_unused as checkpoints (by the scope it leaves; a no-op run on one side only is skipped). `--all` adds rejected candidates and single-use reads that were not inlined; the port filters candidates before `get_lhs` (only symbol targets) and retries them after each collapse (repeats are not logged again), so expect noise there. An inlined lambda is logged before its `fixed.optimize()`, as the port tightens the copy later; a decision whose own work logs events is written before them on both sides.

## Benchmark

- port: `cargo build --release -p terser --example bench`, then `target/release/examples/bench [--runs N] [--opts JSON] [--json] FILE...`. `terser::minify` in-process; phases from `ast::prof` (`parse`, `compress` with `compress.scope`, `compress.reduce_vars`, `compress.transform`, `compress.drop_replaced`, `compress.drop_unused` summed over passes and `compress.scope_mangled` for `size.js`'s mangled names, `mangle`, `properties`, `print`). `ast::prof::time("name", || ...)` adds a phase anywhere; it costs one thread-local read when off.
- terser: `node tools/bench.mjs [--runs N] [--opts JSON] [--json] FILE...`, the oracle's `minify` with `timings: true` (`parse`, `rename`, `compress`, `scope`, `mangle`, `properties`, `format`).
- `TERSER_PROF=1` turns the port's phase timer on in any binary; `try` then prints the phases to stderr.
- `tools/bench.sh` runs both with `--json` (`tools/.out/bench-port.jsonl`, `bench-terser.jsonl`) and prints the table; an output size that differs between the two is flagged.
