import { mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "vitest";
import en from "../src/lib/i18n/en.json";
import { t } from "../src/lib/i18n/t.ts";
import { keyMap, rewrite, shortKeys, textFiles } from "./short-keys.mjs";

function texts(...files: Record<string, string>[]): string[] {
  const dir = mkdtempSync(join(tmpdir(), "keys-"));
  return files.map((body, i) => {
    const path = join(dir, `${i}.json`).split("\\").join("/");
    writeFileSync(path, JSON.stringify(body));
    return path;
  });
}

const { short } = keyMap(texts({ "a.title": "Title", "a.items_one": "{count} item", "a.items_other": "{count} items" }, { "b.save": "Save" }));

test("a literal key and a plural's base each become a short id", () => {
  expect(rewrite(`t("a.title") + t('b.save', { x }) + t(\n  "a.items", { count })`, short)).toBe(
    `t("${short("a.title")}") + t("${short("b.save")}", { x }) + t(\n  "${short("a.items")}", { count })`,
  );
  // t.ts looks up `${key}_one`, so the JSON's plural keys keep their suffix on the same id.
  expect(short("a.items_one")).toBe(`${short("a.items")}_one`);
  expect(new Set(["a.title", "a.items", "b.save"].map(short)).size).toBe(3);
});

test("other calls, `t()` in a comment and code without t() are left alone", () => {
  const code = `post("a.title"); x.t("a.title"); $t(y); // calls t() first\nconst z = 1;`;
  expect(rewrite(code, short)).toBe(code);
});

test("an unknown key fails, naming it and its line", () =>
  expect(() => rewrite(`ok;\nt("a.missing")`, short)).toThrow('line 2: no admin text for "a.missing" in any text file.'));

test("a key that isn't a string literal fails", () => {
  for (const code of ["t(key)", "t(`a.${x}`)", 't("a." + x)', "t(\n  KEYS[k], { count })"])
    expect(() => rewrite(code, short), code).toThrow("t() takes a string literal key");
});

test("two text files that give one key different text fail; the same text is fine", () => {
  expect(() => keyMap(texts({ "a.x": "One" }, { "a.x": "Two" }))).toThrow(/Text key "a.x" is in .* with different text/);
  expect(keyMap(texts({ "a.x": "One" }, { "a.x": "One" })).keys).toEqual(["a.x"]);
});

test("the plugin rewrites text files and sources, and nothing else", () => {
  const files = texts({ "a.title": "Title" });
  const plugin = shortKeys(files);
  const id = keyMap(files).short("a.title");
  expect(JSON.parse(plugin.transform('{"a.title":"Title"}', files[0])!)).toEqual({ [id!]: "Title" });
  const src = new URL("../src/lib/x.svelte", import.meta.url).pathname;
  expect(plugin.transform('{t("a.title")}', src)).toBe(`{t("${id}")}`);
  expect(() => plugin.transform("{t(k)}", src)).toThrow(/lib\/x\.svelte, line 1: t\(\) takes a string literal key/);
  for (const other of [`${src}?svelte&type=style&lang.css`, src.replace(".svelte", ".test.ts"), "/elsewhere/x.ts"])
    expect(plugin.transform('t("a.title")', other)).toBeUndefined();
});

test("dev and tests keep the real keys: the plugin runs in `vite build` only", () => {
  expect(shortKeys([]).apply).toBe("build");
  // Vitest loaded en.json and t.ts untouched.
  expect(Object.keys(en)).toContain("time.justNow");
  expect(t("time.justNow")).toBe(en["time.justNow"]);
});

test("the text files found from the code are exactly src/lib/i18n/*.json", () => {
  // t.ts's and every addText() caller's JSON imports, users.json by a dynamic import(). A data
  // JSON imported next to addText(), or a text file loaded some other way, fails here.
  const dir = new URL("../src/lib/i18n/", import.meta.url);
  const all = readdirSync(dir).filter((f) => f.endsWith(".json")).map((f) => `lib/i18n/${f}`).sort();
  expect(textFiles().map((f) => f.replace(/^.*\/src\//, ""))).toEqual(all);
});
