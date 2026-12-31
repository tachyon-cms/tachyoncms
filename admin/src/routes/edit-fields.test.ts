// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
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
// The file panel's two writes as buttons, and their requests answered as a save's.
vi.mock("#lib/media/FilePanel.svelte", async () => ({ default: (await import("#lib/edit/fixtures/FilePanelStub.svelte")).default }));
vi.mock("#lib/edit/save.ts", async (real) => {
  const doc = { id: "a1", title: "T", filename: "dog.png", status: "draft", updatedAt: "2026-12-03T00:00:00.000Z" };
  return { ...(await real<typeof import("#lib/edit/save.ts")>()), replaceFile: vi.fn(async () => doc), editImage: vi.fn(async () => doc) };
});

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
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", lockDocuments: false, fields: [{ name: "title", type: "text" }] } },
    { id: "folders", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "folders", fields: [{ name: "name", type: "text" }] } },
    { id: "site", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "site", kind: "global", lockDocuments: false, fields: [{ name: "siteName", type: "text" }] } },
  ] as typeof session.schemas;
});

/** The status regions as each was inserted, with the words it held then: a region read out
 * must arrive empty and gain its words after (D12). */
function watchStatus() {
  const seen: { el: Element; text: string }[] = [];
  const watch = new MutationObserver((records) => {
    for (const r of records)
      for (const n of r.addedNodes)
        if (n instanceof Element) for (const el of [n, ...n.querySelectorAll("[role=status]")]) if (el.getAttribute("role") === "status") seen.push({ el, text: el.textContent?.trim() ?? "" });
  });
  watch.observe(document.body, { childList: true, subtree: true });
  return { seen, stop: () => watch.disconnect() };
}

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
  const status = watchStatus();
  render(Edit, { mode: "edit", slug: "posts", id: "p1" });
  // Read out: its status region arrives empty and gains the words after (D12).
  let region: Element | undefined;
  await vi.waitFor(() => {
    region = screen.getAllByRole("status").find((s) => s.textContent?.trim() === "“Spring sale” is back.");
    expect(region).toBeTruthy();
  });
  status.stop();
  expect(status.seen.find((s) => s.el === region)?.text).toBe("");
  // Focus starts on the title, as after Create's handover.
  expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  // Taken off the history entry at once, so Back or a reload doesn't say it again.
  expect(goto).toHaveBeenCalledWith("https://cms.test/admin/x/posts/", { shallow: true, replace: true, state: {} });
  page.state = {};
});

let patched = 0;
const withVersions = (readVersions: boolean | undefined, versions: boolean | object = true, total: number | "fail" = 7) => {
  session.access = { ...access(false), collections: { posts: { ...all, readVersions } } } as unknown as Access;
  if (versions) (session.schemas[0].schema as { versions?: object }).versions = typeof versions === "object" ? versions : { drafts: true };
  at.slug = "posts";
  const counts: string[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init: RequestInit = {}) => {
      const u = new URL(url, "https://cms.test");
      if (u.pathname.endsWith("/versions")) {
        counts.push(u.search);
        return total === "fail" ? new Response("{}", { status: 500 }) : answer({ docs: [], totalDocs: total });
      }
      if (init.method === "PATCH") return answer({ id: "a1", title: "Typed", status: "draft", updatedAt: `2026-12-02T00:00:0${++patched}.000Z` });
      if (u.pathname.endsWith("/access")) return answer({ update: true, delete: true, publish: true, readVersions, readDrafts: true, fields: { title: { read: true, create: true, update: true } } });
      if (u.pathname.endsWith("/schedule")) return answer({});
      return answer({ id: "a1", title: "T", status: "draft", updatedAt: "2026-12-01T00:00:00.000Z" });
    }),
  );
  return counts;
};

