// @vitest-environment jsdom
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, type Field, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { searchableTitle, searchQuery } from "./relationship.ts";
import { renderField } from "./test-utils.svelte.ts";

const T1 = "0193a5b2-7c1d-7000-8000-000000000001";
const T2 = "0193a5b2-7c1d-7000-8000-000000000002";
const T3 = "0193a5b2-7c1d-7000-8000-000000000003";
const A1 = "0193a5b2-7c1d-7000-8000-0000000000a1";
const U1 = "0193a5b2-7c1d-7000-8000-0000000000f1";

const entry = (slug: string, schema: Partial<SchemaEntry["schema"]> = {}): SchemaEntry => ({
  id: slug,
  schemaVersion: 1,
  schema: { slug, fields: [{ name: "name", type: "text" }], admin: { useAsTitle: "name" }, ...schema },
  builtin: slug === "users",
  dataOnly: [],
});
const reader = { read: true, create: true, update: true, delete: true, fields: { name: { read: true, create: true, update: true } } };
const ACCESS = {
  collections: {
    topics: reader,
    articles: { ...reader, readDrafts: true, fields: { title: { read: true } } },
    users: reader,
  },
  globals: {},
  schemas: true,
  users: true,
} as unknown as Access;

let urls: string[] = [];
let answer: (url: string) => Response;
const docs = (...list: { id: string; name?: string; title?: string }[]) =>
  new Response(JSON.stringify({ docs: list, hasNextPage: false }), { status: 200, headers: { "content-type": "application/json" } });

beforeEach(() => {
  urls = [];
  answer = () => docs({ id: T1, name: "Apples" }, { id: T2, name: "Apricots" });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      urls.push(decodeURIComponent(url));
      return answer(url);
    }),
  );
  Object.assign(session, {
    access: structuredClone(ACCESS),
    schemas: [
      entry("topics", { labels: { singular: "Topic", plural: "Topics" } }),
      entry("articles", { labels: { singular: "Article", plural: "Articles" }, admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text" }], versions: { drafts: true } }),
      entry("users"),
    ],
  });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.assign(session, { access: null, schemas: [] });
});

const typeIn = (el: HTMLElement, value: string) => fireEvent.input(el, { target: { value } });
const box = () => screen.getByRole("combobox", { name: /^Thing/ });
const chosen = () => screen.queryAllByRole("listitem").map((li) => (li.querySelector("a")?.textContent ?? li.textContent)?.trim());

test("combobox: arrows, Enter picks, Escape closes, aria-activedescendant", async () => {
  const { emitted } = renderField("relationship", { relationTo: "topics" }, null);
  await typeIn(box(), "ap");
  const list = await screen.findByRole("listbox");
  // The search the server is sent: the title like what's typed, ten at a time, only the title.
  expect(urls.at(-1)).toBe("/api/topics?where[name][like]=ap&limit=10&depth=0&select[name]=true");
  // How many came back is said aloud.
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("2 results"));
  await fireEvent.keyDown(box(), { key: "ArrowDown" });
  await fireEvent.keyDown(box(), { key: "ArrowDown" });
  const active = document.getElementById(box().getAttribute("aria-activedescendant") ?? "");
  expect(active?.textContent?.trim()).toBe("Apricots");
  expect(within(list).getAllByRole("option").map((o) => o.getAttribute("aria-selected"))).toEqual(["false", "true"]);
  await fireEvent.keyDown(box(), { key: "Enter" });
  expect(emitted()).toBe(T2);
  expect(box().getAttribute("aria-expanded")).toBe("false");
  // The chosen document links to its edit screen, and can be cleared by a named button.
  const link = screen.getByRole("link", { name: "Apricots" });
  expect(link.getAttribute("href")).toBe(`/admin/collections/topics/${T2}/`);
  await typeIn(box(), "ap");
  await screen.findByRole("listbox");
  await fireEvent.keyDown(box(), { key: "Escape" });
  expect(box().getAttribute("aria-expanded")).toBe("false");
  await fireEvent.click(screen.getByRole("button", { name: "Remove Apricots" }));
  expect(emitted()).toBeNull();
  expect(screen.queryByRole("link", { name: "Apricots" })).toBeNull();
});

