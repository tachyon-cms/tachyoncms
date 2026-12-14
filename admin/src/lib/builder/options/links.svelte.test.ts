// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { canonicalJson } from "#lib/form/canonical.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "../Builder.svelte";
import type { Draft } from "../draft.svelte.ts";
import settings from "../fixtures/settings.json";

vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn() }));
vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const made = vi.hoisted(() => ({ draft: null as Draft | null }));
vi.mock("../draft.svelte.ts", async (load) => {
  const real = await load<typeof import("../draft.svelte.ts")>();
  return { ...real, createDraft: (...a: Parameters<typeof real.createDraft>) => (made.draft = real.createDraft(...a)) };
});
const { request } = await import("#lib/api/client.ts");

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
});

const entryOf = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 3, schema, builtin: false, dataOnly: [] });
const others = settings.others as unknown as Schema[];
/** Mounts the builder over `schema` (stored), with `world` beside it. */
async function open(schema: Schema, world: Schema[] = others) {
  const entries = [schema, ...world].map(entryOf);
  vi.mocked(request).mockImplementation(async (_m, path) =>
    path === "/api/admin/collections" ? ({ docs: entries } as never) : path.startsWith("/api/admin/") ? (entries.find((e) => path.endsWith(`/${e.id}`)) as never) : ({ docs: [] } as never),
  );
  render(Builder, { slug: schema.slug });
  await screen.findByRole("list", { name: `Fields in ${labelOf(schema).plural}` });
  return made.draft!;
}
const posts = (fields: Field[]): Schema => ({ slug: "posts", kind: "collection", labels: { singular: "Post", plural: "Posts" }, fields });
async function expand(label: string) {
  const toggle = screen.getByRole("button", { name: new RegExp(`^${label}, `) });
  if (toggle.getAttribute("aria-expanded") !== "true") await fireEvent.click(toggle);
  return within(toggle.closest("li") as HTMLElement);
}
type Row = ReturnType<typeof within>;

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

const settle = async () => {
  for (let i = 0; i < 3; i++) await tick();
};
const check = (name: string) => async (row: Row, on: boolean) => {
  const box = row.getByRole("checkbox", { name }) as HTMLInputElement;
  if (box.checked !== on) await fireEvent.click(box);
};
const fill = (name: string, on: string, off = "") => async (row: Row, yes: boolean) => {
  await fireEvent.input(row.getByLabelText(name, { exact: true }), { target: { value: yes ? on : off } });
};
const pick = (name: string, on: string, off: string) => async (row: Row, yes: boolean) => {
  await fireEvent.change(row.getByLabelText(name, { exact: true }), { target: { value: yes ? on : off } });
};
const choiceLabels = (row: Row) => within(row.getByRole("group", { name: "Choices" })).getAllByLabelText(/^Label Row/);
/** Opens the filter in the group named `group`, sets one condition and applies it; off clears it. */
const filter = (group: string, field: string, op: string, value: string) => async (row: Row, on: boolean) => {
  const g = within(row.getByRole("group", { name: group }));
  if (!on) return fireEvent.click(g.getByRole("button", { name: "Clear filters" }));
  await fireEvent.click(g.getByRole("button", { name: /^Filter/ }));
  await fireEvent.change(g.getByRole("combobox", { name: "Field" }), { target: { value: field } });
  await fireEvent.change(g.getByRole("combobox", { name: "Condition" }), { target: { value: op } });
  await settle();
  await fireEvent.input(g.getByRole("textbox"), { target: { value } });
  await fireEvent.click(g.getByRole("button", { name: "Apply filters" }));
};

/** One control: what it is, the key it writes (or the keys, for a virtual's change of kind),
 * and how it's set (on) or put back (off). */
type Act = [name: string, key: string | string[], run: (row: Row, on: boolean) => Promise<unknown>];
const SHOWN: Act[] = [
  ["Help text", "admin.description", fill("Help text", "Shown under it")],
  ["Width", "admin.width", pick("Width", "50%", "100%")],
  ["Show in the sidebar", "admin.position", check("Show in the sidebar")],
  ["Hidden", "admin.hidden", check("Hidden")],
  ["Read-only", "admin.readOnly", check("Read-only")],
];
const COMMON: Act[] = [["Required", "required", check("Required")], ...SHOWN];
const depth = (n: string): Act => ["Populate", "maxDepth", pick("Populate at most N levels deep", n, "")];

