// Run under TZ=America/Denver as well as the default: expiry crosses a DST change.
import { expect, test } from "vitest";
import account from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import fixture from "./fixtures/scopes.json";
import { expiresAt, implied, scopesFrom, scopeWords, ticksFrom, type Column, type Ticks } from "./scopes.ts";

addText(account);

const columns: Column[] = ["read", "readDrafts", "write", "publish", "share"];
const implies = fixture.implies as Record<Column, Column[]>;

test("Write implies Read and Read drafts and only write is sent", () => {
  const t: Ticks = { posts: { read: true, write: true } };
  expect(scopesFrom(t)).toEqual(["posts:write"]);
  expect(implied(t, "posts", "readDrafts")).toBe(true);
  expect(implied(t, "posts", "read")).toBe(true);
  expect(implied(t, "posts", "publish")).toBe(false);
  expect(implied(t, "posts", "share")).toBe(false);
});

test("Share implies Read drafts and Read; Publish implies nothing", () => {
  const t: Ticks = { posts: { share: true, publish: true } };
  expect(scopesFrom(t)).toEqual(["posts:share", "posts:publish"]);
  expect(implied(t, "posts", "readDrafts")).toBe(true);
  expect(implied(t, "posts", "read")).toBe(true);
  expect(implied(t, "posts", "write")).toBe(false);
  expect(implied({ posts: { publish: true } }, "posts", "read")).toBe(false);
});

test("implications agree with the server on every pair of columns", () => {
  for (const col of columns)
    for (const other of columns) if (other !== col) expect(implied({ posts: { [col]: true } }, "posts", other), `${col} implies ${other}`).toBe(implies[col].includes(other));
});

test("a tick on All content implies that column everywhere", () => {
  expect(scopesFrom({ "*": { read: true }, posts: { read: true } })).toEqual(["*:read"]);
  for (const col of columns) {
    expect(implied({ "*": { [col]: true } }, "posts", col), col).toBe(true);
    // A tick never implies itself, on All content or anywhere.
    expect(implied({ "*": { [col]: true } }, "*", col), col).toBe(false);
    for (const other of implies[col]) expect(implied({ "*": { [col]: true } }, "posts", other), `${col} implies ${other}`).toBe(true);
  }
  expect(implied({ "*": { write: true } }, "posts", "publish")).toBe(false);
});

test("ticks round-trip through scopes for every column", () => {
  for (const col of columns)
    for (const row of ["*", "posts"]) {
      const t: Ticks = { [row]: { [col]: true } };
      expect(ticksFrom(scopesFrom(t))).toEqual(t);
    }
  const many: Ticks = { "*": { publish: true }, posts: { write: true, share: true }, pages: { read: true } };
  expect(ticksFrom(scopesFrom(many))).toEqual(many);
});

test("scopes parse as the server parses them", () => {
  for (const f of fixture.scopes) expect(ticksFrom([f.scope]), f.scope).toEqual(f.valid && f.row ? { [f.row]: { [f.column!]: true } } : {});
});

const entry = (slug: string, plural: string): SchemaEntry => ({ id: slug, schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug, labels: { singular: plural, plural }, fields: [] } });

test("scope words for every form and an unknown slug", () => {
  const schemas = [entry("posts", "Posts"), entry("pages", "Pages")];
  expect(scopeWords(["admin"], schemas)).toBe("Everything you can do");
  expect(scopeWords(["*:write"], schemas)).toBe("All content: write");
  expect(scopeWords(["posts:read"], schemas)).toBe("Posts: read");
  expect(scopeWords(["posts:read", "posts:publish"], schemas)).toBe("Posts: read, publish");
  expect(scopeWords(["posts:read:drafts", "posts:share"], schemas)).toBe("Posts: read drafts, share links");
  expect(scopeWords(["posts:read", "pages:read"], schemas)).toBe("Posts: read · Pages: read");
  expect(scopeWords(["gone:write"], schemas)).toBe("gone: write");
  // A global is one thing: its singular, as the form's rows and the sidebar say it.
  expect(scopeWords(["site:read"], [{ ...entry("site", "Site settings"), schema: { slug: "site", kind: "global", labels: { singular: "Site", plural: "Site settings" }, fields: [] } }])).toBe("Site: read");
});

test("expiry across a DST change", () => {
  expect(expiresAt({ date: "2027-03-14" }, new Date("2027-01-01T12:00:00Z"))).toBe(new Date(2027, 2, 14, 23, 59).toISOString());
  if (Intl.DateTimeFormat().resolvedOptions().timeZone === "America/Denver") expect(expiresAt({ date: "2027-03-14" }, new Date("2027-01-01T12:00:00Z"))).toBe("2027-03-15T05:59:00.000Z");
  expect(expiresAt(90, new Date("2027-01-01T12:00:00Z"))).toBe("2027-04-01T12:00:00.000Z");
  expect(expiresAt(30, new Date("2027-01-01T12:00:00Z"))).toBe("2027-01-31T12:00:00.000Z");
  expect(expiresAt(365, new Date("2027-01-01T12:00:00Z"))).toBe("2028-01-01T12:00:00.000Z");
  expect(expiresAt("never")).toBeUndefined();
});

test("a date that isn't in the future throws past", () => {
  const now = new Date(2027, 2, 14, 23, 59);
  expect(() => expiresAt({ date: "2027-03-14" }, now)).toThrow("past");
  expect(() => expiresAt({ date: "2027-03-13" }, now)).toThrow("past");
  expect(() => expiresAt({ date: "" }, now)).toThrow("past");
  // Not on the calendar, though Date would roll each over into a future day.
  for (const date of ["2027-02-31", "2027-04-31", "2027-13-01", "2027-00-10", "2028-02-30"]) expect(() => expiresAt({ date }, now), date).toThrow("past");
  expect(expiresAt({ date: "2028-02-29" }, now)).toBe(new Date(2028, 1, 29, 23, 59).toISOString());
  expect(expiresAt({ date: "2027-03-15" }, now)).toBe(new Date(2027, 2, 15, 23, 59).toISOString());
});
