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
  const maps = files.filter((f) => f.endsWith(".map"));
  const app = files.filter((f) => f.startsWith("_app/") && /\.(js|css)$/.test(f));
  const size = (f) => gz(join(buildDir, f));
  const sum = (list) => list.reduce((n, f) => n + size(f), 0);

  // The sign-in page loads every module index.html preloads or imports.
  let signInFiles = [];
  if (existsSync(join(buildDir, "index.html"))) {
    const html = readFileSync(join(buildDir, "index.html"), "utf8");
    const hrefs = [...html.matchAll(/href="([^"]+\.js)"\s+rel="modulepreload"/g), ...html.matchAll(/import\("([^"]+\.js)"\)/g)];
    signInFiles = [...new Set(hrefs.map((m) => m[1].replace(/^\/(admin\/)?/, "")))].filter((f) => files.includes(f));
  }

  return {
    signIn: sum(signInFiles),
    largest: Math.max(0, ...app.filter((f) => f.endsWith(".js")).map(size)),
    total: sum(app),
    css: sum(app.filter((f) => f.endsWith(".css"))),
    maps,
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
  for (const f of m.maps) out.push(`${f} is a source map, and build/ must not ship one.`);
  return out;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const problems = overBudget(measure(process.argv[2] ?? "build"));
  if (problems.length) {
    console.error(problems.join("\n"));
    process.exit(1);
  }
}