// Each field as Add field writes it: what each settings form starts from.
const START: Record<string, Field> = {
  choice: { name: "choice", type: "select", label: "Choice", options: ["Small", "Large"] },
  pick: { name: "pick", type: "radio", label: "Pick", options: ["Red", "Blue"] },
  related: { name: "related", type: "relationship", label: "Related", relationTo: "authors" },
  cover: { name: "cover", type: "upload", label: "Cover", relationTo: "media" },
  owner: { name: "owner", type: "relationship", label: "Owner", relationTo: "authors" },
  comments: { name: "comments", type: "join", label: "Comments", collection: "comments", on: "post" },
  byline: { name: "byline", type: "text", label: "Byline" },
};
const linkKinds: [string, Act[]][] = [
  [
    "choice",
    [
      ...COMMON,
      ["Placeholder", "admin.placeholder", fill("Placeholder", "Type it")],
      [
        "a new choice",
        "options",
        async (row, on) => {
          if (!on) return fireEvent.click(row.getByRole("button", { name: "Remove Extra large" }));
          await fireEvent.click(row.getByRole("button", { name: "Add row" }));
          await fireEvent.input(choiceLabels(row).at(-1)!, { target: { value: "Extra large" } });
        },
      ],
      ["stored value", "options", async (row, on) => fireEvent.input(row.getByRole("textbox", { name: "Stored value Row 2" }), { target: { value: on ? "big" : "Large" } })],
    ],
  ],
  [
    "pick",
    [
      ...COMMON,
      ["move", "options", async (row, on) => fireEvent.click(row.getByRole("button", { name: on ? "Move Red down" : "Move Red up" }))],
      // A saved choice's value stays put when its label changes.
      ["relabel", "options", async (row, on) => fireEvent.input(choiceLabels(row)[0], { target: { value: on ? "Navy" : "Blue" } })],
    ],
  ],
  [
    "related",
    [
      ...COMMON,
      ["several", "hasMany", check("Holds several links")],
      ["min", "minRows", fill("Min items", "1")],
      ["max", "maxRows", fill("Max items", "3")],
      depth("2"),
      ["Editors", "relationTo", check("Editors")],
      ["filter", "filterOptions", filter("Only offer items that match…", "name", "equals", "a")],
    ],
  ],
  [
    "cover",
    [
      ...COMMON,
      ["Files", "relationTo", check("Files")],
      ["several", "hasMany", check("Holds several links")],
      ["min", "minRows", fill("Min items", "1")],
      ["max", "maxRows", fill("Max items", "2")],
      ["preview on", "displayPreview", pick("Show a preview", "true", "")],
      ["preview off", "displayPreview", pick("Show a preview", "false", "true")],
      depth("1"),
    ],
  ],
  [
    "owner",
    [
      ...COMMON,
      ["unique", "unique", check("No two items may share this value")],
      ["filterable", "filterable", check("Fast filtering and sorting")],
    ],
  ],
  [
    "comments",
    [
      ...SHOWN,
      ["content type", "collection", pick("Content type", "reviews", "comments")],
      ["link field there", "on", pick("Link field there", "parent", "post")],
      ["per page", "defaultLimit", fill("Items per page", "10")],
      ["sort", "defaultSort", async (row, on) => fireEvent.change(row.getByRole("combobox", { name: "Sort by" }), { target: { value: on ? "rating" : "" } })],
      ["order", "defaultSort", async (row, on) => fireEvent.click(row.getByRole("radio", { name: on ? "Descending" : "Ascending" }))],
      ["filter", "where", filter("Only items that match…", "rating", "gt", "3")],
    ],
  ],
  [
    "byline",
    [
      ...SHOWN,
      ["virtual", "virtual", check("Value from linked content")],
      ["link", "virtual", pick("Link field here", "owner", "related")],
      ["read", "virtual", pick("Field to show", "bio", "name")],
      // Reading a field of another kind takes that kind.
      ["kind", ["type", "virtual"], pick("Field to show", "rank", "bio")],
    ],
  ],
];
const fixture = settings.schema.fields as Field[];

