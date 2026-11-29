// node tools/sweep-compress.mjs [--opts JSON] [--port PATH] [--jobs N] [--out FILE] [--show N] [PATTERN]
//
// Every input of terser's own test/compress cases (harness/corpus/compress/cases, 2617 cases, the
// `input` string each case parses) minified with ONE option set instead of the case's own options:
// terser 5.46.2 (the oracle, in this process) against the port's `try` example. Reports how many
// outputs are byte-identical; an input terser rejects must be rejected by the port with the same
// name, message, line and column. Default options: what @lwc/sfdc-lwc-compiler 15.0.11 passes to
// terser (no `module`, no `toplevel`).
//
// --opts JSON   option set (default the sfdc options)
// --port PATH   the `try` binary (default target/fast/examples/try, then target/release/examples/try)
// --jobs N      port processes at once (default 4)
// --out FILE    write one JSON line per differing case (id, terser, port) to FILE
// --show N      print the first N differences in full (default 0: only ids)
// --expects     also run each case's `expect` text (what terser prints for the case) as an input of its
//               own, named <id>#expect, unless it equals the input
// --dir DIR     also every .js file under DIR (repeatable), for example harness/corpus/lwc/modules; the id is
//               the path
// --no-cases    leave out the test/compress cases (with --dir: only those directories)
// --all         the cases and the LWC modules (339), the three bundles and harness/corpus/default-args (14):
//               2973 inputs
// PATTERN       regular expression on the case id
import "./oracle-check.mjs";
import fs from "fs";
import path from "path";
import { spawn } from "child_process";
import { fileURLToPath } from "url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { minify } = await import(path.join(root, "oracle/node_modules/terser/main.js"));

let opts = '{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}';
let port = null;
let jobs = 4;
let outFile = null;
let show = 0;
let pattern = ".";
let expects = false;
const dirs = [];
let cases_on = true;
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--opts") opts = argv[++i];
    else if (a === "--port") port = argv[++i];
    else if (a === "--jobs") jobs = Number(argv[++i]);
    else if (a === "--out") outFile = argv[++i];
    else if (a === "--show") show = Number(argv[++i]);
    else if (a === "--expects") expects = true;
    else if (a === "--dir") dirs.push(path.resolve(argv[++i]));
    else if (a === "--no-cases") cases_on = false;
    else if (a === "--all") {
        for (const d of ["harness/corpus/lwc/modules", "harness/corpus/bundles/files", "harness/corpus/default-args"]) {
            dirs.push(path.join(root, d));
        }
    }
    else pattern = a;
}
if (!port) {
    port = path.join(root, "target/fast/examples/try");
    if (!fs.existsSync(port)) port = path.join(root, "target/release/examples/try");
}
const re = new RegExp(pattern);
const options = JSON.parse(opts);

function walk(dir, out, ext = ".json") {
    for (const name of fs.readdirSync(dir).sort()) {
        const abs = path.join(dir, name);
        if (fs.statSync(abs).isDirectory()) walk(abs, out, ext);
        else if (name.endsWith(ext)) out.push(abs);
    }
}
const cases = [];
if (cases_on) {
    const files = [];
    walk(path.join(root, "harness/corpus/compress/cases"), files);
    for (const f of files) {
        const c = JSON.parse(fs.readFileSync(f, "utf8"));
        if (!re.test(c.id)) continue;
        cases.push({ id: c.id, input: c.input });
        if (expects && typeof c.expect === "string" && c.expect.length && c.expect !== c.input) {
            cases.push({ id: c.id + "#expect", input: c.expect });
        }
    }
}
for (const dir of dirs) {
    const files = [];
    walk(dir, files, ".js");
    for (const f of files) {
        const id = path.relative(root, f);
        if (re.test(id)) cases.push({ id, input: fs.readFileSync(f, "utf8") });
    }
}

function errorLine(e) {
    return "ERROR " + e.name + ": " + e.message + (Number.isInteger(e.line) ? " @" + e.line + ":" + e.col : "");
}
// `try` prints `ERROR MinifyError { name: "..", message: "..", line: Some(1), col: Some(4) }`.
// The message is Debug-escaped (`\"` for a quote); undo that before comparing.
function canon(s) {
    const unescape = (m) => {
        try {
            return JSON.parse('"' + m + '"');
        } catch {
            return m;
        }
    };
    return s
        .replace(/^ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: Some\(([0-9]+)\), col: Some\(([0-9]+)\) \}$/, (_, n, m, l, c) => `ERROR ${n}: ${unescape(m)} @${l}:${c}`)
        .replace(/^ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: None, col: None \}$/, (_, n, m) => `ERROR ${n}: ${unescape(m)}`);
}

async function oracle(input) {
    try {
        return (await minify(input, structuredClone(options))).code;
    } catch (e) {
        return errorLine(e);
    }
}

function runPort(input) {
    return new Promise((resolve) => {
        const p = spawn(port, [opts], { stdio: ["pipe", "pipe", "pipe"] });
        const out = [];
        const timer = setTimeout(() => p.kill("SIGKILL"), 120000);
        p.stdout.on("data", (d) => out.push(d));
        p.stderr.on("data", () => {});
        p.on("close", (code, signal) => {
            clearTimeout(timer);
            if (code !== 0) return resolve("CRASH " + (signal || "exit " + code));
            let s = Buffer.concat(out).toString("utf8");
            if (s.endsWith("\n")) s = s.slice(0, -1);
            resolve(canon(s));
        });
        p.stdin.on("error", () => {});
        p.stdin.end(input);
    });
}

const expected = [];
for (const c of cases) expected.push(await oracle(c.input));
const got = new Array(cases.length);
let next = 0;
async function worker() {
    while (next < cases.length) {
        const i = next++;
        got[i] = await runPort(cases[i].input);
    }
}
await Promise.all(Array.from({ length: jobs }, worker));

let same = 0;
let threw = 0;
const diffs = [];
for (let i = 0; i < cases.length; i++) {
    if (expected[i].startsWith("ERROR ")) threw++;
    if (expected[i] === got[i]) same++;
    else diffs.push({ id: cases[i].id, terser: expected[i], port: got[i] });
}
console.log(`options ${opts}`);
console.log(`${cases.length} inputs (terser throws on ${threw}): ${same} identical, ${diffs.length} differ`);
for (const d of diffs) console.log("DIFF " + d.id);
if (show) {
    for (const d of diffs.slice(0, show)) {
        const t = d.terser;
        const r = d.port;
        let i = 0;
        while (i < t.length && i < r.length && t[i] === r[i]) i++;
        console.log(`\n${d.id}\n  T: ${JSON.stringify(t.slice(Math.max(0, i - 80), i + 160))}\n  R: ${JSON.stringify(r.slice(Math.max(0, i - 80), i + 160))}`);
    }
}
if (outFile) fs.writeFileSync(outFile, diffs.map((d) => JSON.stringify(d)).join("\n") + (diffs.length ? "\n" : ""));
process.exit(diffs.length ? 1 : 0);
