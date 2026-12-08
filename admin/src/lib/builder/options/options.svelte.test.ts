// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { canonicalJson } from "#lib/form/canonical.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "../Builder.svelte";
import type { Draft } from "../draft.svelte.ts";
import roundtrip from "../fixtures/roundtrip.json";
import callerDefault from "../fixtures/caller-default.json";
import settings from "../fixtures/settings.json";
import { changeTypes, keysLost } from "../types.ts";

vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn() }));
vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const made = vi.hoisted(() => ({ draft: null as Draft | null }));
vi.mock("../draft.svelte.ts", async (load) => {
  const real = await load<typeof import("../draft.svelte.ts")>();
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

const entryOf = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 3, schema, builtin: false, dataOnly: [] });
/** Mounts the builder over `schema` (stored), with `world` as every schema there is. */
async function open(schema: Schema, world: Schema[] = [schema]) {
  const entries = world.map(entryOf);
  vi.mocked(request).mockImplementation(
    async (_m, path) => (path === "/api/admin/collections" ? { docs: entries } : entries.find((e) => path.endsWith(`/${e.id}`))) as never,
  );
  render(Builder, { slug: schema.slug });
  const one = schema.kind === "global" || schema.kind === "block";
  await screen.findByRole("list", { name: `Fields in ${one ? labelOf(schema).singular : labelOf(schema).plural}` });
  return made.draft!;
}
const posts = (fields: Field[]): Schema => ({ slug: "posts", kind: "collection", labels: { singular: "Post", plural: "Posts" }, fields });
const rowOf = (label: string) => screen.getByRole("button", { name: new RegExp(`^${label}, `) }).closest("li") as HTMLElement;
async function expand(label: string) {
  const toggle = screen.getByRole("button", { name: new RegExp(`^${label}, `) });
  if (toggle.getAttribute("aria-expanded") !== "true") await fireEvent.click(toggle);
  return within(rowOf(label));
}

// The fixture's fields as Add field writes them: what each settings form starts from.
const fixture = settings.schema.fields as Field[];
const START: Record<string, Field> = {
  headline: { name: "headline", type: "text", label: "Headline" },
  tags: { name: "tags", type: "text", label: "Tags" },
  summary: { name: "summary", type: "textarea", label: "Summary" },
  price: { name: "price", type: "number", label: "Price" },
  scores: { name: "scores", type: "number", label: "Scores" },
  featured: { name: "featured", type: "boolean", label: "Featured" },
  publishedOn: { name: "publishedOn", type: "date", label: "Published on" },
  contact: { name: "contact", type: "email", label: "Contact" },
  website: { name: "website", type: "url", label: "Website" },
  size: { name: "size", type: "select", label: "Size", options: ["Small", "Large"] },
  sizes: { name: "sizes", type: "select", label: "Sizes", options: ["Small", "Large"] },
  colour: { name: "colour", type: "radio", label: "Colour", options: ["Red", "Blue"] },
  snippet: { name: "snippet", type: "code", label: "Snippet" },
  data: { name: "data", type: "json", label: "Data" },
  place: { name: "place", type: "point", label: "Place" },
  slug: { name: "slug", type: "slug", label: "Slug", from: "title" },
};

/** One control: how it's set, its name, the value set and the one back at the default, and the
 * key it writes ("" for none: a point needs both its axes). */
