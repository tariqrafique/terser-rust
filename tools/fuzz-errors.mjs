// Differential fuzz of invalid programs: terser 5.46.2 (the oracle) against the port.
//
//   node tools/fuzz-errors.mjs [--seed N] [--count N] [--only CLASS,..] [--opts A,B,C,D] [--show N] [--file F.js ..] [--src '<js>']
//
// A case is a source text and an option set. The oracle is `minify` of oracle/node_modules/terser run in
// this process; the port is `target/fast/examples/errcheck` (build: `cargo build --profile fast -p terser
// --example errcheck`), which prints one JSON line per case. Each result is
//   ["ok", code]  or  ["err", name, message, line, col, pos, filename]  or  ["panic", text].
// Two results agree when they are the same tuple. Differences are grouped by kind and printed with the
// shortest examples; every difference goes to tools/.out/fuzz-errors/diffs.jsonl.
//
// Case sources (see tools/fuzz-errors-classes.mjs for the hand-written ones):
//   classes  hand-written programs, valid and not, per early-error class, in every option set
//   mutants  token deletion, insertion, duplication, swap, replacement and truncation of seed snippets
//            (the harness/corpus/compress inputs, the strings in terser's test/mocha, the class snippets)
//   prefixes every prefix of the short seeds (the eof.js idea)
//
// Option sets: A `{compress:false,mangle:false}`, B the same with `module:true`, C `{compress:false,mangle:true}`
// (errors the scope pass raises), D `{}` (compress and mangle; errors figure_out_scope raises in compress).
// C and D run only when A accepts the program; their output is compared only for accept / reject and the error.
import "./oracle-check.mjs";
import fs from "fs";
import path from "path";
import { spawn } from "child_process";
import { fileURLToPath } from "url";
import { classes } from "./fuzz-errors-classes.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { minify } = await import(path.join(root, "oracle/node_modules/terser/main.js"));
const { tokenizer } = await import(path.join(root, "oracle/node_modules/terser/lib/parse.js"));
const OUT = path.join(root, "tools/.out/fuzz-errors");
fs.mkdirSync(OUT, { recursive: true });

const args = process.argv.slice(2);
function arg(name, def) {
    const i = args.indexOf("--" + name);
    return i < 0 ? def : args[i + 1];
}
function args_all(name) {
    const out = [];
    args.forEach((a, i) => { if (a === "--" + name) out.push(args[i + 1]); });
    return out;
}
const SEED = +arg("seed", 1);
const COUNT = +arg("count", 20000);
const ONLY = (arg("only", "classes,mutants,prefixes")).split(",");
const SETS = arg("opts", "A,B,C,D").split(",");
const SHOW = +arg("show", 3);
const TIMEOUT = +arg("timeout", 5000);

const OPTS = {
    A: { compress: false, mangle: false },
    B: { compress: false, mangle: false, module: true },
    C: { compress: false, mangle: true },
    D: {},
    // more option sets, run on request (--opts A,E,...): parse options that change what is accepted
    E: { compress: false, mangle: false, parse: { bare_returns: true } },
    F: { compress: false, mangle: false, parse: { html5_comments: false, shebang: false } },
    G: { compress: false, mangle: false, module: true, parse: { bare_returns: true } },
    H: { compress: false, mangle: false, parse: { strict: true } },
};

// ---------------------------------------------------------------------------------------------------------
// A seeded PRNG.
let rng_state = SEED >>> 0 || 1;
function rnd() {
    rng_state ^= rng_state << 13; rng_state >>>= 0;
    rng_state ^= rng_state >>> 17;
    rng_state ^= rng_state << 5; rng_state >>>= 0;
    return rng_state / 4294967296;
}
const pick = (a) => a[Math.floor(rnd() * a.length)];
const randint = (n) => Math.floor(rnd() * n);

// ---------------------------------------------------------------------------------------------------------
// Seeds.
function corpus_seeds() {
    const seeds = [];
    const dir = path.join(root, "harness/corpus/compress/cases");
    for (const d of fs.readdirSync(dir)) {
        for (const f of fs.readdirSync(path.join(dir, d))) {
            try {
                const j = JSON.parse(fs.readFileSync(path.join(dir, d, f), "utf8"));
                if (typeof j.input === "string" && !j.bad_input) seeds.push(j.input);
            } catch (e) { /* skip */ }
        }
    }
    return seeds;
}

