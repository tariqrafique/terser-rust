# sfdc harness

The port must match terser **5.46.2**, the version `@lwc/sfdc-lwc-compiler` 15.0.11 pins (`"terser": "~5.46.0"`). This harness runs that package's own `compile()` on LWC components twice, once minified by the terser the package ships and once by the port, and reports every component whose output bytes or compile status differ. It checks the port where it is used: the package's options (`{compress: true, mangle: true, sourceMap: false, format: {wrap_func_args: false}}`, no `module` flag) on whatever the rest of the compiler pipeline (Babel, Rollup, the LWC compiler) hands to terser. The object is in `dist/compiler/plugins/minify.js` (`minifyWithTerser`); it is the only call into terser in the package and its `@lwc` dependencies, and nothing merges or adds options. `sourceMap` is the compiler's `sourcemap` output option (`false` unless the caller sets it), the plugin is added only when `minify` is true, and the SWC path (`enableSWCMinification`) falls back to the same terser call. The board set `lwc-rollup` and `tools/rollup-check.py` use this object.

Nothing here is a board gate. The board compares the port with `oracle/` (terser 5.46.2 from the npm tarball); this compares it with the package's actual run.

```
harness/sfdc/setup.sh                      # install the package into harness/sfdc/.cache/pkg
node harness/sfdc/compare.mjs              # the committed candidates, harness/corpus/sfdc-candidates
node harness/sfdc/compare.mjs --lbc        # lightning-base-components, fetched from npm
node harness/sfdc/compare.mjs --dir <components dir> [--namespace c]
```

`compare.mjs` runs `setup.sh` itself when the cache is missing or out of date. Node 20 or later and network access to the npm registry are needed for the first run, and the port's `try` example: `cargo build --release -p terser --example try` (`target/fast/examples/try` is used if there is no release build; `--port-bin PATH` names another).

## What setup.sh does

1. Copies `package.json` and `package-lock.json` (committed) to `harness/sfdc/.cache/pkg` and runs `npm ci` there. The lockfile pins `@lwc/sfdc-lwc-compiler` 15.0.11 with its dependencies and the peers it needs (`@lwc/compiler`, `@lwc/errors`, `@lwc/shared` and `@lwc/template-compiler`, 9.6.1), and an `overrides` entry fixes terser at 5.46.2 for the one copy it installs.
2. Checks that exactly one terser is installed and that it is 5.46.2, then moves it to `node_modules/terser-orig`.
3. Installs `shim/index.js` as `node_modules/terser`. The package's minify plugin calls `require("terser").minify(code, options)`; the shim hands the call to the backend named by `TERSER_BACKEND`:

| Backend | Who minifies |
| --- | --- |
| `orig` | `terser-orig`, the package's own terser (`dist/bundle.min.js`). The reference. |
| `oracle` | `oracle/node_modules/terser/main.js`, the ES module sources `harness/expected` is made from. |
| `port` | The port's `try` example, run as a child process per call (`PORT_TRY`). A `MinifyError` becomes a thrown error with the same name, message, line and column, so the package reports it as it reports terser's; a crash or abort becomes a `PortCrash`. |

The cache is gitignored. `setup.sh --force` rebuilds it from scratch.

## compare.mjs

```
node harness/sfdc/compare.mjs [--dir COMPONENTS | --lbc] [--ref orig|oracle] [--names a,b] [--namespace lightning]
                              [--type internal] [--out DIR] [--port-bin PATH] [--jobs 2] [--all]
```

`COMPONENTS` is a directory of `<name>/<name>.js` component folders (everything in a folder is passed to the compiler except `__tests__`, `__examples__`, `__snapshots__`, `__mocks__`, `__docs__` and `node_modules`). Each component is compiled as a bundle `{type, name, namespace}` (`internal` and `lightning` by default; give `--namespace c` for application components) with `minify: true`. The reference and the port run in two processes at once (`--jobs 1` for one after the other) and write their output under `harness/sfdc/.cache/out/<backend>/<name>.js` with a `status.json`. Then each component is classified:

| Class | Meaning |
| --- | --- |
| identical | Both compiled and the code is the same bytes. |
| failed the same way | Both failed with the same diagnostic (for example a Babel syntax error before terser runs). |
| `BYTES` | Both compiled; the code differs. The first differing byte and a window around it are printed. |
| `STATUS` | One compiled and the other did not (for example terser 5.46.2 throws on `1n % 0n` and the port does not). The diagnostic of the one that failed is printed. |
| `FAILMSG` | Both failed, with different diagnostics. |

The exit status is 1 when any component is not identical or a same-way failure. `--all` also lists those that match. `--ref oracle` compares with the repo's oracle install instead of the package's terser; the two are the same terser version, so the classes should agree.

## Component sources

- `harness/corpus/sfdc-candidates` (the default): nineteen small components written for this project, each on a place where terser 5.46.2 and 5.51.4 differ or where the port is known to be wrong; see its README.
- `--lbc`: `lightning-base-components` 1.28.19-alpha (the version `harness/lwc` pins; the tarball sha1 is checked), fetched with `npm pack` into `harness/sfdc/.cache/lbc`. 192 components, about 45 s. 191 compile; the one that does not fails the same way under every backend.
- Any other directory, for example a clone of one of the Trailhead sample apps: `git clone https://github.com/trailheadapps/ebikes-lwc /tmp/ebikes-lwc` then `--dir /tmp/ebikes-lwc/force-app/main/default/lwc --namespace c`. Components from outside this repository are fetched at run time and never committed; they are not ours to redistribute.

## Related

`harness/corpus/default-args` holds small inputs for the default-parameter bugs the candidates found, with `tools/default-args.sh` to run them (informational, in no gate).