type Act = { how: "check" | "fill" | "select" | "radio" | "chip"; name: string; on: string | boolean; off: string | boolean; key: string };
const act = (how: Act["how"], name: string, on: Act["on"], off: Act["off"], key: string): Act => ({ how, name, on, off, key });
const COMMON = [
  act("check", "Required", true, false, "required"),
  act("fill", "Help text", "Shown under it", "", "admin.description"),
  act("select", "Width", "50%", "100%", "admin.width"),
  act("check", "Show in the sidebar", true, false, "admin.position"),
  act("check", "Hidden", true, false, "admin.hidden"),
  act("check", "Read-only", true, false, "admin.readOnly"),
];
const placeholder = act("fill", "Placeholder", "Type it", "", "admin.placeholder");
const unique = act("check", "No two items may share this value", true, false, "unique");
const filterable = act("check", "Fast filtering and sorting", true, false, "filterable");
const lengths = (max: string) => [act("fill", "Min length", "2", "", "minLength"), act("fill", "Max length", max, "", "maxLength")];
const items = [act("fill", "Min items", "1", "", "minRows"), act("fill", "Max items", "5", "", "maxRows")];
const KINDS: [string, Act[]][] = [
  ["headline", [placeholder, ...lengths("80"), unique, filterable, act("fill", "Headline", "Hello", "", "default")]],
  ["tags", [placeholder, act("check", "Holds a list of values", true, false, "hasMany"), ...items, act("chip", "Tags", "a", "", "default")]],
  ["summary", [placeholder, ...lengths("300"), unique, filterable, act("fill", "Summary", "Hi", "", "default")]],
  [
    "price",
    [
      placeholder,
      act("fill", "Minimum", "0", "", "min"),
      act("fill", "Maximum", "100", "", "max"),
      act("check", "Whole numbers only", true, false, "integer"),
      unique,
      filterable,
      act("fill", "Price", "5", "", "default"),
    ],
  ],
  ["scores", [placeholder, act("check", "Holds a list", true, false, "hasMany"), ...items, act("chip", "Scores", "3", "", "default")]],
  ["featured", [unique, filterable, act("check", "Featured", true, false, "default")]],
  ["publishedOn", [act("check", "Date only, no time", true, false, "dateOnly"), unique, filterable, act("fill", "Published on", "2026-01-02", "", "default")]],
  ["contact", [placeholder, unique, filterable, act("fill", "Contact", "a@b.co", "", "default")]],
  ["website", [placeholder, unique, filterable, act("fill", "Website", "https://example.com", "", "default")]],
  ["size", [placeholder, unique, filterable, act("select", "Size", "Small", "", "default")]],
  ["sizes", [placeholder, act("check", "Allow more than one", true, false, "multiple"), act("check", "Small", true, false, "default")]],
  ["colour", [unique, filterable, act("radio", "Red", true, "None", "default")]],
  ["snippet", [act("fill", "Language", "rust", "", "language"), unique, filterable, act("fill", "Snippet", "x", "", "default")]],
  [
    "data",
    [act("select", "Width", "custom", "100%", ""), act("fill", "Custom width", "240px", "", "admin.width"), act("fill", "Data", '{"a":1}', "", "default")],
  ],
  ["place", [act("fill", "Longitude", "1", "", ""), act("fill", "Latitude", "2", "", "default")]],
  ["slug", [act("select", "Made from", "headline", "title", "from"), unique, filterable, act("fill", "Slug", "hello", "", "default")]],
];

async function perform(row: ReturnType<typeof within>, a: Act, value: string | boolean) {
  if (a.how === "check") {
    const box = row.getByRole("checkbox", { name: a.name }) as HTMLInputElement;
    if (box.checked !== value) await fireEvent.click(box);
  } else if (a.how === "fill") await fireEvent.input(row.getByLabelText(a.name, { exact: true }), { target: { value } });
  else if (a.how === "select") await fireEvent.change(row.getByLabelText(a.name, { exact: true }), { target: { value } });
  else if (a.how === "chip") {
    // Typed and Enter adds one; Backspace in the empty box takes the last off.
    const box = row.getByLabelText(a.name, { exact: true });
    if (value) await fireEvent.input(box, { target: { value } });
    await fireEvent.keyDown(box, { key: value ? "Enter" : "Backspace" });
  } else await fireEvent.click(row.getByRole("radio", { name: value === true ? a.name : String(value) }));
  await tick();
}
/** A field's keys, with its `admin` options as `admin.x`, so a change is named by one key. */
function keys(f: Field): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(f))
    if (k === "admin" && v && typeof v === "object") for (const [a, w] of Object.entries(v)) out[`admin.${a}`] = canonicalJson(w);
    else out[k] = canonicalJson(v);
  return out;
}
function changed(before: Field, after: Field): string[] {
  const [b, a] = [keys(before), keys(after)];
  return [...new Set([...Object.keys(b), ...Object.keys(a)])].filter((k) => b[k] !== a[k]);
}

test.each(KINDS)("%s settings write exactly their keys", async (name, acts) => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }]));
  for (const f of Object.values(START)) draft.schema.fields.push(structuredClone(f));
  await tick();
  const field = () => $state.snapshot(draft.schema.fields.find((f) => f.name === name)) as Field;
  const row = await expand(START[name].label as string);
  // Each control writes its one key, and nothing else moves.
  for (const a of [...COMMON, ...acts]) {
    const before = field();
    await perform(row, a, a.on);
    expect(changed(before, field()), a.name).toEqual(a.key ? [a.key] : []);
  }
  expect(field()).toEqual(fixture.find((f) => f.name === name));
  // Each back at its default, and the key is gone.
  for (const a of [...COMMON, ...acts].reverse()) await perform(row, a, a.off);
  expect(field()).toEqual(START[name]);
});

test("the settings fixture keeps every scalar kind", () => {
  // The choice and link kinds after them are links.svelte.test.ts's.
  expect(fixture.slice(0, Object.keys(START).length + 1).map((f) => f.name)).toEqual(["title", ...Object.keys(START)]);
});

