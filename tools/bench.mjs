// node tools/bench.mjs [--runs N] [--opts JSON] [--json] FILE... : terser 5.46.2 (the oracle)
// `minify` on each file N times in-process after one warm-up run; median wall time and the
// median of each `timings` phase (parse, rename, compress, scope, mangle, properties, format).
// The Rust side is `target/release/examples/bench`; `tools/bench.sh` prints both.
import "./oracle-check.mjs";
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { minify } = await import(path.join(root, "oracle/node_modules/terser/main.js"));

const LWC_ROLLUP = '{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false},"module":true}';
let runs = 10;
let opts = LWC_ROLLUP;
let json = false;
const files = [];
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--runs" || a === "-n") runs = +argv[++i];
  else if (a === "--opts") opts = argv[++i];
  else if (a === "--json") json = true;
  else files.push(a);
}
opts = JSON.parse(opts);

const median = (v) => {
  v = [...v].sort((a, b) => a - b);
  const n = v.length;
  return n === 0 ? 0 : n % 2 ? v[(n - 1) / 2] : (v[n / 2 - 1] + v[n / 2]) / 2;
};

for (const file of files) {
  const src = fs.readFileSync(file, "utf8");
  const o = () => ({ ...structuredClone(opts), timings: true });
  const warm = await minify(src, o());
  const totals = [];
  const phases = new Map();
  for (let i = 0; i < runs; i++) {
    const t0 = process.hrtime.bigint();
    const r = await minify(src, o());
    totals.push(Number(process.hrtime.bigint() - t0) / 1e6);
    for (const [k, v] of Object.entries(r.timings || {})) {
      if (k === "total") continue;
      if (!phases.has(k)) phases.set(k, []);
      phases.get(k).push(v * 1e3);
    }
  }
  const ph = Object.fromEntries([...phases].map(([k, v]) => [k, median(v)]));
  const total = median(totals);
  if (json) {
    console.log(JSON.stringify({ file, bytes: Buffer.byteLength(src), out: Buffer.byteLength(warm.code), runs, ms: total, phases: ph }));
  } else {
    const s = Object.entries(ph).map(([k, v]) => `${k}=${v.toFixed(1)}`).join(" ");
    console.log(`${total.toFixed(1).padStart(9)} ms  ${String(Buffer.byteLength(src)).padStart(8)} B  ${file}\n             ${s}`);
  }
}
