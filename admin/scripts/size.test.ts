import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { BUDGETS, CEILINGS, measure, overBudget } from "./size.mjs";

function fixture(files: Record<string, string | Buffer>): string {
  const dir = mkdtempSync(join(tmpdir(), "size-"));
  for (const [name, body] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, name)), { recursive: true });
    writeFileSync(join(dir, name), body);
  }
  return dir;
}

const modulepreload = (href: string) => `<link href="/admin/${href}" rel="modulepreload">`;
const random = (n: number) => randomBytes(n);

test("a build within budget passes", () => {
  const m = measure(fixture({ "index.html": modulepreload("_app/x.js"), "_app/x.js": "let a = 1;" }));
  expect(overBudget(m)).toEqual([]);
});

test("a text key left spelled out in build/_app fails; a short id passes", () => {
  const html = modulepreload("_app/x.js");
  expect(overBudget(measure(fixture({ "index.html": html, "_app/x.js": 'f("xl");' })))).toEqual([]);
  const problems = overBudget(measure(fixture({ "index.html": html, "_app/x.js": 'f("time.justNow");', "_app/v.json": '{"nav.dashboard":1}' })));
  expect(problems).toHaveLength(1);
  expect(problems[0]).toMatch(/^build\/_app still spells out text keys: /);
  expect(problems[0]).toContain("time.justNow (_app/x.js)");
  expect(problems[0]).toContain("nav.dashboard (_app/v.json)");
});

test("a .map file in build fails", () => {
  const m = measure(fixture({ "a.js.map": "{}" }));
  expect(m.maps).toEqual(["a.js.map"]);
  expect(overBudget(m)).toHaveLength(1);
});

test("over-budget sign-in JS fails", () => {
  const m = measure(fixture({ "index.html": modulepreload("_app/x.js"), "_app/x.js": random(101 * 1024) }));
  expect(m.signIn).toBeGreaterThan(100 * 1024);
  expect(overBudget(m)[0]).toMatch(/sign-in/);
  expect(overBudget(m)[0]).toMatch(/raise BUDGETS in size\.mjs in the same PR, with the reason/);
});

test("an oversized chunk, CSS and total each fail", () => {
  const big = measure(fixture({ "_app/a.js": random(171 * 1024) }));
  expect(overBudget(big)[0]).toMatch(/largest chunk/);
  const css = measure(fixture({ "_app/a.css": random(31 * 1024) }));
  expect(overBudget(css)[0]).toMatch(/CSS/);
  const files: Record<string, Buffer> = {};
  for (let i = 0; i < 5; i++) files[`_app/${i}.js`] = random(150 * 1024);
  expect(overBudget(measure(fixture(files))).join("\n")).toMatch(/together/);
});

const cli = fileURLToPath(new URL("./size.mjs", import.meta.url));
const exit = (dir: string) => {
  try {
    execFileSync("node", [cli, dir], { stdio: "pipe" });
    return 0;
  } catch (e) {
    return (e as { status: number }).status;
  }
};

test("the CLI exits 1 on a .map and 0 on a clean build", () => {
  expect(exit(fixture({ "a.js.map": "{}" }))).toBe(1);
  expect(exit(fixture({ "index.html": modulepreload("_app/x.js"), "_app/x.js": "let a = 1;" }))).toBe(0);
});

test("a compressed .map sibling counts as a map", () =>
  expect(measure(fixture({ "a.js.map.br": "x" })).maps).toEqual(["a.js.map.br"]));

test("reordered link attributes still count toward sign-in JS", () => {
  const html = '<link rel="modulepreload" href="/admin/_app/x.js">';
  const m = measure(fixture({ "index.html": html, "_app/x.js": random(101 * 1024) }));
  expect(overBudget(m)[0]).toMatch(/sign-in/);
});

test("an index.html with no preload links fails", () => {
  const m = measure(fixture({ "index.html": "<html></html>" }));
  expect(overBudget(m)[0]).toMatch(/no modulepreload/);
});

test("the sign-in route's node and what it imports count toward sign-in JS; lazy imports don't", () => {
  const m = measure(
    fixture({
      "index.html": modulepreload("_app/immutable/entry/app.a.js"),
      "_app/immutable/entry/app.a.js": 'const dictionary={"/":[2],"/sign-in":[4]};',
      "_app/immutable/nodes/4.b.js": 'import{t}from"../chunks/c.js";import("../chunks/lazy.js");',
      "_app/immutable/chunks/c.js": random(60 * 1024),
      "_app/immutable/chunks/lazy.js": random(60 * 1024),
    }),
  );
  expect(m.signIn).toBeGreaterThan(60 * 1024);
  expect(m.signIn).toBeLessThan(100 * 1024);
});

test("an app.js with no sign-in route fails", () => {
  const m = measure(
    fixture({
      "index.html": modulepreload("_app/immutable/entry/app.a.js"),
      "_app/immutable/entry/app.a.js": 'const dictionary={"/":[2]};',
    }),
  );
  expect(overBudget(m)[0]).toMatch(/no \/sign-in route/);
});

