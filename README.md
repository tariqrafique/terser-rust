# terser-rust

A pure Rust port of the [terser](https://github.com/terser/terser) JavaScript minifier. It matches terser 5.46.2 byte for byte (the version Salesforce's `@lwc/sfdc-lwc-compiler` 15.0.11 pins), and it runs 5 to 15 times faster depending on the input and the machine. There is no Node, JS engine or terser binding on the minify path.

## Use

```rust
use terser::{minify, Options};

let opts = Options::new(serde_json::json!({"compress": true, "mangle": true, "module": true}));
let out = minify("export function add(a, b) { return a + b }", &opts)?;
println!("{}", out.code.as_deref().unwrap_or_default());
```

Both `minify` and `minify_sync` accept a source string by reference, a `Vec<String>` numbered from zero, ordered `Vec<(String, String)>` filename/source pairs, or a parsed top-level AST. Use `minify_files_with_toplevel` to append files to an existing tree. Pass Terser options as a `serde_json::Value`.

### Source maps

```rust
let options = Options::new(serde_json::json!({
    "sourceMap": {
        "filename": "bundle.js",
        "includeSources": true,
        "url": "bundle.js.map"
    }
}));
let files = vec![("entry.js".to_owned(), "run(value);".to_owned())];
let output = minify(files, &options)?;
let code = output.code.unwrap();
let map_json = output.map.unwrap();
```

The default map is a JSON string. Set `asObject` for a JSON object or `url: "inline"` to embed it in the generated JavaScript. The caller writes external files. Pass an earlier `Output.map` or `Output.decoded_map` as `sourceMap.content` to compose maps. For URL sections in an indexed map, use `minify_with_source_map_resolver`. Setting `format.code` to false skips both map outputs.

### Callbacks and name caches

Supply Rust closures via `MinifyCallbacks` and mark each corresponding JSON function with `{"__terser_type":"Function"}`. For custom identifier generation, mark `nth_identifier.get`. A `WeightedIdentifierMangler` can use character counts to choose names. The `comments_with_node` filter receives the AST node and the comment, including its line, column and UTF-16 position.

Use `minify_mut` to write the updated `nameCache` back to the options. The combined `minify_mut_with_callbacks_and_source_map_resolver` entry point also accepts custom callbacks and an optional section resolver. Both update the cache only on success.

Notes for a host application:

- **Threads.** One `minify` call is single-threaded. Separate calls can run on separate threads at the same time: all mutable state is per call or thread-local, and `Options` can be shared between threads.
- **Allocator.** The default feature `mimalloc` installs mimalloc as the program's global allocator, which the port's many small allocations depend on for speed. If the host sets its own global allocator, depend on the crate with `default-features = false`.
- **Build profile.** The numbers below use `lto = "fat"`, `codegen-units = 1` and `panic = "abort"` in the release profile. Cargo takes these from the final application, so set them there; without them expect roughly 6% less speed.

## Parity

"Parity" means the same bytes as terser 5.46.2 for the same input and options.

| Check | Cases | Passing |
| --- | --- | --- |
| terser's own `test/compress` cases, with each case's options | 2617 | 2617 |
| The same cases with terser's default options | 2617 | 2617 |
| The same cases with mangling, and as a parse/print roundtrip | 2617 each | 2617 each |
| LWC component modules, three option sets | 339 each | 339 each |
| Three large application bundles, three option sets | 3 each | 3 each |
| Rollup chunks from an LWC application build (319 MB of input), with the options `@lwc/sfdc-lwc-compiler` passes to terser (`compress`, `mangle`, `sourceMap: false`, `format.wrap_func_args: false`; no `module`, no `toplevel`) | 779 | 779 |
| Regression repros for bugs found outside the corpora | 163 | 163 |
| `@lwc/sfdc-lwc-compiler` with the port in place of its terser: lightning-base-components, the dreamhouse and e-bikes sample apps, and 19 components written to hit the differences between 5.46.2 and later versions | 250 | 250 (244 identical, 6 rejected by the compiler with the same error) |

Where terser 5.46.2 has a bug that changes the output, the port has it too, so the bytes match. Three examples: ``(await x)`a` `` prints as ``await x`a` ``; a default parameter that reads a name the function body declares (`function (e = easeOut) { const easeOut = e(.5) }`) is compressed into code that throws at run time; `𐊀 in x` loses the space before `in`. The one terser bug not copied is a crash: 5.46.2 throws on `keep_fnames` with a destructuring pattern, and the port minifies it.

Known differences from 5.46.2, none of them in the checks above:

- With `compress.unsafe`: collapsing a value that holds a pure native call (2 of the 779 rollup chunks with `unsafe` and `passes: 2`), `localeCompare` folding (the port has no ICU collation), and three smaller cases listed in `GAPS.md`.
- Options the checks above do not use. With the options `@lwc/sfdc-lwc-compiler` passes, terser's `test/compress` inputs, the LWC modules, the three bundles and the default-parameter inputs (2973 inputs) all match terser. Run with `module: true` instead of each case's own options, 40 of the `test/compress` inputs differ: class static fields, top-level collapse, and a function declaration in a strict-mode `if`. With `toplevel: true`, 36 differ (most of the same ones, and also top-level `arguments`, a redeclaration that terser rejects and the port accepts, and `import o` next to `function o(){}`). `node tools/sweep-compress.mjs` runs this.
- Invalid input: the port accepts and rejects the same programs as terser 5.46.2, with the same error (`name`, `message`, `line`, `col`, `pos`, `filename`), for the `parse` options `module`, `bare_returns`, `html5_comments`, `shebang` and `strict`, and for the redeclarations, misplaced `import` / `export` and labels that the scope pass throws on. A differential fuzz (`tools/fuzz-errors.mjs`, about 7 million runs of a program under an option set: hand-written classes of early errors, and token deletions, insertions, swaps and truncations of the `test/compress` and `test/mocha` inputs) and the 109 invalid-input entries of `tools/repros.sh` found, besides what is left, no difference in what is accepted or in an error's text and position. What is left (`GAPS.md`, "Invalid input"): lone surrogates in a module export name or in the token an error message quotes, programs on which terser's compressor throws an internal `TypeError` or compresses differently (two `default` branches in a `switch`, `this` or `super` as a binding name), and the compressor's output for some other programs that are invalid but parse (`super;`, `for (;;) let x`, a `let` and a `class` of one name).

`harness/sfdc` runs the Salesforce compiler comparison; `GAPS.md` has the commits between 5.46.2 and 5.51.4 and what the port does about each.

`tools/board.sh` runs the default board against the terser oracle in `oracle/`; `tools/README.md` describes the other checks.

## Speed

Compress and mangle with `{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}` (the object `@rollup/plugin-terser` passes for an es bundle; the rollup parity check above uses the same without `module`), median of 9 runs on one core, against terser 5.51.4 on Node on the same machine:

| Input | terser-rust | terser | Speed-up |
| --- | --- | --- | --- |
| 67 KB | 2.2 ms | 32.6 ms | 14.8x |
| 342 KB | 42.0 ms | 295.1 ms | 7.0x |
| 803 KB | 80.6 ms | 553.9 ms | 6.9x |
| 2.5 MB | 233.7 ms | 1723.7 ms | 7.4x |

On a second, noisier machine, against terser 5.46.2 (median of 15), the four inputs measured 12.4x, 5.7x, 5.8x and 5.3x; the build from before the move to 5.46.2 measured the same there within noise, and runs 3 to 5% more instructions than the current one.

`tools/bench.sh` reproduces the table. `tools/pgo.sh` makes an optional profile-guided build that is a few percent faster again.

## API coverage and limitations

Every `compress`, `mangle`, `mangle.properties`, `parse` and `format` option of terser 5.46.2 is implemented except those below. Options added after 5.46.2 (`compress.builtins_pure`, `compress.builtins_ecma`, `parse.experimental_typescript`) are rejected, as 5.46.2 rejects them. Unknown keys produce an error with the supported defaults available through `MinifyError::defs()`.

### Limitations

| Option | Notes |
| --- | --- |
| `ie8` (top level, `compress.ie8`, `mangle.ie8`, `format.ie8`) | Do not set it. The code paths exist and terser's own `ie8` test cases pass, but there is a known wrong output (unused variables are kept: `function f(){var a=g();return 2}` keeps `var n=g()` where terser gives `g()`), and it will not be fixed. |
| `parse.spidermonkey`, `format.spidermonkey`, the `acorn` / ESTree path | `from_mozilla_ast` and `to_mozilla_ast` are out of scope. |
| Command-line tool and its flags (`--config-file`, `--define`, globs, ...) | The port is a Rust crate only. |
| `TERSER_DEBUG_DIR` | Debug logging of inputs. |

### Library features

| Option | terser's behaviour | Port today |
| --- | --- | --- |
| `sourceMap` (`content`, `includeSources`, `filename`, `root`, `url`, `asObject`), `decoded_map` | Generates source-map v3 mappings and composes flat, indexed, and URL-resolved input maps | Implemented; use `minify_with_source_map_resolver` for URL-backed sections |
| Multi-file input, AST input, `parse.toplevel`, `parse.filename` | `minify` accepts strings, arrays, objects, and `AST_Toplevel` | `MinifyInput`, `minify_files`, `minify_files_with_toplevel`, and `minify_ast` |
| `enclose`, `wrap` | Wraps output in a function or CommonJS-style module | Implemented as AST transformations before compression and mangling |
| `nameCache` written back | Returns and mutates the updated mangle cache | `Output.updated_name_cache`; `minify_mut` writes back to `Options` |
| `format.ast`, `format.code: false` | Returns the tree, or skips printing | Implemented |
| `timings` | Returns per-phase times | Implemented with the `parse`, `rename`, `compress`, `scope`, `mangle`, `properties`, `format`, and `total` keys |
| Function-valued options: `compress.pure_funcs`, `compress.top_retain`, `format.comments`, `nth_identifier` | Calls the JS function | Implemented through the typed Rust closures in `MinifyCallbacks` |
| Regular-expression options (`keep_fnames`, `keep_classnames`, `top_retain`, `unsafe_methods`, `mangle.properties.regex`, `format.comments`) | JavaScript RegExp syntax and flags | Implemented with an ECMAScript regex engine |
| Unknown option keys; `output` and `format` given together | Throws | Implemented with Terser-compatible option errors and `DefaultsError` data |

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
