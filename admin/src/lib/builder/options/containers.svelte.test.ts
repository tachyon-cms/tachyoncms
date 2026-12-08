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
  const entries = [schema, ...world.filter((w) => w.slug !== schema.slug)].map(entryOf);
  vi.mocked(request).mockImplementation(async (_m, path) =>
    path === "/api/admin/collections" ? ({ docs: entries } as never) : path.startsWith("/api/admin/") ? (entries.find((e) => path.endsWith(`/${e.id}`)) as never) : ({ docs: [] } as never),
  );
  render(Builder, { slug: schema.slug });
  // A shared block's list goes by its singular name.
  await screen.findByRole("list", { name: `Fields in ${schema.kind === "block" ? labelOf(schema).singular : labelOf(schema).plural}` });
  return made.draft!;
}
const posts = (fields: Field[]): Schema => ({ slug: "posts", kind: "collection", labels: { singular: "Post", plural: "Posts" }, fields });
async function expand(label: string | RegExp) {
  const toggle = screen.getByRole("button", { name: typeof label === "string" ? new RegExp(`^${label}, `) : label });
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
/** The settings group (a fieldset) named `name`, inside the open row. */
const group = (row: Row, name: string) => within(row.getByRole("group", { name }));
const check =
  (name: string, inside?: string) =>
  async (row: Row, on: boolean) => {
    const box = (inside ? group(row, inside) : row).getByRole("checkbox", { name }) as HTMLInputElement;
    if (box.checked !== on) await fireEvent.click(box);
  };
const fill = (name: string, on: string, off = "", last = false) => async (row: Row, yes: boolean) => {
  const all = row.getAllByLabelText(name, { exact: true });
  await fireEvent.input(last ? all.at(-1)! : all[0], { target: { value: yes ? on : off } });
};
const pick = (name: string, on: string, off: string) => async (row: Row, yes: boolean) => {
  await fireEvent.change(row.getByLabelText(name, { exact: true }), { target: { value: yes ? on : off } });
};
const click = (on: string, off: string) => async (row: Row, yes: boolean) => fireEvent.click(row.getByRole("button", { name: yes ? on : off }));
/** [+ Add block type], then "New block type", inside the group named `inside`; off removes it. */
const newBlock =
  (inside: string, removeName: string) =>
  async (row: Row, on: boolean) => {
    const g = group(row, inside);
    if (!on) return fireEvent.click(g.getByRole("button", { name: removeName }));
    await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
    await fireEvent.click(g.getByRole("button", { name: "New block type" }));
  };

/** One control: what it is, the key it writes, and how it's set (on) or put back (off). */
type Act = [name: string, key: string, run: (row: Row, on: boolean) => Promise<unknown>];
const DISPLAY: Act[] = [
  ["Width", "admin.width", pick("Width", "50%", "100%")],
  ["Show in the sidebar", "admin.position", check("Show in the sidebar")],
  ["Hidden", "admin.hidden", check("Hidden")],
  ["Read-only", "admin.readOnly", check("Read-only")],
];
const SHOWN: Act[] = [["Help text", "admin.description", fill("Help text", "Shown under it")], ...DISPLAY];
const COMMON: Act[] = [["Required", "required", check("Required")], ...SHOWN];

// Each container as Add field writes it: what each settings form starts from. Row,
// collapsible and tabs have no name, so they're found by their type.
const START: Record<string, Field> = {
  meta: { name: "meta", type: "group", label: "Meta", fields: [] },
  links: { name: "links", type: "array", label: "Links", fields: [] },
  layout: { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero", plural: "Hero" }, fields: [] }] },
  body: { name: "body", type: "richText", label: "Body" },
  row: { type: "row", fields: [] },
  collapsible: { type: "collapsible", label: "Extra", fields: [] },
  tabs: { type: "tabs", tabs: [{ label: "First", fields: [] }] },
};
const toggleOf: Record<string, RegExp> = {
  meta: /^Meta, /,
  links: /^Links, /,
  layout: /^Layout, /,
  body: /^Body, /,
  row: /^Side by side \(row\), /,
  collapsible: /^Extra, /,
  tabs: /^Tabs, /,
};
const containerKinds: [string, Act[]][] = [
  ["meta", COMMON],
  [
    "links",
    [...COMMON, ["min", "minRows", fill("Min rows", "1")], ["max", "maxRows", fill("Max rows", "5")]],
  ],
  [
    "layout",
    [
      ...COMMON,
      ["min", "minRows", fill("Min blocks", "1")],
      ["max", "maxRows", fill("Max blocks", "10")],
      ["plural", "blocks", fill("Plural", "Heroes", "Hero")],
      ["new block type", "blocks", newBlock("Block types", "Remove Block")],
      // A new type's label names it, and its slug follows the label until saved.
      ["its label", "blocks", fill("Singular", "Quote", "", true)],
      [
        "a shared block",
        "blocks",
        async (row, on) => {
          const g = group(row, "Block types");
          if (!on) return fireEvent.click(within(g.getByRole("group", { name: "Shared: Call to action" })).getByRole("button", { name: "Remove from here" }));
          await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
          await fireEvent.change(g.getByRole("combobox", { name: "Use a shared block" }), { target: { value: "cta" } });
        },
      ],
    ],
  ],
  [
    "body",
    [
      ...COMMON,
      ["all tools", "features", async (row, on) => check("All tools", "Tools")(row, !on)],
      ["a tool", "features", async (row, on) => check("Tables", "Tools")(row, !on)],
      ["links to", "relationTo", check("Media", "Links and embeds may point at")],
      ["files in the text", "upload", check("Media", "Images and files in the text")],
      ["blocks in the text", "blocks", newBlock("Blocks in the text", "Remove Block")],
    ],
  ],
  ["row", DISPLAY],
  ["collapsible", [["Title", "label", fill("Title", "More extras", "Extra")], ...SHOWN, ["start closed", "initiallyCollapsed", check("Start closed")]]],
  [
    "tabs",
    [
      ...DISPLAY,
      ["tab label", "tabs", fill("Label", "Main", "First")],
      ["named", "tabs", check("Store fields under a name")],
      ["add tab", "tabs", click("Add tab", "Remove Tab 2")],
      ["new tab's label", "tabs", fill("Label", "Second", "", true)],
    ],
  ],
];
const fixture = settings.schema.fields as Field[];
const finder = (id: string) => (f: Field) => (START[id].name ? f.name === id : f.type === START[id].type);

test.each(containerKinds)("%s settings write exactly their keys", async (id, acts) => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }]));
  for (const f of Object.values(START)) draft.schema.fields.push(structuredClone(f));
  await tick();
  const field = () => $state.snapshot(draft.schema.fields.find(finder(id))) as Field;
  const row = await expand(toggleOf[id]);
  // Each control writes its one key, and nothing else moves.
  for (const [what, key, run] of acts) {
    const before = field();
    await run(row, true);
    await settle();
    expect(changed(before, field()), what).toEqual([key]);
  }
  expect(field()).toEqual(fixture.find(finder(id)));
  // Each back at its default, and the key is gone.
  for (const [what, key, run] of [...acts].reverse()) {
    const before = field();
    await run(row, false);
    await settle();
    expect(changed(before, field()), `${what} back`).toEqual([key]);
  }
  expect(field()).toEqual(START[id]);
});

