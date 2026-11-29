// node harness/sfdc/compare.mjs [--dir COMPONENTS | --lbc] [--ref orig|oracle] [--names a,b] [--out DIR]
//        [--namespace lightning] [--type internal] [--port-bin PATH] [--jobs 2] [--all]
//
// Compile every component under COMPONENTS (default harness/corpus/sfdc-candidates) through the
// @lwc/sfdc-lwc-compiler package twice, once with the terser the package ships (--ref orig,
// 5.46.2) and once with the Rust port, and compare the two runs:
//   BYTES   both compiled, the minified code differs (the first differing byte is shown)
//   STATUS  one compiled and the other did not
//   FAILMSG both failed, with a different diagnostic
// A component that fails identically under both is not a difference. Exit status 1 when anything
// differs. --ref oracle compares against oracle/node_modules/terser/main.js instead (the sources
// harness/expected is made from; the package runs dist/bundle.min.js).
//
// COMPONENTS is any directory of <name>/<name>.js component folders: harness/corpus/sfdc-candidates,
// lightning-base-components' src/lightning, a force-app/main/default/lwc folder. Components from
// outside this repo are not ours to redistribute: fetch them at run time, never commit them.
// --lbc fetches lightning-base-components (the version harness/lwc pins) from npm into
// harness/sfdc/.cache/lbc and compares src/lightning.
import { createHash } from "crypto";
import { execFileSync, spawn, spawnSync } from "child_process";
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");

const flags = new Set(["all", "lbc"]);
const args = {};
for (let i = 2; i < process.argv.length; i++) {
    const key = process.argv[i];
    if (!key.startsWith("--")) throw new Error("unexpected argument " + key);
    if (flags.has(key.slice(2))) args[key.slice(2)] = true;
    else args[key.slice(2)] = process.argv[++i];
}
// lightning-base-components at the version and tarball sha1 harness/lwc/build-sample.mjs pins.
const LBC_VERSION = "1.28.19-alpha";
const LBC_SHA1 = "7b045bfad4bf794341758e5573eb4b71f4a1e12f";

function fetchLbc() {
    const cache = path.join(here, ".cache/lbc");
    const src = path.join(cache, "package/src/lightning");
    if (fs.existsSync(src)) return src;
    fs.mkdirSync(cache, { recursive: true });
    const tgz = path.join(cache, `lightning-base-components-${LBC_VERSION}.tgz`);
    if (!fs.existsSync(tgz)) {
        execFileSync("npm", ["pack", "--loglevel=error", `lightning-base-components@${LBC_VERSION}`, "--pack-destination", cache], { stdio: ["ignore", "ignore", "inherit"] });
    }
    const sha1 = createHash("sha1").update(fs.readFileSync(tgz)).digest("hex");
    if (sha1 !== LBC_SHA1) throw new Error(`lightning-base-components tarball sha1 is ${sha1}, expected ${LBC_SHA1}`);
    execFileSync("tar", ["-xzf", tgz, "-C", cache]);
    return src;
}

const dir = path.resolve(args.lbc ? fetchLbc() : args.dir || path.join(root, "harness/corpus/sfdc-candidates"));
const ref = args.ref || "orig";
if (!["orig", "oracle"].includes(ref)) throw new Error("--ref orig|oracle");
if (ref === "oracle") {
    const pkg = path.join(root, "oracle/node_modules/terser/package.json");
    const version = fs.existsSync(pkg) ? JSON.parse(fs.readFileSync(pkg, "utf8")).version : "missing";
    if (version !== "5.46.2") throw new Error(`oracle/node_modules/terser is ${version}, expected 5.46.2: run npm ci in oracle/`);
}
const outRoot = path.resolve(args.out || path.join(here, ".cache/out"));

function portBinary() {
    if (args["port-bin"]) return path.resolve(args["port-bin"]);
    for (const profile of ["release", "fast"]) {
        const p = path.join(root, "target", profile, "examples/try");
        if (fs.existsSync(p)) return p;
    }
    throw new Error("no port binary; run: cargo build --release -p terser --example try");
}
const bin = portBinary();

