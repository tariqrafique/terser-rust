# sfdc candidates

Nineteen small Lightning Web Components, written for this project (original code; none of it comes from a customer or a vendor), that exercise the places where terser 5.46.2 and 5.51.4 behave differently, and the places where the port's output differs from terser's. Each directory is `<name>/<name>.js` and `<name>/<name>.html`; the template is the one-liner `<div>{label}</div>`.

They are not a board corpus. `harness/sfdc/compare.mjs` compiles them with `@lwc/sfdc-lwc-compiler` 15.0.11, which minifies with terser 5.46.2 and the options `{compress: true, mangle: true, sourceMap: false, format: {wrap_func_args: false}}` (no `module` flag), once with that terser and once with the port, and reports every component whose output or compile status differs. See `harness/sfdc/README.md`.

| Component | What it exercises | terser change between 5.46.2 and 5.51.4 |
| --- | --- | --- |
| `nullishLabel` | `??` as a condition and as an operand of `?:` | `9fc8a85a`: 5.46.2 treats `a ?? b` as boolean, so `(x == null ? null : x.Name) ?? y` becomes `(null != x && x.Name) ?? y`, which is `false` where the source has `null`, and the fallback `y` is never used |
| `bigIntConst` | `2n ** 64n - 1n`, `2n ** 10n` constants | `54252bef`: 5.46.2 folds BigInt `**` (`/ 1024n`); 5.51.4 does not |
| `bigIntModZero` | `1n % 0n` in a method | `707c9782`: 5.46.2 throws `Division by zero`, so the compile fails; 5.51.4 leaves the expression |
| `awaitTag` | ``(await p)`...` `` | `8fa44c8f`: 5.46.2 drops the parentheses, which changes the meaning |
| `yieldTag` | ``(yield tag)`...` `` | `8fa44c8f`, as above |
| `newTagged` | ``new (f`x`)()`` | `af7bdce1`: 5.46.2 prints ``new f`x` ``; 5.51.4 keeps the parentheses |
| `unicodeProps`, `unicodeEscProps` | Property names that 5.46.2's identifier tables do not know (U+1C80, U+0860, and U+A7C0 in `unicodeProps`) | `deacc52c`: 5.46.2 throws `Unexpected character`, so the compile fails; 5.51.4 parses them |
| `unicodeOldProps` | Property names from old Unicode (`é`, `ж`, `名前`) | none; the control for the two above |
| `dynImportThen` | `import('c/formatter').then(...)` | `49168cd7`, `e0de62a2`, `067113de`: dynamic `import()` is its own node; the visible difference is in large chunks, not in this component |
| `importDefer`, `importSource` | `import defer * as ns`, `import source m` | `702926fd`: terser 5.51.4 parses them. The package's own parser (Babel) rejects both before terser runs, so every backend fails with the same diagnostic; kept for the compile-status path |
| `keepFnamesDestructure` | Function and arrow defaults in destructuring | `1fd21343`: a crash with `mangle.keep_fnames`, which the package does not set; here it is a printing test |
| `builtinsPure` | Calls to pure built-ins (`new Set`, `Math.floor`, `'abc'.endsWith`, ...) | `be36c87c`: new `builtins` options; no difference under the default options |
| `defaultArgsClosure`, `defaultArgsReassign`, `defaultArgsReset` | A closure in a default parameter that reads a parameter the body reassigns | `18db852c` pinned such functions and `053a8f3e` rolled that back: no net change between the tags. The port differs from both (see `harness/corpus/default-args`) |
| `defaultArgsArrow` | An arrow function as a default value | as above (parentheses the port adds) |
| `defaultArgsShadow` | A body-level `const` with the name of the outer constant the default value reads | as above: terser keeps a reference to the dropped outer constant; the port keeps the constant |

The component names are the names of the fixtures, not products. The sources import only `lwc`; `c/formatter` and `c/wasmlib` are external imports that are never resolved.