test("the settings fixture holds every container kind", () => {
  expect(Object.keys(START).map((id) => fixture.find(finder(id))?.type)).toEqual(Object.values(START).map((f) => f.type));
});

test("mounting every container form over each roundtrip field leaves the draft clean", async () => {
  const world = roundtrip as unknown as Schema[];
  for (const schema of world) {
    const draft = await open(schema, world);
    const count = document.querySelectorAll("[data-act=toggle]").length;
    for (let i = 0; i < count; i++) {
      const toggle = document.querySelectorAll<HTMLElement>("[data-act=toggle]")[i];
      if (toggle.getAttribute("aria-expanded") === "false") await fireEvent.click(toggle);
      await tick();
    }
    expect(draft.dirty, schema.slug).toBe(false);
    expect(draft.renames()).toEqual({});
    cleanup();
  }
  // The posts schema's containers each drew their own form.
  const draft = await open(world[0], world);
  expect((await expand(/^layout, /)).getByRole("group", { name: "Block types" })).toBeTruthy();
  expect((await expand(/^body, /)).getByRole("group", { name: "Tools" })).toBeTruthy();
  expect((await expand(/^Tabs, /)).getAllByRole("group", { name: /^Main|^Meta/ })).toHaveLength(2);
  expect(draft.dirty).toBe(false);
});

