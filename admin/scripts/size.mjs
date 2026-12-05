// Bundle budgets (gzip). `npm run build` fails when one is broken.
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, posix, relative } from "node:path";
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

  // The sign-in page loads index.html's entry and preloads, then its own route node at run
  // time; the router's dictionary in app.js names that node.
  let signInFiles = [];
  let noSignInNode = false;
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
    const entry = files.find((f) => /^_app\/immutable\/entry\/app\.[^/]+\.js$/.test(f));
    if (entry) {
      const n = readFileSync(join(buildDir, entry), "utf8").match(/"\/sign-in":\[~?(\d+)/)?.[1];
      const node = files.find((f) => n !== undefined && f.startsWith(`_app/immutable/nodes/${n}.`) && f.endsWith(".js"));
      if (node) signInFiles.push(node);
      else noSignInNode = true;
    }
    signInFiles = staticImports(buildDir, signInFiles, files);
  }
  return {
    signIn: sum(signInFiles),
    largest: Math.max(0, ...app.filter((f) => f.endsWith(".js")).map(size)),
    total: sum(app),
    css: sum(app.filter((f) => f.endsWith(".css"))),
    maps,
    noPreload,
    noSignInNode,
  };
}

/** `start` and every JS file it imports statically, however deep: what loads before the page
 * can run. Dynamic `import()`s load later, so they don't count. */
function staticImports(buildDir, start, files) {
  const seen = new Set();
  const visit = (f) => {
    if (seen.has(f) || !files.includes(f)) return;
    seen.add(f);
    if (!f.endsWith(".js")) return;
    for (const [, spec] of readFileSync(join(buildDir, f), "utf8").matchAll(/(?:\bfrom|\bimport)\s*["']([^"']+\.js)["']/g)) {
      visit(spec.startsWith(".") ? posix.join(posix.dirname(f), spec) : spec.replace(/^\/(admin\/)?/, ""));
    }
  };
  start.forEach(visit);
  return [...seen];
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
  if (m.noSignInNode) out.push("app.js names no /sign-in route, so the sign-in JS could not be measured.");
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