test("mounting every section over each roundtrip field leaves the draft clean", async () => {
  const world = roundtrip as unknown as Schema[];
  for (const schema of world) {
    const draft = await open(schema, world);
    // Each row in turn, nested ones too: one open at a time, each drawing its whole form.
    const count = document.querySelectorAll("[data-act=toggle]").length;
    for (let i = 0; i < count; i++) {
      const toggle = document.querySelectorAll<HTMLElement>("[data-act=toggle]")[i];
      if (toggle.getAttribute("aria-expanded") === "false") await fireEvent.click(toggle);
      await tick();
      expect(toggle.getAttribute("aria-expanded"), `${schema.slug} row ${i}`).toBe("true");
    }
    expect(draft.dirty, schema.slug).toBe(false);
    expect(draft.renames()).toEqual({});
    cleanup();
  }
});

test("shape switches are checkboxes only on new fields", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "when", type: "date", label: "When" },
      { name: "tags", type: "text", label: "Tags", hasMany: true },
    ]),
  );
  const sentence = "To change this, add a new field with the setting you want and remove this one. What's stored now doesn't fit the other shape.";
  let row = await expand("Title");
  expect(row.queryByRole("checkbox", { name: "Holds a list of values" })).toBeNull();
  expect(row.getByText("Holds one value")).toBeTruthy();
  expect(row.getByText(sentence)).toBeTruthy();
  row = await expand("When");
  expect(row.queryByRole("checkbox", { name: "Date only, no time" })).toBeNull();
  expect(row.getByText("Date and time")).toBeTruthy();
  // A saved list keeps its Min items and Max items editable.
  row = await expand("Tags");
  expect(row.getByText("Holds a list of values")).toBeTruthy();
  await fireEvent.input(row.getByLabelText("Max items"), { target: { value: "3" } });
  expect(draft.schema.fields[2].maxRows).toBe(3);

  draft.schema.fields.push({ name: "fresh", type: "text", label: "Fresh" });
  await tick();
  row = await expand("Fresh");
  expect(row.getByRole("checkbox", { name: "Holds a list of values" })).toBeTruthy();
  expect(row.queryByText(sentence)).toBeNull();
  expect(row.queryByLabelText("Max items")).toBeNull();
});

test("a shape switch clears what the other shape can't hold", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }]));
  draft.schema.fields.push({ name: "tags", type: "text", label: "Tags", default: "a", unique: true });
  await tick();
  const row = await expand("Tags");
  await fireEvent.click(row.getByRole("checkbox", { name: "Holds a list of values" }));
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "tags", type: "text", label: "Tags", hasMany: true });
  await fireEvent.input(row.getByLabelText("Max items"), { target: { value: "3" } });
  await fireEvent.click(row.getByRole("checkbox", { name: "Holds a list of values" }));
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "tags", type: "text", label: "Tags" });
});

test("Change type offers only shape-keeping kinds", async () => {
  const files: Schema = { slug: "media", kind: "collection", upload: true, fields: [] };
  const world = [entryOf(files), entryOf(posts([]))];
  expect(changeTypes({ name: "a", type: "text" }, world)).toEqual(["textarea", "code"]);
  expect(changeTypes({ name: "a", type: "text", hasMany: true }, world)).toEqual([]);
  expect(changeTypes({ name: "a", type: "code" }, world)).toEqual(["text", "textarea"]);
  expect(changeTypes({ name: "a", type: "number" }, world)).toEqual([]);
  expect(changeTypes({ name: "a", type: "select", options: ["x"] }, world)).toEqual(["radio"]);
  expect(changeTypes({ name: "a", type: "select", options: ["x"], multiple: true }, world)).toEqual([]);
  expect(changeTypes({ name: "a", type: "radio", options: ["x"] }, world)).toEqual(["select"]);
  expect(changeTypes({ name: "a", type: "relationship", relationTo: "media" }, world)).toEqual(["upload"]);
  expect(changeTypes({ name: "a", type: "relationship", relationTo: ["media", "posts"] }, world)).toEqual([]);
  expect(changeTypes({ name: "a", type: "upload", relationTo: "media" }, world)).toEqual(["relationship"]);
  expect(changeTypes({ name: "a", type: "text", virtual: "author.name" }, world)).toEqual([]);
  // A type change drops "$user.id", which only a users link takes (Basics clears it).
  expect(changeTypes({ name: "a", type: "relationship", relationTo: "media", default: "$user.id" }, world)).toEqual(["upload"]);
  expect(keysLost("upload", "relationship")).toEqual(["displayPreview"]);
  expect(keysLost("text", "textarea")).toEqual(["hasMany", "minRows", "maxRows"]);

  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title", minLength: 2, admin: { placeholder: "Type it" } },
      { name: "price", type: "number", label: "Price" },
    ]),
  );
  let row = await expand("Price");
  expect(row.queryByLabelText("Change type")).toBeNull();
  expect(row.getByText("To make this a different kind of field, add a new field and remove this one.")).toBeTruthy();
  row = await expand("Title");
  const pick = row.getByLabelText("Change type") as HTMLSelectElement;
  expect([...pick.options].map((o) => o.textContent)).toEqual(["Text", "Paragraph text", "Code"]);
  // Code takes no lengths and offers no placeholder, so they go with the change.
  await fireEvent.change(pick, { target: { value: "code" } });
  expect($state.snapshot(draft.schema.fields[0])).toEqual({ name: "title", type: "code", label: "Title" });
});

