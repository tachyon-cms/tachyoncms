// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { page } from "$app/state";
import Edit from "#lib/edit/Edit.svelte";
import { session, type Access } from "#lib/session.svelte.ts";
import ListPage from "./collections/[slug]/+page.svelte";
import GlobalPage from "./globals/[slug]/+page.svelte";

const at = vi.hoisted(() => ({ slug: "posts" }));
vi.mock("$app/state", () => ({
  page: {
    state: {},
    get params() {
      return { slug: at.slug };
    },
    get url() {
      return new URL(`https://cms.test/admin/x/${at.slug}/`);
    },
  },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const all = { read: true, create: true, update: true, delete: true };
const access = (schemas: boolean): Access => ({
  collections: { posts: all, folders: all },
  globals: { site: all },
  schemas,
  users: false,
});

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => answer({ docs: [], totalDocs: 0, id: "site" })));
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", fields: [{ name: "title", type: "text" }] } },
    { id: "folders", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "folders", fields: [{ name: "name", type: "text" }] } },
    { id: "site", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "site", kind: "global", fields: [{ name: "siteName", type: "text" }] } },
  ] as typeof session.schemas;
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const editFields = () => screen.queryByRole("link", { name: "Edit fields" });

test.each([
  ["a list", ListPage as typeof GlobalPage, "posts", "/admin/content-types/edit/posts/?tab=fields"],
  ["a global", GlobalPage, "site", "/admin/content-types/edit/site/?tab=fields"],
])("Edit fields on %s is for Schemas holders only", async (_, Page, slug, href) => {
  at.slug = slug;
  session.access = access(false);
  render(Page);
  await screen.findByRole("heading", { level: 1 });
  expect(editFields()).toBeNull();
  cleanup();
  session.access = access(true);
  render(Page);
  await screen.findByRole("heading", { level: 1 });
  expect(editFields()?.getAttribute("href")).toBe(href);
});

test("the folders list has no Edit fields: folders stay out of the builder", async () => {
  at.slug = "folders";
  session.access = access(true);
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  expect(editFields()).toBeNull();
});

test("the edit screen shows a restored banner once", async () => {
  at.slug = "posts";
  session.access = access(false);
  page.state = { restored: "“Spring sale” is back." };
  render(Edit, { mode: "edit", slug: "posts", id: "p1" });
  // Read out: a status region, as nothing else on arrival says it.
  await vi.waitFor(() => expect(screen.getAllByRole("status").map((s) => s.textContent?.trim())).toContain("“Spring sale” is back."));
  // Taken off the history entry at once, so Back or a reload doesn't say it again.
  expect(goto).toHaveBeenCalledWith("https://cms.test/admin/x/posts/", { shallow: true, replace: true, state: {} });
  page.state = {};
});