function mocha_seeds() {
    // The string and template literals of terser's own tests: most are programs. The clone sits in the main
    // checkout's oracle/.cache (gitignored); skipped when absent.
    const seeds = [];
    const candidates = [
        path.join(root, "oracle/.cache/terser/test/mocha"),
        "/home/user/terser-rust/oracle/.cache/terser/test/mocha",
    ];
    const dir = candidates.find((d) => fs.existsSync(d));
    if (!dir) return seeds;
    for (const f of fs.readdirSync(dir)) {
        if (!f.endsWith(".js")) continue;
        const text = fs.readFileSync(path.join(dir, f), "utf8");
        // Cheap scan: quoted strings of at least 3 characters (the escapes are undone by JSON-ish eval).
        const re = /"((?:[^"\\\n]|\\.)*)"|'((?:[^'\\\n]|\\.)*)'|`((?:[^`\\]|\\.)*)`/g;
        let m;
        while ((m = re.exec(text))) {
            const raw = m[1] ?? m[2] ?? m[3];
            if (raw.length < 3 || raw.length > 300) continue;
            let s;
            try { s = m[3] !== undefined ? raw.replace(/\\`/g, "`") : JSON.parse('"' + (m[2] !== undefined ? raw.replace(/\\'/g, "'").replace(/"/g, '\\"') : raw) + '"'); } catch (e) { continue; }
            if (/[;(){}=]/.test(s)) seeds.push(s);
        }
    }
    return seeds;
}

// ---------------------------------------------------------------------------------------------------------
// Tokens (terser's own tokenizer, so strings, regexps and templates stay whole).
function tokens_of(src) {
    const out = [];
    try {
        const next = tokenizer(src, "0", true, false);
        const ctx = next.context();
        for (let i = 0; i < 400; i++) {
            const t = next();
            if (t.type === "eof") break;
            // `S.pos` is where the token just read ends.
            out.push({ type: t.type, endpos: ctx.pos });
        }
    } catch (e) { return null; }
    return out;
}

// Cut a source into [leading whitespace/comments + token text] pieces that concatenate back to the source.
function pieces_of(src) {
    const toks = tokens_of(src);
    if (!toks || !toks.length) return null;
    const pieces = [];
    let at = 0;
    for (const t of toks) {
        const end = t.endpos !== undefined ? t.endpos : null;
        if (end == null) return null;
        if (end <= at || end > src.length) return null;
        pieces.push(src.slice(at, end));
        at = end;
    }
    if (src.slice(at).trim() !== "") pieces.push(src.slice(at));
    else if (src.slice(at).length) pieces[pieces.length - 1] += src.slice(at);
    return pieces;
}

const POOL = [
    "(", ")", "{", "}", "[", "]", ";", ",", ".", "...", "=>", "=", "?", ":", "?.", "??", "++", "--", "+", "-", "*", "**", "/", "!", "~", "in", "of", "new", "class", "extends", "super", "this", "function", "async", "await", "yield", "let", "const", "var", "static", "get", "set", "import", "export", "default", "from", "as", "return", "break", "continue", "if", "else", "for", "while", "do", "switch", "case", "try", "catch", "finally", "throw", "typeof", "void", "delete", "with", "debugger", "null", "true", "false", "0", "1n", "0x1", "1_0", "08", "'use strict'", "\"a\"", "`t`", "`${", "}`", "/a/g", "/a/gg", "#p", "a", "arguments", "eval", "enum", "implements", "package", "undefined", "target", ".target", "new.target", "import.meta", "\n", "<!--", "-->", "\\u0061", "@", "\\", "#", "'", "\"", "`", "/*", "*/", "//",
];

function mutate(src) {
    const p = pieces_of(src);
    if (!p || p.length < 2) return null;
    const n = p.length;
    const kind = randint(9);
    const i = randint(n);
    let q = p.slice();
    // A replacement keeps the whitespace in front of the piece it replaces.
    const lead = (s) => /^\s*/.exec(s)[0];
    const tok = (s) => s.slice(lead(s).length);
    switch (kind) {
        case 0: q.splice(i, 1); break; // delete
        case 1: q.splice(i, 0, " " + pick(POOL)); break; // insert
        case 2: q.splice(i, 0, p[i]); break; // duplicate
        case 3: if (i + 1 < n) { const a = tok(q[i]), b = tok(q[i + 1]); q[i] = lead(q[i]) + b; q[i + 1] = lead(q[i + 1]) + a; } break; // swap
        case 4: q[i] = lead(q[i]) + pick(POOL); break; // replace
        case 5: q = q.slice(0, 1 + randint(n)); break; // truncate
        case 6: { const j = Math.min(n, i + 1 + randint(4)); q.splice(i, j - i); break; } // delete a range
        case 7: { q.splice(i, 0, " " + pick(POOL), " " + pick(POOL)); break; }
        case 8: { q[i] = lead(q[i]) + pick(POOL); const j = randint(n); q[j] = lead(q[j]) + pick(POOL); break; }
    }
    return q.join("");
}