test("no budget is above its ceiling", () => {
  for (const [key, [, ceiling]] of Object.entries(CEILINGS)) expect(BUDGETS[key as keyof typeof BUDGETS]).toBeLessThanOrEqual(ceiling);
});

test("the CLI prints each measure against its budget", () => {
  const out = execFileSync("node", [cli, fixture({ "index.html": modulepreload("_app/x.js"), "_app/x.js": "let a = 1;" })], { encoding: "utf8" });
  expect(out).toMatch(/^sign-in JS: 0\.0 KB gzip, budget 67 KB, ceiling 100 KB$/m);
  expect(out.trim().split("\n")).toHaveLength(12);
});

const app = (dictionary: string) => ({
  "index.html": modulepreload("_app/immutable/entry/app.a.js"),
  "_app/immutable/entry/app.a.js": `import"../chunks/start.js";const dictionary={${dictionary}};`,
  "_app/immutable/chunks/start.js": random(10 * 1024),
});

test("the builder route is measured on its own", () => {
  const m = measure(
    fixture({
      ...app('"/":[2],"/sign-in":[4],"/content-types/edit/[slug]":[7,[0,5]]'),
      "_app/immutable/nodes/4.b.js": 'import"../chunks/start.js";',
      "_app/immutable/nodes/7.c.js": 'import"../chunks/builder.js";import"../chunks/start.js";import("../chunks/lazy.js");',
      "_app/immutable/chunks/builder.js": random(20 * 1024),
      "_app/immutable/chunks/lazy.js": random(30 * 1024),
    }),
  );
  expect(m.builder).toBeGreaterThan(20 * 1024);
  expect(m.builder).toBeLessThan(21 * 1024);
});

test("a chunk shared with the edit screen isn't the builder's", () => {
  const m = measure(
    fixture({
      ...app('"/":[2],"/sign-in":[4],"/collections/[slug]/[id]":[3],"/content-types/new":[6],"/content-types/edit/[slug]":[7]'),
      "_app/immutable/nodes/3.a.js": 'import"../chunks/shared.js";',
      "_app/immutable/nodes/4.b.js": "",
      // The create route mounts the same builder, so what it shares with it still counts.
      "_app/immutable/nodes/6.d.js": 'import"../chunks/builder.js";',
      "_app/immutable/nodes/7.c.js": 'import"../chunks/builder.js";import"../chunks/shared.js";',
      "_app/immutable/chunks/builder.js": random(20 * 1024),
      "_app/immutable/chunks/shared.js": random(40 * 1024),
    }),
  );
  expect(m.builder).toBeGreaterThan(20 * 1024);
  expect(m.builder).toBeLessThan(21 * 1024);
});

test("an over-budget builder route fails, and an app.js with no builder route fails", () => {
  const big = measure(
    fixture({
      ...app('"/sign-in":[4],"/content-types/edit/[slug]":[7]'),
      "_app/immutable/nodes/4.b.js": "",
      "_app/immutable/nodes/7.c.js": random(51 * 1024),
    }),
  );
  expect(overBudget(big).join("\n")).toMatch(/builder route is .* over its 50 KB budget/);
  const none = measure(fixture({ ...app('"/sign-in":[4]'), "_app/immutable/nodes/4.b.js": "" }));
  expect(overBudget(none)).toContain("app.js names no /content-types/edit/[slug] route, so the builder route could not be measured.");
});

// Every route measured on its own, each node with a file of its own.
const routes = '"/sign-in":[4],"/content-types/edit/[slug]":[7],"/settings/roles":[15],"/account":[5,[2]],"/account/security":[6,[2]],"/account/keys":[8,[2]],"/collections/[slug]/trash/[id]":[9],"/collections/[slug]/[id]/history":[10],"/globals/[slug]/history":[11],"/tools/jobs":[16]';
const nodes = {
  "_app/immutable/nodes/2.l.js": 'import"../chunks/shell.js";',
  "_app/immutable/nodes/4.b.js": "",
  "_app/immutable/nodes/7.c.js": "",
  "_app/immutable/nodes/15.r.js": 'import"../chunks/roles.js";import"../chunks/shared.js";import("../chunks/lazy.js");',
  "_app/immutable/nodes/5.p.js": 'import"../chunks/shell.js";',
  "_app/immutable/nodes/6.s.js": 'import"../chunks/shell.js";',
  "_app/immutable/nodes/8.k.js": 'import"../chunks/keys.js";import"../chunks/shared.js";',
  "_app/immutable/nodes/9.t.js": 'import"../chunks/shared.js";',
  // Both History routes mount one component: its chunk is still the route's own.
  "_app/immutable/nodes/10.h.js": 'import"../chunks/history.js";import"../chunks/shared.js";',
  "_app/immutable/nodes/11.g.js": 'import"../chunks/history.js";',
  "_app/immutable/nodes/16.j.js": 'import"../chunks/jobs.js";import"../chunks/shared.js";',
  "_app/immutable/chunks/jobs.js": random(3 * 1024),
  "_app/immutable/chunks/shell.js": random(30 * 1024),
  "_app/immutable/chunks/shared.js": random(30 * 1024),
  "_app/immutable/chunks/lazy.js": random(30 * 1024),
};

