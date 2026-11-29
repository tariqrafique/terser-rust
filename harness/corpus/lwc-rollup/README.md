# LWC rollup inputs

The strings `@rollup/plugin-terser` passes to `terser.minify` when each LWC sample component is bundled. The board and `tools/rollup-check.py` minify them with the options of `@lwc/sfdc-lwc-compiler` (see Options). Rebuild with:

```
node harness/lwc-rollup/build.mjs
```

A second run on the same machine must reproduce every input sha256. Downloads stay in gitignored `harness/lwc/.cache` and `harness/lwc-rollup/.cache`.

## Pins

| Package | Version |
| --- | --- |
| rollup | 4.63.5 |
| `@lwc/rollup-plugin` | 9.5.3 |
| `@rollup/plugin-terser` | 1.0.2 |
| terser | 5.46.2, the same `main.js` bytes as `oracle/node_modules/terser` |
| `@lwc/engine-dom`, `@lwc/synthetic-shadow`, `@lwc/wire-service` | 9.5.3 |
| `lightning-base-components` | 1.28.19-alpha, sha1 `7b045bfad4bf794341758e5573eb4b71f4a1e12f` |
| base-components-recipes | `9c5f95d4e0cd5434a2b8373405e4f6c7657c88e8` |
| LWC | `b9e8007f9810edb59596536b596f80ca6c0d3fab` |

Node is v22.23.5. `npm ls terser` in `harness/lwc-rollup` must show 5.46.2 only. The worker calls `minify` from `oracle/node_modules/terser/main.js` through `terser-wrap.mjs`.

## Rollup config

Each component is its own entry. `lwc()` is called with no options. Output `format` is omitted. Rollup 4.63.5 maps that to `es`. `inlineDynamicImports` stays off, so dynamic imports remain separate chunks.

`lwc` resolves to `@lwc/engine-dom` and is bundled. It is not external. Recipe entries are symlinks at `harness/lwc-rollup/.cache/recipe-modules/c/<name>`, so the resolver finds `c/<name>`. LBC entries are the files inside `lightning-base-components`. Platform specifiers the resolver does not know stay external.

## Options

Two option sets are in play, and they differ by one key.

The build script passes this object to the terser plugin (the manifest's `minify_options_stated`):

```js
{ compress: true, mangle: true, sourceMap: false, format: { wrap_func_args: false } }
```

For an `es` bundle the plugin adds `module: true` before calling `minify` (`minify_options_added_by_plugin`, `minify_options_received`). That is how the inputs were captured, and what `build.mjs` checks the plugin's return against.

The board set `lwc-rollup` and `tools/rollup-check.py` use the stated object only, without `module`: exactly what `@lwc/sfdc-lwc-compiler` 15.0.11 passes to terser's `minify` (`dist/compiler/plugins/minify.js`, `minifyWithTerser`, where `sourceMap` is the compiler's `sourcemap` output option, `false` by default). With `module` off, terser does not set `toplevel`, so top-level names are neither mangled nor dropped, and the `"use strict"` directive is not added. The inputs are the `es` chunks rollup gives the plugin (top-level `import` and `export`), not the AMD bundles the compiler gives terser; terser 5.46.2 parses `import` and `export` in a script, so none of the 779 inputs is rejected under these options. `harness/expected/lwc-rollup` holds terser 5.46.2's output for them under the stated object (779 code records, no error records).

## Counts

A second run reproduced every input sha256. The corpus was first built with terser 5.51.4 and rebuilt with 5.46.2: all 779 input sha256 values are the same, so the inputs do not depend on the terser version. 444 file names changed, because rollup puts a hash of the minified output in the chunk name, and `plugin_sha256` changed for 74 inputs (the ones whose terser output differs between the two versions, all containing a dynamic `import()`).

- 339 components attempted, 335 bundled, 4 failed
- 779 chunk inputs, 779 unique sha256 values
- input bytes min 50, median 353819, max 2543344, total 319015321
- 296 inputs contain the engine marker `$$lwc-synthetic-mode`
- 518 inputs contain a hash placeholder
- 0 plugin returns equal the final chunk
- 779 oracle outputs with `module: true` (what `build.mjs` runs) equal the plugin `renderChunk` return; `harness/expected` is made without `module`, so those records are not that return

The engine sits inside the component chunk, mixed with that component. It is not a separate input repeated byte for byte, so the unique count equals the file count. The board still drops duplicate input sha256 values. This tree has none.

## Files

Each file under `inputs/<group>/<namespace>/<name>/` is one `minify` argument. The bytes are unchanged. The file name is the final rollup chunk name.

Rollup's `renderChunk` code contains hash placeholders `!~{n}~`. Terser leaves them in place. Rollup substitutes the real chunk hash after the plugin returns, then appends a trailing newline. `plugin_sha256` is the plugin return. `final_sha256` is the chunk rollup emits after that.

Four components do not bundle with those defaults. The manifest lists them under `failures` and they have no inputs.

- `lbc-recipes/c/registerWireMocks` imports `register` from `lwc`. `@lwc/engine-dom` does not export it.
- `lbc/lightning/datatable`, `lbc/lightning/multiColumnSortingModal`, and `lbc/lightning/treeGrid` use `lwc:is`. The plugin leaves dynamic components off, and the compiler rejects them.
