# Full-port gap analysis

What terser has that the Rust port does not. The target is terser **5.46.2** (the version `@lwc/sfdc-lwc-compiler` 15.0.11 pins); the port was built against 5.51.4 and now matches 5.46.2 on every corpus, but the probes below, recorded against 5.51.4 as of `bf6d406` (every compress board set green, lwc-rollup byte-identical), have not been redone and their counts can differ by the 48 commits between the tags (see [Retarget to 5.46.2](#retarget-to-5462)). The acorn / ESTree path (`mozilla-ast.js`, `parse.spidermonkey`, `format.spidermonkey`, `-p acorn`, `-o spidermonkey`) is out of scope throughout.

Sources of the probes: terser cloned at tag `v5.51.4` (`bd270d0`) into `oracle/.cache/terser` (the clone worked; no fallback to the npm package was needed), `npm ci` and `rollup` run there so `test/mocha` executes (266 tests: 265 pass, 1 pending). The numbers below come from two probes, described in [Method](#method).

## Summary

- The documented package API of terser 5.46.2 is `minify` and `minify_sync`; the Rust crate provides both names, with `minify_sync` an alias because Rust minification is synchronous. `MinifyInput` and related functions provide Rust equivalents for string, ordered named-file, and `AST_Toplevel` inputs.
- The Rust API implements the documented minify options, output controls, cache writeback, wrappers, callback-valued options through typed Rust closures, regex-valued options, and source maps (including indexed sections and caller-resolved URL sections). CLI behavior and SpiderMonkey/ESTree conversion are separate and out of scope.
- Remaining verification includes broad point-for-point source-map parity across upstream corpora. Historical differential-probe counts below are from an earlier implementation snapshot and are not current pass totals.
- Parser: the original differential error probes remain historical evidence, not a fresh parity claim. `parse.strict`, multi-file filename provenance, `parse.toplevel`-equivalent append, and `MinifyError` position/filename data are implemented.
- Printer: the 2 roundtrip bugs no board caught (`[x,y=z=2]=a` for terser's `[x,y=(z=2)]=a`, and a dropped comment before a parenthesised function) are fixed; `tools/repros.sh` `P0a`, `P1a`-`P1c` cover them.
- Historical mocha inventory: 2508 unique replayable records were recorded. The earlier baseline's counts and unsupported-feature notes below predate current API work; source-map maps were not compared across that inventory.

## Exported package API

The pinned package's `package.json` selects `main.js` for ESM imports and the bundled CommonJS entry for `require`. `main.js` and `tools/terser.d.ts` document `minify(files, options?)` and `minify_sync(files, options?)`; the declared output includes optional `code`, `map`, and `decoded_map`. The crate exports `minify` and `minify_sync` for string input, `minify_input` for Rust's string/files/AST enum, `minify_files`, `minify_files_with_toplevel`, and `minify_ast`. `Output` exposes generated code, encoded map, decoded map, updated cache, timings, and optional AST.

The package also exports underscore-prefixed `_run_cli` and `_default_options`, and ships `bin/terser`; these are CLI/internal entry points, not documented library API. `to_ascii` is internal to `lib/minify.js` and is not exported from the package root. The ESTree/SpiderMonkey conversion path is likewise excluded from the Rust library scope.
- Coverage outside mocha is larger: `test/compress.js` `reminify` runs 9 option sets over the 1307 cases with `expect_stdout`. That is about 9,100 new byte cases for sets the board does not run.

## Invalid input

What `minify` does with a program terser 5.46.2 rejects, or accepts although it is not valid JavaScript, against the oracle: accept or reject, and for an error its `name`, `message`, `line`, `col`, `pos` and `filename`; for an accepted program the output.

Method. `tools/fuzz-errors.mjs` builds programs and runs each through the oracle (in process) and through `target/fast/examples/errcheck` (the port, one JSON case in and one result out, restarted after a hang or an abort):

- hand-written classes (`tools/fuzz-errors-classes.mjs`, about 56,000 programs): destructuring and arrow parameters, duplicate parameters, `await` / `yield` in each context, labels, `new.target`, `super`, class bodies (constructors, accessors, static blocks, private names), optional chaining with templates, numeric separators and BigInt, regexps, octal escapes, `import` / `export` placement, `using`, strict mode and the contexts they sit in (function, generator, async, class, static block, arrow, method, block, `if`, loop, `switch`, `try`, template), and every character and escape of a pool in each place the tokenizer reads;
- mutants: token deletion, insertion, duplication, swap, replacement and truncation, of the `harness/corpus/compress` inputs, of the strings in terser's `test/mocha` files and of the classes (runs of 0.3 to 3 million programs under the option sets, seven seeds), and every prefix of the short inputs;
- option sets: `A` parse and print, `B` with `module`, `C` mangle, `D` terser's defaults (the last two on what `A` accepts, for the errors of `figure_out_scope`), `E` `bare_returns`, `F` no HTML comments and no shebang, `H` `parse.strict`.

Each difference was read, then fixed or kept. The known differences of this file's earlier version (12 cases from `test/mocha`, `([a.b]) => 1`, the text of `new ()=>1`, `new (a b)` and `yield` / `await` in a template, `let x; function x(){}`) are all gone, with what the first runs found: about 40 more (the details are the entries `ERR3` to `STR4` of `tools/repros.sh`). What the port had wrong was mostly the error paths of the parser: the port's `binding_element`, `to_fun_args`, `to_destructuring`, `object_or_class_property`, `class_`, `map_name`, `export_statement`, `template_string` and `_yield_expression` were rewritten as terser's code, quirks included (`var [..., a] = 1` is `var [,...a] = 1`; a template segment is whatever token follows an expression; `export {a b}` takes two names; `get async a(){}` has a function named `a`).

The scope pass: terser's `figure_out_scope` throws on a redeclaration (a `let`, `const`, `using`, catch parameter or class meeting a name that is not a function expression's, or a `var` meeting a lexical name; `arguments` is a parameter of every function but an arrow), on an `import` or `export` whose scope is not the top level, and on a label outside the closest function, class or static block. The compressor throws it before it changes the tree, `mangle` when `compress` is off, and with both off nothing does. The port checks it in `scope::check_early_errors`, a walk with terser's scopes; `minify` calls it where terser would have thrown: always without `compress` and with `mangle`, and with `compress` only when the parser or the compressor's binder noted a sign that the program can fail (`ast::note_early_check`: an `import` / `export` that is not a top-level statement, a label out of a static block, a `using`, an `arguments` as a `let`, a function as the body of an `if`, a `let` meeting a non-function name in the binder, a catch parameter meeting a `let` of the clause). A valid program carries a sign only by a `using`, an `if` with a function declaration as its body, or a toplevel `let arguments`, so on other programs the compressor's path costs one flag read.

Differences kept, each reproducible with `node tools/fuzz-errors.mjs --src '<program>' --opts A,B,C,D`:

| Case | terser | Port | Why it stays |
| --- | --- | --- | --- |
| A lone surrogate in a module export or import name (`export {"\ud800"}`) or in a string token an error message quotes (`) "\ud83d@\ude00"`) | prints `\ud800` / quotes the character | `U+FFFD` | A `Symbol` name and an error message are a Rust `String`; a string literal keeps its UTF-16 units (`Data::String.units`), the others do not. A lone surrogate in an export name is also an error in the specification. |
| `switch (a) { default: ... default: ... }` with the compressor | a `TypeError` from inside the compressor (`Cannot read properties of undefined (reading 'has_side_effects')`, `'transform'`, `'_size'`, by the bodies) for 75 of the 100 shapes of the class `dupdefault`; for the other 25 it keeps both branches | compresses all 100, and the 25 come out different (`a,y();` for `switch (a) { default: case 1: y(); default: }`, which terser leaves) | The messages come from terser's `tighten_body` on a switch that has two `default` branches; matching them, and the 25 outputs, means porting that failure. |
| `let this`, `class super extends a() {}`: `this` or `super` as a binding name | a `TypeError` (`reading 'escaped'`, `'id'`) | accepts | Same: the node terser makes is an `AST_This`, which later passes cannot read. |
| `1E5n` (and other `BigInt` literals the tokenizer lets through) with the compressor's evaluator | `SyntaxError: Cannot convert 1E5 to a BigInt` from `BigInt("1E5")` | prints it | The port has no `BigInt` text conversion in `evaluate`. |
| An untagged template with a number as a segment (`` `${a 1 2}` ``) | `TypeError: str.replace is not a function` when it prints | the same error, when the parse ends | Another error found between the parse and the print would be reported first by terser. |
| `if (false) export var b`, `a: try {} finally { break a }` with the compressor | the first throws the `Export` error, apparently from a scope pass after the dead `if` became a block; the second prints nothing | `{export var b}`, `a:{break a}` | Compressor decisions on invalid code. |
| `super;`, `for (;;) let x`, `for (const a;;);`, `let a; class a {} g(a)` with the compressor | `super` and the loop body are dropped, `class{}` is inlined | kept as a statement, a block, `void 0` | Same. `for (;;) let x` is not valid; the others are the invalid programs of the class. |
| `try {} catch (arguments) {}` with `mangle` | `catch(c){}` | `catch(arguments){}` | The port never renames `arguments`. |

Differences found on valid programs on the way are in [Known output differences](#known-output-differences); four were fixed here: `function* g(){ a += yield }` prints `a+=(yield)` (the printer treated an assignment as no binary), `delete delete {}` and the like overflowed the compressor's stack (`optimize_sequence` re-optimized the `(0, x)` it had made for `delete`), a template used as a tag keeps its newlines (`` `a\nb``c` `` printed `\n`), and a regexp with a repeated or unknown flag is no longer folded by `evaluate` (`/a/gg + 1`).

## Known output differences

- Valid programs, with terser's default options (found by the invalid-input fuzz; not changed): `for (let a;;);` and `for (const a = 1;;);` at the top level (terser drops the unused declaration, `for(;;);`; the port keeps it: `for(let e;;);`); `a?.#a;` and `this?.#a;` as a statement (terser keeps them, the port drops the access); `a = - NaN` and `a = -(-/c/)` (terser `a=NaN`, the port `a=-NaN`); `export var a; var a` (terser prints `export;var a;`, a second declaration having taken the first one's definitions; the port keeps `export var a;`).
- A regexp the tokenizer accepts and `new RegExp` does not (`/(/ + 1`): terser leaves it, the port folds the string concatenation, as `evaluate` has no check of the source beyond `regexp_is_safe`.
- `compress.ie8`: `drop_unused` leaves unused definitions in place. `function f(){var a=g(); return 2}` with `{"compress":{"ie8":true}}` gives `function f(){var n=g();return 2}`; terser gives `function f(){g();return 2}`. Under `ie8` the scope bind takes no notes, so pass 3's idle test always holds (`compress/src/syms.rs`). No board case covers it.

## Feature table

Status: **ported** (matches terser on the boards or in the probes), **partial**, **missing**, **N/A** (a JS-only mechanism with no Rust counterpart), **out of scope** (ESTree).

### `minify()` (`lib/minify.js`)

| Feature | terser | Port | Status | Notes |
| --- | --- | --- | --- | --- |
| Single string input | `minify(code)` | `terser::minify(&str, &Options)` | ported | |
| Array / object of files | `minify(["a","b"])`, `minify({"a.js": …})`; each file parsed with `parse.toplevel` = the previous toplevel, `parse.filename` = its key; inherited keys skipped (`HOP`) | `minify_files` with ordered `(filename, source)` pairs | ported | Rust callers provide owned filenames and explicitly ordered files; each token keeps its source-file key. |
| `AST_Toplevel` input | `minify(ast)` | `minify_ast(N, opts)` | ported | `includeSources` with AST input throws `original source content unavailable`. |
| `minify_sync` | sync generator driver | `minify` is sync | ported | One Rust function covers both. |
| `compress` / `mangle` `false` / `true` / object | | | ported | |
| Top-level `ecma`, `ie8`, `keep_classnames`, `keep_fnames`, `module`, `safari10`, `toplevel` (`set_shorthand`) | | `resolve_options` | ported | `keep_classnames` defaults to `keep_fnames`. |
| `warnings` | legacy, `set_shorthand` into `compress` | ignored | ported | Output never depends on it. |
| `rename` | default `compress && mangle`; `expand_names` sits behind `if (0 && …)` | `Pipeline::CompressTest` only | ported | |
| `output` and `format` together | throws `Please only specify either output or format option, preferrably format.` | same error | ported | |
| Unknown option keys (`DefaultsError`) | `defaults(…, true)` throws ``Error: `foo` is not a supported option`` with `defs`, for top level, `parse`, `compress`, `mangle`, `mangle.properties`, `format`, `sourceMap` | `MinifyError` with `defs()` | ported | CLI presentation of these defaults is out of scope. |
| `nameCache` in | `vars` / `props` → `mangle.cache` / `mangle.properties.cache` | `name_cache()` | ported | |
| `nameCache` out | written back as `{vars:{props:{$name: mangled}}, props:{props:{…}}}` | `Output.updated_name_cache`; `minify_mut` updates `Options` | ported | |
| `mangle.cache` / `mangle.properties.cache` directly | | | ported | |
| `parse.*` | `bare_returns`, `html5_comments`, `module`, `shebang`, `experimental_typescript` | | ported | |
| `parse.strict` | no ASI, no trailing comma in arrays / objects | `ParseOptions.strict` | ported | The fuzz option set `H` of `tools/fuzz-errors.mjs`; `tools/repros.sh` `STR1`-`STR4`. |
| `parse.filename` | on every token and on `JS_Parse_Error` | parse option plus source-file token provenance | ported | A single string still uses source-map key `"0"`; `parse.filename` names parse errors. |
| `parse.toplevel` | append to an existing toplevel | `minify_files_with_toplevel` | ported | |
| `parse.expression` | parses one expression; valid input then throws `TypeError: toplevel.resolve_defines is not a function` through `minify` | parser expression parsing plus the same `minify` error | ported | Invalid expressions still report the parser's `SyntaxError`. |
| `parse.ecma` | legacy, ignored | ignored | ported | |
| `compress.global_defs` `"@key"` strings | parsed with `parse(…, {expression:true})`; a parse error is thrown from `minify` (its `filename` is null) | the same error, after the parse of the input and before the compressor | ported | `tools/repros.sh` `GDF1`-`GDF4`. |
| Function-valued options | `compress.pure_funcs` fn, `compress.top_retain` fn, `format.comments` fn, `mangle[.properties].nth_identifier` object | `MinifyCallbacks` closures | ported | Use `minify_with_callbacks` or `minify_input_with_callbacks`; callback signatures are Rust-friendly (`&ast::N`, binding name, or comment). |
| RegExp-valued options | `keep_fnames`, `keep_classnames`, `top_retain`, `unsafe_methods`, `mangle.properties.regex`, `format.comments` | ECMAScript regex engine (`regress`) | ported | Stateful `g`/`y` `lastIndex` behavior is not used by these fresh-match option predicates. |
| `enclose` | `wrap_enclose("args:values")`: parse `(function(args){"$ORIG"})(values)` and splice the body in | AST wrapper transform | ported | |
| `wrap` | `wrap_commonjs(name)` | AST wrapper transform | ported | |
| `sourceMap` | see [Source maps](#source-maps) | `source_map` module and `Output.map` | ported | `format.source_map` throws Terser's `TypeError` rather than acting as an alias. |
| `format.ast` | `result.ast` (the toplevel) | `Output.ast: Option<N>` | ported | |
| `format.code: false` | `result.code` undefined | `Output.code: None` | ported | Suppresses source-map generation as in Terser. |
| `timings` | `result.timings` {parse, rename, compress, scope, mangle, properties, format, total} in seconds | `Output.timings` | ported | Wall-clock values vary; phase keys and units follow Terser. |
| `TERSER_DEBUG_DIR` | CLI passes its filesystem module to terser, which writes `terser-debug-<random>.log` | — | CLI-only | Not part of the documented package minify API; CLI is out of scope. |
| `spidermonkey` / `parse.spidermonkey` / `format.spidermonkey` | ESTree in and out | — | out of scope | Not part of the declared `MinifyOptions` / `MinifyOutput` library surface. |
| `"no source file given"` | thrown for `minify({})` | empty `minify_files` error | ported | |
| Error shape | `JS_Parse_Error {message, filename, line, col, pos}`, `DefaultsError {message, defs}`, plain `Error` | `MinifyError` accessors, including `defs()` | ported | `Debug` retains its existing concise representation. |
| Options and input not mutated | `no-mutate-input.js`, `minify.js` | `&Options`; explicit `minify_mut` | ported | `minify_mut` is the deliberate cache-writeback API. |
| Annotations | `/*@__PURE__*/`, `/*#__INLINE__*/`, `/*#__NOINLINE__*/`, `/*@__KEY__*/`, `/*@__MANGLE_PROP__*/`; `format.preserve_annotations` | | ported | |
| Property mangling (`propmangle.js`, `tools/domprops.js`) | | `scope/src/propmangle.rs` | ported | |

### Source maps

`lib/sourcemap.js` wraps `@jridgewell/source-map` (`SourceMapGenerator` is gen-mapping, `SourceMapConsumer` is trace-mapping). The port generates v3 maps, composes flat and indexed input maps, and accepts caller-resolved URL-backed sections. Mapping points are covered by focused oracle fixtures, but full corpus-wide point-for-point parity still needs further differential validation.

| Piece | terser | Status | Notes |
| --- | --- | --- | --- |
| Mapping points | `add_source_map` per node class (`output.js` 2547-2612), including statements, constants, symbols, arrays, objects and functions; property/method name handling and explicit `self.end` points | partial | Adds the upstream call-callee point for IIFEs/nested calls and preserves identifier-vs-string token provenance for dotted properties. Focused mapping tests pass; the 3,458-case Terser 5.46.2 comparison still has 698 map-only differences (the earlier pre-fix run had 1,260). |
| Flush rules | `add_mapping` records the token; the next `print()` pushes `{token, name, line, col}` at the current position; `do_add_mapping` resolves the name; with `max_line_len` the pending mappings move with the inserted newline | ported | A later pending mapping at the same generated position replaces the earlier one; positions account for inserted newlines. |
| Generated positions | `current_line` (1-based), `current_col` (UTF-16) | ported | Derived from final generated text, including UTF-16 columns and inserted newlines. |
| Original positions | token `line`, `col` and `file` | ported | `ast::Tok` carries source-file provenance and original identifier spelling; a single unnamed string uses source `"0"`. |
| Token provenance after compress | every compressor-built node gets `start`/`end` from `make_node(…, orig)` | partial | Focused transformed-tree fixtures cover IIFE call points and computed-property provenance. The full pinned corpus comparison still reports 698 map-only differences in 3,458 comparisons; compressor-produced node classes need further parity work. |
| Encoder | gen-mapping `toJSON`: key order `version, file, names, sourceRoot, sources, sourcesContent, mappings`; Base64 VLQ; segment order; names and sources in first-use order | ported | Exact mapping-point parity is tracked separately above. |
| `decoded_map` | `toDecodedMap()` (segments as arrays) | ported | Available in `Output.decoded_map` whenever map generation is enabled. |
| `sourceMap.filename`, `root` | `file`, `sourceRoot` | ported | |
| `sourceMap.content` | an input map (object, JSON string, or `"inline"`); every mapping goes through `originalPositionFor`; an unmapped position adds a source-less segment; `info.name \|\| name` | ported | Flat/indexed maps and inline base64/percent-encoded maps compose; URL-backed sections use the synchronous caller-provided resolver API. |
| `sourceMap.includeSources` | `sourcesContent` from the inputs, or from the input map's `sourcesContent` | ported | Includes direct input content and carries upstream `sourcesContent` through flat or indexed-map composition; missing upstream content remains null. |
| `sourceMap.url` | appends `\n//# sourceMappingURL=<url>`; `"inline"` appends a base64 data URL of the JSON | ported | |
| `sourceMap.asObject` | `result.map` is an object, not a string | ported | |

### CLI (`bin/terser`, `bin/uglifyjs`, `lib/cli.js`)

The port has no binary. Every row is missing.

| Feature | Notes |
| --- | --- |
| commander 2.x argument parsing | Short-flag bundling (`-mc`, `-mco ast`), optional values (`-c`, `-c opts`), `--no-rename`, `[files...]`, `-V`, `-h`. |
| Option strings (`parse_js`) | `-p/-c/-m/--mangle-props/-f/-b/--source-map/-d` values are parsed as one JS expression: `a=1,b`, `reserved=[x]`, `regex=/^_/`, dotted keys (`C.D=5`); a value that does not parse becomes `{value: null}`, and for `--define` a fatal `Error parsing arguments for 'define': …`. `-d` values are AST nodes (global_defs). The port has `parser::parse_expression` and the printer, which is enough. |
| Defaults | `compress` and `mangle` default to `false` on the CLI (`-c` / `-m` turn them on); `--comments` without a value is `"some"`, `false` turns them off; `--ecma 6..14` maps to 2015..; `-b` / `-f` alias; `--keep-fnames`, `--keep-classnames`, `--module`, `--toplevel`, `--ie8`, `--safari10`, `--timings`, `--enclose`, `--wrap`; `--rename` / `--no-rename`. |
| `--config-file` | JSON minify options; `files` in it replaces the positional files. |
| Inputs | Positional files, with `simple_glob` (`*` and `?` in the basename only; an unmatched glob is passed through as a literal name); stdin when no file is given (one input, source name `0`). |
| `-o file` | Creates parent directories, writes `file` and `file.map` (unless `url=inline`). Without `-o`, a source map that is not inline is a fatal `ERROR: cannot write source map to STDOUT`. |
| `--source-map` | `content=inline\|path`, `url=`, `includeSources`, `filename`, `root`, `base=` (paths relative to `base`). |
| `--name-cache file` | Read (default `{}`), then write back after minify. |
| `--timings` | `- parse: 0.001s` lines on stderr. |
| Errors | `Parse error at <file>:<line>,<col>`, the source line (cut to 80 chars, shifted past col 70) and a caret line keeping tabs; `DefaultsError` prints `Supported options:` and the defaults table; fatal errors print the stack with `^\S*?Error:` replaced by `ERROR:`; exit code 1. |
| `-o ast` | terser's own AST as JSON (`_class`, `CTOR.PROPS`, `thedef` as `1e6+id name mangled`). Partial at best: byte parity means matching terser's property order and definition ids. Low priority. |
| `-o spidermonkey`, `-p acorn`, `-p spidermonkey` | out of scope |
| `terser --help options` / `ast` | `options` lists every section's defaults (gathered from `DefaultsError.defs`); `ast` prints the AST class tree. |
| `bin/uglifyjs` | Deprecation warning on stderr, then `terser`. |

### Parser (`lib/parse.js`)

| Feature | Status | Notes |
| --- | --- | --- |
| Syntax accepted by `test/compress` (2681 inputs, 77 `bad_input`) | ported | Every message, line and col matches on the board. |
| Syntax in `test/mocha` | ported | 1127 parse records (901 accepted, 226 rejected), plus the `minify` records that expect a `SyntaxError`: every message, line, column and pos matches. The 12 that did not are fixed (`tools/repros.sh` `ERR3`-`ERR19`). |
| `strict` option | ported | |
| `filename`, `toplevel` options | ported | `parse.filename` and appending to an existing toplevel are covered by the public API tests. |
| `tokenizer()` as a public API, `S.directives` | N/A | `directives.js` drives the tokenizer by hand. |
| AST shape (start/end tokens, `AST_Destructuring` vs `AST_Array`, `AST_DefaultAssign`, `uses_arguments`, `uses_with`) | ported internally | Tests that assert on terser's JS objects (`arguments.js`, `destructuring.js`, `lhs-expressions.js`, `tokens.js`, `class.js` tokens) cannot run as is. Their inputs still serve as parse-and-print cases. |

### Printer (`lib/output.js`)

| Feature | Status | Notes |
| --- | --- | --- |
| Every `OutputStream` option but `source_map` | ported | `ascii_only`, `beautify`, `braces`, `comments` (string, boolean, RegExp, `/re/flags` string), `ecma`, `ie8`, `indent_level`, `indent_start`, `inline_script`, `keep_numbers`, `keep_quoted_props`, `max_line_len`, `preamble`, `preserve_annotations`, `quote_keys`, `quote_style`, `safari10`, `semicolons`, `shebang`, `shorthand`, `webkit`, `width`, `wrap_iife`, `wrap_func_args` |
| `comments` as a function `(node, comment) => bool` | ported | Rust callback equivalent is available through `MinifyCallbacks`. |
| `print_to_string()` with no options (read-only stream: no comments) | ported | `codegen::print_without_comments` |
| Default parameter holding an assignment | ported | `[x, y = z = 2] = a` → `[x,y=(z=2)]=a;`: `AST_DefaultAssign` is an `AST_Binary` for `AST_Assign`'s `needs_parens`. Repro `P0a`. |
| Comment before `(` of a parenthesised function | ported | `/*a*/(/*b*/function(){/*c*/}/*d*/)/*e*/();` with `comments:"all"` → `/*a*/ /*b*/(function(){/*c*/}/*d*/ /*e*/)();`. The cause was the parser: a function expression's `start` was not the `function` / `async` token (`func.start = start` in `expr_atom`), so the parenthesis could not share its `comments_before`. Repros `P1a`-`P1c`. |

### Everything else in `lib/`

| File | Status | Notes |
| --- | --- | --- |
| `ast.js` | ported | `ast` crate, with AST wrapper transforms for `wrap` and `enclose`. |
| `transform.js` (`TreeTransformer`, `transform()`), `TreeWalker`, `walk()` | N/A | The Rust counterparts are `ast::walk_children`, `transform_children`, `children_backwards` (`ast/src/walk.rs`). A public visitor API is a separate decision. |
| `scope.js` | ported | `figure_out_scope` partial re-runs (`scope.js` mocha, `figure_out_scope({}, {parent_scope})`) are an API the port does not expose. |
| `propmangle.js` | ported | |
| `size.js` | ported | `compress/src/size.rs`. `size.js` mocha asserts 7 values (`parse("()=>{return}").size() === 12` and so on), which needs a public `size(node)`. |
| `equivalent-to.js` | ported | Inside the compressor. 2 mocha asserts. |
| `unicode.js`, `utils/` | ported | Except `DefaultsError` (missing) and `map_to_object` for `nameCache` out. |
| `sourcemap.js` | ported | Source-map v3 generation/composition; URL-backed section fetching is supplied by the Rust caller's resolver. |
| `minify.js` | ported | The documented `minify` / `minify_sync` API and options are represented by the Rust entry points; see the minify and source-map tables for Rust-specific equivalents. |
| `cli.js` | missing | |
| `mozilla-ast.js` | out of scope | |
| `tools/terser.d.ts` | N/A | The option shapes, useful as the checklist for the `DefaultsError` tables. |

## Retarget to 5.46.2

The behaviour-changing commits between `v5.46.2` and `v5.51.4` (`git log v5.46.2..v5.51.4` in a terser clone). Everything the port does for the right-hand column of these is a difference from 5.46.2 to remove, or a feature 5.46.2 does not have.

| Commit | Release | Change |
| --- | --- | --- |
| `2d52ff3c`, `85d51be0` | 5.47.0, 5.49.0 | `domprops` gains the `Intl` option keys and the `ResizeObserver` box option; `scope/src/builtins.txt` (from `tools/builtins.mjs`) follows |
| `be36c87c` | 5.47.0 | `builtins` and `builtins_pure` options |
| `1fd21343` | 5.47.1 | no crash when `mangle.keep_fnames` meets destructuring |
| `702926fd` | 5.48.0 | `import source` / `import defer` and `import.source()` / `import.defer()` |
| `deacc52c` | 5.49.0 | identifiers from newer Unicode versions are parsed and escaped for older runtimes |
| `54252bef` | 5.49.0 | BigInt `**` is not evaluated |
| `af7bdce1` | 5.49.1 | parentheses kept around a tagged template in `new` |
| `e0de62a2`, `067113de`, `49168cd7` | 5.49.1 to 5.51.1 | `import()` is `AST_DynamicImport`, not `AST_Call`; its arguments are transformed |
| `e32443b2` | 5.50.0 | `parse.experimental_typescript` type stripping |
| `9fc8a85a` | 5.51.0 | `??` is not boolean |
| `18db852c`, `053a8f3e` | 5.51.0, 5.51.2 | functions that use the argument scope in an ambiguous way are pinned, then the change is rolled back |
| `707c9782` | 5.51.4 | BigInt modulo by zero is not evaluated |
| `8fa44c8f` | 5.51.4 | parentheses kept around `yield` and `await` used as a template tag |

State of the compressor rows (the parser, printer and scope rows are in their own notes): `be36c87c` (the `builtins` tables and options), `54252bef`, `707c9782` (BigInt), `9fc8a85a` (`??`) and the `args_as_names` change that is all of `18db852c` / `053a8f3e` that survived are reverted in `compress/` (`compress/PORT.md` "Retarget to 5.46.2"); `builtins_pure` and `builtins_ecma` raise `DefaultsError`. Left as differences from 5.46.2, all under `unsafe` or on inputs the corpora do not hold: a fold of `localeCompare` (the port has no ICU collation); the string value of a function expression inside `||` (`function () {} + null || 1`); collapse of a value holding an `unsafe` pure native call (2 of the 779 rollup inputs with `unsafe`, `passes: 2`); `var arguments = arguments` (terser counts the implicit `arguments` in `def.orig.length`, the binder defines it on the first read); an IIFE whose `catch (a) { var a }` is gone keeps its `var a` in terser at `passes: 2` (`compress/dead-code/try_catch_finally`). The other changes of 5.51.4 (`keep_fnames` with destructuring, unicode identifiers) are not the compressor's.

`harness/corpus/sfdc-candidates` has one component per row where a component can show it, and `harness/sfdc/compare.mjs` runs them against the terser in `@lwc/sfdc-lwc-compiler`.

## Mocha test inventory

`npx mocha test/mocha` on the v5.51.4 clone: 37 files, 266 tests run (265 pass, 1 pending). `release.js` defines 4 more, which run only with `TERSER_TEST_ALL` on Node 16 / Linux. `utils.js` is helpers. "Records" are the unique `minify` / `parse` / `print_to_string` calls the recorder saw (see [Method](#method)). "Port" is how many of those byte cases the port's `minify` reproduces today.

| File | Tests | What it tests | Records (replayable) | Port | Harness yield |
| --- | --- | --- | --- | --- | --- |
| `annotations.js` | 3 | Parser sets `_PURE` / `_INLINE` / `_NOINLINE` on the call node | 3 parse | 3/3 | 3 roundtrip (flags themselves: AST assert) |
| `arguments.js` | 6 | `arguments` scoping, `uses_arguments`, AST of default/destructuring/rest params | 15 parse | 15/15 | 15 roundtrip |
| `arrow.js` | 10 | Invalid arrow syntax errors, AST of arrow params, two minify cases | 11 err, 13 parse, 4 minify | 28/28 | 28 |
| `builtins.js` | 1 | Builtins not mangled (`bare_returns`) | 1 minify | 1/1 | 1 |
| `class.js` | 3 | Spread in method params errors, method token positions, class fields | 4 err, 4 parse, 1 minify | 9/9 | 9 (token positions: needs an AST/position dump or source maps) |
| `cli.js` | 22 | `--comments`, `--source-map url=inline`, inline input maps, `--keep-fnames`, `--define`, `-b`/`-f` alias, parse-error printing with caret and tabs, `-o` into a missing directory, `TERSER_DEBUG_DIR`, stdin | CLI | missing | ~19 CLI cases (minus acorn, spidermonkey, debug-dir) |
| `cli-2.js` | 16 | Input map from a JSON string, call mappings, `-o ast`, invalid option syntax (`Supported options`), `-m reserved=[…]`/`false`, `--mangle-props reserved=[in]`, `--module`, `--define a-b` error, `-c defaults=false,conditionals`, `--enclose`, `--wrap`, `--config-file` files list, regex options | CLI | missing | ~15 CLI cases (`-o ast` partial) |
| `comments.js` | 26 | Comment EOL / position errors, comments kept around `return` and IIFEs and after statements, `comments` filter as RegExp / string / boolean / `"some"` / function, shebang never filtered, two `OutputStream`s on one AST | 10 err, 7 parse, 21 minify, 8 print, 3 with a function filter | 41/42 + 4 artifacts | 46 (+3 with a function API) |
| `destructuring.js` | 1 | Same AST for patterns in assignments, declarations, params and arrows | 71 parse | 71/71 | 71 roundtrip |
| `directives.js` | 9 | Tokenizer directive state, which strings are directives, `EXPECT_DIRECTIVE`, semicolons between directives, quote style of directives, implicit strict mode | 2 parse, 31 minify | 33/33 | 33 (tokenizer tests: N/A) |
| `eof.js` | 1 | Every prefix of some programs throws | 5 parse, 107 err | 112/112 | 112 |
| `equivalent-to.js` | 2 | `equivalent_to` on regexes and nested calls | 4 parse | 4/4 | 4 roundtrip (`equivalent_to` itself: internal) |
| `export.js` | 4 | Export forms, invalid `export` / `import` uses (exact messages) | 5 parse, 18 minify | 21/23 | 23 |
| `expression.js` | 1 | `-a ** b` is an error | 8 err | 8/8 | 8 |
| `function.js` | 6 | Binding pattern AST, invalid params, rest initializer, duplicate params in strict mode, `ecma` trailing commas | 6 parse, 34 err | 40/40 | 40 |
| `glob.js` | 7 | CLI globs: extensions, `?`, special characters, no match | CLI | missing | 7 CLI cases |
| `input-sourcemaps.js` | 4 | Input map from Babel, `sourcesContent` copy, relative sources, unmapped segments | 3 minify (sourceMap) | 2/3 code, maps untested | 3 (+ map JSON) |
| `issue-585.js` | 1 | `--comments false` | CLI | missing | 1 CLI case |
| `lhs-expressions.js` | 11 | Destructuring AST in assignments and declarations, spread / rest position errors | 18 parse, 6 err | 20/24 | 24 |
| `line-endings.js` | 4 | LF, CRLF, CR input; line terminators in regexps | 3 minify, 9 err | 12/12 | 12 |
| `minify-file-map.js` | 3 | Object and array input; map `sources`; `includeSources` | 5 minify (multi-file) | supported by current API; earlier replay baseline predates multi-file support | 5 |
| `minify.js` | 37 | Defaults sanity, `minify_sync`, inherited `files` keys, options not mutated, `nameCache` in and out (with dotted access), `format` vs `output`, `mangle.cache`, cache collisions, reserved words, `keep_quoted_props`, `quote_style`, quoted props in dead code, `includeSources`, inline maps (async and sync), multi-file + inline map error, `url=inline`, `max_line_len` with maps, `global_defs` `@` errors, `enclose`, `wrap`, `for await` errors | 80 replayable minify (plus 4 with function options, 2 not reproducible) | 67/80 | 80 (+4 with a function API) |
| `no-mutate-input.js` | 2 | Options object untouched; two runs with one config don't share map state | 2 minify (sourceMap) | 2/2 code, maps untested | 2 |
| `number-literal.js` | 1 | Legacy octal in strict mode is an error | 2 err | 2/2 | 2 |
| `object.js` | 4 | Methods in objects, no `static` in object literals, shorthand printing | 1 minify, 2 err, 1 parse, 1 print | 5/5 | 5 |
| `operator.js` | 2 | Every `[+-] a [+-] [+-] b` mix with `++`/`--` (450 expressions, default and beautify, checked by evaluation) and 455 expected spacings | 700 parse, 1150 print | 1850/1850 | 1850 |
| `release.js` | (4) | Runs `benchmark.cjs` / `jetstream.cjs` with two option sets | — | — | see benchmark below |
| `scope.js` | 2 | `figure_out_scope`, then a partial re-run on reparsed subtrees | 3 parse | 3/3 | 3 roundtrip (scope API: N/A) |
| `size.js` | 3 | `node.size()` of arrows, `using`, dynamic imports | 7 parse | 7/7 | 7 roundtrip (+7 size values with a public `size`) |
| `source-phase-imports.js` | 12 | `import source` / `import defer` from and to ESTree (10); bare `import.source` / `import.defer` errors (2) | 2 err | 2/2 | 2 (10 out of scope) |
| `sourcemaps.js` | 21 | Map version, names, array/object/class literals, `sourceRoot`, `asObject` (async and sync), method/property names, `includeSources: false`, input maps (inline, sectioned, relative), `url=inline`, `max_line_len`, Unicode | 14 minify (sourceMap) | 10/14 code, maps untested | 14 (+ map JSON) |
| `spidermonkey.js` | 11 | ESTree round trips, acorn import, astring | 14 parse, 2 print, 2 minify | 18/18 | 18 incidental (all 11 tests out of scope) |
| `string-literal.js` | 6 | Newline in string is an error, line continuation, octal escapes in and out of strict mode, `\08`, unpaired surrogates | 8 err, 10 parse, 10 print, 2 minify | 30/30 | 30 |
| `template-string.js` | 3 | Invalid template sequences, line terminators become `\n`, `\a` | 6 err, 4 parse, 3 print | 10/13 | 13 |
| `tokens.js` | 2 | Line numbers with CRLF, positions of accessor tokens | 7 parse | 7/7 | 7 roundtrip (positions: needs a position dump or maps) |
| `unicode.js` | 11 | Escaped identifier errors, surrogates in strings, raw characters, quoted keys with non-ID characters per `ecma`, ID_Start/ID_Continue by Unicode version, unpaired surrogates | 14 err, 1 parse, 1 print, 18 minify | 34/34 | 34 |
| `with.js` | 2 | `with` in strict mode is an error; `uses_with` | 1 err, 1 parse | 2/2 | 2 |
| `yield.js` | 6 | Statements after `yield` kept, `yield*;` and `yield\n*` errors, compress of `yield` operands, `yield undefined` | 4 minify, 2 err | 6/6 | 6 |

Totals: 2508 unique replayable records (1175 print, 901 parse ok, 226 parse error, 206 minify), plus 46 CLI tests. The port reproduces 2475. Of the 33 others, 4 are probe artifacts, 1 is multi-file input, and 28 are real ([list](#mocha-probe-failures)).

### Mocha probe failures

| Area | Cases | Detail |
| --- | --- | --- |
| Source map `url` line missing | 8 | `minify.js` 3, `sourcemaps.js` 4, `input-sourcemaps.js` 1. Only `code` was compared. |
| `enclose` / `wrap` | 4 | `minify.js` |
| Parser | 0 | The 12 cases of the first probe (7 accepted, 3 other message, 2 other column) are fixed. |
| Printer | 0 | (default-assign parens and the comment before an IIFE paren are fixed) |
| minify API | 1 | `format` + `output` error (the `global_defs` `@` parse error is thrown now) |

The 4 artifacts are `comments.js` comment-only programs that the test prints with `print_to_string()` and no options. That is terser's read-only stream, which prints no comments, while the probe ran them through `minify`. A harness `print` kind has to keep the two apart (see below).

### Other test assets

| Asset | What it is | Use |
| --- | --- | --- |
| `test/compress.js` `reminify` | After `expect_stdout` passes, re-minifies the input with each of the 9 option sets in `test/ufuzz.json` (copying `keep_fnames` / `keep_classnames` / `keep_fargs` from the case) and checks stdout. | 1307 cases have `expect_stdout`; 9 set `reminify: false`. Of the 9 sets, `{}` is the `default` board set and `{compress:false}` is `mangle`. The other 7 give **~9,100 new byte cases** with terser's bytes as the oracle. This is the largest unrun coverage. |
| `test/benchmark.js` / `.cjs` | Fetches 9 libraries (jquery 3.2.1, angular 1.6.4, mathjs 3.9.0, bootstrap 3.3.7, react 15.3.2, ember 2.11.0, lodash 4.17.4, d3 4.5.0, html-minifier 3.5.7) and runs `bin/terser -mc --timings`. `release.js` adds `-mc toplevel -f webkit` and `-mc keep_fargs=false,pure_getters,unsafe,unsafe_comps,unsafe_math,unsafe_proto -f webkit`. | A bundles-style corpus: 9 inputs × 3 option sets = 27 cases, fetched from pinned npm tarballs like `harness/fetch-bundles.mjs` does. |
| `test/jetstream.cjs` | JetStream through phantomjs | Dead: it returns at once on Node ≥ 8. Skip. |
| `test/ufuzz.js`, `fuzz.cjs`, `ufuzz.json` | Random program generator, checked by running the output | Usable as a differential fuzzer (terser bytes vs port bytes) after the boards. Optional. |
| `test/input/*` (44 files) | Fixtures for the CLI and `minify.js` / `sourcemaps.js` tests: `comments`, `config-file`, `defaults`, `enclose`, `global_defs`, `invalid` (6 parse errors), `issue-*` (inputs, outputs, input maps), `module`, `rename`, `source-maps`, `spidermonkey` | Copy into the mocha / CLI corpus alongside the cases that read them. |
| `test/mutation.sh`, `functional.sh`, `sandbox.js`, `fetch.cjs` | Mutation testing, a functional smoke test, the `expect_stdout` sandbox, an HTTP helper | Not byte oracles. |

## Plan

### (a) Harness extension: mocha expectations as corpus cases

Owner: `harness/` only (`harness/extract-mocha.mjs`, `harness/lib/mocha-recorder/`, `harness/corpus/mocha`, `harness/expected/mocha`, `harness/src/board.rs`).

1. **Record.** Copy the terser clone at the target tag (without `.git`) to a scratch directory and patch three entry points there, never in the cache:
   - `lib/parse.js` `parse`: at nesting depth 0 with a string input, log `{src, options, ok | error {message, line, col, pos}}` and tag the returned toplevel with its source and options (a non-enumerable property).
   - `lib/output.js` `AST_Node#print_to_string`: at depth 0, log `{src, parse_options, format, out}` when the node is a tagged toplevel.
   - `lib/minify.js` `minify` / `minify_sync`: log `{files, options (snapshot before the call), result {code, map, ast?, timings?}, nameCache after, error {name, message, line, col, filename, defs?}}`.
   Serialize RegExp as `{__terser_type:"RegExp"}`, functions as `{__terser_type:"Function", source}` (as `extract-compress.mjs` does), AST values (CLI `--define`) by their print, `undefined` explicitly. A mocha root hook (`--require hooks.cjs`, `beforeEach`) stores `file :: fullTitle` in a global so every record carries its test. Run `npx mocha --require hooks.cjs test/mocha` after `npm ci --ignore-scripts` and `npx rollup --config` in the copy. A prototype of exactly this took about 60 lines of patch and recorded 3707 calls (2571 unique) with all 265 tests still passing.
2. **Replay and filter.** Re-run every record against the pristine clone. Keep it only if it reproduces (drops prints taken after the test changed the tree, and the 3 `minify.js` records that depend on shared state). Drop records with function options unless the board learns them (`KNOWN_FUNCTIONS`). Drop ESTree input.
3. **Case kinds** (one JSON per case, id `mocha/<file>/<n>`):
   - `minify`: `files` (string, array or object), `options`, expected `code`, `map` (string or object as returned), `decoded_map`, `nameCache` after, or the error record. Board sets: `code`, `map`, `name_cache`, `error`. A case scores only the parts terser produced.
   - `print`: `parse(src, parse_options).print_to_string(format)`. The board needs a print-only pipeline. Format options go straight to `OutputStream`, with no `set_shorthand`. An absent `format` is the read-only stream (`codegen::print_without_comments`). This is why the 4 probe artifacts differ from `minify`.
   - `parse_error`: `{message, line, col, pos}`, through the existing canonical error text (add `pos` once the port has it).
   - `parse_ok`: expected = terser `minify(src, {compress:false, mangle:false, parse})`. This turns AST-shape tests into accept-and-roundtrip cases.
4. **Yield**: about 2500 cases now, 29 of them with a `map` part, 5 multi-file, and 7 more once function options have an API.
5. **Reminify sets** (same owner, same extractor family): `harness/oracle.mjs` runs the 7 new `test/ufuzz.json` sets over the 1298 compress cases that have `expect_stdout` and do not set `reminify: false`, applying the runner's `keep_*` copying. That is ~9,100 cases, scored like `default`.
6. **CLI corpus** (after the CLI crate exists): `harness/extract-cli.mjs` lists the command lines of `cli.js`, `cli-2.js`, `glob.js`, `issue-585.js` (46 tests, about 41 in scope) and stores `{argv, stdin, cwd fixtures}` → `{stdout, stderr, exit code, files written}`. Run them in a temp directory with a copy of `test/input`. stderr is compared after removing Node stack frames. The board runs the Rust binary the same way.
7. **Benchmark corpus**: the 9 `test/benchmark.js` libraries from pinned npm tarballs, × 3 option sets (CLI `-mc` semantics: `{compress:{}, mangle:{}}` plus the two `release.js` sets with `format.webkit`), committed expectations, run like `bundles`.

Effort: steps 1-4, M (2-3 days). Step 5, S. Step 6, S once the CLI exists. Step 7, S.

### (b) Implementation tasks

File ownership is disjoint. Each task lands with its board cases from (a).

| Task | Owns | Content | Depends on | Effort |
| --- | --- | --- | --- | --- |
| **P: parser parity** | `parser/`, `ast/src/lib.rs` (`Tok.file` only) | The 12 mocha error cases (rest / spread position, `export;`, `import` / `super` / `this` as names, template `template_cont` errors, `for await` column). `parse.strict` (ASI off, trailing commas). `filename` on tokens and errors, `pos` on errors. `parse.toplevel` (append into an existing toplevel, for multi-file input). Then whatever the mocha `parse_error` corpus finds. | (a) for the corpus; can start from the list above | M |
| **G: codegen fixes and mapping hooks** | `codegen/` | The two printer bugs are fixed. The `add_mapping` points and flush rules of `output.js` (per-class `add_source_map`, the explicit `self.end` mappings, name resolution, `max_line_len` shifting, UTF-16 columns). The output is a list of `{gen_line, gen_col, token file/line/col, name}`. No effect on `code`. | — | S (bugs) + M (mappings) |
| **S: source map crate** | new `sourcemap/` crate | gen-mapping encoder: VLQ, segment order, names and sources tables, `toJSON` key order, `toDecodedMap`, `clean()`. trace-mapping consumer: `originalPositionFor` (greatest lower bound), sectioned maps, `sourcesContent`. Inline map reading (the `sourceMappingURL` regex) and base64 data URLs. Unit tests against the JS libraries, run as a small oracle. | — | M |
| **M: minify API** | `terser/` (new `options.rs`, `lib.rs`), `scope/src/lib.rs` + `scope/src/propmangle.rs` (cache output only) | `DefaultsError` tables for every section, with `defs` (taken from terser's `defaults()` calls; `tools/terser.d.ts` is the checklist). `output`+`format` error. `format.ast` / `format.code`. `timings` keys. `nameCache` written back (vars and props). `enclose` / `wrap` (parse the wrapper, splice the body where the `$ORIG` directive is). `global_defs` `@` parse errors. Multi-file input (`Files::Single` / `Array` / `Map`, inherited-key rule, `no source file given`). `minify_ast`. Error shape with `filename`, `pos`, `defs`. Then wire `sourceMap` (filename, root, content incl. `"inline"`, includeSources, url, asObject) to G + S and return `map` / `decoded_map`. | P (`toplevel`, `filename`) for multi-file; G + S for maps | M, then S for the maps wiring |
| **C: CLI** | new `cli/` crate (bin `terser`, alias `uglifyjs`) | commander-compatible argv (bundled short flags, optional values, `--no-*`), `parse_js` option strings (through `parser::parse_expression` and `codegen`), `--config-file`, globs, stdin, `-o` with mkdir and `.map`, `--source-map` incl. `base`, `--name-cache`, `--timings`, `--define`, `--enclose`, `--wrap`, `--ecma` mapping, the `Parse error at` caret printer, `ERROR:` fatal formatting and exit codes, `--help`, `options`, `-V`. Defer `-o ast`. | M (all minify options); harness (a) step 6 | M-L |
| **F: callbacks** | `terser/` API surface plus small hooks in `compress/` (`pure_funcs`, `top_retain`), `codegen/` (`comments`), `scope/` (`nth_identifier`) | Rust closures for the function-valued options. A JS-regex compatible engine (e.g. `fancy-regex` or `regress`) for RegExp options. Last, because it touches several crates. | M, G | M |

Suggested order: run P, G (bugs), S and harness (a) steps 1-5 in parallel now. M follows P. The G mapping work and the M sourceMap wiring then go together, followed by a `sourcemap` board set: every existing corpus with `sourceMap: {includeSources: true}`, comparing map JSON. That set is where the token-provenance tail will show. C starts once M's option surface is stable, and F comes last.

## Method

- **Record and replay.** Described in plan step (a) 1-2. The recorder wrapped `parse`, `print_to_string`, `minify` and `minify_sync` in a scratch copy of the clone and ran the full mocha suite (265 passing, as unpatched). The replay ran every unique record against the pristine clone and kept the reproducible ones.
- **Port check.** Each kept record became `(src, minify options) → expected` and went through `terser/examples/try` (`cargo build --profile fast -p terser --example try`): `print` as `{compress:false, mangle:false, parse, format}`, `parse_*` as `{compress:false, mangle:false, parse}`, `minify` as recorded. Only `code` (or the error message, line and col) was compared.
- **Option spot checks.** 37 hand-written `minify()` calls on terser and the port: unknown keys in every section, `ecma: 6`, `parse.strict`, `parse.expression`, `timings`, `format.ast` / `code`, `sourceMap: true`, `nameCache`, `global_defs` `@`, `max_line_len`, `preserve_annotations`, shorthands. The DIFF rows are the missing items in the minify table.
- No compressor code was changed. The probe scripts lived in the session scratchpad and are not committed. Plan step (a) 1 is enough to rebuild them.
