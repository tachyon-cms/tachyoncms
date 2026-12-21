// Writes THIRD-PARTY-NOTICES: the Rust crates in the release binary, from Cargo.lock
// through `cargo about`, then the npm packages and fonts in the admin it embeds. Run it
// after `npm run build` in admin/, which writes the list of what the bundle contains.
//
//   node scripts/notices.mjs [output]    default: THIRD-PARTY-NOTICES
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const out = process.argv[2] ?? join(root, "THIRD-PARTY-NOTICES");
const rule = "-".repeat(80);

// --fail: a crate whose license can't be read, or isn't accepted in about.toml, stops it.
const crates = execFileSync(
  "cargo",
  ["about", "generate", "--locked", "--fail", "-m", "crates/tachyon/Cargo.toml", "about.hbs"],
  { cwd: root, encoding: "utf8", maxBuffer: 64 << 20, stdio: ["ignore", "pipe", "inherit"] },
);

// Vite writes this for the client build only, so it lists what ships and nothing else.
const bundled = JSON.parse(
  readFileSync(join(root, "admin/.svelte-kit/output/client/.vite/license.json"), "utf8"),
);
if (bundled.length === 0) throw new Error("the admin bundle lists no npm packages");
// The npm side of deny.toml's allow list: permissive licenses only. A flat expression
// passes when one OR choice has every AND part allowed; a nested one needs every part.
const npmAllowed = new Set([
  "MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD", "CC0-1.0", "Zlib",
]);
const allowed = (id) =>
  /[()]/.test(id)
    ? id.split(/[\s()]+|\bAND\b|\bOR\b/).filter(Boolean).every((t) => npmAllowed.has(t))
    : id
        .split(/\s+OR\s+/)
        .some((c) => c.split(/\s+AND\s+/).every((t) => npmAllowed.has(t.trim())));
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

// The fonts come in through CSS, which Vite's list leaves out; the admin ships their licenses.
const fontDir = join(root, "admin/static/licenses");
let fonts = "\n\nFonts in the admin\n------------------\n";
for (const f of readdirSync(fontDir).sort()) {
  fonts += `\n${rule}\n${f.replace(/\.txt$/, "")}\n\n${readFileSync(join(fontDir, f), "utf8").trim()}\n`;
}

writeFileSync(out, crates.trimEnd() + npm + fonts);
console.log(`${out}: ${bundled.length} npm packages, ${byText.size} distinct texts`);
