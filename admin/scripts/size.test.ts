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
  expect(out.trim().split("\n")).toHaveLength(4);
});
