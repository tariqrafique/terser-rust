# Default parameters: known differences

Small inputs on which the port's output differs from terser's, all of them about a function whose parameter list has a default value (`b = () => a`). terser 5.46.2 and 5.51.4 print the same bytes for every file here (the change `18db852c` pinned such functions and `053a8f3e` rolled it back), so these are port bugs under either target, not version differences.

They are in no gate. `tools/default-args.sh` runs terser (the oracle, 5.46.2) and the port on each file and prints SAME or DIFF, and for the inputs that print something, what the source, terser's output and the port's output print. It always exits 0. The same shapes occur in `harness/corpus/sfdc-candidates/defaultArgs*`, where `harness/sfdc/compare.mjs` reports them as BYTES differences.

Options for all rows: `{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}` (what `@lwc/sfdc-lwc-compiler` passes).

## 1. The port drops a body assignment to a parameter that a default value closes over (miscompile)

The default value is a closure over parameter `a`; the body assigns `a` and then calls the closure. terser keeps `a=2`; the port removes it as if nothing read `a` afterwards, so the closure sees the old value.

| File | terser | port |
| --- | --- | --- |
| `reassign.js` | `function f(n,r=()=>n){return n=2,r()}` | `function f(n,r=(()=>n)){return r()}` |
| `reassign-arrow-fn.js` | `(o,t=()=>o)=>(o=2,t())` | `(o,t=(()=>o))=>t()` |
| `reassign-run.js` | `function f(n,o=function(){return n}){return n=2,o()}` | `function f(n,o=function(){return n}){return o()}` |
| `reassign-run-arrow.js` | `function normalize(n,o=()=>n){return n="n/a",o()}` | `function normalize(n,o=(()=>n)){return o()}` |

`reassign-run.js` and `reassign-run-arrow.js` print: the source and terser print `2` and `n/a`; the port's output prints `1` and an empty line. The assignment survives when something else reads the parameter (`reassign-log.js`) or when it is conditional (`reassign-branch.js`).

## 2. The port parenthesises an arrow or async arrow used as a default value (same meaning, different bytes)

terser prints `r=()=>n`, `a=async()=>3`, `c=n=>n?1:2`; the port prints `r=(()=>n)`, `a=(async()=>3)`, `c=(n=>n?1:2)`. A `function` or `class` value is not parenthesised. This applies to a default in a parameter list, in an object pattern and in an array pattern.

Files: `read.js`, `reassign-log.js`, `reassign-branch.js`, `arrow-defaults.js`, `default-kinds.js`. Every arrow default in sections 1 and 3 also has it (not `reassign-run.js`, whose default is a `function`).

## 3. terser's own miscompile that the port does not reproduce

In a function with parameter expressions the body is a scope of its own, but terser's scope analysis puts the parameters and the body in one scope. A default value that reads an outer `exp`, in a function whose body declares its own `exp`, is taken to read the body's `exp`, and both are mangled to the same name (`t`). The printed `o=t` no longer reads the outer constant: `t` is not defined where the default value runs (a `ReferenceError`, or a global). The port resolves the name correctly and prints a correct program. The output has to match terser's bytes, so these are failures of the port too.

| File | terser | port |
| --- | --- | --- |
| `shadow-const.js` | `const exp=o=>1;export function smooth(o=t){const t=o(10);return t}` | `const exp=o=>1;export function smooth(o=exp){return o(10)}` |
| `shadow-var.js` | `var exp=r=>1;export function smooth(r=o){var o=r(10);return o}` | `var exp=e=>1;export function smooth(e=exp){return e(10)}` |
| `redeclare.js` | `export function f(n,r=()=>n){return n=1,r()}` | `export function f(n,r=(()=>n)){return r()}` |

`redeclare.js` is the second kind of case: the body's `var x` is a separate binding, so the source returns `undefined`; terser's output returns `1` and the port's returns `undefined`.

## Controls

`control-outer-const.js` and `control-redeclare.js` print the same bytes under terser and the port: a default value that reads an outer constant the body does not shadow, and `var a` redeclaring a parameter that a default value reads.