// ---------------------------------------------------------------------------------------------------------
// Oracle and port.
async function oracle(src, opts) {
    try {
        const r = await minify(src, opts);
        return ["ok", r.code];
    } catch (e) {
        return ["err", e.name, e.message, e.line ?? null, e.col ?? null, e.pos ?? null, e.filename ?? null];
    }
}

// Run `cases` ({src, opts}) through errcheck, restarting after a hang or a crash.
function run_port(cases) {
    const bin = path.join(root, "target/fast/examples/errcheck");
    return new Promise((resolve) => {
        const results = new Array(cases.length).fill(null);
        let start = 0;
        const launch = () => {
            if (start >= cases.length) return resolve(results);
            const child = spawn(bin, [], { stdio: ["pipe", "pipe", "ignore"] });
            let buf = "";
            let got = start;
            let timer = null;
            const arm = () => {
                clearTimeout(timer);
                timer = setTimeout(() => { child.kill("SIGKILL"); }, TIMEOUT);
            };
            child.stdout.on("data", (d) => {
                buf += d;
                let nl;
                while ((nl = buf.indexOf("\n")) >= 0) {
                    const line = buf.slice(0, nl);
                    buf = buf.slice(nl + 1);
                    results[got++] = JSON.parse(line);
                }
                arm();
            });
            child.on("close", () => {
                clearTimeout(timer);
                if (got < cases.length) {
                    // The case at `got` hung or killed the process.
                    results[got] = ["crash", "no result (hang or abort)"];
                    start = got + 1;
                } else start = cases.length;
                launch();
            });
            child.stdin.on("error", () => {});
            const chunk = cases.slice(start);
            // Write in pieces so a large batch does not sit in one buffer.
            let w = 0;
            const writeSome = () => {
                while (w < chunk.length) {
                    const s = JSON.stringify({ src: chunk[w].src, opts: chunk[w].opts }) + "\n";
                    w++;
                    if (!child.stdin.write(s)) { child.stdin.once("drain", writeSome); return; }
                }
                child.stdin.end();
            };
            arm();
            writeSome();
        };
        launch();
    });
}

// ---------------------------------------------------------------------------------------------------------
// Cases.
const cases = [];
const seen = new Set();
// A Rust `&str` cannot hold a lone surrogate, so a source with one cannot be given to the port.
const LONE_SURROGATE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;
function add(src, label, sets) {
    if (LONE_SURROGATE.test(src)) return;
    for (const s of sets ?? SETS) {
        const key = s + "\0" + src;
        if (seen.has(key)) continue;
        seen.add(key);
        cases.push({ src, set: s, label });
    }
}

const files = args_all("file");
const single = arg("src", null);
if (single !== null) add(single, "src");
for (const f of files) add(fs.readFileSync(f, "utf8"), "file:" + f);

let seeds = [];
if (!files.length && single === null) {
    if (ONLY.includes("classes")) {
        for (const [name, list] of Object.entries(classes)) for (const s of list) add(s, "class:" + name);
    }
    const short = [];
    if (ONLY.includes("mutants") || ONLY.includes("prefixes")) {
        const all = [...corpus_seeds(), ...mocha_seeds(), ...Object.values(classes).flat()];
        for (const s of all) if (s.length <= 240 && s.trim()) short.push(s);
        seeds = short;
    }
    if (ONLY.includes("prefixes")) {
        // Prefixes of the seeds up to 80 characters: cut at token ends.
        const sample = seeds.filter((s) => s.length <= 80);
        let budget = Math.floor(COUNT / 4);
        for (const s of sample) {
            const p = pieces_of(s);
            if (!p) continue;
            for (let k = 1; k < p.length && budget > 0; k++) { add(p.slice(0, k).join(""), "prefix", ["A"]); budget--; }
            if (budget <= 0) break;
        }
    }
    if (ONLY.includes("mutants") && seeds.length) {
        let made = 0, tries = 0;
        while (made < COUNT && tries < COUNT * 4) {
            tries++;
            let s = pick(seeds);
            const rounds = rnd() < 0.8 ? 1 : 2;
            let m = s;
            for (let r = 0; r < rounds && m != null; r++) m = mutate(m);
            if (m == null || m === s) continue;
            const before = cases.length;
            add(m, "mutant", SETS);
            if (cases.length > before) made++;
        }
    }
} else {
    // Explicit inputs: also mutate them when --count is given.
}

// Scope errors need an accepted program: C and D are filled in after A.
const pre = cases.filter((c) => c.set === "A" || c.set === "B" || !["C", "D"].includes(c.set));
const post = cases.filter((c) => ["C", "D"].includes(c.set));
console.error(`${cases.length} cases (${pre.length} first round, ${post.length} scope/compress round)`);

