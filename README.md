# terser-rust

A pure Rust port of the [terser](https://github.com/terser/terser) JavaScript minifier. It targets terser 5.46.2 byte for byte (the version Salesforce's `@lwc/sfdc-lwc-compiler` 15.0.11 pins), and it runs 7 to 15 times faster. The port was first finished against 5.51.4 and is being retargeted; see Parity for where it stands. There is no Node, JS engine or terser binding on the minify path.

## Use

```rust
use terser::{minify, Options};

let opts = Options::new(serde_json::json!({"compress": true, "mangle": true, "module": true}));
let out = minify("export function add(a, b) { return a + b }", &opts)?;
println!("{}", out.code);
```

Options are terser's own (`compress`, `mangle`, `format`, `module`, `toplevel`, ...), given as the same JSON object terser's `minify` takes (a `serde_json::Value`). See `terser/src/lib.rs` for the exact API.

Notes for a host application:

- **Threads.** One `minify` call is single-threaded. Separate calls can run on separate threads at the same time: all mutable state is per call or thread-local, and `Options` can be shared between threads.
- **Allocator.** The default feature `mimalloc` installs mimalloc as the program's global allocator, which the port's many small allocations depend on for speed. If the host sets its own global allocator, depend on the crate with `default-features = false`.
- **Build profile.** The numbers below use `lto = "fat"`, `codegen-units = 1` and `panic = "abort"` in the release profile. Cargo takes these from the final application, so set them there; without them expect roughly 6% less speed.

## Parity

"Parity" means the same bytes as terser 5.46.2 for the same input and options. The port was finished against 5.51.4, where every check below was at 100%, and is being retargeted to 5.46.2. Where it stands:

| Check | Cases | Passing |
| --- | --- | --- |
| terser's own `test/compress` cases, with each case's options | 2617 | 2615 |
| The same cases with terser's default options | 2617 | 2616 |
| The same cases with mangling, and as a parse/print roundtrip | 2617 each | 2617 each |
| LWC component modules, three option sets | 339 each | 339 each |
| Three large application bundles, three option sets | 3 each | 3 each |
| Rollup chunks from an LWC application build (319 MB of input) | 779 | 705 |
| Regression repros for bugs found outside the corpora | 77 | 77 |

What differs from 5.46.2 today: `compress/big_int/big_int_math` (5.46.2 folds BigInt `**`, 5.51.4 does not), `compress/evaluate/issue_2231_3` (the port gates evaluation of built-ins on `builtins_ecma`, which 5.46.2 does not have), and the 74 rollup chunks that contain a dynamic `import()` (5.46.2 parses `import(x)` as a call of a global named `import`, 5.51.4 as its own node; the mangler's names differ). `harness/sfdc` compares the port with the terser inside `@lwc/sfdc-lwc-compiler` on LWC components and lists more differences; `GAPS.md` has the commits between the two versions.

`tools/board.sh` runs the default board against the terser oracle in `oracle/`; `tools/README.md` describes the other checks.

## Speed

Compress and mangle with `{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}`, median of 9 runs on one core, against terser 5.51.4 on Node on the same machine (measured before the retarget to 5.46.2):

| Input | terser-rust | terser | Speed-up |
| --- | --- | --- | --- |
| 67 KB | 2.2 ms | 32.6 ms | 14.8x |
| 342 KB | 42.0 ms | 295.1 ms | 7.0x |
| 803 KB | 80.6 ms | 553.9 ms | 6.9x |
| 2.5 MB | 233.7 ms | 1723.7 ms | 7.4x |

`tools/bench.sh` reproduces the table. `tools/pgo.sh` makes an optional profile-guided build that is a few percent faster again.

## Options not implemented

Every `compress`, `mangle`, `mangle.properties`, `parse` and `format` option of terser 5.46.2 is implemented except those below. The port also still has options that came after 5.46.2 (`builtins`, `builtins_pure`, `parse.experimental_typescript`), which 5.46.2 rejects. An option the port does not implement is ignored silently; terser itself throws on an unknown key, and the port does not do that either.

### Will not be supported

| Option | Notes |
| --- | --- |
| `ie8` (top level, `compress.ie8`, `mangle.ie8`, `format.ie8`) | Do not set it. The code paths exist and terser's own `ie8` test cases pass, but there is a known wrong output (unused variables are kept: `function f(){var a=g();return 2}` keeps `var n=g()` where terser gives `g()`), and it will not be fixed. |
| `parse.spidermonkey`, `format.spidermonkey`, the `acorn` / ESTree path | `from_mozilla_ast` and `to_mozilla_ast` are out of scope. |
| Command-line tool and its flags (`--config-file`, `--define`, globs, ...) | The port is a Rust crate only. |
| `TERSER_DEBUG_DIR` | Debug logging of inputs. |

### Open for consideration

| Option | terser's behaviour | Port today |
| --- | --- | --- |
| `sourceMap` (`content`, `includeSources`, `filename`, `root`, `url`, `asObject`), `format.source_map`, `decoded_map` | Generates a source map, optionally composed with an input map | No source maps at all |
| Multi-file input, `parse.toplevel`, `parse.filename` | `minify` takes an array or object of files | One source string |
| `parse.strict` | Rejects ASI and trailing commas | Ignored |
| `enclose` | Wraps the output in a function with given arguments | Ignored |
| `wrap` | Wraps the output as a CommonJS-style module | Ignored |
| `nameCache` written back | Returns the updated mangle cache | The cache is read but not returned |
| `format.ast`, `format.code: false` | Returns the tree, or skips printing | Always prints, never returns the tree |
| `timings` | Returns per-phase times | Not returned |
| Function-valued options: `compress.pure_funcs`, `compress.top_retain`, `format.comments`, `nth_identifier` | Calls the JS function | Needs a Rust callback API; only three functions from terser's tests are recognised |
| Regular-expression options (`keep_fnames`, `keep_classnames`, `top_retain`, `unsafe_methods`, `mangle.properties.regex`, `format.comments`) | Any JS RegExp | Work, except patterns with look-around or back-references, which are dropped silently |
| `compress.global_defs` `"@key"` with an unparseable value | Throws | Ignored silently |
| Unknown option keys; `output` and `format` given together | Throws | Accepted |
| Parser errors | | 12 cases from terser's tests differ: 7 invalid programs are accepted, 3 have a different message, 2 a different column. The error has no `filename` or `pos`. |

`GAPS.md` has the detail behind each row.

## Layout

| Crate | Role |
| --- | --- |
| `ast` | JavaScript AST |
| `parser` | Tokenizer and parser |
| `scope` | Scope analysis, name and property mangling |
| `compress` | Compressor |
| `codegen` | Printer |
| `terser` | `minify(src, opts) -> Result<Output, MinifyError>` |
| `malloc` | mimalloc as the global allocator |
| `harness` | Corpora, oracle driver and the pass/fail board |

Node is used only as the oracle (`oracle/`) and to build corpora (`harness/`).

## Licence

BSD 2-Clause, the same as terser, whose copyright notice is retained in `LICENSE`.
