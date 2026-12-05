import { randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { expect, test } from "vitest";
import { measure, overBudget } from "./size.mjs";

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

test("importing size.mjs doesn't run the CLI", () => {
  // The CLI would exit the test process or print; reaching this line shows it didn't.
  expect(typeof measure).toBe("function");
});