async function evaluate(list) {
    const t0 = Date.now();
    for (const c of list) c.t = await oracle(c.src, OPTS[c.set]);
    const t1 = Date.now();
    const rs = await run_port(list.map((c) => ({ src: c.src, opts: OPTS[c.set] })));
    list.forEach((c, i) => { c.r = rs[i]; });
    console.error(`  oracle ${(t1 - t0)} ms, port ${(Date.now() - t1)} ms for ${list.length}`);
}

await evaluate(pre);
// C and D only where A accepts the same source.
const accepted_by_a = new Set(pre.filter((c) => c.set === "A" && c.t[0] === "ok").map((c) => c.src));
const post_run = post.filter((c) => accepted_by_a.has(c.src) || !SETS.includes("A"));
if (post_run.length) await evaluate(post_run);

// ---------------------------------------------------------------------------------------------------------
// Compare.
function same(a, b) {
    if (a[0] !== b[0]) return false;
    return JSON.stringify(a) === JSON.stringify(b);
}
function norm(m) {
    return String(m).replace(/\(.*\)/, "(..)").replace(/«.*»/g, "«..»").replace(/"[^"]*"/g, '"x"').replace(/\b\d+\b/g, "N");
}
function signature(c) {
    const t = c.t, r = c.r;
    if (r[0] === "panic") return `PANIC ${r[1].slice(0, 60)}`;
    if (r[0] === "crash") return `CRASH`;
    if (t[0] === "ok" && r[0] === "ok") return c.set === "C" || c.set === "D" ? "CODE-compress/mangle" : "CODE";
    if (t[0] === "ok") return `PORT-REJECTS ${norm(r[2])}`;
    if (r[0] === "ok") return `PORT-ACCEPTS ${norm(t[2])}`;
    const f = [];
    if (t[2] !== r[2]) f.push("msg");
    if (t[3] !== r[3]) f.push("line");
    if (t[4] !== r[4]) f.push("col");
    if (t[5] !== r[5]) f.push("pos");
    if (t[1] !== r[1]) f.push("name");
    if (t[6] !== r[6]) f.push("file");
    return `ERR-DIFF[${f.join(",")}] ${norm(t[2])} | ${norm(r[2])}`;
}

const groups = new Map();
let total = 0, diffs = 0;
const diff_out = fs.createWriteStream(path.join(OUT, "diffs.jsonl"));
for (const c of [...pre, ...post_run]) {
    total++;
    if (c.t[0] === "ok" && c.r[0] === "ok" && (c.set === "C" || c.set === "D")) {
        // Output of the compressor / mangler is not what this fuzz is about: only count it.
        if (c.t[1] !== c.r[1]) {
            const sig = "CODE-compress/mangle";
            const g = groups.get(sig) ?? { n: 0, ex: [] };
            g.n++; if (g.ex.length < 50) g.ex.push(c); groups.set(sig, g);
            diff_out.write(JSON.stringify({ sig, set: c.set, label: c.label, src: c.src, terser: c.t, port: c.r }) + "\n");
        }
        continue;
    }
    if (same(c.t, c.r)) continue;
    diffs++;
    const sig = signature(c);
    const g = groups.get(sig) ?? { n: 0, ex: [] };
    g.n++;
    if (g.ex.length < 50) g.ex.push(c);
    groups.set(sig, g);
    diff_out.write(JSON.stringify({ sig, set: c.set, label: c.label, src: c.src, terser: c.t, port: c.r }) + "\n");
}
diff_out.end();
const accepts = pre.filter((c) => c.t[0] === "ok").length;
console.log(`${total} runs, ${pre.length ? accepts : 0} accepted by the oracle in the first round, ${diffs} differ in ${groups.size} groups`);
const sorted = [...groups.entries()].sort((a, b) => b[1].n - a[1].n);
const show = (x) => JSON.stringify(x.length > 160 ? x.slice(0, 160) + "..." : x);
for (const [sig, g] of sorted) {
    console.log(`\n${g.n} x ${sig}`);
    const ex = g.ex.slice().sort((a, b) => a.src.length - b.src.length).slice(0, SHOW);
    for (const c of ex) {
        console.log(`  [${c.set}] ${show(c.src)}`);
        console.log(`     terser ${show(c.t.slice(0, 7).map((v) => (typeof v === "string" && v.length > 80 ? v.slice(0, 80) + "..." : v)).join(" | "))}`);
        console.log(`     port   ${show(c.r.slice(0, 7).map((v) => (typeof v === "string" && v.length > 80 ? v.slice(0, 80) + "..." : v)).join(" | "))}`);
    }
}
