// Bundle budgets (gzip). `npm run build` fails when one is broken.
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";

const KB = 1024;
const gz = (p) => gzipSync(readFileSync(p), { level: 9 }).length;

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* walk(p);
    else yield p;
  }
}

export function measure(buildDir) {
  const files = [...walk(buildDir)].map((p) => relative(buildDir, p).split("\\").join("/"));
  const maps = files.filter((f) => /\.map(\.(br|gz))?$/.test(f));
  const app = files.filter((f) => f.startsWith("_app/") && /\.(js|css)$/.test(f));
  const size = (f) => gz(join(buildDir, f));
  let noPreload = false;
  const sum = (list) => list.reduce((n, f) => n + size(f), 0);

  // shortcut: shell only. The sign-in route's own node and CSS load at run time and aren't in
  // index.html, so they aren't counted until that route exists (step 7); then resolve it here.
  let signInFiles = [];
  if (existsSync(join(buildDir, "index.html"))) {
    const html = readFileSync(join(buildDir, "index.html"), "utf8");
    const preloads = [...html.matchAll(/<link\b[^>]*>/g)]
      .map((m) => m[0])
      .filter((tag) => /\brel="modulepreload"/.test(tag))
      .map((tag) => tag.match(/\bhref="([^"]+)"/)?.[1])
      .filter(Boolean);
    const imports = [...html.matchAll(/import\("([^"]+\.js)"\)/g)].map((m) => m[1]);
    signInFiles = [...new Set([...preloads, ...imports].map((h) => h.replace(/^\/(admin\/)?/, "")))].filter((f) =>
      files.includes(f),
    );
    // A shell that preloads nothing would make the sign-in budget pass on an empty measure.
    if (!preloads.length) noPreload = true;
  }
  return {
    signIn: sum(signInFiles),
    largest: Math.max(0, ...app.filter((f) => f.endsWith(".js")).map(size)),
    total: sum(app),
    css: sum(app.filter((f) => f.endsWith(".css"))),
    maps,
    noPreload,
  };
}

export function overBudget(m) {
  const kb = (n) => `${(n / KB).toFixed(1)} KB`;
  const out = [];
  const check = (name, got, max) => {
    if (got > max * KB) out.push(`The ${name} is ${kb(got)} gzip, over its ${max} KB budget.`);
  };
  check("sign-in JS", m.signIn, 100);
  check("largest chunk", m.largest, 170);
  check("JS and CSS together", m.total, 700);
  check("CSS", m.css, 30);
  if (m.noPreload) out.push("index.html has no modulepreload links, so the sign-in JS could not be measured.");
  for (const f of m.maps) out.push(`${f} is a source map, and build/ must not ship one.`);
  return out;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const problems = overBudget(measure(process.argv[2] ?? "build"));
  if (problems.length) {
    console.error(problems.join("\n"));
    process.exit(1);
  }
}
