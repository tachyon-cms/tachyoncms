import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import builder from "./builder.json";
import deleting from "./builder-delete.json";
import history from "./history.json";
import locks from "./locks.json";
import trash from "./trash.json";
import en from "./en.json";
import roles from "./roles.json";
import account from "./account.json";
import users from "./users.json";
import jobs from "./jobs.json";
import { t } from "./t.ts";

test("fills placeholders", () => expect(t("test.hello", { name: "Ann" })).toBe("Hello, Ann"));

test("picks plural forms", () => {
  expect(t("test.items", { count: 1 })).toBe("1 item");
  expect(t("test.items", { count: 3 })).toBe("3 items");
});

test("shows counts in the admin's number format, other numbers as they are", () => {
  expect(t("test.items", { count: 1000 })).toBe("1,000 items");
  expect(t("test.showing", { count: 1200, total: 3400 })).toBe("Showing 1,200 of 3,400");
  expect(t("errors.busy", { seconds: 1500 })).toBe("The server is busy; try again in 1500 seconds");
});

test("uses a key without plurals even when given a count", () =>
  expect(t("test.showing", { count: 3, total: 9 })).toBe("Showing 3 of 9"));

test("throws on a missing key outside a shipped build", () => {
  const missing = "test.missing"; // not a literal, so the key scan skips it
  expect(() => t(missing)).toThrow('no admin text for "test.missing"');
});

test("every literal key exists and every key is used", () => {
  const src = fileURLToPath(new URL("../../", import.meta.url));
  const used = new Set<string>();
  for (const file of readdirSync(src, { recursive: true, encoding: "utf8" })) {
    if (!/\.(ts|svelte)$/.test(file)) continue;
    for (const [, , key] of readFileSync(src + file, "utf8").matchAll(/\bt\(\s*(["'`])([^"'`]+)\1/g)) {
      used.add(key);
    }
  }
  const keys = new Set([...Object.keys(en), ...Object.keys(builder), ...Object.keys(deleting), ...Object.keys(users), ...Object.keys(roles), ...Object.keys(account), ...Object.keys(history), ...Object.keys(trash), ...Object.keys(locks), ...Object.keys(jobs)].map((key) => key.replace(/_(one|other)$/, "")));
  expect([...used].filter((key) => !keys.has(key))).toEqual([]);
  expect([...keys].filter((key) => !used.has(key))).toEqual([]);
});

test("no key is defined in two files", () => {
  // Each file's text is added over the rest, so a key in two would show whichever loaded last.
  const seen = new Map<string, number>();
  for (const file of [en, builder, deleting, users, roles, account, jobs]) for (const key of Object.keys(file)) seen.set(key, (seen.get(key) ?? 0) + 1);
  expect([...seen].filter(([, n]) => n > 1).map(([key]) => key)).toEqual([]);
});

test("the builder's text is kept apart from the rest, so sign-in doesn't load it", () => {
  // Every builder.* key lives in builder.json, nothing else does, and no key is in both; the
  // delete's own (builder.delete.*) in builder-delete.json, which loads only with its dialog.
  expect(Object.keys(en).filter((key) => key.startsWith("builder."))).toEqual([]);
  expect(Object.keys(builder).filter((key) => !key.startsWith("builder.") || key.startsWith("builder.delete."))).toEqual([]);
  expect(Object.keys(deleting).filter((key) => !key.startsWith("builder.delete."))).toEqual([]);
  expect(Object.keys(builder).filter((key) => key in en)).toEqual([]);
});

test("the users, roles and account text each live in their own file", () => {
  // So the list and sign-in don't carry them; account.label and account.menu stay in en.json,
  // since the header shows them on every screen.
  const shared = new Set(["account.label", "account.menu"]);
  const files: [string, Record<string, string>][] = [["users.", users], ["roles.", roles], ["account.", account]];
  for (const [prefix, own] of files) {
    expect(Object.keys(en).filter((key) => key.startsWith(prefix) && !shared.has(key.replace(/_(one|other)$/, "")))).toEqual([]);
    expect(Object.keys(own).filter((key) => !key.startsWith(prefix) || shared.has(key.replace(/_(one|other)$/, "")))).toEqual([]);
  }
});

test("every file using the builder's text loads it first", () => {
  const src = fileURLToPath(new URL("../../", import.meta.url));
  const late: string[] = [];
  for (const file of readdirSync(src, { recursive: true, encoding: "utf8" })) {
    if (!/\.(ts|svelte)$/.test(file) || /\.test\.ts$/.test(file)) continue;
    const text = readFileSync(src + file, "utf8");
    if (!/\bt\(\s*["'`]builder\./.test(text)) continue;
    const first = /^\s*import\s+[^;]*?["']([^"']+)["']/m.exec(text.replace(/^[\s\S]*?<script[^>]*>/, ""))?.[1];
    if (first !== "./text.ts" && first !== "#lib/builder/text.ts") late.push(file);
    // The delete's text, which builder.json doesn't hold, by its own module.
    if (/\bt\(\s*["'`]builder\.delete\./.test(text) && !/import\s+["'](\.\/|#lib\/builder\/)delete-text\.ts["']/.test(text)) late.push(file);
  }
  expect(late).toEqual([]);
});

test("no builder text points writers at a plan step", () => {
  for (const text of [...Object.values(builder), ...Object.values(deleting)]) expect(text).not.toMatch(/\bsteps?\b/i);
});

test("history, trash and locks text each live in their own file", () => {
  for (const [prefix, own] of [["history.", history], ["trash.", trash], ["locks.", locks]] as [string, Record<string, string>][]) {
    expect(Object.keys(en).filter((key) => key.startsWith(prefix))).toEqual([]);
    expect(Object.keys(own).filter((key) => !key.startsWith(prefix))).toEqual([]);
  }
});