test("typing waits for a pause before it searches", async () => {
  vi.useFakeTimers();
  try {
    renderField("relationship", { relationTo: "topics" }, null);
    for (const q of ["a", "ap", "app"]) await typeIn(box(), q);
    expect(urls).toEqual([]);
    await vi.advanceTimersByTimeAsync(400);
    expect(urls).toEqual(["/api/topics?where[name][like]=app&limit=10&depth=0&select[name]=true"]);
  } finally {
    vi.useRealTimers();
  }
});

test("filterOptions is ANDed", () => {
  const field: Field = { name: "f", type: "relationship", relationTo: "topics", filterOptions: { name: { like: "live" } } };
  expect(searchQuery(field, "topics", "ap", session.schemas)).toEqual({
    where: { and: [{ name: { like: "ap" } }, { name: { like: "live" } }] },
    limit: 10,
    depth: 0,
    select: { name: true },
  });
  // Nothing typed: the filter alone.
  expect(searchQuery(field, "topics", " ", session.schemas).where).toEqual({ name: { like: "live" } });
  // Drafts are found by those who may read them, and a title they can't read isn't searched.
  const articles: Field = { name: "f", type: "relationship", relationTo: "articles" };
  expect(searchQuery(articles, "articles", "x", session.schemas)).toMatchObject({ draft: true, select: { title: true } });
  session.access!.collections.articles.fields = {};
  expect(searchQuery(articles, "articles", "x", session.schemas)).toEqual({ limit: 10, depth: 0, draft: true, sort: "-createdAt" });
});

test("users link read-only without manage-users", async () => {
  session.access!.users = false;
  const links = new SvelteMap([[`users:${U1}`, { title: "Ada Admin" }]]);
  renderField("relationship", { relationTo: "users" }, U1, { links });
  const shown = screen.getByLabelText(/^Thing/) as HTMLInputElement;
  expect(shown.value).toBe("Ada Admin");
  expect(shown.getAttribute("aria-readonly")).toBe("true");
  expect(screen.queryByRole("combobox")).toBeNull();
  cleanup();
  // A profile the read didn't give is "A user".
  renderField("relationship", { relationTo: "users" }, U1);
  expect((screen.getByLabelText(/^Thing/) as HTMLInputElement).value).toBe("A user");
  cleanup();
  // A polymorphic field offers only its other targets.
  renderField("relationship", { relationTo: ["users", "topics"] }, null);
  const from = screen.getByRole("combobox", { name: "Search in" }) as HTMLSelectElement;
  expect([...from.options].map((o) => o.value)).toEqual(["topics"]);
});

test("an edited $user.id field is a users relationship under its own access", async () => {
  const owner = { relationTo: "users", default: "$user.id" };
  const links = new SvelteMap([[`users:${U1}`, { title: "Ada Admin" }]]);
  // On create the server fills it: nothing to search, nothing sent.
  const made = renderField("relationship", owner, undefined, { mode: "create" });
  expect((screen.getByLabelText(/^Thing/) as HTMLInputElement).value).toBe("You (set on save)");
  expect(made.emitted()).toBeUndefined();
  cleanup();
  // On edit it's a relationship like any other: changeable where its access allows.
  answer = () => docs({ id: A1, name: "Bea" });
  const edited = renderField("relationship", owner, U1, { mode: "edit", links });
  expect(screen.getByRole("link", { name: "Ada Admin" })).toBeTruthy();
  await typeIn(box(), "be");
  await fireEvent.click(await screen.findByRole("option", { name: "Bea" }));
  expect(urls.at(-1)).toBe("/api/users?where[name][like]=be&limit=10&depth=0&select[name]=true");
  expect(edited.emitted()).toBe(A1);
  cleanup();
  renderField("relationship", owner, U1, { mode: "edit", links, readOnly: true });
  expect((screen.getByLabelText(/^Thing/) as HTMLInputElement).value).toBe("Ada Admin");
  expect(screen.queryByRole("combobox")).toBeNull();
});