test("unique and filterable are offered only at the top of indexable kinds", async () => {
  await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "data", type: "json", label: "Data" },
      { name: "tags", type: "text", label: "Tags", hasMany: true },
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "inner", type: "text", label: "Inner" }] },
    ]),
  );
  const offers = (row: ReturnType<typeof within>) =>
    ["No two items may share this value", "Fast filtering and sorting"].map((name) => !!row.queryByRole("checkbox", { name }));
  expect(offers(await expand("Title"))).toEqual([true, true]);
  expect(offers(await expand("Data"))).toEqual([false, false]);
  expect(offers(await expand("Tags"))).toEqual([false, false]);
  expect(offers(await expand("Inner"))).toEqual([false, false]);
  // Nor the sidebar, inside a group.
  expect((await expand("Inner")).queryByRole("checkbox", { name: "Show in the sidebar" })).toBeNull();
});

test("Default value uses the kind's own editor and writes default", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "price", type: "number", label: "Price", admin: { placeholder: "0.00" } },
      { name: "when", type: "date", label: "When", dateOnly: true },
      { name: "box", type: "group", label: "Box", fields: [] },
    ]),
  );
  let row = await expand("Price");
  const input = row.getByLabelText("Price", { exact: true }) as HTMLInputElement;
  expect(input.placeholder).toBe("0.00");
  await fireEvent.input(input, { target: { value: "12.5" } });
  expect(draft.schema.fields[1].default).toBe(12.5);
  row = await expand("When");
  const date = row.getByLabelText("When", { exact: true }) as HTMLInputElement;
  expect(date.type).toBe("date");
  await fireEvent.input(date, { target: { value: "2026-03-04" } });
  expect(draft.schema.fields[2].default).toBe("2026-03-04");
  // A group holds no value of its own, so it has no Default value section.
  row = await expand("Box");
  expect(row.queryByRole("heading", { name: "Default value" })).toBeNull();
  expect(row.getByRole("heading", { name: "Basics" })).toBeTruthy();
});

test("a field's access rules show read-only", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title", access: { read: true, update: { role: "editor" } } }]));
  const row = await expand("Title");
  expect(row.getByRole("heading", { name: "Advanced" })).toBeTruthy();
  // A name and its value, so the two don't run together.
  const term = row.getByText("Access");
  expect(term.tagName).toBe("DT");
  expect(term.nextElementSibling?.textContent).toBe("Custom rules for read, update (kept as is)");
});

const sentence = "To change this, add a new field with the setting you want and remove this one. What's stored now doesn't fit the other shape.";

test("a field moved to another level can flip its switch, and flip it back once home", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "sub", type: "text", label: "Sub", default: "x", unique: true },
      { name: "seo", type: "group", label: "SEO", fields: [] },
    ]),
  );
  const sub = draft.schema.fields[1];
  const group = draft.schema.fields[2].fields!;
  // Into the group: it starts empty there, so the switch is free.
  draft.schema.fields.splice(1, 1);
  group.push(sub);
  await tick();
  let row = await expand("Sub");
  await fireEvent.click(row.getByRole("checkbox", { name: "Holds a list of values" }));
  expect(sub.hasMany).toBe(true);
  // Home again, and still a list: it can go back to what's stored.
  group.splice(0, 1);
  draft.schema.fields.splice(1, 0, sub);
  await tick();
  row = await expand("Sub");
  const box = row.getByRole("checkbox", { name: "Holds a list of values" });
  box.focus();
  await fireEvent.click(box);
  // What the list shape dropped comes back from what's stored, so nothing changed.
  expect(sub.hasMany).toBeUndefined();
  expect(draft.dirty).toBe(false);
  // The checkbox stays while the panel is open, so focus isn't lost under the pointer.
  expect(document.activeElement).toBe(row.getByRole("checkbox", { name: "Holds a list of values" }));
});