test("the edit screen counts revisions for a reader of versions", async () => {
  const counts = withVersions(true);
  render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
  expect(await screen.findByText("Revisions: 7")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Browse revisions" }).getAttribute("href")).toBe("/admin/collections/posts/a1/history/");
  expect(counts).toEqual(["?limit=1&count=true"]);
});

test.each([
  ["no readVersions", false, true, "edit"],
  ["no versions", true, false, "edit"],
  ["a new document", true, true, "create"],
] as const)("%s: no Revisions line and no count", async (_, read, versions, mode) => {
  const counts = withVersions(read, versions);
  render(Edit, { props: { mode, slug: "posts", id: mode === "edit" ? "a1" : undefined } });
  await screen.findByRole("heading", { name: "Publish" });
  await new Promise((r) => setTimeout(r, 20));
  expect(screen.queryByRole("link", { name: "Browse revisions" })).toBeNull();
  expect(counts).toEqual([]);
});

test("a global's line links to the global history", async () => {
  withVersions(true, false);
  (session.schemas[2].schema as { versions?: object }).versions = { drafts: true };
  session.access = { ...access(false), globals: { site: { ...all, readVersions: true } } } as unknown as Access;
  at.slug = "site";
  render(Edit, { props: { mode: "edit", slug: "site", global: true } });
  await screen.findByText("Revisions: 7");
  expect(screen.getByRole("link", { name: "Browse revisions" }).getAttribute("href")).toBe("/admin/globals/site/history/");
});

test("a save by hand counts again; an autosave doesn't", async () => {
  const counts = withVersions(true, { drafts: { autosave: { interval: 40 } } });
  render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
  await screen.findByText("Revisions: 7");
  const title = (await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement;
  await fireEvent.input(title, { target: { value: "Typed" } });
  // The autosave fires on its own; nothing is counted for it.
  await vi.waitFor(() => expect(screen.getByText(/\(autosaved\)/)).toBeTruthy(), { timeout: 2000 });
  expect(counts).toHaveLength(1);
  await fireEvent.input(title, { target: { value: "Typed again" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save draft" }));
  await vi.waitFor(() => expect(counts).toHaveLength(2));
});

test("no versions yet: the line is hidden", async () => {
  withVersions(true, true, 0);
  render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
  await screen.findByRole("heading", { name: "Publish" });
  await new Promise((r) => setTimeout(r, 20));
  expect(screen.queryByRole("link", { name: "Browse revisions" })).toBeNull();
});

test("a count that fails leaves the line without a number", async () => {
  withVersions(true, true, "fail");
  render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
  expect(await screen.findByRole("link", { name: "Browse revisions" })).toBeTruthy();
  expect(screen.queryByText(/Revisions:/)).toBeNull();
  expect(screen.getByText("Revisions")).toBeTruthy();
});

test("a schedule counts again, as its draft version is recorded (B13)", async () => {
  const counts = withVersions(true);
  render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
  await screen.findByText("Revisions: 7");
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await fireEvent.input(screen.getAllByLabelText("Date")[0], { target: { value: "2030-12-06" } });
  await fireEvent.input(screen.getAllByLabelText("Time")[0], { target: { value: "09:00" } });
  await fireEvent.click(screen.getByRole("button", { name: "Schedule" }));
  await vi.waitFor(() => expect(counts).toHaveLength(2));
});

test.each([["Replace file", "Stub replace"], ["Edit image", "Stub edit"]])("%s counts again: it records a version", async (_, button) => {
  const counts = withVersions(true);
  (session.schemas[0].schema as { upload?: unknown }).upload = { mimeTypes: ["image/*"] };
  try {
    render(Edit, { props: { mode: "edit", slug: "posts", id: "a1" } });
    await screen.findByText("Revisions: 7");
    await fireEvent.click(await screen.findByRole("button", { name: button }));
    await vi.waitFor(() => expect(counts).toHaveLength(2));
  } finally {
    delete (session.schemas[0].schema as { upload?: unknown }).upload;
  }
});