const layout: Field = {
  name: "layout",
  type: "blocks",
  label: "Layout",
  blocks: [{ slug: "hero", labels: { singular: "Hero", plural: "Heroes" }, fields: [{ name: "heading", type: "text", label: "Heading" }] }, { blockRef: "callout" }],
};
const callout: Schema = { slug: "callout", kind: "block", labels: { singular: "Callout", plural: "Callouts" }, fields: [{ name: "text", type: "text" }] };
const cta = others.find((o) => o.slug === "cta")!;

test("a new inline block type's slug is editable; a saved one's is fixed", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, layout]), [...others, callout]);
  const row = await expand("Layout");
  const g = group(row, "Block types");
  expect(g.getByText("Slug: hero (fixed)")).toBeTruthy();
  expect(g.queryByRole("textbox", { name: "Slug" })).toBeNull();
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  await fireEvent.click(g.getByRole("button", { name: "New block type" }));
  const slug = g.getByRole("textbox", { name: "Slug" }) as HTMLInputElement;
  expect(slug.value).toBe("block");
  await fireEvent.input(g.getAllByLabelText("Singular").at(-1)!, { target: { value: "Pull quote" } });
  expect(slug.value).toBe("pull_quote");
  await fireEvent.input(slug, { target: { value: "pullquote" } });
  await fireEvent.input(g.getAllByLabelText("Singular").at(-1)!, { target: { value: "Pull quote big" } });
  // Typed by hand, the slug stays as typed.
  expect((draft.schema.fields[1].blocks as { slug?: string }[])[2].slug).toBe("pullquote");
  // The shared one shows by name, with its own builder a link away.
  expect(g.getByText("Shared: Callout")).toBeTruthy();
  expect(g.getByRole("link", { name: "Edit it" }).getAttribute("href")).toBe("/admin/content-types/edit/callout/?tab=fields");
  // Its fields are a nested list under the row.
  expect(screen.getByRole("list", { name: "Fields in Hero" })).toBeTruthy();
});

test("Use a shared block lists only unused shared blocks", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, layout]), [...others, callout]);
  const g = group(await expand("Layout"), "Block types");
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  const pickShared = g.getByRole("combobox", { name: "Use a shared block" });
  expect(within(pickShared).getAllByRole("option").map((o) => o.getAttribute("value"))).toEqual(["", cta.slug]);
  await fireEvent.change(pickShared, { target: { value: "cta" } });
  await settle();
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  // All in use: only a new type is left to add.
  expect(g.queryByRole("combobox", { name: "Use a shared block" })).toBeNull();
  expect(g.getByRole("button", { name: "New block type" })).toBeTruthy();
});

const body = (extra: Record<string, unknown>): Field => ({ name: "body", type: "richText", label: "Body", ...extra });

test("All tools stores no features key", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, body({ features: ["bold", "italic"] })]));
  const tools = group(await expand("Body"), "Tools");
  expect((tools.getByRole("checkbox", { name: "Bold" }) as HTMLInputElement).checked).toBe(true);
  expect((tools.getByRole("checkbox", { name: "Tables" }) as HTMLInputElement).checked).toBe(false);
  await fireEvent.click(tools.getByRole("checkbox", { name: "All tools" }));
  expect("features" in draft.schema.fields[1]).toBe(false);
  // Every tool on, one at a time, reads as all of them listed.
  await fireEvent.click(tools.getByRole("checkbox", { name: "All tools" }));
  expect(draft.schema.fields[1].features).toHaveLength(20);
});