test("a new field using a removed field's stored values keeps its switch fixed", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "sub", type: "text", label: "Sub" },
    ]),
  );
  draft.remove(draft.schema.fields, 1);
  draft.schema.fields.push({ name: "sub", type: "text", label: "Sub again" });
  await tick();
  const row = await expand("Sub again");
  expect(row.queryByRole("checkbox", { name: "Holds a list of values" })).toBeNull();
  expect(row.getByText("Holds one value")).toBeTruthy();
  expect(row.getByText(sentence)).toBeTruthy();
});

test("a removed field of another kind stored under the name doesn't fix the switch", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "sub", type: "text", label: "Sub" },
    ]),
  );
  draft.remove(draft.schema.fields, 1);
  draft.schema.fields.push({ name: "sub", type: "number", label: "Count" });
  await tick();
  const row = await expand("Count");
  expect(row.getByRole("checkbox", { name: "Holds a list" })).toBeTruthy();
});

test("a stored default of No and a stored 100% width survive a change undone", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title", admin: { width: "100%" } },
      { name: "featured", type: "boolean", label: "Featured", default: false },
    ]),
  );
  let row = await expand("Featured");
  const box = row.getByRole("checkbox", { name: "Featured" });
  await fireEvent.click(box);
  expect(draft.schema.fields[1].default).toBe(true);
  await fireEvent.click(box);
  expect(draft.schema.fields[1].default).toBe(false);
  expect(draft.dirty).toBe(false);

  row = await expand("Title");
  await fireEvent.change(row.getByLabelText("Width"), { target: { value: "50%" } });
  await fireEvent.change(row.getByLabelText("Width"), { target: { value: "100%" } });
  expect(draft.schema.fields[0].admin).toEqual({ width: "100%" });
  expect(draft.dirty).toBe(false);
});

test("rows have no Basics; tabs' Basics holds only their tabs", async () => {
  await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { type: "row", fields: [{ name: "a", type: "text", label: "A" }] },
      { type: "tabs", tabs: [{ label: "One", fields: [{ name: "b", type: "text", label: "B" }] }] },
    ]),
  );
  for (const name of [/^Side by side \(row\), /, /^Tabs, /]) {
    await fireEvent.click(screen.getByRole("button", { name }));
    const row = within(screen.getByRole("button", { name }).closest("li") as HTMLElement);
    if (name.source.includes("row")) expect(row.queryByRole("heading", { name: "Basics" })).toBeNull();
    else expect(row.getByRole("group", { name: "One" })).toBeTruthy();
    expect(row.queryByLabelText("Help text")).toBeNull();
    expect(row.getByRole("heading", { name: "Display" })).toBeTruthy();
  }
});

test("a number setting that doesn't read says why", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title", minLength: 2 }, { name: "price", type: "number", label: "Price" }]));
  let row = await expand("Title");
  const min = row.getByLabelText("Min length") as HTMLInputElement;
  await fireEvent.input(min, { target: { value: "2.5" } });
  expect(min.getAttribute("aria-invalid")).toBe("true");
  const hint = document.getElementById(min.getAttribute("aria-describedby") ?? "");
  expect(hint?.textContent).toBe("Min length expected a whole number");
  // What's stored stays the last value that read, and the hint says why this one doesn't.
  expect(draft.schema.fields[0].minLength).toBe(2);
  await fireEvent.input(min, { target: { value: "3" } });
  expect(min.hasAttribute("aria-describedby")).toBe(false);
  expect(draft.schema.fields[0].minLength).toBe(3);
  row = await expand("Price");
  const most = row.getByLabelText("Maximum") as HTMLInputElement;
  await fireEvent.input(most, { target: { value: "lots" } });
  expect(document.getElementById(most.getAttribute("aria-describedby") ?? "")?.textContent).toBe("Maximum expected a number");
  expect(draft.schema.fields[1].max).toBeUndefined();
});

test("Made from starts empty when the stored source isn't offered", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "slug", type: "slug", label: "Slug", from: "gone" },
    ]),
  );
  const pick = (await expand("Slug")).getByLabelText("Made from") as HTMLSelectElement;
  expect(pick.value).toBe("");
  expect([...pick.options].map((o) => o.value)).toEqual(["", "title"]);
  // Choosing the empty one takes the stale source off.
  await fireEvent.change(pick, { target: { value: "" } });
  expect(draft.schema.fields[1].from).toBeUndefined();
});

