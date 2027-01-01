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
  // Admin step 3's routes, 10 KB each of their own (spec D23): the budget is the ceiling.
  roles: ["roles route", 10],
  accountProfile: ["account profile route", 10],
  accountSecurity: ["password and sessions route", 10],
  accountKeys: ["API keys route", 10],
  // Admin step 4's lazy route (spec D1): its budget is its ceiling, as step 3's are.
  trashed: ["trashed document route", 10],
  history: ["history route", 10],
  // Safe-to-expose's Tools › Jobs (spec, Performance budgets).
  toolsJobs: ["tools jobs route", 10],
};
/** The build as measured on 2026-12-07 plus 10%, rounded up to a whole KB: growth shows here
 * long before it reaches a ceiling. Never above the ceilings. `builder`, `total` and `css` are
 * admin step 2's limits: raised on 2026-12-08 (builder 45 to 50, total 380 to 400, CSS 20
 * to 22) when the builder's settings tab filled them with half the step to go, and kept at its
 * end (builder 49.6, total 397.5, CSS 21.4): more room now needs a saving or a ruling, not a
 * re-measure. Sign-in is unaffected: only an Admin loads the builder. On 2026-12-23 the total
 * had grown to 399.9, and dropping TipTap's unused extensions (vite.config.ts) took it to 397.8.
 * On 2026-12-24 admin step 3's screens (spec D23, M1) raised the total from 400 to 420 when
 * Your account's Password and sessions tab took it to 403.1; the other budgets stay. On
 * 2026-12-24 admin step 4's Trash tab took the total to 421.4, and the one raise its plan
 * allowed set it to 440 (#657); the plan was to cut, not raise again, past that. On 2026-12-24
 * the trashed view took CSS to 22.0 after sharing the edit screen's frame (forms.css doc-*), with
 * History and the lock screens still to come, so `css` went from 22 to 24 (#660). History
 * (spec D1) adds its own route budget at its ceiling, 10 KB, as the trashed view did, and took the
 * total to 438.3. The total counts every lazy chunk, rolldown's re-splitting of shared modules
 * added about 3 KB of it, and step 4's remaining screens (the Revisions line, restore, locking)
 * can't fit in 1.7 KB. Cutting them would have dropped planned screens, so the project owner
 * approved a second raise against that plan: `total` from 440 to 460 (#661), once; sign-in, largest,
 * CSS and the route budgets stay. On 2026-12-25, admin step 4's screens (History, Trash,
 * locking) took the total to 449.7 KB; total raised 420 to 440 in #657, then 440 to 460 in #661.
 * More room needs a saving. On 2026-12-27 Tools › Jobs (Safe-to-expose spec, Performance
 * budgets) added its own route budget at its ceiling, 10 KB; total and CSS stay as #660 and
 * #661 set them. */
export const BUDGETS = { signIn: 67, largest: 148, total: 460, css: 24, builder: 50, roles: 10, accountProfile: 10, accountSecurity: 10, accountKeys: 10, trashed: 10, history: 10, toolsJobs: 10 };
const EDIT = "/content-types/edit/[slug]";
/** The route each per-route budget measures, and any route that mounts the same code. A new
 * route a step adds goes here too, with its budget in CEILINGS and BUDGETS: one left out has
 * no budget of its own, and grows unseen inside the total. */
const ROUTES = {
  // The create route mounts the same builder, so what it shares with it still counts.
  builder: [EDIT, ["/content-types/new"]],
  roles: ["/settings/roles"],
  accountProfile: ["/account"],
  accountSecurity: ["/account/security"],
  accountKeys: ["/account/keys"],
  trashed: ["/collections/[slug]/trash/[id]"],
  // A global's History mounts the same component.
  history: ["/collections/[slug]/[id]/history", ["/globals/[slug]/history"]],
  toolsJobs: ["/tools/jobs"],
};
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
  const routeFiles = {};
  const noRouteNode = [];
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
      const app = readFileSync(join(buildDir, entry), "utf8");
      for (const [key, [id, sameAs]] of Object.entries(ROUTES)) {
        routeFiles[key] = routeOwn(buildDir, app, files, id, sameAs);
        if (!routeFiles[key]) noRouteNode.push(key);
      }
    }
    signInFiles = staticImports(buildDir, signInFiles, files);
    for (const key in routeFiles) routeFiles[key] = routeFiles[key]?.filter((f) => !signInFiles.includes(f));
  }
  return {
    startStray: startStray(buildDir, files),
    longKeys: longKeys(buildDir, files),
    signIn: sum(signInFiles),
    largest: Math.max(0, ...app.filter((f) => f.endsWith(".js")).map(size)),
    total: sum(app),
    css: sum(app.filter((f) => f.endsWith(".css"))),
    ...Object.fromEntries(Object.keys(ROUTES).map((key) => [key, sum(routeFiles[key] ?? [])])),
    maps,
    noPreload,
    noSignInNode,
    noRouteNode,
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
 * a file or a call. A quoted string that is a whole key counts; every key has a dot, so no
 * ordinary word does. */
function longKeys(buildDir, files) {
  const keys = new Set(keyMap().keys);
  const found = new Set();
  for (const f of files.filter((f) => f.startsWith("_app/") && /\.(js|json)$/.test(f)))
    for (const [, , s] of readFileSync(join(buildDir, f), "utf8").matchAll(/(["'`])([\w.-]+)\1/g)) if (keys.has(s)) found.add(`${s} (${f})`);
  return [...found];
}

/** The node file of route `id` in app.js's dictionary (`"/id":[~7,[0,5]]`, page node first). */
const nodeOf = (app, id, files) => {
  const n = app.match(new RegExp(`"${id.replace(/[[\]/]/g, "\\$&")}":\\[~?(\\d+)`))?.[1];
  return files.find((f) => n !== undefined && f.startsWith(`_app/immutable/nodes/${n}.`) && f.endsWith(".js"));
};

/** Route `id`'s own code (M1): its node's static closure minus what any other route node
 * reaches. A route in `sameAs` mounts the same code, so it isn't "other". Undefined when app.js
 * names no such route. */
function routeOwn(buildDir, app, files, id, sameAs = []) {
  const node = nodeOf(app, id, files);
  if (!node) return undefined;
  const same = sameAs.map((s) => nodeOf(app, s, files));
  const others = files.filter((f) => /^_app\/immutable\/nodes\/[^/]+\.js$/.test(f) && f !== node && !same.includes(f));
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
        `The ${name} is ${kb(m[key])} gzip, over its ${BUDGETS[key]} KB budget. ` +
          // At its ceiling there's no room to raise it into.
          (BUDGETS[key] >= CEILINGS[key][1]
            ? `That is its ceiling too, so cut it back under ${BUDGETS[key]} KB.`
            : `If it has to grow, raise BUDGETS in size.mjs in the same PR, with the reason, to the new size plus 10% (at most ${CEILINGS[key][1]} KB).`),
      );
  if (m.noPreload) out.push("index.html has no modulepreload links, so the sign-in JS could not be measured.");
  if (m.noSignInNode) out.push("app.js names no /sign-in route, so the sign-in JS could not be measured.");
  for (const key of m.noRouteNode ?? []) out.push(`app.js names no ${ROUTES[key][0]} route, so the ${CEILINGS[key][0]} could not be measured.`);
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
