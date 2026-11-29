// node harness/sfdc/compile-all.mjs --backend orig|oracle|port --dir COMPONENTS --out OUTDIR
//        [--namespace lightning] [--type internal] [--names a,b,c]
//
// Compile every component directory <COMPONENTS>/<name>/ (one that holds <name>.js) with the
// compile() of @lwc/sfdc-lwc-compiler, minify on, minifying through the terser backend
// (see shim/index.js) named by --backend. Writes OUTDIR/<name>.js for every component that
// compiled and OUTDIR/status.json with one record per component:
//   { ok: true, bytes }  |  { ok: false, diags: [...] }  |  { ok: false, threw: "..." }
// harness/sfdc/compare.mjs runs this once per backend and compares the outputs.
import { createRequire } from "module";
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const here = path.dirname(fileURLToPath(import.meta.url));
const pkgDir = path.join(here, ".cache/pkg");

const args = {};
for (let i = 2; i < process.argv.length; i += 2) {
    const key = process.argv[i];
    if (!key.startsWith("--")) throw new Error("unexpected argument " + key);
    args[key.slice(2)] = process.argv[i + 1];
}
const backend = args.backend;
if (!["orig", "oracle", "port"].includes(backend)) throw new Error("--backend orig|oracle|port");
if (!args.dir || !args.out) throw new Error("--dir and --out are required");
const dir = path.resolve(args.dir);
const out = path.resolve(args.out);
const namespace = args.namespace || "lightning";
const type = args.type || "internal";
const only = args.names ? new Set(args.names.split(",")) : null;

if (!fs.existsSync(path.join(pkgDir, "node_modules/@lwc/sfdc-lwc-compiler"))) {
    throw new Error("the sfdc cache is missing; run harness/sfdc/setup.sh");
}
// The shim reads this when the package first calls require("terser").
process.env.TERSER_BACKEND = backend;

const require = createRequire(path.join(pkgDir, "/"));
const { compile } = require("@lwc/sfdc-lwc-compiler");

// Files of one component: everything under its directory except test and example folders.
const SKIP = /^(__examples__|__tests__|__snapshots__|__mocks__|__docs__|node_modules)$/;
function collect(root) {
    const files = {};
    const walk = (d, rel) => {
        for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
            if (e.isDirectory()) {
                if (!SKIP.test(e.name)) walk(path.join(d, e.name), rel + e.name + "/");
            } else if (e.isFile()) {
                files[rel + e.name] = fs.readFileSync(path.join(d, e.name), "utf8");
            }
        }
    };
    walk(root, "");
    return files;
}

fs.mkdirSync(out, { recursive: true });
const names = fs.readdirSync(dir)
    .filter((n) => fs.existsSync(path.join(dir, n, n + ".js")) && (!only || only.has(n)))
    .sort();
const status = {};
const t0 = Date.now();
for (const name of names) {
    try {
        const res = await compile({
            bundle: { type, name, namespace, files: collect(path.join(dir, name)) },
            compilerConfigs: [{ outputConfig: { minify: true, sourcemap: false } }],
        });
        if (res.results) {
            fs.writeFileSync(path.join(out, name + ".js"), res.results[0].code);
            status[name] = { ok: true, bytes: res.results[0].code.length };
        } else {
            status[name] = { ok: false, diags: res.diagnostics.map((d) => String(d.message)).slice(0, 3) };
        }
    } catch (e) {
        status[name] = { ok: false, threw: String((e && e.message) || e).slice(0, 400) };
    }
}
fs.writeFileSync(path.join(out, "status.json"), JSON.stringify(status, null, 1) + "\n");
const ok = Object.values(status).filter((s) => s.ok).length;
console.log(`${backend}: ${names.length} components, ${ok} compiled, ${((Date.now() - t0) / 1000).toFixed(1)} s`);