test("the width hint, a saved Dropdown's words, and how sections are named", async () => {
  await open(
    posts([
      { name: "title", type: "text", label: "Title", admin: { width: "240px" } },
      { name: "size", type: "select", label: "Size", options: ["S", "L"] },
      { name: "sizes", type: "select", label: "Sizes", options: ["S", "L"], multiple: true },
    ]),
  );
  let row = await expand("Title");
  const custom = row.getByLabelText("Custom width");
  expect(document.getElementById(custom.getAttribute("aria-describedby") ?? "")?.textContent).toBe("A size like 50% or 240px");
  // Plain groups under a heading, not landmarks; the default's editor is a group named by its heading.
  expect(row.queryByRole("region")).toBeNull();
  expect(within(row.getByRole("group", { name: "Default value" })).getByLabelText("Title", { exact: true })).toBeTruthy();
  row = await expand("Size");
  expect(row.getByText("One can be picked")).toBeTruthy();
  row = await expand("Sizes");
  expect(row.getByText("More than one can be picked")).toBeTruthy();
});

test("Show only when… writes exactly admin.condition, and follows its target's rename", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "kind", type: "select", label: "Kind", options: ["video", "text"] },
      { name: "items", type: "array", label: "Items", fields: [{ name: "label", type: "text", label: "Label" }] },
      { name: "url", type: "url", label: "URL" },
    ]),
  );
  const start = $state.snapshot(draft.schema.fields[3]) as Field;
  const field = () => $state.snapshot(draft.schema.fields[3]) as Field;
  const row = await expand("URL");
  const group = row.getByRole("group", { name: "Show only when…" });
  const target = within(group).getByRole("combobox", { name: "Field" }) as HTMLSelectElement;
  // Fields with a value, not this one, not a list's rows from outside it.
  expect([...target.options].map((o) => o.value)).toEqual(["", "title", "kind", "items"]);
  const step = async (run: () => Promise<unknown>, condition: unknown) => {
    const before = field();
    await run();
    await tick();
    expect(changed(before, field())).toEqual(["admin.condition"]);
    expect((field().admin as { condition?: unknown } | undefined)?.condition).toEqual(condition);
  };
  await step(() => fireEvent.change(target, { target: { value: "kind" } }), { field: "kind", exists: true });
  const op = () => within(group).getByRole("combobox", { name: "Condition" }) as HTMLSelectElement;
  expect([...op().options].map((o) => o.text)).toEqual(["is", "is not", "is one of", "has a value", "is empty"]);
  // "is" with nothing typed yet keeps "has a value": no `equals: null` by accident.
  await fireEvent.change(op(), { target: { value: "equals" } });
  await tick();
  expect((field().admin as { condition?: unknown }).condition).toEqual({ field: "kind", exists: true });
  expect(op().value).toBe("equals");
  await step(() => fireEvent.change(within(group).getByRole("combobox", { name: "Value" }), { target: { value: "video" } }), {
    field: "kind",
    equals: "video",
  });
  await step(() => fireEvent.change(op(), { target: { value: "notEquals" } }), { field: "kind", notEquals: "video" });
  await step(() => fireEvent.change(op(), { target: { value: "in" } }), { field: "kind", in: ["video"] });
  await step(() => fireEvent.change(op(), { target: { value: "empty" } }), { field: "kind", exists: false });
  // A list offers only has a value / is empty.
  await step(() => fireEvent.change(target, { target: { value: "items" } }), { field: "items", exists: true });
  expect([...op().options].map((o) => o.text)).toEqual(["has a value", "is empty"]);
  await step(() => fireEvent.change(target, { target: { value: "kind" } }), { field: "kind", exists: true });

  // Renaming the target carries the condition with it.
  const kind = await expand("Kind");
  await fireEvent.click(kind.getByRole("button", { name: "Change" }));
  await fireEvent.change(kind.getByRole("textbox", { name: "Name in the API" }), { target: { value: "format" } });
  expect((field().admin as { condition?: unknown } | undefined)?.condition).toEqual({ field: "format", exists: true });

  // Back to none, and the field is as it was.
  await expand("URL");
  await fireEvent.change(within(rowOf("URL")).getByRole("combobox", { name: "Field" }), { target: { value: "" } });
  expect(field()).toEqual(start);
});

test("a removed target flags the condition", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "kind", type: "select", label: "Kind", options: ["video"] },
      { name: "url", type: "url", label: "URL", admin: { condition: { field: "kind", equals: "video" } } },
    ]),
  );
  const flag = "Fix this: Show this only when a field it can reach has a value: not itself, a group, or a field in another list";
  expect(within(rowOf("URL")).queryByText(flag)).toBeNull();
  draft.remove(draft.schema.fields, 1);
  await tick();
  expect(within(rowOf("URL")).getByText(flag)).toBeTruthy();
  // The stored path stays on show, picked, until it's changed.
  const target = (await expand("URL")).getByRole("combobox", { name: "Field" }) as HTMLSelectElement;
  expect(target.value).toBe("kind");
});

