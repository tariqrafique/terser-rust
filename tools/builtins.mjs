// node tools/builtins.mjs > scope/src/builtins.txt
//
// terser 5.46.2 lib/propmangle.js `find_builtins`: the property names
// `mangle.properties` never mangles unless `builtins: true`. `tools/domprops.js`
// plus the own property names of the standard constructors and their
// prototypes in this Node (the oracle's), sorted, one per line.
import "./oracle-check.mjs";
import path from "path";
import { fileURLToPath, pathToFileURL } from "url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { domprops } = await import(
    pathToFileURL(path.join(root, "oracle/node_modules/terser/tools/domprops.js")).href
);

const reserved = new Set();
const add = (name) => reserved.add(name);
domprops.forEach(add);
const objects = {};
for (const g of ["Symbol", "Map", "Promise", "Proxy", "Reflect", "Set", "WeakMap", "WeakSet"]) {
    objects[g] = globalThis[g] || function () {};
}
["null", "true", "false", "NaN", "Infinity", "-Infinity", "undefined"].forEach(add);
[
    Object, Array, Function, Number, String, Boolean, Error, Math, Date, RegExp, objects.Symbol,
    ArrayBuffer, DataView, decodeURI, decodeURIComponent, encodeURI, encodeURIComponent, eval,
    EvalError, Float32Array, Float64Array, Int8Array, Int16Array, Int32Array, isFinite, isNaN,
    JSON, objects.Map, parseFloat, parseInt, objects.Promise, objects.Proxy, RangeError,
    ReferenceError, objects.Reflect, objects.Set, SyntaxError, TypeError, Uint8Array,
    Uint8ClampedArray, Uint16Array, Uint32Array, URIError, objects.WeakMap, objects.WeakSet,
].forEach((ctor) => {
    Object.getOwnPropertyNames(ctor).map(add);
    if (ctor.prototype) Object.getOwnPropertyNames(ctor.prototype).map(add);
});
const names = [...reserved].sort();
for (const n of names) {
    if (n.includes("\n")) throw new Error("newline in a property name");
}
process.stdout.write(names.join("\n") + "\n");
