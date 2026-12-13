#!/usr/bin/env node
// Compare generated and decoded source maps against the pinned Terser 5.46.2 oracle.
import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { minify as terserMinify } from "../oracle/node_modules/terser/main.js";

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const corpusRoot = path.join(root, "harness/corpus/compress/cases");
const args = process.argv.slice(2);
const limitArg = args.indexOf("--limit");
const limit = limitArg < 0 ? Infinity : Number(args[limitArg + 1]);
if (!(limit > 0)) throw new Error("--limit must be a positive number");

async function jsonFiles(dir) {
    const entries = await readdir(dir, { withFileTypes: true });
    const files = [];
    for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) files.push(...await jsonFiles(full));
        else if (entry.isFile() && entry.name.endsWith(".json")) files.push(full);
    }
    return files;
}

function stable(value) {
    if (Array.isArray(value)) return value.map(stable);
    if (value && typeof value === "object") {
        return Object.fromEntries(
            Object.keys(value).sort().map(key => [key, stable(value[key])])
        );
    }
    return value;
}

const files = await jsonFiles(corpusRoot);
const sourceCases = [];
for (const filename of files) {
    const fixture = JSON.parse(await readFile(filename, "utf8"));
    if (typeof fixture.input !== "string" || fixture.bad_input || fixture.expect_error) continue;
    sourceCases.push({
        id: fixture.id,
        src: fixture.input,
    });
}

const sourceMap = { asObject: true, includeSources: true };
const cases = [];
for (const fixture of sourceCases) {
    cases.push({
        id: `${fixture.id}:compressed`,
        src: fixture.src,
        opts: { sourceMap },
    });
}
for (const fixture of sourceCases) {
    cases.push({
        id: `${fixture.id}:uncompressed`,
        src: fixture.src,
        opts: { compress: false, mangle: false, sourceMap },
    });
}
for (const fixture of sourceCases) {
    cases.push({
        id: `${fixture.id}:max-line`,
        src: fixture.src,
        opts: {
            compress: true,
            mangle: false,
            format: { max_line_len: 32 },
            sourceMap,
        },
    });
}

cases.push(
    {
        id: "mocha-multi-file-array",
        array: [
            "var foo = {x: 1, y: 2};",
            "var bar = 15;",
        ],
        opts: { sourceMap },
    },
    {
        id: "mocha-multi-file-named",
        files: [
            ["/scripts/foo.js", "var foo = {x: 1, y: 2};"],
            ["/scripts/bar.js", "var bar = 15;"],
        ],
        opts: { sourceMap },
    },
    {
        id: "indexed-input-map",
        src: "console.log(1);\nconsole.log(2);",
        opts: {
            compress: false,
            mangle: false,
            sourceMap: {
                asObject: true,
                includeSources: true,
                content: {
                    version: 3,
                    sections: [
                        {
                            offset: { line: 0, column: 0 },
                            map: {
                                version: 3,
                                sources: ["first.ts"],
                                names: ["first"],
                                mappings: "AAAAA",
                                sourcesContent: ["first original"],
                            },
                        },
                        {
                            offset: { line: 1, column: 0 },
                            map: {
                                version: 3,
                                sources: ["second.ts"],
                                names: ["second"],
                                mappings: "AAAAA",
                                sourcesContent: ["second original"],
                            },
                        },
                    ],
                },
            },
        },
    },
);

const staged = [];
let oracleErrors = 0;
for (const testCase of cases) {
    try {
        const input = testCase.files
            ? Object.fromEntries(testCase.files)
            : testCase.array || testCase.src;
        const oracle = await terserMinify(input, testCase.opts);
        if (!oracle?.map) {
            throw new Error("Terser returned no source map");
        }
        staged.push({
            ...testCase,
            expected: {
                code: oracle.code,
                map: oracle.map,
                decoded_map: oracle.decoded_map,
            },
        });
    } catch (error) {
        if (error.name !== "SyntaxError") throw error;
        oracleErrors++;
        const { name, message, line, col, pos, filename } = error;
        staged.push({ ...testCase, expected: { error: { name, message, line, col, pos, filename } } });
    }
    if (staged.length >= limit) break;
}

const build = spawnSync("cargo", ["build", "--quiet", "-p", "terser", "--example", "mapcheck"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
});
if (build.status !== 0) throw new Error(`mapcheck build failed:\n${build.stderr}`);