test.each(linkKinds)("%s settings write exactly their keys", async (name, acts) => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }]));
  for (const f of Object.values(START)) draft.schema.fields.push(structuredClone(f));
  await tick();
  const field = () => $state.snapshot(draft.schema.fields.find((f) => f.name === name)) as Field;
  const row = await expand(START[name].label as string);
  // Each control writes its one key, and nothing else moves.
  for (const [what, key, run] of acts) {
    const before = field();
    await run(row, true);
    await settle();
    expect(changed(before, field()), what).toEqual([key].flat());
  }
  expect(field()).toEqual(fixture.find((f) => f.name === name));
  // Each back at its default, and the key is gone.
  for (const [what, key, run] of [...acts].reverse()) {
    const before = field();
    await run(row, false);
    await settle();
    expect(changed(before, field()), `${what} back`).toEqual([key].flat());
  }
  expect(field()).toEqual(START[name]);
});

test("the settings fixture has the choice and link kinds after the scalar ones", () => {
  // The containers after them are containers.svelte.test.ts's.
  const from = fixture.findIndex((f) => f.name === "choice");
  expect(fixture.slice(from, from + 7).map((f) => f.name)).toEqual(Object.keys(START));
});

test("link targets list collections only; several makes it polymorphic", async () => {
  const site: Schema = { slug: "site", kind: "global", fields: [{ name: "name", type: "text" }] };
  const cta: Schema = { slug: "cta", kind: "block", fields: [{ name: "name", type: "text" }] };
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "related", type: "relationship", label: "Related", relationTo: "authors", unique: true },
      { name: "cover", type: "upload", label: "Cover", relationTo: "media" },
    ]),
    [...others, site, cta],
  );
  let row = await expand("Related");
  const links = within(row.getByRole("group", { name: "Links to" }));
  expect(links.getAllByRole("checkbox").map((b) => b.getAttribute("value"))).toEqual(["posts", "authors", "editors", "media", "files", "comments", "reviews"]);
  expect(row.getByText("Don't see it? Create the content type first.")).toBeTruthy();
  await fireEvent.click(links.getByRole("checkbox", { name: "Editors" }));
  // Several targets hold no one comparable value, so unique goes with the switch.
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "related", type: "relationship", label: "Related", relationTo: ["authors", "editors"] });
  await fireEvent.click(links.getByRole("checkbox", { name: "Editors" }));
  expect(draft.schema.fields[1].relationTo).toBe("authors");
  // Holds several links stays editable on a saved field.
  await fireEvent.click(row.getByRole("checkbox", { name: "Holds several links" }));
  expect(draft.schema.fields[1].hasMany).toBe(true);

  row = await expand("Cover");
  const files = within(row.getByRole("group", { name: "Files from" }));
  expect(files.getAllByRole("checkbox").map((b) => b.getAttribute("value"))).toEqual(["media", "files"]);
});

test("a stored polymorphic link unticked and ticked back reads clean", async () => {
  // Stored in another order than the list shows them, which ticking back keeps.
  const draft = await open(posts([{ name: "related", type: "relationship", label: "Related", relationTo: ["editors", "authors"] }]));
  const row = await expand("Related");
  await fireEvent.click(row.getByRole("checkbox", { name: "Editors" }));
  expect(draft.schema.fields[0].relationTo).toBe("authors");
  await fireEvent.click(row.getByRole("checkbox", { name: "Editors" }));
  expect(draft.dirty).toBe(false);
});

test("a filter with OR groups shows as a custom filter kept as is", async () => {
  const or = { or: [{ name: { equals: "a" } }, { name: { equals: "b" } }] };
  const draft = await open(posts([{ name: "related", type: "relationship", label: "Related", relationTo: "authors", filterOptions: or }]));
  const row = await expand("Related");
  const g = within(row.getByRole("group", { name: "Only offer items that match…" }));
  expect(g.getByText("Custom filter (kept as is)")).toBeTruthy();
  expect(g.queryByRole("button", { name: /^Filter/ })).toBeNull();
  expect(draft.dirty).toBe(false);
  await fireEvent.click(g.getByRole("button", { name: "Remove" }));
  expect(draft.schema.fields[0].filterOptions).toBeUndefined();
  await tick();
  expect(g.getByRole("button", { name: /^Filter/ })).toBeTruthy();
});