test("the two creator presets write the spec's rules", async () => {
  const [admins, editors] = callerDefault.cases.map((c) => c.schema.fields[1] as Field);
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }]));
  const start: Field = { name: "author", type: "relationship", label: "Author", relationTo: "users" };
  draft.schema.fields.push(structuredClone(start));
  await tick();
  const field = () => $state.snapshot(draft.schema.fields[1]) as Field;
  const row = await expand("Author");
  const creator = row.getByRole("checkbox", { name: "The person who creates it" });
  await fireEvent.click(creator);
  expect(changed(start, field()).sort()).toEqual(["access", "default"]);
  expect(field()).toEqual(admins);
  expect((row.getByRole("radio", { name: "Only Admins can change it afterwards" }) as HTMLInputElement).checked).toBe(true);
  await fireEvent.click(row.getByRole("radio", { name: "Admins and Editors can change it" }));
  expect(changed(admins, field())).toEqual(["access"]);
  expect(field()).toEqual(editors);
  await fireEvent.click(row.getByRole("radio", { name: "Only Admins can change it afterwards" }));
  expect(field()).toEqual(admins);
  // The rules are the preset's, so Advanced has nothing to add.
  expect(row.queryByRole("heading", { name: "Advanced" })).toBeNull();
  // Off takes only the default: the rules stay, so who may set it never widens unseen.
  await fireEvent.click(creator);
  expect(field()).toEqual({ ...start, access: admins.access });
});

test("The person who creates it is offered only where the server takes it", async () => {
  const author = (more: Partial<Field> = {}): Field => ({ name: "author", type: "relationship", label: "Author", relationTo: "users", ...more });
  const offered = async (schema: Schema, label = "Author") => {
    await open(schema);
    const there = !!(await expand(label)).queryByRole("checkbox", { name: "The person who creates it" });
    cleanup();
    return there;
  };
  expect(await offered(posts([author()]))).toBe(true);
  expect(await offered({ slug: "site", kind: "global", labels: { singular: "Site" }, fields: [author()] })).toBe(false);
  expect(await offered({ slug: "users", kind: "collection", labels: { singular: "User", plural: "Users" }, fields: [{ name: "name", type: "text" }, author()] })).toBe(false);
  expect(await offered(posts([author({ filterOptions: { role: { equals: "author" } } })]))).toBe(false);
  expect(await offered(posts([author({ hasMany: true })]))).toBe(false);
  expect(await offered(posts([author({ relationTo: ["users"] })]))).toBe(false);
  expect(await offered(posts([{ name: "meta", type: "group", label: "Meta", fields: [author()] }]), "Author")).toBe(false);
  // Other rules there aren't the builder's to replace (R4).
  expect(await offered(posts([author({ access: { read: true } })]))).toBe(false);
});

test("a stored creator field with other rules shows them read-only", async () => {
  const draft = await open(posts([{ name: "author", type: "relationship", label: "Author", relationTo: "users", default: "$user.id", access: { create: { role: "author" }, update: false } }]));
  const row = await expand("Author");
  const section = row.getByRole("group", { name: "Default value" });
  expect(within(section).getByText("The person who creates it")).toBeTruthy();
  expect(within(section).getByText("Custom rules for create, update (kept as is)")).toBeTruthy();
  expect(within(section).queryByRole("checkbox")).toBeNull();
  expect(within(section).queryByRole("radio")).toBeNull();
  // Shown once: Advanced leaves them to Default value.
  expect(row.queryByRole("heading", { name: "Advanced" })).toBeNull();
  expect(draft.dirty).toBe(false);
});

test("The person who creates it: virtual, another default, and inside a row or collapsible", async () => {
  const author = (more: Partial<Field> = {}): Field => ({ name: "author", type: "relationship", label: "Author", relationTo: "users", ...more });
  const offered = async (schema: Schema) => {
    await open(schema);
    const there = !!(await expand("Author")).queryByRole("checkbox", { name: "The person who creates it" });
    cleanup();
    return there;
  };
  expect(await offered(posts([{ name: "owner", type: "relationship", label: "Owner", relationTo: "users" }, author({ virtual: "owner.manager" })]))).toBe(false);
  expect(await offered(posts([author({ default: "6650f1c2a1b2c3d4e5f60718" })]))).toBe(false);
  expect(await offered(posts([{ type: "row", fields: [author()] }]))).toBe(true);
  expect(await offered(posts([{ type: "collapsible", label: "More", fields: [author()] }]))).toBe(true);
});