test("turning off a tool in use is blocked with the reason", async () => {
  const draft = await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      body({ features: ["bold", "block", "link"], relationTo: ["authors"], blocks: [{ slug: "quote", fields: [] }] }),
    ]),
  );
  const tools = group(await expand("Body"), "Tools");
  const blocks = tools.getByRole("checkbox", { name: "Blocks" }) as HTMLInputElement;
  expect(blocks.disabled).toBe(true);
  expect(blocks.getAttribute("aria-describedby")).toBeTruthy();
  expect(document.getElementById(blocks.getAttribute("aria-describedby")!)?.textContent).toBe("Turn off Blocks in the text first");
  // The last tool that links stays while something is linked to.
  expect((tools.getByRole("checkbox", { name: "Links" }) as HTMLInputElement).disabled).toBe(true);
  expect(tools.getByText("Untick everything under Links and embeds may point at first")).toBeTruthy();
  expect((tools.getByRole("checkbox", { name: "Bold" }) as HTMLInputElement).disabled).toBe(false);
  expect(draft.schema.fields[1].features).toEqual(["bold", "block", "link"]);
});

const tabs: Field = {
  type: "tabs",
  tabs: [
    { label: "Main", fields: [{ name: "lede", type: "text", label: "Lede" }] },
    { name: "meta", label: "Meta", fields: [{ name: "keywords", type: "text", label: "Keywords" }] },
  ],
};

test("naming a tab warns that its fields move", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, tabs]));
  const row = await expand(/^Tabs, /);
  const main = group(row, "Main");
  await fireEvent.click(main.getByRole("checkbox", { name: "Store fields under a name" }));
  // Said before it's applied: nothing has moved yet.
  expect(main.getByText("Lede will start empty in Main. What's in it now is removed when you save.")).toBeTruthy();
  expect(draft.dirty).toBe(false);
  await fireEvent.click(main.getByRole("button", { name: "Move anyway" }));
  expect(draft.schema.fields[1].tabs![0].name).toBe("main");
  // Taking a name away says so too, about the level the fields go back to.
  const meta = group(row, "Meta");
  await fireEvent.click(meta.getByRole("checkbox", { name: "Store fields under a name" }));
  expect(meta.getByText("Keywords will start empty in Posts. What's in it now is removed when you save.")).toBeTruthy();
  await fireEvent.click(meta.getByRole("button", { name: "Cancel" }));
  expect(draft.schema.fields[1].tabs![1].name).toBe("meta");
});

test("the last tab can't be removed", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, { type: "tabs", tabs: [{ label: "One", fields: [] }, { label: "Two", fields: [] }] }]));
  const row = await expand(/^Tabs, /);
  await fireEvent.click(row.getByRole("button", { name: "Remove Two" }));
  expect(draft.schema.fields[1].tabs).toHaveLength(1);
  expect((row.getByRole("button", { name: "Remove One" }) as HTMLButtonElement).disabled).toBe(true);
  // Focus goes to what's left, never to the page.
  expect(document.activeElement).toBe(row.getByRole("textbox", { name: "Label" }));
});

test("collapsible needs a title", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { type: "collapsible", label: "More", fields: [] }]));
  const row = await expand("More");
  const title = row.getByRole("textbox", { name: "Title" }) as HTMLInputElement;
  expect(title.required).toBe(true);
  await fireEvent.input(title, { target: { value: "" } });
  await settle();
  expect(screen.getByText(/^Fix this: .*collapsibles and tabs need a label/)).toBeTruthy();
});

// Fix round 1.

const describedBy = (el: HTMLElement) => document.getElementById(el.getAttribute("aria-describedby") ?? "")?.textContent;

test("clearing a named tab's name puts it back; only the checkbox takes it away", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, tabs]));
  const meta = group(await expand(/^Tabs, /), "Meta");
  const name = meta.getByRole("textbox", { name: "Name in the API" }) as HTMLInputElement;
  await fireEvent.change(name, { target: { value: "  " } });
  expect(draft.schema.fields[1].tabs![1].name).toBe("meta");
  expect(name.value).toBe("meta");
  expect(draft.dirty).toBe(false);
});