// The package and its shim, installed on first use.
const setup = spawnSync(path.join(here, "setup.sh"), [], { stdio: ["ignore", "ignore", "inherit"] });
if (setup.status !== 0) process.exit(setup.status || 1);

function runBackend(backend) {
    const out = path.join(outRoot, backend);
    fs.rmSync(out, { recursive: true, force: true });
    const childArgs = [
        path.join(here, "compile-all.mjs"),
        "--backend", backend, "--dir", dir, "--out", out,
        ...(args.namespace ? ["--namespace", args.namespace] : []),
        ...(args.type ? ["--type", args.type] : []),
        ...(args.names ? ["--names", args.names] : []),
    ];
    const env = {
        ...process.env,
        PORT_TRY: bin,
        TERSER_ORACLE_MAIN: path.join(root, "oracle/node_modules/terser/main.js"),
    };
    return new Promise((resolve, reject) => {
        const child = spawn(process.execPath, ["--max-old-space-size=4096", ...childArgs], { env, stdio: ["ignore", "pipe", "inherit"] });
        let log = "";
        child.stdout.on("data", (d) => (log += d));
        child.on("exit", (code) => (code === 0 ? resolve({ out, log: log.trim() }) : reject(new Error(backend + " exited " + code))));
    });
}

const jobs = Number(args.jobs || 2);
let runs;
if (jobs > 1) runs = await Promise.all([runBackend(ref), runBackend("port")]);
else runs = [await runBackend(ref), await runBackend("port")];
for (const r of runs) console.log(r.log);

const sa = JSON.parse(fs.readFileSync(path.join(runs[0].out, "status.json"), "utf8"));
const sb = JSON.parse(fs.readFileSync(path.join(runs[1].out, "status.json"), "utf8"));
const names = Object.keys(sa).sort();

function firstDiff(a, b) {
    let i = 0;
    while (i < a.length && i < b.length && a[i] === b[i]) i++;
    const win = (s) => JSON.stringify(s.slice(Math.max(0, i - 50), i + 70));
    return `byte ${i}\n    ${ref}:  ${win(a)}\n    port: ${win(b)}`;
}
function failure(s) {
    return s.threw ? "threw: " + s.threw : (s.diags || []).join(" | ");
}

const counts = { same: 0, sameFail: 0, BYTES: 0, STATUS: 0, FAILMSG: 0 };
const diffs = [];
for (const name of names) {
    const a = sa[name];
    const b = sb[name];
    if (!b) throw new Error("the port run has no record for " + name);
    if (a.ok && b.ok) {
        const ca = fs.readFileSync(path.join(runs[0].out, name + ".js"), "utf8");
        const cb = fs.readFileSync(path.join(runs[1].out, name + ".js"), "utf8");
        if (ca === cb) {
            counts.same++;
            if (args.all) console.log("same    " + name);
        } else {
            counts.BYTES++;
            diffs.push({ kind: "BYTES", name, text: firstDiff(ca, cb) });
        }
    } else if (a.ok !== b.ok) {
        counts.STATUS++;
        diffs.push({
            kind: "STATUS",
            name,
            text: `${ref}: ${a.ok ? "compiled" : failure(a)}\n    port: ${b.ok ? "compiled" : failure(b)}`,
        });
    } else if (failure(a) !== failure(b)) {
        counts.FAILMSG++;
        diffs.push({ kind: "FAILMSG", name, text: `${ref}: ${failure(a)}\n    port: ${failure(b)}` });
    } else {
        counts.sameFail++;
        if (args.all) console.log("failed  " + name + " (both): " + failure(a).slice(0, 100));
    }
}
for (const d of diffs) console.log(`${d.kind.padEnd(7)} ${d.name}\n    ${d.text}`);
const total = names.length;
console.log(
    `${total} components against ${ref}: ${counts.same} identical, ${counts.sameFail} failed the same way, ` +
    `${counts.BYTES} BYTES, ${counts.STATUS} STATUS, ${counts.FAILMSG} FAILMSG`,
);
fs.writeFileSync(
    path.join(outRoot, "report.json"),
    JSON.stringify({ dir, ref, total, counts, diffs: diffs.map((d) => ({ kind: d.kind, name: d.name })) }, null, 1) + "\n",
);
process.exit(diffs.length ? 1 : 0);
