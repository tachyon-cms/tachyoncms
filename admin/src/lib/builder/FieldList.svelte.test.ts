// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "./Builder.svelte";
import type { Draft } from "./draft.svelte.ts";

vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn() }));
vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
// The draft the builder made, so a test can read what it would send.
const made = vi.hoisted(() => ({ draft: null as Draft | null }));
vi.mock("./draft.svelte.ts", async (load) => {
  const real = await load<typeof import("./draft.svelte.ts")>();
  return { ...real, createDraft: (...a: Parameters<typeof real.createDraft>) => (made.draft = real.createDraft(...a)) };
});
const { request } = await import("#lib/api/client.ts");

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
});

const posts = (): Schema => ({
  slug: "posts",
  kind: "collection",
  labels: { singular: "Post", plural: "Posts" },
  fields: [
    { name: "title", type: "text", label: "Title", required: true },
    { name: "subtitle", type: "text", label: "Subtitle" },
    { name: "price", type: "number", label: "Price" },
    {
      type: "collapsible",
      label: "SEO",
      fields: [
        { name: "metaDescription", type: "textarea", label: "Meta description" },
        { name: "metaTitle", type: "text", label: "Meta title" },
      ],
    },
    { name: "social", type: "group", label: "Social", fields: [{ name: "image", type: "text", label: "Image" }] },
    { name: "excerpt", type: "textarea", label: "Excerpt" },
    { name: "note", type: "text", label: "Note", admin: { condition: { field: "title", exists: true } } },
  ] as Field[],
});

async function open(schema = posts()) {
  const entry: SchemaEntry = { id: schema.slug, schemaVersion: 3, schema, builtin: false, dataOnly: [] };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never);
  render(Builder, { slug: schema.slug });
  await screen.findByRole("list", { name: "Fields in Posts" });
  return made.draft!;
}
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const said = () => screen.getByRole("status").textContent;
const rowOf = (label: string) => button(new RegExp(`^${label}, `)).closest("li") as HTMLElement;
async function more(label: string, item: string) {
  await fireEvent.click(within(rowOf(label)).getAllByRole("button", { name: "More" })[0]);
  await fireEvent.click(within(rowOf(label)).getByRole("button", { name: item }));
}

test("rows are nested lists with spoken names", async () => {
  await open();
  const top = screen.getByRole("list", { name: "Fields in Posts" });
  expect(within(top).getAllByRole("listitem").filter((li) => li.parentElement === top)).toHaveLength(7);
  expect(button("Title, Text, required, 1 of 7").getAttribute("aria-expanded")).toBe("false");
  expect(button("Subtitle, Text, 2 of 7")).toBeTruthy();
  expect(screen.getByRole("list", { name: "Fields in SEO" })).toBeTruthy();
  expect(button("Meta title, Text, 2 of 2")).toBeTruthy();
  expect(button("Add field to SEO")).toBeTruthy();
  // One row open at a time.
  await fireEvent.click(button(/^Title, /));
  await fireEvent.click(button(/^Price, /));
  expect(button(/^Title, /).getAttribute("aria-expanded")).toBe("false");
  expect(button(/^Price, /).getAttribute("aria-expanded")).toBe("true");
});

test("Move up and down announce and keep focus", async () => {
  await open();
  const up = button("Move Meta title up");
  up.focus();
  await fireEvent.click(up);
  await tick();
  expect(said()).toBe("Moved Meta title to position 1 of 2 in SEO.");
  expect(document.activeElement).toBe(button("Move Meta title up"));
  // At the top of the document Move up turns off, so focus goes to Move down.
  await fireEvent.click(button("Move Subtitle up"));
  await tick();
  expect(said()).toBe("Moved Subtitle to position 1 of 7 in Posts.");
  expect((button("Move Subtitle up") as HTMLButtonElement).disabled).toBe(true);
  expect(document.activeElement).toBe(button("Move Subtitle down"));
});

test("Move to lists same-level places, then places that start empty", async () => {
  await open();
  await more("Subtitle", "Move to…");
  const dialog = screen.getByRole("dialog", { name: "Move to…" });
  const headings = within(dialog)
    .getAllByRole("heading")
    .map((h) => h.textContent);
  expect(headings).toEqual(["Move to…", "Posts", "SEO", "These start the field empty", "Social"]);
  expect(within(dialog).getByRole("button", { name: "Inside SEO" })).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "After Meta title" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(said()).toBe("Moved Subtitle to position 3 of 3 in SEO.");
  expect(made.draft!.renames()).toEqual({});
});

test("moving across levels asks first, with the spec's sentence", async () => {
  const draft = await open();
  await more("Subtitle", "Move to…");
  const dialog = screen.getByRole("dialog", { name: "Move to…" });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Inside Social" }));
  expect(dialog.textContent).toContain("Subtitle will start empty in Social. What's in it now is removed when you save.");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Move anyway" }));
  expect(((draft.schema.fields[3] as Field).fields as Field[]).map((f) => f.name)).toEqual(["subtitle", "image"]);
});