test("a stored named tab's rename warns, and what reads its fields follows", async () => {
  const draft = await open(
    posts([{ name: "title", type: "text", label: "Title", admin: { condition: { field: "meta.keywords", exists: true } } }, tabs]),
  );
  const meta = group(await expand(/^Tabs, /), "Meta");
  expect(meta.getByText("Renaming keeps what's in it. Code that reads meta from the API must change to the new name.")).toBeTruthy();
  await fireEvent.change(meta.getByRole("textbox", { name: "Name in the API" }), { target: { value: "info" } });
  expect(draft.schema.fields[1].tabs![1].name).toBe("info");
  expect((draft.schema.fields[0].admin as { condition: { field: string } }).condition.field).toBe("info.keywords");
});

test("after Move anyway focus is on the name; after Cancel on the checkbox", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, tabs]));
  const row = await expand(/^Tabs, /);
  const main = group(row, "Main");
  const box = main.getByRole("checkbox", { name: "Store fields under a name" });
  await fireEvent.click(box);
  await fireEvent.click(main.getByRole("button", { name: "Cancel" }));
  await settle();
  expect(document.activeElement).toBe(main.getByRole("checkbox", { name: "Store fields under a name" }));
  await fireEvent.click(main.getByRole("checkbox", { name: "Store fields under a name" }));
  await fireEvent.click(main.getByRole("button", { name: "Move anyway" }));
  await settle();
  expect(document.activeElement).toBe(main.getByRole("textbox", { name: "Name in the API" }));
});

test("Add tab focuses the new tab's Label, and its fields list is named for it", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { type: "tabs", tabs: [{ label: "", fields: [] }] }]));
  const row = await expand(/^Tabs, /);
  await fireEvent.click(row.getByRole("button", { name: "Add tab" }));
  await settle();
  expect(document.activeElement).toBe(within(row.getByRole("group", { name: "Tab 2" })).getByRole("textbox", { name: "Label" }));
  expect(screen.getByRole("list", { name: "Fields in Tab 1" })).toBeTruthy();
  expect(screen.getByRole("list", { name: "Fields in Tab 2" })).toBeTruthy();
});

test("a tab or block type holding saved fields can't be removed, and says why", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, tabs, layout]), [...others, callout]);
  const meta = group(await expand(/^Tabs, /), "Meta");
  const remove = meta.getByRole("button", { name: "Remove Meta" }) as HTMLButtonElement;
  expect(remove.disabled).toBe(true);
  expect(describedBy(remove)).toBe("Move or remove its saved fields first");
  const hero = within(group(await expand("Layout"), "Block types").getByRole("group", { name: "Hero" }));
  expect((hero.getByRole("button", { name: "Remove Hero" }) as HTMLButtonElement).disabled).toBe(true);
});

test("a new tab or a type with only new fields removes at once", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, tabs]));
  draft.schema.fields[1].tabs![1].fields.splice(0, 1, { name: "fresh", type: "text", label: "Fresh" });
  await settle();
  const row = await expand(/^Tabs, /);
  const remove = group(row, "Meta").getByRole("button", { name: "Remove Meta" }) as HTMLButtonElement;
  // jsdom clicks a disabled button too, so that's read first.
  expect(remove.disabled).toBe(false);
  await fireEvent.click(remove);
  expect(draft.schema.fields[1].tabs).toHaveLength(1);
});

test("block types keep focus: Add, a shared block, and each Remove", async () => {
  await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero", plural: "Heroes" }, fields: [] }, { blockRef: "callout" }] },
    ]),
    [...others, callout],
  );
  const g = group(await expand("Layout"), "Block types");
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  await settle();
  expect(document.activeElement).toBe(g.getByRole("button", { name: "New block type" }));
  await fireEvent.change(g.getByRole("combobox", { name: "Use a shared block" }), { target: { value: "cta" } });
  await settle();
  expect(document.activeElement).toBe(within(g.getByRole("group", { name: "Shared: Call to action" })).getByRole("link", { name: "Edit it" }));
  await fireEvent.click(g.getByRole("button", { name: "Remove Hero" }));
  await settle();
  expect(document.activeElement).toBe(within(g.getByRole("group", { name: "Shared: Callout" })).getByRole("link", { name: "Edit it" }));
  await fireEvent.click(within(g.getByRole("group", { name: "Shared: Call to action" })).getByRole("button", { name: "Remove from here" }));
  await settle();
  expect(document.activeElement).toBe(g.getByRole("button", { name: "Add block type" }));
  // The last type of Flexible content stays.
  expect((within(g.getByRole("group", { name: "Shared: Callout" })).getByRole("button", { name: "Remove from here" }) as HTMLButtonElement).disabled).toBe(true);
});