test("ticking again gives back a stored Editors preset", async () => {
  const [, editors] = callerDefault.cases.map((c) => c.schema.fields[1] as Field);
  const draft = await open(posts([structuredClone(editors)]));
  const row = await expand("Author");
  const creator = row.getByRole("checkbox", { name: "The person who creates it" });
  await fireEvent.click(creator);
  expect(draft.schema.fields[0].default).toBeUndefined();
  expect($state.snapshot(draft.schema.fields[0].access)).toEqual(editors.access);
  await fireEvent.click(creator);
  expect($state.snapshot(draft.schema.fields[0])).toEqual(editors);
  expect((row.getByRole("radio", { name: "Admins and Editors can change it" }) as HTMLInputElement).checked).toBe(true);
  expect(draft.dirty).toBe(false);
});

test("a type change drops The person who creates it and keeps the rules", async () => {
  const media: Schema = { slug: "media", kind: "collection", upload: true, labels: { singular: "Image", plural: "Images" }, fields: [] };
  const access = { create: false, update: false };
  const schema = posts([{ name: "by", type: "relationship", label: "By", relationTo: "media", default: "$user.id", access }]);
  const draft = await open(schema, [schema, media]);
  const row = await expand("By");
  await fireEvent.change(row.getByLabelText("Change type"), { target: { value: "upload" } });
  expect($state.snapshot(draft.schema.fields[0])).toEqual({ name: "by", type: "upload", label: "By", relationTo: "media", access });
});

test("conditions on nested targets follow their rename", async () => {
  const draft = await open(
    posts([
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "metaTitle", type: "text", label: "Meta title" }] },
      { name: "note", type: "text", label: "Note" },
      { name: "items", type: "array", label: "Items", fields: [{ name: "label", type: "text", label: "Label" }, { name: "extra", type: "text", label: "Extra" }] },
    ]),
  );
  const cond = (f: Field) => (f.admin as { condition?: { field: string } } | undefined)?.condition?.field;
  await fireEvent.change((await expand("Note")).getByRole("combobox", { name: "Field" }), { target: { value: "seo.metaTitle" } });
  await fireEvent.change((await expand("Extra")).getByRole("combobox", { name: "Field" }), { target: { value: "items.label" } });
  const meta = await expand("Meta title");
  await fireEvent.click(meta.getByRole("button", { name: "Change" }));
  await fireEvent.change(meta.getByRole("textbox", { name: "Name in the API" }), { target: { value: "headline" } });
  const label = await expand("Label");
  await fireEvent.click(label.getByRole("button", { name: "Change" }));
  await fireEvent.change(label.getByRole("textbox", { name: "Name in the API" }), { target: { value: "caption" } });
  const items = draft.schema.fields[2].fields as Field[];
  expect(cond(draft.schema.fields[1])).toBe("seo.headline");
  expect(cond(items[1])).toBe("items.caption");
});

test("users' name can't be removed or retyped; another of its fields can", async () => {
  const users: Schema = {
    slug: "users",
    kind: "collection",
    fields: [
      { name: "name", type: "text", label: "Name", required: true },
      { name: "bio", type: "text", label: "Bio" },
      { name: "manager", type: "relationship", label: "Manager", relationTo: "users" },
    ],
  };
  await open(users);
  const name = await expand("Name");
  expect(name.queryByRole("combobox", { name: "Change type" })).toBeNull();
  expect(name.queryByText(/add a new field and remove this one/)).toBeNull();
  // Nor renamed, moved or read through a link.
  expect(name.queryByRole("button", { name: "Change" })).toBeNull();
  expect(name.queryByRole("checkbox", { name: "Value from linked content" })).toBeNull();
  await fireEvent.click(name.getByRole("button", { name: "More: Name" }));
  expect(name.queryByRole("button", { name: "Delete" })).toBeNull();
  expect(name.queryByRole("button", { name: "Move to…" })).toBeNull();
  const bio = await expand("Bio");
  expect(bio.getByRole("combobox", { name: "Change type" })).toBeTruthy();
  expect(bio.getByRole("button", { name: "Change" })).toBeTruthy();
  expect(bio.getByRole("checkbox", { name: "Value from linked content" })).toBeTruthy();
  await fireEvent.click(bio.getByRole("button", { name: "More: Bio" }));
  expect(bio.getByRole("button", { name: "Delete" })).toBeTruthy();
  expect(bio.getByRole("button", { name: "Move to…" })).toBeTruthy();
});