test("a link that defaults to its creator offers no filter", async () => {
  await open(
    posts([{ name: "owner", type: "relationship", label: "Owner", relationTo: "users", default: "$user.id", access: { create: false, update: false } }]),
    [...others, { slug: "users", fields: [{ name: "name", type: "text" }] }],
  );
  const row = await expand("Owner");
  expect(row.queryByRole("group", { name: "Only offer items that match…" })).toBeNull();
});

test("join offers only link fields there that point here", async () => {
  const draft = await open(posts([{ name: "comments", type: "join", label: "Comments", collection: "comments", on: "post" }]), [
    ...others,
    { slug: "notes", fields: [{ name: "about", type: "relationship", relationTo: ["authors", "posts"] }] },
  ]);
  const row = await expand("Comments");
  const types = row.getByLabelText("Content type", { exact: true }) as HTMLSelectElement;
  expect([...types.options].map((o) => o.value)).toEqual(["comments", "reviews", "notes"]);
  const on = row.getByLabelText("Link field there", { exact: true }) as HTMLSelectElement;
  expect([...on.options].map((o) => o.value)).toEqual(["post", "parent"]);
  // Another content type takes its first link field here, and drops what named the old one's fields.
  draft.schema.fields[0].defaultSort = "rating";
  await fireEvent.change(types, { target: { value: "notes" } });
  expect($state.snapshot(draft.schema.fields[0])).toEqual({ name: "comments", type: "join", label: "Comments", collection: "notes", on: "about" });
});

test("virtual copies the target's kind and choices and clears stored-only keys", async () => {
  const draft = await open(
    posts([
      { name: "cover", type: "upload", label: "Cover", relationTo: "media" },
      { name: "mood", type: "text", label: "Mood", required: true, unique: true, filterable: true, default: "a", minLength: 2 },
    ]),
  );
  const row = await expand("Mood");
  await fireEvent.click(row.getByRole("checkbox", { name: "Value from linked content" }));
  await settle();
  expect(draft.schema.fields[1].virtual).toBe("cover.alt");
  await fireEvent.change(row.getByLabelText("Field to show", { exact: true }), { target: { value: "tone" } });
  await settle();
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "mood", type: "select", label: "Mood", options: ["warm", "cool"], virtual: "cover.tone" });
  // Off, it's a stored field again, starting empty.
  await fireEvent.click(row.getByRole("checkbox", { name: "Value from linked content" }));
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "mood", type: "select", label: "Mood", options: ["warm", "cool"] });
});

test("virtual isn't offered inside a list", async () => {
  await open(
    posts([
      { name: "cover", type: "upload", label: "Cover", relationTo: "media" },
      { name: "items", type: "array", label: "Items", fields: [{ name: "note", type: "text", label: "Note" }] },
    ]),
  );
  await expand("Items");
  const row = await expand("Note");
  expect(row.queryByRole("checkbox", { name: "Value from linked content" })).toBeNull();
});

test("a new field's choices re-derive from their labels; a saved field's keep their values", async () => {
  const opts = [{ label: "Small", value: "Small" }, { label: "Extra large", value: "extra_large" }];
  const draft = await open(posts([{ name: "saved", type: "select", label: "Saved", options: structuredClone(opts) }]));
  draft.schema.fields.push({ name: "fresh", type: "select", label: "Fresh", options: structuredClone(opts) });
  await tick();
  let row = await expand("Fresh");
  await fireEvent.input(choiceLabels(row)[1], { target: { value: "Huge" } });
  expect($state.snapshot(draft.schema.fields[1].options)).toEqual([{ label: "Small", value: "Small" }, { label: "Huge", value: "huge" }]);
  row = await expand("Saved");
  await fireEvent.input(choiceLabels(row)[1], { target: { value: "Huge" } });
  expect($state.snapshot(draft.schema.fields[0].options)).toEqual([{ label: "Small", value: "Small" }, { label: "Huge", value: "extra_large" }]);
});