test("each new route's own code is measured", () => {
  const m = measure(fixture({ ...app(routes), ...nodes, "_app/immutable/chunks/roles.js": random(4 * 1024), "_app/immutable/chunks/keys.js": random(6 * 1024), "_app/immutable/chunks/history.js": random(8 * 1024) }));
  // A chunk another node reaches (shared.js, the account layout's shell.js) isn't the route's own.
  expect(m.roles).toBeGreaterThan(4 * 1024);
  expect(m.roles).toBeLessThan(5 * 1024);
  expect(m.accountKeys).toBeGreaterThan(6 * 1024);
  expect(m.accountKeys).toBeLessThan(7 * 1024);
  expect(m.accountProfile).toBeLessThan(1024);
  expect(m.accountSecurity).toBeLessThan(1024);
  expect(m.trashed).toBeLessThan(1024);
  expect(m.history).toBeGreaterThan(8 * 1024);
  expect(m.history).toBeLessThan(9 * 1024);
  expect(overBudget(m)).toEqual([]);
});

test("an over-budget route fails, and a missing route node is reported", () => {
  const big = measure(fixture({ ...app(routes), ...nodes, "_app/immutable/chunks/roles.js": random(11 * 1024), "_app/immutable/chunks/keys.js": "", "_app/immutable/chunks/history.js": "" }));
  expect(overBudget(big)).toEqual([expect.stringMatching(/^The roles route is .* over its 10 KB budget\. That is its ceiling too, so cut it back under 10 KB\.$/)]);
  const none = measure(fixture({ ...app('"/sign-in":[4],"/content-types/edit/[slug]":[7]'), "_app/immutable/nodes/4.b.js": "", "_app/immutable/nodes/7.c.js": "" }));
  expect(overBudget(none)).toEqual([
    "app.js names no /settings/roles route, so the roles route could not be measured.",
    "app.js names no /account route, so the account profile route could not be measured.",
    "app.js names no /account/security route, so the password and sessions route could not be measured.",
    "app.js names no /account/keys route, so the API keys route could not be measured.",
    "app.js names no /collections/[slug]/trash/[id] route, so the trashed document route could not be measured.",
    "app.js names no /collections/[slug]/[id]/history route, so the history route could not be measured.",
    "app.js names no /tools/jobs route, so the tools jobs route could not be measured.",
  ]);
});

test("toolsJobs is measured", () => {
  const m = measure(fixture({ ...app(routes), ...nodes, "_app/immutable/chunks/roles.js": "", "_app/immutable/chunks/keys.js": "" }));
  // Its own chunk counts; the chunk it shares with the keys route doesn't.
  expect(m.toolsJobs).toBeGreaterThan(3 * 1024);
  expect(m.toolsJobs).toBeLessThan(4 * 1024);
  const big = measure(fixture({ ...app(routes), ...nodes, "_app/immutable/chunks/roles.js": "", "_app/immutable/chunks/keys.js": "", "_app/immutable/chunks/jobs.js": random(11 * 1024) }));
  expect(overBudget(big)).toEqual([expect.stringMatching(/^The tools jobs route is .* over its 10 KB budget\. That is its ceiling too, so cut it back under 10 KB\.$/)]);
});

test("history and trashed routes are measured", () => {
  const build = (trashed: number, history: number) =>
    measure(fixture({ ...app(routes), ...nodes, "_app/immutable/nodes/9.t.js": 'import"../chunks/trashed.js";import"../chunks/shared.js";', "_app/immutable/chunks/trashed.js": random(trashed * 1024), "_app/immutable/chunks/roles.js": "", "_app/immutable/chunks/keys.js": "", "_app/immutable/chunks/history.js": random(history * 1024) }));
  const m = build(3, 5);
  expect(m.trashed).toBeGreaterThan(3 * 1024);
  expect(m.trashed).toBeLessThan(4 * 1024);
  expect(m.history).toBeGreaterThan(5 * 1024);
  expect(m.history).toBeLessThan(6 * 1024);
  expect(overBudget(m)).toEqual([]);
  expect(overBudget(build(11, 11))).toEqual([
    expect.stringMatching(/^The trashed document route is .* over its 10 KB budget\. That is its ceiling too/),
    expect.stringMatching(/^The history route is .* over its 10 KB budget\. That is its ceiling too/),
  ]);
});

test("entry/start importing anything but payload and the preload helper fails", () => {
  const e = "_app/immutable/entry/";
  const build = (start: string) =>
    fixture({
      [`${e}start.A1.js`]: start,
      [`${e}payload.B2.js`]: "export let p = 1;",
      [`${e}../chunks/H3.js`]: "export const preload = () => 'modulepreload';",
      [`${e}../chunks/S4.js`]: "export let s = 1;",
    });
  expect(overBudget(measure(build('import{p}from"./payload.B2.js";import{preload}from"../chunks/H3.js";')))).toEqual([]);
  const bad = overBudget(measure(build('import{p}from"./payload.B2.js";import{s}from"../chunks/S4.js";')));
  expect(bad.join()).toMatch(/entry\/start\.js imports _app\/immutable\/chunks\/S4\.js/);
});