test("hasMany: ordered, moved and removed by named buttons, full at maxRows", async () => {
  const links = new SvelteMap([
    [`topics:${T1}`, { title: "Apples" }],
    [`topics:${T2}`, { title: "Apricots" }],
  ]);
  answer = () => docs({ id: T1, name: "Apples" }, { id: T2, name: "Apricots" }, { id: T3, name: "Avocados" });
  const { emitted } = renderField("relationship", { relationTo: "topics", hasMany: true, maxRows: 3 }, [T1, T2], { links });
  expect(chosen()).toEqual(["Apples", "Apricots"]);
  expect((screen.getByRole("button", { name: "Move Apples up" }) as HTMLButtonElement).disabled).toBe(true);
  await fireEvent.click(screen.getByRole("button", { name: "Move Apples down" }));
  expect(emitted()).toEqual([T2, T1]);
  // Focus stays with the moved document, and the move is said.
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Move Apples up");
  expect(screen.getByText("Apples moved to position 2 of 2")).toBeTruthy();
  // Chosen ones aren't offered again.
  await typeIn(box(), "a");
  const list = await screen.findByRole("listbox");
  expect(within(list).getAllByRole("option").map((o) => o.textContent?.trim())).toEqual(["Avocados"]);
  await fireEvent.keyDown(box(), { key: "ArrowDown" });
  await fireEvent.keyDown(box(), { key: "Enter" });
  expect(emitted()).toEqual([T2, T1, T3]);
  expect(box().getAttribute("aria-readonly")).toBe("true");
  expect(screen.getByText("(at most 3)")).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Remove Apricots" }));
  expect(emitted()).toEqual([T1, T3]);
  expect(box().hasAttribute("aria-readonly")).toBe(false);
});

test("polymorphic: a collection first, only readable ones, and links as {relationTo, value}", async () => {
  session.schemas.push(entry("secrets"));
  const links = new SvelteMap([[`topics:${T1}`, { title: "Apples" }]]);
  answer = () => docs({ id: A1, title: "Hello" });
  const { emitted } = renderField("relationship", { relationTo: ["topics", "articles", "secrets"], hasMany: true }, [{ relationTo: "topics", value: T1 }], { links });
  const from = screen.getByRole("combobox", { name: "Search in" }) as HTMLSelectElement;
  expect([...from.options].map((o) => o.textContent)).toEqual(["Topics", "Articles"]);
  await fireEvent.change(from, { target: { value: "articles" } });
  await typeIn(box(), "he");
  await fireEvent.click(await screen.findByRole("option", { name: "Hello" }));
  expect(urls.at(-1)).toBe("/api/articles?where[title][like]=he&limit=10&depth=0&draft=true&select[title]=true");
  expect(emitted()).toEqual([
    { relationTo: "topics", value: T1 },
    { relationTo: "articles", value: A1 },
  ]);
  expect(screen.getByRole("link", { name: "Hello" }).getAttribute("href")).toBe(`/admin/collections/articles/${A1}/`);
  // "Add new" opens the chosen collection's create screen in a new tab.
  const add = screen.getByRole("link", { name: /^Add new Article/ });
  expect([add.getAttribute("href"), add.getAttribute("target"), add.getAttribute("rel")]).toEqual([
    "/admin/collections/articles/new/",
    "_blank",
    "noopener noreferrer",
  ]);
});

test("a link the caller can't read, and a failed search, each say so", async () => {
  // A document the read didn't populate (a read rule hides it) stays an id: no title, no link.
  renderField("relationship", { relationTo: "topics" }, T1);
  expect(chosen()).toEqual(["(no access)"]);
  expect(screen.queryByRole("link", { name: "(no access)" })).toBeNull();
  expect(screen.getByRole("button", { name: "Remove (no access)" })).toBeTruthy();
  cleanup();
  answer = () => new Response(JSON.stringify({ title: "Boom", status: 500, detail: "it broke" }), { status: 500, headers: { "content-type": "application/problem+json" } });
  renderField("relationship", { relationTo: "topics" }, null);
  await typeIn(box(), "ap");
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Couldn't search: it broke"));
});

