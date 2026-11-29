// Imported first by every tool that loads oracle/node_modules/terser: a stale install (the oracle
// was terser 5.51.4 before the retarget to 5.46.2, and a worktree can link the old one) must not
// answer for the target without a word.
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const pkg = path.join(root, "oracle/node_modules/terser/package.json");
const version = fs.existsSync(pkg) ? JSON.parse(fs.readFileSync(pkg, "utf8")).version : "missing";
if (version !== "5.46.2") {
    throw new Error("oracle/node_modules/terser is " + version + ", expected 5.46.2: run `npm ci` in oracle/");
}