test("a new type's slug is fixed once the draft is saved, and free slugs number past taken ones", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, layout]), [...others, callout]);
  const g = group(await expand("Layout"), "Block types");
  for (let i = 0; i < 2; i++) {
    await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
    await fireEvent.click(g.getByRole("button", { name: "New block type" }));
  }
  const slugs = () => (draft.schema.fields[1].blocks as { slug?: string }[]).map((x) => x.slug);
  expect(slugs()).toEqual(["hero", undefined, "block", "block_2"]);
  draft.adopt({ ...entryOf($state.snapshot(draft.schema) as Schema), schemaVersion: 4 });
  await settle();
  expect(g.queryByRole("textbox", { name: "Slug" })).toBeNull();
  expect(g.getByText("Slug: block_2 (fixed)")).toBeTruthy();
});

test("a new block type given a removed type's slug says it uses what's stored", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", fields: [] }, { slug: "quote", fields: [] }] }]));
  const g = group(await expand("Layout"), "Block types");
  await fireEvent.click(g.getByRole("button", { name: "Remove Quote" }));
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  await fireEvent.click(g.getByRole("button", { name: "New block type" }));
  await fireEvent.input(g.getByRole("textbox", { name: "Slug" }), { target: { value: "quote" } });
  expect(g.getByText("Uses what's stored under quote by the removed block type.")).toBeTruthy();
});

test("a block type with one label half empty is flagged", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, layout]), [...others, callout]);
  const hero = within(group(await expand("Layout"), "Block types").getByRole("group", { name: "Hero" }));
  const plural = hero.getByRole("textbox", { name: "Plural" });
  await fireEvent.input(plural, { target: { value: "" } });
  expect(plural.getAttribute("aria-invalid")).toBe("true");
  expect(describedBy(plural)).toBe("Fill in both labels, or neither");
});

test("Use a shared block never offers the shared block being edited", async () => {
  const own: Schema = { slug: "promo", kind: "block", labels: { singular: "Promo", plural: "Promos" }, fields: [{ name: "inner", type: "blocks", label: "Inner", blocks: [{ slug: "a", fields: [] }] }] };
  await open(own, [...others, own]);
  const g = group(await expand("Inner"), "Block types");
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  expect(within(g.getByRole("combobox", { name: "Use a shared block" })).getAllByRole("option").map((o) => o.getAttribute("value"))).toEqual(["", "cta"]);
});

test("a shared block adds no empty fields list under the row", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, layout]), [...others, callout]);
  expect(screen.queryByText("Shared: Callout")).toBeNull();
});

test("rich text links keep their order and unknown targets; a second linking tool stays on", async () => {
  const draft = await open(posts([{ name: "title", type: "text", label: "Title" }, body({ features: ["link", "relationship"], relationTo: ["gone", "media", "authors"] })]));
  const row = await expand("Body");
  const links = group(row, "Links and embeds may point at");
  await fireEvent.click(links.getByRole("checkbox", { name: "Editors" }));
  expect(draft.schema.fields[1].relationTo).toEqual(["gone", "media", "authors", "editors"]);
  await fireEvent.click(links.getByRole("checkbox", { name: "Authors" }));
  expect(draft.schema.fields[1].relationTo).toEqual(["gone", "media", "editors"]);
  const tools = group(row, "Tools");
  expect((tools.getByRole("checkbox", { name: "Links" }) as HTMLInputElement).disabled).toBe(false);
  expect((tools.getByRole("checkbox", { name: "Relationships" }) as HTMLInputElement).disabled).toBe(false);
});

