// Test shim, not a product. `setup.sh` installs it as node_modules/terser of the
// @lwc/sfdc-lwc-compiler cache, so the package's `require("terser")` lands here, and moves the
// terser the package itself resolved (5.46.2) to node_modules/terser-orig.
//
// TERSER_BACKEND picks who minifies:
//   orig    terser-orig, what the Salesforce package really runs (dist/bundle.min.js). The default.
//   oracle  the repo's oracle install (oracle/node_modules/terser/main.js, the ES module sources
//           that harness/expected is made from). Needs TERSER_ORACLE_MAIN.
//   port    the Rust port, run as a child process: PORT_TRY (the `try` example) with the options as
//           argv[1] and the source on stdin.
// The port has no source maps; a call with `sourceMap` set throws.
"use strict";
const fs = require("fs");
const { spawnSync } = require("child_process");

const backend = process.env.TERSER_BACKEND || "orig";

function portMinify(src, opts) {
    if (opts && opts.sourceMap) throw new Error("port shim: sourceMap is not implemented");
    const bin = process.env.PORT_TRY;
    if (!bin) throw new Error("port shim: PORT_TRY is not set");
    const r = spawnSync(bin, [JSON.stringify(opts || {})], { input: src, maxBuffer: 1 << 30 });
    if (r.error) throw r.error;
    if (r.status !== 0) {
        // A Rust panic or abort: no JSON error record, only the exit status and stderr.
        const e = new Error("port shim: exit " + (r.status === null ? "signal " + r.signal : r.status) +
            " " + String(r.stderr).slice(0, 300).replace(/\s+/g, " "));
        e.name = "PortCrash";
        throw e;
    }
    let out = r.stdout.toString("utf8");
    if (out.endsWith("\n")) out = out.slice(0, -1);
    // `try` reports a MinifyError on stdout as `ERROR MinifyError { name: "..", message: "..", line: Some(1), col: None }`.
    const m = /^ERROR MinifyError \{ name: ("(?:[^"\\]|\\.)*"), message: ("(?:[^"\\]|\\.)*"), line: (?:Some\((\d+)\)|None), col: (?:Some\((\d+)\)|None) \}$/.exec(out);
    if (m) {
        const e = new Error(JSON.parse(m[2]));
        e.name = JSON.parse(m[1]);
        if (m[3] !== undefined) e.line = Number(m[3]);
        if (m[4] !== undefined) e.col = Number(m[4]);
        throw e;
    }
    return { code: out, map: null };
}

if (backend === "orig") {
    module.exports = require("../terser-orig");
} else if (backend === "oracle") {
    const main = process.env.TERSER_ORACLE_MAIN;
    if (!main) throw new Error("oracle shim: TERSER_ORACLE_MAIN is not set");
    let mod = null;
    module.exports = {
        minify: async (src, opts) => {
            mod = mod || (await import(require("url").pathToFileURL(main).href));
            return mod.minify(src, opts);
        },
    };
} else if (backend === "port") {
    const log = process.env.TERSER_LOG;
    module.exports = {
        minify: async (src, opts) => {
            const res = portMinify(src, opts);
            if (log) fs.appendFileSync(log, "minify " + src.length + "\n");
            return res;
        },
    };
} else {
    throw new Error("unknown TERSER_BACKEND " + backend);
}