test("Delete then Undo restores the field and its identity", async () => {
  const draft = await open();
  await fireEvent.click(button(/^Excerpt, /));
  await fireEvent.click(button("Change"));
  await fireEvent.change(screen.getByRole("textbox", { name: "Name in the API" }), { target: { value: "summary" } });
  expect(draft.renames()).toEqual({ excerpt: "summary" });
  await more("Excerpt", "Delete");
  await tick();
  expect(said()).toBe("Removed Excerpt. Undo it below the list.");
  expect(screen.getByText("Removed when you save:")).toBeTruthy();
  // Focus goes to the row that took its place.
  expect(document.activeElement).toBe(button(/^Note, /));
  expect(draft.renames()).toEqual({});
  await fireEvent.click(button("Undo"));
  await tick();
  expect(draft.renames()).toEqual({ excerpt: "summary" });
  expect(document.activeElement).toBe(button(/^Excerpt, /));
  expect(screen.queryByText("Removed when you save:")).toBeNull();
  // The last field gone, focus goes to its Undo.
  await more("Note", "Delete");
  await tick();
  expect(document.activeElement).toBe(button("Undo"));
});

test("a label edit never renames; Change does", async () => {
  const draft = await open();
  await fireEvent.click(button(/^Price, /));
  await tick();
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Price in USD" } });
  expect(draft.schema.fields[2].label).toBe("Price in USD");
  expect(draft.renames()).toEqual({});
  await fireEvent.click(button("Change"));
  expect(screen.getByText(/Renaming keeps what's in it\. Code that reads/).textContent).toBe(
    "Renaming keeps what's in it. Code that reads price from the API must change to the new name.",
  );
  const name = screen.getByRole("textbox", { name: "Name in the API" });
  await fireEvent.change(name, { target: { value: "priceUsd" } });
  expect(draft.renames()).toEqual({ price: "priceUsd" });
  expect(screen.getByText("Renamed from price")).toBeTruthy();
  // Back to where it started, it isn't a rename.
  await fireEvent.change(name, { target: { value: "price" } });
  expect(draft.renames()).toEqual({});
  expect(screen.queryByText("Renamed from price")).toBeNull();
});

test("a condition follows a rename of its target", async () => {
  const draft = await open();
  await fireEvent.click(button(/^Title, /));
  await fireEvent.click(button("Change"));
  await fireEvent.change(screen.getByRole("textbox", { name: "Name in the API" }), { target: { value: "heading" } });
  expect((draft.schema.fields[6].admin as { condition: { field: string } }).condition.field).toBe("heading");
});

test("a rename lists what other content types read", async () => {
  const people: Schema = {
    slug: "people",
    labels: { singular: "Person", plural: "People" },
    fields: [
      { name: "post", type: "relationship", relationTo: "posts" },
      { name: "postTitle", label: "Post title", type: "text", virtual: "post.title" },
    ],
  };
  const schema = posts();
  const entry = (s: Schema): SchemaEntry => ({ id: s.slug, schemaVersion: 3, schema: s, builtin: false, dataOnly: [] });
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry(schema), entry(people)] } : entry(schema)) as never);
  render(Builder, { slug: "posts" });
  await fireEvent.click(await screen.findByRole("button", { name: /^Title, / }));
  await fireEvent.click(button("Change"));
  expect(screen.getByText("People › Post title reads this field; it must change too")).toBeTruthy();
});

test("a new field named like a removed one says it keeps the data", async () => {
  await open();
  await more("Subtitle", "Delete");
  await fireEvent.click(button("Add field"));
  const dialog = screen.getByRole("dialog", { name: "Add a field to Posts" });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Label" }), { target: { value: "Subtitle" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add field" }));
  await tick();
  await tick();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText("Uses what's stored under subtitle by the removed field.")).toBeTruthy();
  // The new row is open, with focus on its Label (D7).
  expect(button(/^Subtitle, /).getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "Label" }));
});

test("Add field to a container puts it there", async () => {
  const draft = await open();
  await fireEvent.click(button("Add field to Social"));
  const dialog = screen.getByRole("dialog", { name: "Add a field to Social" });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Label" }), { target: { value: "Alt text" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add field" }));
  await tick();
  await tick();
  expect((draft.schema.fields[4].fields as Field[]).map((f) => f.name)).toEqual(["image", "altText"]);
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "Label" }));
});

test("Duplicate adds a copy under a name of its own", async () => {
  const draft = await open();
  await more("Price", "Duplicate");
  await tick();
  expect(draft.schema.fields.map((f) => f.name).slice(2, 4)).toEqual(["price", "price2"]);
  expect(draft.identityOf(draft.schema.fields[3])).toBeUndefined();
  expect(document.activeElement).toBe(button("Price, Number, 4 of 8"));
});

test("errors show on the row and in the summary, and block review", async () => {
  const schema = posts();
  Object.assign(schema.fields[1], { minLength: 9, maxLength: 2 });
  await open(schema);
  expect(screen.getByText("Fix this: Max length must be at least Min length")).toBeTruthy();
  expect((button("Review and save") as HTMLButtonElement).disabled).toBe(true);
  const link = screen.getByRole("link", { name: "Subtitle: Max length must be at least Min length" });
  await fireEvent.click(link);
  await tick();
  expect(button(/^Subtitle, /).getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(button(/^Subtitle, /));
  // A duplicate name among siblings is one too.
  await fireEvent.click(button("Change"));
  await fireEvent.change(screen.getByRole("textbox", { name: "Name in the API" }), { target: { value: "title" } });
  expect(screen.getByText("Fix this: Give this field a name no other field beside it has")).toBeTruthy();
});