test("a saved choice's value cleared stays cleared until typed", async () => {
  const draft = await open(posts([{ name: "size", type: "select", label: "Size", options: ["Small", "Large"] }]));
  const row = await expand("Size");
  await fireEvent.input(row.getByRole("textbox", { name: "Stored value Row 1" }), { target: { value: "" } });
  expect($state.snapshot(draft.schema.fields[0].options)).toEqual([{ label: "Small", value: "" }, { label: "Large", value: "Large" }]);
  // Moving the rows doesn't derive it either.
  await fireEvent.click(row.getByRole("button", { name: "Move Small down" }));
  expect($state.snapshot(draft.schema.fields[0].options)).toEqual([{ label: "Large", value: "Large" }, { label: "Small", value: "" }]);
});

test("a radio's choice with an empty value doesn't clash with its Default value's None", async () => {
  const draft = await open(posts([{ name: "tone", type: "radio", label: "Tone", options: ["Warm", "Cool"] }]));
  const row = await expand("Tone");
  await fireEvent.input(row.getByRole("textbox", { name: "Stored value Row 1" }), { target: { value: "" } });
  await settle();
  expect($state.snapshot(draft.schema.fields[0].options)).toEqual([{ label: "Warm", value: "" }, { label: "Cool", value: "Cool" }]);
  expect(row.getByRole("radio", { name: "None" })).toBeTruthy();
});

test("choices sharing a value are flagged on the row and described by its error", async () => {
  await open(posts([{ name: "size", type: "select", label: "Size", options: ["Small", "Large"] }]));
  const row = await expand("Size");
  await fireEvent.input(row.getByRole("textbox", { name: "Stored value Row 2" }), { target: { value: "Small" } });
  await settle();
  const error = row.getByText("Fix this: Add at least one choice, and give each choice a value of its own");
  const ids = (row.getByRole("textbox", { name: "Label Row 1" }).getAttribute("aria-describedby") ?? "").split(" ");
  expect(ids.map((id) => document.getElementById(id))).toContain(error.parentElement);
});

test("several targets filter on the fields they share, laid out or not", async () => {
  const draft = await open(posts([{ name: "related", type: "relationship", label: "Related", relationTo: ["authors", "editors"] }]));
  const row = await expand("Related");
  const g = within(row.getByRole("group", { name: "Only offer items that match…" }));
  await fireEvent.click(g.getByRole("button", { name: /^Filter/ }));
  const field = g.getByRole("combobox", { name: "Field" }) as HTMLSelectElement;
  expect([...field.options].map((o) => o.value)).toEqual(["name", "createdAt", "updatedAt"]);
  expect(draft.dirty).toBe(false);
});

test("a creator field linked elsewhere keeps its rules, and says so", async () => {
  const draft = await open(
    posts([{ name: "owner", type: "relationship", label: "Owner", relationTo: "users", default: "$user.id", access: { create: false, update: false } }]),
    [...others, { slug: "users", fields: [{ name: "name", type: "text" }] }],
  );
  const row = await expand("Owner");
  expect(row.queryByText("Custom rules for create, update (kept as is)")).toBeNull();
  await fireEvent.click(row.getByRole("checkbox", { name: "Authors" }));
  await fireEvent.click(row.getByRole("checkbox", { name: "Users" }));
  expect(draft.schema.fields[0].default).toBeUndefined();
  expect(draft.schema.fields[0].access).toEqual({ create: false, update: false });
  expect(row.getByText("Custom rules for create, update (kept as is)")).toBeTruthy();
});

test("a virtual reading code takes its language", async () => {
  const draft = await open(posts([{ name: "cover", type: "upload", label: "Cover", relationTo: "media" }, { name: "shown", type: "text", label: "Shown" }]));
  const row = await expand("Shown");
  await fireEvent.click(row.getByRole("checkbox", { name: "Value from linked content" }));
  await fireEvent.change(row.getByLabelText("Field to show", { exact: true }), { target: { value: "snippet" } });
  expect($state.snapshot(draft.schema.fields[1])).toEqual({ name: "shown", type: "code", label: "Shown", language: "css", virtual: "cover.snippet" });
});

