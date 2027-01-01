// @vitest-environment jsdom
// The create screen under a role change (D19): what's typed outlives losing `create`.
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { t } from "#lib/i18n/t.ts";
import { type Access, session, type SchemaEntry } from "#lib/session.svelte.ts";
import { said } from "#lib/ui/announce.svelte.ts";
import Edit from "./Edit.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/collections/articles/create/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const fields = { title: { read: true, create: true, update: true } };
const full = { read: true, create: true, update: true, delete: true, fields } as unknown as Access["collections"][string];
const access: Access = { collections: { articles: full }, globals: {}, schemas: false, users: false };
const articles: SchemaEntry = {
  id: "articles",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "articles", labels: { singular: "Article", plural: "Articles" }, admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text" }] },
};

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new Error("no fetch expected"))));
  Object.assign(session, { me: { id: "u1", email: "ann@example.com", role: "author" }, access, schemas: [articles] });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test("a role change that takes away create keeps what's typed and says so", async () => {
  render(Edit, { mode: "create", slug: "articles" });
  const box = (await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement;
  await fireEvent.input(box, { target: { value: "Half a thought" } });
  session.access = { ...access, collections: { articles: { read: true, fields } as unknown as Access["collections"][string] } };
  await tick();
  expect(((await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement).value).toBe("Half a thought");
  expect(screen.queryByText(t("errors.notFound"))).toBeNull();
  expect(screen.getByText(t("edit.cantCreate", { label: "articles" }))).toBeTruthy();
  await new Promise((r) => setTimeout(r));
  expect(said.text).toContain(t("edit.cantCreate", { label: "articles" }));
});

test("create given back takes the notice away", async () => {
  session.access = { ...access, collections: { articles: full } };
  render(Edit, { mode: "create", slug: "articles" });
  await screen.findByRole("textbox", { name: "Title" });
  session.access = { ...access, collections: { articles: { read: true, fields } as unknown as Access["collections"][string] } };
  await tick();
  expect(screen.getByText(t("edit.cantCreate", { label: "articles" }))).toBeTruthy();
  session.access = access;
  await tick();
  expect(screen.queryByText(t("edit.cantCreate", { label: "articles" }))).toBeNull();
});

test("a create screen opened without create still says not found", async () => {
  session.access = { ...access, collections: { articles: { read: true, fields } as unknown as Access["collections"][string] } };
  render(Edit, { mode: "create", slug: "articles" });
  expect(await screen.findByText(t("errors.notFound"))).toBeTruthy();
  expect(screen.queryByRole("textbox", { name: "Title" })).toBeNull();
});