test("the title is found inside rows and collapsibles, and a virtual title is searched as its source", () => {
  const field = (to: string): Field => ({ name: "f", type: "relationship", relationTo: to });
  const read = (...names: string[]) => ({ read: true, fields: Object.fromEntries(names.map((n) => [n, { read: true }])) });
  Object.assign(session.access!.collections, { rowed: read("name"), people: read("author", "authorName") });
  session.schemas.push(
    entry("rowed", { fields: [{ type: "row", fields: [{ type: "collapsible", fields: [{ name: "name", type: "text" }] }] }] }),
    entry("people", {
      admin: { useAsTitle: "authorName" },
      fields: [
        { name: "author", type: "relationship", relationTo: "users" },
        { name: "authorName", type: "text", virtual: "author.name" },
      ],
    }),
  );
  expect(searchQuery(field("rowed"), "rowed", "ap", session.schemas).where).toEqual({ name: { like: "ap" } });
  // The server fills a virtual field in any list, whatever the depth, and filters it as its source.
  expect(searchQuery(field("people"), "people", "ap", session.schemas)).toMatchObject({ where: { authorName: { like: "ap" } }, select: { authorName: true } });
});

test("drafts are searched only by those who may read them", () => {
  const articles: Field = { name: "f", type: "relationship", relationTo: "articles" };
  expect(searchQuery(articles, "articles", "x", session.schemas).draft).toBe(true);
  session.access!.collections.articles.readDrafts = false;
  expect(searchQuery(articles, "articles", "x", session.schemas)).not.toHaveProperty("draft");
});

test("a title that can't be searched says so, shows the newest, and still finds an id", async () => {
  Object.assign(session.access!.collections, { scores: { read: true, fields: { points: { read: true } } } });
  session.schemas.push(entry("scores", { labels: { singular: "Score", plural: "Scores" }, admin: { useAsTitle: "points" }, fields: [{ name: "points", type: "number" }] }));
  const field: Field = { name: "f", type: "relationship", relationTo: "scores" };
  expect(searchQuery(field, "scores", "12", session.schemas)).toEqual({ limit: 10, depth: 0, sort: "-createdAt", select: { points: true } });
  expect(searchQuery(field, "scores", T1, session.schemas).where).toEqual({ id: { equals: T1 } });
  // With a searchable title, an id finds its document too.
  expect(searchQuery({ ...field, relationTo: "topics" }, "topics", T1, session.schemas).where).toEqual({ or: [{ name: { like: T1 } }, { id: { equals: T1 } }] });
  renderField("relationship", field, null);
  const hint = screen.getByText("Titles of Scores can't be searched; showing the newest 10.");
  expect(box().getAttribute("aria-describedby")).toContain(hint.id);
});

test("read-only links stay links, without buttons or a search", () => {
  const links = new SvelteMap([
    [`topics:${T1}`, { title: "Apples" }],
    [`topics:${T2}`, { title: "Apricots" }],
  ]);
  renderField("relationship", { relationTo: "topics", hasMany: true }, [T1, T2], { links, readOnly: true });
  expect(screen.getByRole("group", { name: "Thing" })).toBeTruthy();
  expect(screen.getAllByRole("link").map((a) => a.textContent)).toEqual(["Apples", "Apricots"]);
  expect(screen.queryAllByRole("button")).toEqual([]);
  expect(screen.queryByRole("combobox")).toBeNull();
  cleanup();
  renderField("relationship", { relationTo: "topics" }, null, { readOnly: true });
  expect(screen.getByText("None")).toBeTruthy();
});

test("a virtual title is searched only when its source is text", () => {
  const read = (...names: string[]) => ({ read: true, fields: Object.fromEntries(names.map((n) => [n, { read: true }])) });
  Object.assign(session.access!.collections, { tallies: read("count"), entries: read("tally", "tallyCount"), labelled: read("topic", "topicName") });
  session.schemas.push(
    entry("tallies", { fields: [{ name: "count", type: "number" }], admin: { useAsTitle: "count" } }),
    entry("entries", {
      admin: { useAsTitle: "tallyCount" },
      fields: [
        { name: "tally", type: "relationship", relationTo: "tallies" },
        { name: "tallyCount", type: "text", virtual: "tally.count" },
      ],
    }),
    entry("labelled", {
      admin: { useAsTitle: "topicName" },
      fields: [
        { type: "row", fields: [{ name: "topic", type: "relationship", relationTo: "topics" }] },
        { name: "topicName", type: "text", virtual: "topic.name" },
      ],
    }),
  );
  expect(searchableTitle("entries", session.schemas)).toBeNull();
  expect(searchableTitle("labelled", session.schemas)).toBe("topicName");
});