const input = staged.map(({ expected, ...testCase }) => JSON.stringify(testCase)).join("\n") + "\n";
const rust = spawnSync(path.join(root, "target/debug/examples/mapcheck"), [], {
    cwd: root,
    input,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
});
if (rust.status !== 0) throw new Error(`mapcheck exited ${rust.status}:\n${rust.stderr}`);
const results = rust.stdout.trimEnd().split("\n").map(line => JSON.parse(line));
if (results.length !== staged.length) {
    throw new Error(`mapcheck returned ${results.length} results for ${staged.length} cases`);
}

const differences = [];
function mappingDelta(expected, actual) {
    const fields = [...new Set([...Object.keys(expected.map || {}), ...Object.keys(actual.map || {})])]
        .filter(key => key !== "mappings"
            && JSON.stringify(stable(expected.map?.[key])) !== JSON.stringify(stable(actual.map?.[key])));
    const expectedLines = expected.decoded_map?.mappings || [];
    const actualLines = actual.decoded_map?.mappings || [];
    const missing = [];
    const extra = [];
    const changed = [];
    for (let line = 0; line < Math.max(expectedLines.length, actualLines.length); line++) {
        const left = [...(expectedLines[line] || [])];
        const right = [...(actualLines[line] || [])];
        for (let index = left.length - 1; index >= 0; index--) {
            const exact = right.findIndex(segment => JSON.stringify(segment) === JSON.stringify(left[index]));
            if (exact >= 0) {
                left.splice(index, 1);
                right.splice(exact, 1);
            }
        }
        for (let index = left.length - 1; index >= 0; index--) {
            const column = left[index][0];
            const changedIndex = right.findIndex(segment => segment[0] === column);
            if (changedIndex >= 0) {
                changed.push([line, left[index], right[changedIndex]]);
                left.splice(index, 1);
                right.splice(changedIndex, 1);
            }
        }
        missing.push(...left.map(segment => [line, segment]));
        extra.push(...right.map(segment => [line, segment]));
    }
    return { fields, missing, extra, changed };
}

for (let index = 0; index < staged.length; index++) {
    const { id, expected } = staged[index];
    const actual = results[index];
    if (expected.error) {
        if (actual.ok || Object.entries(expected.error).some(([key, value]) => actual[key] !== value)) {
            differences.push({ id, kind: "error", expected: expected.error, actual });
        }
    } else if (!actual.ok) {
        differences.push({ id, kind: "rust-error", detail: `${actual.name}: ${actual.message}` });
    } else if (actual.code !== expected.code) {
        differences.push({ id, kind: "code", expected: expected.code, actual: actual.code });
    } else if (JSON.stringify(stable(actual.map)) !== JSON.stringify(stable(expected.map))) {
        differences.push({
            id,
            kind: "map",
            delta: mappingDelta(expected, actual),
        });
    } else if (
        JSON.stringify(stable(actual.decoded_map))
        !== JSON.stringify(stable(expected.decoded_map))
    ) {
        differences.push({
            id,
            kind: "decoded-map",
            expected: expected.decoded_map,
            actual: actual.decoded_map,
        });
    }
}

const counts = Object.groupBy
    ? Object.groupBy(differences, item => item.kind)
    : differences.reduce((groups, item) => {
        (groups[item.kind] ||= []).push(item);
        return groups;
    }, {});
const profiles = differences.reduce((groups, item) => {
    const profile = item.id.split(":").at(-1);
    groups[profile] = (groups[profile] || 0) + 1;
    return groups;
}, {});
const mapDeltaCounts = differences
    .filter(item => item.kind === "map")
    .reduce((counts, item) => {
        for (const kind of ["fields", "missing", "extra", "changed"]) {
            counts[kind] += item.delta[kind].length;
        }
        return counts;
    }, { fields: 0, missing: 0, extra: 0, changed: 0 });
console.log(JSON.stringify({
    source_cases: sourceCases.length,
    compared: staged.length,
    oracle_errors: oracleErrors,
    differences: differences.length,
    by_kind: Object.fromEntries(Object.entries(counts).map(([kind, items]) => [kind, items.length])),
    by_profile: profiles,
    map_delta_counts: mapDeltaCounts,
    samples: differences.slice(0, 20).map(({ id, kind, delta }) => ({
        id,
        kind,
        fields: delta?.fields || [],
        missing: delta?.missing?.length || 0,
        extra: delta?.extra?.length || 0,
        changed: delta?.changed?.length || 0,
    })),
}, null, 2));
assert.equal(differences.length, 0, `${differences.length} source-map parity differences`);
