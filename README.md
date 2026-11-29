# terser-rust

A pure Rust port of the [terser](https://github.com/terser/terser) JavaScript minifier. Its output is byte-identical to terser 5.51.4 on every corpus it is tested against, and it runs 7 to 15 times faster. There is no Node, JS engine or terser binding on the minify path.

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

"Parity" means the same bytes as terser 5.51.4 for the same input and options. Current state, all at 100%:

| Check | Cases |
| --- | --- |
| terser's own `test/compress` cases, with each case's options | 2671 |
| The same cases with mangling, and as a parse/print roundtrip | 2671 each |
| LWC component modules, three option sets | 339 each |
| Three large application bundles, three option sets | 3 each |
| Rollup chunks from an LWC application build (319 MB of input) | 779 |
| Regression repros for bugs found outside the corpora | 77 |

`tools/board.sh` runs the default board against the terser oracle in `oracle/`; `tools/README.md` describes the other checks.

## Speed

Compress and mangle with `{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}`, median of 9 runs on one core, against terser 5.51.4 on Node on the same machine:

| Input | terser-rust | terser | Speed-up |
| --- | --- | --- | --- |
| 67 KB | 2.2 ms | 32.6 ms | 14.8x |
| 342 KB | 42.0 ms | 295.1 ms | 7.0x |
| 803 KB | 80.6 ms | 553.9 ms | 6.9x |
| 2.5 MB | 233.7 ms | 1723.7 ms | 7.4x |

`tools/bench.sh` reproduces the table. `tools/pgo.sh` makes an optional profile-guided build that is a few percent faster again.

## Not ported

`GAPS.md` has the full list against terser. The main items:

- Source maps.
- The command-line tool, multi-file input, `enclose`, `wrap`, and writing `nameCache` back.
- Rejecting unknown option keys, and a dozen parser error cases where an invalid program is accepted or the message differs.
- Function-valued options beyond a few recognised ones; regular-expression options that need look-around or back-references.
- One known output difference: with `compress.ie8`, unused variables are kept where terser drops them (`function f(){var a=g();return 2}` keeps `var n=g()`; terser gives `g()`). No test corpus exercises it.
- The `acorn` / ESTree path (`from_mozilla_ast`, `to_mozilla_ast`) is out of scope.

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