test("unset link and join options say Default", async () => {
  await open(posts([{ name: "cover", type: "upload", label: "Cover", relationTo: "media" }, { name: "comments", type: "join", label: "Comments", collection: "comments", on: "post" }]));
  let row = await expand("Cover");
  for (const name of ["Show a preview", "Populate at most N levels deep"]) expect((row.getByLabelText(name, { exact: true }) as HTMLSelectElement).options[0].text).toBe("Default");
  row = await expand("Comments");
  expect((row.getByRole("combobox", { name: "Sort by" }) as HTMLSelectElement).options[0].text).toBe("Default");
});

test("a date filter's after a day is sent as the list page sends it, and reads back as picked", async () => {
  const { describe, forServer, toWhere } = await import("#lib/list/filters.ts");
  const events: Schema = { slug: "events", fields: [{ name: "starts", type: "date", label: "Starts" }] };
  const draft = await open(posts([{ name: "event", type: "relationship", label: "Event", relationTo: "events" }]), [...others, events]);
  const row = await expand("Event");
  const g = within(row.getByRole("group", { name: "Only offer items that match…" }));
  await fireEvent.click(g.getByRole("button", { name: /^Filter/ }));
  await fireEvent.change(g.getByRole("combobox", { name: "Condition" }), { target: { value: "gt" } });
  await settle();
  await fireEvent.input(g.getByLabelText("Date"), { target: { value: "2026-03-04" } });
  await fireEvent.click(g.getByRole("button", { name: "Apply filters" }));
  await settle();
  const day = new Date(2026, 2, 4).toISOString();
  const sent = toWhere(forServer([{ field: "starts", op: "gt", value: day }], events.fields));
  expect($state.snapshot(draft.schema.fields[0].filterOptions)).toEqual(sent);
  // Read back, the chip names the day picked, as the list page's does.
  expect(g.getByRole("button", { name: `Remove filter: ${describe({ field: "starts", op: "gt", value: day }, events.fields[0], new Map())}` })).toBeTruthy();
});

test("a filter the new targets can't answer flags the row", async () => {
  await open(posts([{ name: "related", type: "relationship", label: "Related", relationTo: "authors", filterOptions: { bio: { equals: "a" } } }]));
  const row = await expand("Related");
  expect(row.queryByText(/^Fix this:/)).toBeNull();
  await fireEvent.click(row.getByRole("checkbox", { name: "Editors" }));
  await settle();
  expect(row.getByText("Fix this: Filter only on fields that every linked content type has, or remove the filter")).toBeTruthy();
});

test("a join through block types sharing a link's name offers it once", async () => {
  const blocks = (name: string) => ({ slug: name, fields: [{ name: "target", type: "relationship", relationTo: "posts" }] });
  const pages: Schema = { slug: "pages", fields: [{ name: "layout", type: "blocks", blocks: [blocks("hero"), blocks("cta")] }] };
  await open(posts([{ name: "mentions", type: "join", label: "Mentions", collection: "pages", on: "layout.target" }]), [pages]);
  const row = await expand("Mentions");
  expect([...(row.getByLabelText("Link field there", { exact: true }) as HTMLSelectElement).options].map((o) => o.value)).toEqual(["layout.target"]);
});

test("the choices editor is described by the row's errors only for its own rule", async () => {
  // A condition on a field that's gone: checked after the choices, so both can be flagged.
  await open(posts([{ name: "size", type: "select", label: "Size", options: ["Small", "Large"], admin: { condition: { field: "gone", exists: true } } }]));
  const row = await expand("Size");
  // Another rule's error on the row describes the row, not the choices.
  expect(row.getByText(/^Fix this:/)).toBeTruthy();
  expect(row.getByRole("textbox", { name: "Label Row 1" }).getAttribute("aria-describedby")).toBeNull();
  await fireEvent.input(row.getByRole("textbox", { name: "Stored value Row 2" }), { target: { value: "Small" } });
  await settle();
  expect(row.getByRole("textbox", { name: "Label Row 1" }).getAttribute("aria-describedby")).toBeTruthy();
});
