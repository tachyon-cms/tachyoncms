// Writes THIRD-PARTY-NOTICES: the Rust crates in the release binary, from Cargo.lock
// through `cargo about` (about.toml), then the npm packages and fonts in the admin it
// embeds. Run it after `npm run build` in admin/, which writes the list of what the
// bundle contains.
//
//   node scripts/notices.mjs [output]    default: THIRD-PARTY-NOTICES
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const out = process.argv[2] ?? join(root, "THIRD-PARTY-NOTICES");
const rule = "-".repeat(80);

// The npm side of deny.toml's allow list: permissive licenses only.
const npmAllowed = new Set([
  "MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD", "CC0-1.0", "Zlib",
]);
// An SPDX expression passes when one OR choice has every AND term allowed, parentheses
// included. Anything it can't parse, WITH included, is refused.
function allowed(expr) {
  const tokens = expr.match(/[()]|[^\s()]+/g) ?? [];
  let i = 0;
  const term = () => {
    const t = tokens[i++];
    if (t === "(") {
      const ok = or();
      if (tokens[i++] !== ")") throw new Error("unclosed");
      return ok;
    }
    if (t === undefined || t === ")" || t === "AND" || t === "OR") throw new Error("bad term");
    return npmAllowed.has(t);
  };
  const and = () => {
    let ok = term();
    while (tokens[i] === "AND") (i++, (ok = term() && ok));
    return ok;
  };
  const or = () => {
    let ok = and();
    while (tokens[i] === "OR") (i++, (ok = and() || ok));
    return ok;
  };
  try {
    return or() && i === tokens.length;
  } catch {
    return false;
  }
}
for (const [expr, ok] of [
  ["MIT", true], ["GPL-3.0", false], ["MIT OR GPL-3.0", true], ["MIT AND GPL-3.0", false],
  ["(MIT OR GPL-3.0) AND ISC", true], ["(MPL-2.0 OR Apache-2.0)", true], ["", false], ["()", false],
]) assert.equal(allowed(expr), ok, `allowed(${JSON.stringify(expr)})`);

// --fail: a crate whose license can't be read, or isn't accepted in about.toml, stops it.
const about = JSON.parse(
  execFileSync(
    "cargo",
    ["about", "generate", "--format", "json", "--locked", "--fail", "-m", "crates/tachyon/Cargo.toml"],
    { cwd: root, encoding: "utf8", maxBuffer: 64 << 20, stdio: ["ignore", "pipe", "inherit"] },
  ),
);
const placeholder = /<year>|<owner>|<copyright holders>/;
// No license file in the crate or its repository, and no copyright line anywhere
// upstream, so the stock text stands with its authors as holders. Any other crate on a
// stock text with blanks needs a clarification in about.toml instead.
const noCopyrightLine = new Set(["libwebp-sys", "objc2-core-foundation", "objc2-system-configuration"]);
const crate = ({ crate: c }) => `  ${c.name} ${c.version}${c.repository ? ` ${c.repository}` : ""}`;

let crates = `Third-party notices for TachyonCMS
==================================

TachyonCMS is under the MIT License (see LICENSE). The tachyon binary also
contains the Rust crates below, each under its own license, and embeds the
admin app, which contains the npm packages and fonts listed after them.
`;
if (about.licenses.some((l) => l.id === "IJG")) {
  crates += `
This software is based in part on the work of the Independent JPEG Group
(through the jpeg-encoder crate).
`;
}
const mpl = about.licenses.filter((l) => l.id === "MPL-2.0").flatMap((l) => l.used_by);
if (mpl.length > 0) {
  const links = mpl.map(({ crate: c }) => {
    const repo = c.repository ? ` (${c.repository})` : "";
    return `  ${c.name} ${c.version}: https://crates.io/crates/${c.name}/${c.version}${repo}`;
  });
  crates += `
These crates are under the Mozilla Public License 2.0 and are included
unmodified. Their source code is available at the links below:
${links.join("\n")}
`;
}
crates += "\n\nRust crates\n-----------\n";
for (const l of about.licenses) {
  let text = l.text.trim();
  if (placeholder.test(text)) {
    const unknown = l.used_by.filter((u) => !noCopyrightLine.has(u.crate.name));
    if (unknown.length > 0) {
      const list = unknown.map(crate).join("\n");
      throw new Error(`stock ${l.id} text with blanks; clarify these in about.toml:\n${list}`);
    }
    text = text.replace("<year> <copyright holders>", "the authors of each crate listed above");
  }
  crates += `\n${rule}\n${l.name} (${l.id}), used by:\n${l.used_by.map(crate).join("\n")}\n\n${text}\n`;
}
if (placeholder.test(crates)) throw new Error("a crate's license text still has a blank");

// Vite writes this for the client build only, so it lists what ships and nothing else.
const bundled = JSON.parse(
  readFileSync(join(root, "admin/.svelte-kit/output/client/.vite/license.json"), "utf8"),
);
if (bundled.length === 0) throw new Error("the admin bundle lists no npm packages");
const refused = bundled.filter((p) => !allowed(p.identifier ?? ""));
if (refused.length > 0) {
  const list = refused.map((p) => `${p.name} ${p.version} (${p.identifier ?? "no license"})`);
  throw new Error(`admin bundle npm packages under licenses not allowed:\n  ${list.join("\n  ")}`);
}
// Packages that share one license text word for word are listed under it once.
const byText = new Map();
for (const p of bundled) {
  if (!p.text) throw new Error(`${p.name} ${p.version} has no license text in its package`);
  const names = byText.get(p.text) ?? [];
  names.push(`  ${p.name} ${p.version} (${p.identifier})`);
  byText.set(p.text, names);
}
let npm = "\n\nnpm packages in the admin\n-------------------------\n";
for (const [text, names] of byText) npm += `\n${rule}\nUsed by:\n${names.join("\n")}\n\n${text.trim()}\n`;

// The fonts come in through CSS, which Vite's list leaves out; the admin ships their
// licenses as static/licenses/<name>.txt, one for each @fontsource package.
const fontDir = join(root, "admin/static/licenses");
const fontFiles = readdirSync(fontDir).sort();
if (fontFiles.length === 0) throw new Error(`${fontDir} is empty`);
const pkg = JSON.parse(readFileSync(join(root, "admin/package.json"), "utf8"));
for (const dep of Object.keys({ ...pkg.dependencies, ...pkg.devDependencies })) {
  if (!dep.startsWith("@fontsource")) continue;
  const file = `${dep.split("/").pop()}.txt`;
  if (!existsSync(join(fontDir, file))) throw new Error(`${dep} has no admin/static/licenses/${file}`);
}
let fonts = "\n\nFonts in the admin\n------------------\n";
for (const f of fontFiles) {
  fonts += `\n${rule}\n${f.replace(/\.txt$/, "")}\n\n${readFileSync(join(fontDir, f), "utf8").trim()}\n`;
}

writeFileSync(out, crates.trimEnd() + npm + fonts);
console.log(`${out}: ${about.crates.length} crates, ${bundled.length} npm packages, ${fontFiles.length} fonts`);