test("files in the text: a node blocks Uploads and its target, and a second node joins the first", async () => {
  const draft = await open(
    posts([{ name: "title", type: "text", label: "Title" }, body({ relationTo: ["media", "files"], upload: { collections: { media: { fields: [] } } } })]),
  );
  const row = await expand("Body");
  const uploads = group(row, "Tools").getByRole("checkbox", { name: "Uploads" }) as HTMLInputElement;
  expect(uploads.disabled).toBe(true);
  expect(describedBy(uploads)).toBe("Turn off Images and files in the text first");
  const media = group(row, "Links and embeds may point at").getByRole("checkbox", { name: "Media" }) as HTMLInputElement;
  expect(media.disabled).toBe(true);
  expect(describedBy(media)).toBe("Untick Media under Images and files in the text first");
  await fireEvent.click(group(row, "Images and files in the text").getByRole("checkbox", { name: "Files" }));
  expect(Object.keys((draft.schema.fields[1].upload as { collections: object }).collections)).toEqual(["media", "files"]);
});

test("with Uploads on but nothing with files linked, a line says how to add them", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, body({})]));
  const row = await expand("Body");
  expect(row.queryByRole("group", { name: "Images and files in the text" })).toBeNull();
  expect(row.getByText("Tick a files collection under Links and embeds may point at to add images and files")).toBeTruthy();
});

// Fix round 2.

test("with Add open, removing the last type keeps focus on New block type", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, body({ blocks: [{ slug: "quote", fields: [] }] })]));
  const g = group(await expand("Body"), "Blocks in the text");
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  // A click focuses what's clicked in a browser; jsdom's doesn't.
  const remove = g.getByRole("button", { name: "Remove Quote" });
  remove.focus();
  await fireEvent.click(remove);
  await settle();
  expect(document.activeElement).toBe(g.getByRole("button", { name: "New block type" }));
});

test("naming a tab with nothing to lose keeps focus on its checkbox", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { type: "tabs", tabs: [{ label: "One", fields: [] }] }]));
  const one = group(await expand(/^Tabs, /), "One");
  const box = one.getByRole("checkbox", { name: "Store fields under a name" });
  box.focus();
  await fireEvent.click(box);
  await settle();
  expect(document.activeElement).toBe(one.getByRole("checkbox", { name: "Store fields under a name" }));
});

test("a tab with a name and no label goes by its name in its settings and the list", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { type: "tabs", tabs: [{ label: "", name: "extra", fields: [] }] }]));
  const row = await expand(/^Tabs, /);
  expect(row.getByRole("group", { name: "extra" })).toBeTruthy();
  expect(screen.getByRole("list", { name: "Fields in extra" })).toBeTruthy();
});

test("the last block type and the last tab say why they stay", async () => {
  await open(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "layout", type: "blocks", label: "Layout", blocks: [{ blockRef: "cta" }] },
      { type: "tabs", tabs: [{ label: "One", fields: [] }] },
    ]),
  );
  const keep = within(group(await expand("Layout"), "Block types").getByRole("group", { name: "Shared: Call to action" })).getByRole("button", {
    name: "Remove from here",
  });
  expect(describedBy(keep)).toBe("Keep at least one block type");
  const tab = group(await expand(/^Tabs, /), "One").getByRole("button", { name: "Remove One" });
  expect(describedBy(tab)).toBe("Keep at least one tab");
});

test("a new type sharing a slug with a type still here doesn't claim what's stored", async () => {
  await open(posts([{ name: "title", type: "text", label: "Title" }, { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", fields: [] }] }]));
  const g = group(await expand("Layout"), "Block types");
  await fireEvent.click(g.getByRole("button", { name: "Add block type" }));
  await fireEvent.click(g.getByRole("button", { name: "New block type" }));
  await fireEvent.input(g.getByRole("textbox", { name: "Slug" }), { target: { value: "hero" } });
  expect(g.queryByText(/^Uses what's stored under hero/)).toBeNull();
});
