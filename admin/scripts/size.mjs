// Bundle budgets (gzip). `npm run build` fails when one is broken.
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, posix, relative } from "node:path";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { keyMap } from "./short-keys.mjs";

const KB = 1024;

/** What each budget measures, its name in messages, and its ceiling in KB (spec, Performance
 * budgets). */
export const CEILINGS = {
  signIn: ["sign-in JS", 100],
  largest: ["largest chunk", 170],
  total: ["JS and CSS together", 700],
  css: ["CSS", 30],
  builder: ["builder route", 50],
};
/** The build as measured on 2026-12-07 plus 10%, rounded up to a whole KB: growth shows here
 * long before it reaches a ceiling. Never above the ceilings. `builder`, `total` and `css` are
 * admin step 2's limits: raised on 2026-12-08 (builder 45 to 50, total 380 to 400, CSS 20
 * to 22) when the builder's settings tab filled them with half the step to go, and kept at its
 * end (builder 49.6, total 397.5, CSS 21.4): more room now needs a saving or a ruling, not a
 * re-measure. Sign-in is unaffected: only an Admin loads the builder. On 2026-12-23 the total
 * had grown to 399.9, and dropping TipTap's unused extensions (vite.config.ts) took it to 397.8.
 * On 2026-12-24 admin step 3's screens (spec D23, M1) raised the total from 400 to 420 when
 * Your account's Password and sessions tab took it to 403.1; the other budgets stay. */
export const BUDGETS = { signIn: 67, largest: 148, total: 420, css: 22, builder: 50 };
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
  let builderFiles = [];
  let noBuilderNode = false;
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
      builderFiles = builderOwn(buildDir, readFileSync(join(buildDir, entry), "utf8"), files);
      noBuilderNode = !builderFiles;
    }
    signInFiles = staticImports(buildDir, signInFiles, files);
    if (builderFiles) builderFiles = builderFiles.filter((f) => !signInFiles.includes(f));
  }
  return {
    startStray: startStray(buildDir, files),
    longKeys: longKeys(buildDir, files),
    signIn: sum(signInFiles),
    largest: Math.max(0, ...app.filter((f) => f.endsWith(".js")).map(size)),
    total: sum(app),
    css: sum(app.filter((f) => f.endsWith(".css"))),
    builder: sum(builderFiles ?? []),
    maps,
    noPreload,
    noSignInNode,
    noBuilderNode,
  };
}

/** What entry/start.*.js imports statically besides entry/payload.* and the one preload-helper
 * chunk (the one that mentions modulepreload). Anything else means the shell group swallowed
 * Kit's payload.js, and a missing chunk would reload the page instead of offering to. */
function startStray(buildDir, files) {
  const start = files.find((f) => /^_app\/immutable\/entry\/start\.[^/]+\.js$/.test(f));
  if (!start) return []; // not a SvelteKit build (a test fixture)
  let helpers = 0;
  return [...readFileSync(join(buildDir, start), "utf8").matchAll(/\bfrom\s*["']([^"']+\.js)["']/g)]
    .map((m) => posix.join(posix.dirname(start), m[1]))
    .filter((f) => !/^_app\/immutable\/entry\/payload\.[^/]+\.js$/.test(f))
    .filter((f) => !(files.includes(f) && readFileSync(join(buildDir, f), "utf8").includes("modulepreload") && !helpers++));
}

/** Text keys still spelled out in build/_app: the short-keys plugin (vite.config.ts) missed
 * a file or a call. A quoted string that is a whole key counts; keys under 6 characters are
 * too likely to be ordinary words. */
function longKeys(buildDir, files) {
  const wanted = new Set(keyMap().keys.filter((k) => k.length >= 6));
  const found = new Set();
  for (const f of files.filter((f) => f.startsWith("_app/") && /\.(js|json)$/.test(f)))
    for (const [, s] of readFileSync(join(buildDir, f), "utf8").matchAll(/["'`]([\w.-]+)["'`]/g)) if (wanted.has(s)) found.add(`${s} (${f})`);
  return [...found];
}

const EDIT = "/content-types/edit/[slug]";
/** The node file of route `id` in app.js's dictionary (`"/id":[~7,[0,5]]`, page node first). */
const nodeOf = (app, id, files) => {
  const n = app.match(new RegExp(`"${id.replace(/[[\]/]/g, "\\$&")}":\\[~?(\\d+)`))?.[1];
  return files.find((f) => n !== undefined && f.startsWith(`_app/immutable/nodes/${n}.`) && f.endsWith(".js"));
};

/** The builder's own code (M1): the edit route's static closure minus what any other route
 * node reaches. The create route mounts the same builder, so it isn't "other". Undefined when
 * app.js names no builder route. */
function builderOwn(buildDir, app, files) {
  const node = nodeOf(app, EDIT, files);
  if (!node) return undefined;
  const create = nodeOf(app, "/content-types/new", files);
  const others = files.filter((f) => /^_app\/immutable\/nodes\/[^/]+\.js$/.test(f) && f !== node && f !== create);
  const shared = new Set(staticImports(buildDir, others, files));
  return staticImports(buildDir, [node], files).filter((f) => !shared.has(f));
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
  for (const [key, [name]] of Object.entries(CEILINGS))
    if (m[key] > BUDGETS[key] * KB) out.push(
        `The ${name} is ${kb(m[key])} gzip, over its ${BUDGETS[key]} KB budget. If it has to grow, raise BUDGETS in size.mjs in the same PR, with the reason, to the new size plus 10% (at most ${CEILINGS[key][1]} KB).`,
      );
  if (m.noPreload) out.push("index.html has no modulepreload links, so the sign-in JS could not be measured.");
  if (m.noSignInNode) out.push("app.js names no /sign-in route, so the sign-in JS could not be measured.");
  if (m.noBuilderNode) out.push(`app.js names no ${EDIT} route, so the builder route could not be measured.`);
  if (m.startStray?.length)
    out.push(`entry/start.js imports ${m.startStray.join(", ")} statically; only entry/payload.js and the preload helper may load before init sets the payload, or a missing chunk reloads the page instead of offering to. Check the codeSplitting groups in vite.config.ts.`);
  if (m.longKeys?.length)
    out.push(`build/_app still spells out text keys: ${m.longKeys.slice(0, 5).join(", ")}${m.longKeys.length > 5 ? ` and ${m.longKeys.length - 5} more` : ""}. The short-keys plugin (scripts/short-keys.mjs) missed a text file or a t() call.`);
  for (const f of m.maps) out.push(`${f} is a source map, and build/ must not ship one.`);
  return out;
}

/** One line per budget: measured, budget and ceiling. */
export function report(m) {
  return Object.entries(CEILINGS).map(
    ([key, [name, ceiling]]) => `${name}: ${(m[key] / KB).toFixed(1)} KB gzip, budget ${BUDGETS[key]} KB, ceiling ${ceiling} KB`,
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const m = measure(process.argv[2] ?? "build");
  console.log(report(m).join("\n"));
  const problems = overBudget(m);
  if (problems.length) {
    console.error(problems.join("\n"));
    process.exit(1);
  }
}
