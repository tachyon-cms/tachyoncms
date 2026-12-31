// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, expect, test, vi } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { createDraft, type Draft } from "../draft.svelte.ts";
import roundtrip from "../fixtures/roundtrip.json";
import settings from "../fixtures/settings.json";
import SettingsTab from "./SettingsTab.svelte";

afterEach(cleanup);

const entryOf = (schema: Schema): SchemaEntry => ({
  id: schema.slug,
  schemaVersion: 3,
  schema,
  builtin: schema.slug === "users",
  dataOnly: [],
});
/** The Settings tab over `schema` (stored), with `world` as every schema there is. */
function open(schema: Schema, world: Schema[] = []): Draft {
  const entries = [schema, ...world.filter((w) => w.slug !== schema.slug)].map(
    entryOf,
  );
  const draft = createDraft(entries[0]);
  render(SettingsTab, { onentry: vi.fn(), draft, world: entries });
  return draft;
}
const posts = (more: Partial<Schema> = {}): Schema => ({
  slug: "posts",
  kind: "collection",
  fields: settings.schema.fields as Field[],
  ...more,
});
/** The schema's own keys, without its fields. */
const own = (draft: Draft) => withoutFields(draft.compact());
const withoutFields = (s: Schema) =>
  Object.fromEntries(Object.entries(s).filter(([k]) => k !== "fields"));
const box = (name: string | RegExp) => screen.getByRole("checkbox", { name });
const text = (name: string | RegExp) => screen.getByRole("textbox", { name });
const type = (name: string | RegExp, value: string) =>
  fireEvent.input(text(name), { target: { value } });
const choose = (name: string, value: string) =>
  fireEvent.change(screen.getByRole("combobox", { name }), {
    target: { value },
  });
const inGroup = (name: string) => within(screen.getByRole("group", { name }));

test("mounting the Settings tab over each roundtrip schema leaves the draft clean", async () => {
  const world = roundtrip as unknown as Schema[];
  for (const schema of world) {
    const draft = open(schema, world);
    await tick();
    expect(draft.dirty, schema.slug).toBe(false);
    cleanup();
  }
});

/** One control: what it is, the key it writes, and how it's set (on) or put back (off). */
type Act = [what: string, key: string, run: (on: boolean) => Promise<unknown>];
const ACTS: Act[] = [
  ["plural", "labels", (on) => type("Plural", on ? "Articles" : "")],
  ["singular", "labels", (on) => type("Singular", on ? "Article" : "")],
  ["history", "versions", () => fireEvent.click(box(/^Keep the last/))],
  [
    "drafts",
    "versions",
    () => fireEvent.click(box("Drafts: save work before it's published")),
  ],
  [
    "autosave",
    "versions",
    () => fireEvent.click(box(/^Save drafts automatically every/)),
  ],
  [
    "versions kept",
    "versions",
    (on) =>
      type(/^Keep the last .* versions of each article/, on ? "20" : "100"),
  ],
  [
    "title field",
    "admin.useAsTitle",
    (on) => choose("Title field", on ? "headline" : ""),
  ],
  [
    "columns",
    "admin.defaultColumns",
    () =>
      fireEvent.click(
        inGroup("Columns").getByRole("checkbox", { name: "Headline" }),
      ),
  ],
  [
    "status column",
    "admin.defaultColumns",
    () =>
      fireEvent.click(
        inGroup("Columns").getByRole("checkbox", { name: "Status" }),
      ),
  ],
  [
    "search",
    "admin.listSearchableFields",
    () =>
      fireEvent.click(
        inGroup("Search looks in").getByRole("checkbox", { name: "Headline" }),
      ),
  ],
  [
    "search more",
    "admin.listSearchableFields",
    () =>
      fireEvent.click(
        inGroup("Search looks in").getByRole("checkbox", { name: "Summary" }),
      ),
  ],
  [
    "page sizes",
    "admin.pagination.limits",
    (on) => type("per page, offer", on ? "10, 25, 50" : ""),
  ],
  // The size the list falls back to stores nothing.
  [
    "default page size",
    "admin.pagination.defaultLimit",
    (on) => choose("Show", on ? "25" : "10"),
  ],
  [
    "sidebar heading",
    "admin.group",
    (on) => type("Sidebar heading", on ? "Content" : ""),
  ],
  [
    "description",
    "admin.description",
    (on) => type("Description", on ? "Articles on the blog." : ""),
  ],
  [
    "hidden",
    "admin.hidden",
    () => fireEvent.click(box("Hide from the sidebar")),
  ],
  [
    "api link",
    "admin.hideAPIURL",
    () => fireEvent.click(box("Hide the API link on edit screens")),
  ],
  [
    "permalink",
    "url",
    async (on) => {
      if (!on) return type("Permalink", "");
      await type("Permalink", "/blog/");
      await choose("insert:", "slug");
    },
  ],
  [
    "when linked",
    "defaultPopulate",
    () =>
      fireEvent.click(
        inGroup("Other content that links here gets:").getByRole("checkbox", {
          name: "Title",
        }),
      ),
  ],
  [
    "when linked more",
    "defaultPopulate",
    () =>
      fireEvent.click(
        inGroup("Other content that links here gets:").getByRole("checkbox", {
          name: "Slug",
        }),
      ),
  ],
  [
    "folders",
    "folders",
    () => fireEvent.click(box("Let writers file articles in folders")),
  ],
];

test("each setting writes exactly its keys, and every one back leaves none", async () => {
  const draft = open(posts(), settings.others as unknown as Schema[]);
  // Down into `admin` and its `pagination`, so each act shows the one key it wrote there.
  const keysChanged = (a: object, b: object, at = ""): string[] => {
    const all = new Set([...Object.keys(a), ...Object.keys(b)]) as Set<
      keyof typeof a
    >;
    return [...all].flatMap((k) => {
      const path = `${at}${String(k)}`;
      if (JSON.stringify(a[k]) === JSON.stringify(b[k])) return [];
      return path === "admin" || path === "admin.pagination"
        ? keysChanged(a[k] ?? {}, b[k] ?? {}, `${path}.`)
        : [path];
    });
  };
  for (const [what, key, run] of ACTS) {
    const before = own(draft);
    await run(true);
    await tick();
    expect(keysChanged(before, own(draft)), what).toEqual([key]);
  }
  expect(own(draft)).toEqual(withoutFields(settings.schema as Schema));
  for (const [what, key, run] of [...ACTS].reverse()) {
    const before = own(draft);
    await run(false);
    await tick();
    expect(keysChanged(before, own(draft)), `${what} back`).toEqual([key]);
  }
  expect(own(draft)).toEqual({ slug: "posts", kind: "collection" });
});

test("autosave seconds are stored as milliseconds", async () => {
  const draft = open(posts({ versions: { drafts: true, maxVersions: 100 } }));
  await fireEvent.click(box(/^Save drafts automatically every/));
  await type(/^Save drafts automatically every/, "2");
  expect(draft.schema.versions).toEqual({
    drafts: { autosave: { interval: 2000 } },
    maxVersions: 100,
  });
  await type(/^Save drafts automatically every/, "0.5");
  expect(draft.schema.versions).toEqual({
    drafts: { autosave: { interval: 500 } },
    maxVersions: 100,
  });
  // Past 600 seconds the server refuses it, and says so where it's typed.
  await type(/^Save drafts automatically every/, "601");
  expect(
    text(/^Save drafts automatically every/).getAttribute("aria-invalid"),
  ).toBe("true");
  // In seconds, as it's typed here.
  expect(
    screen.getAllByText("Set autosave between 0.1 and 600 seconds").length,
  ).toBeGreaterThan(0);
  // Something that isn't a number writes nothing, and its own line says why.
  await type(/^Save drafts automatically every/, "two");
  expect(draft.schema.versions).toEqual({
    drafts: { autosave: { interval: 601000 } },
    maxVersions: 100,
  });
  expect(screen.getByText("expected a number")).toBeTruthy();
  // Cleared, it writes nothing and stays cleared.
  await type(/^Save drafts automatically every/, "");
  expect(draft.schema.versions).toEqual({
    drafts: { autosave: { interval: 601000 } },
    maxVersions: 100,
  });
  expect(
    (text(/^Save drafts automatically every/) as HTMLInputElement).value,
  ).toBe("");
});

test("both editing options off removes versions", async () => {
  const draft = open(
    posts({
      versions: { drafts: { autosave: { interval: 2000 } }, maxVersions: 20 },
    }),
  );
  // Drafts keep versions, so history can't be turned off under them.
  expect((box(/^Keep the last/) as HTMLInputElement).disabled).toBe(true);
  await fireEvent.click(box("Drafts: save work before it's published"));
  expect(draft.schema.versions).toEqual({ drafts: false, maxVersions: 20 });
  expect(
    screen.queryByRole("checkbox", { name: /^Save drafts automatically/ }),
  ).toBeNull();
  await fireEvent.click(box(/^Keep the last/));
  expect(draft.schema.versions).toBeUndefined();
  expect((text(/^Keep the last/) as HTMLInputElement).disabled).toBe(true);
  // And on again, at the defaults.
  await fireEvent.click(box(/^Keep the last/));
  expect(draft.schema.versions).toEqual({ drafts: false, maxVersions: 100 });
});

test("the default page size must be among the offered sizes", async () => {
  const draft = open(
    posts({
      admin: { pagination: { defaultLimit: 25, limits: [10, 25, 50] } },
    }),
  );
  const show = () =>
    screen.getByRole("combobox", { name: "Show" }) as HTMLSelectElement;
  expect([...show().options].map((o) => o.value)).toEqual(["10", "25", "50"]);
  expect(show().value).toBe("25");
  await type("per page, offer", "10, 20");
  expect(draft.schema.admin?.pagination).toEqual({
    defaultLimit: 25,
    limits: [10, 20],
  });
  // The stored default stays on offer, marked, until another is picked.
  expect(show().getAttribute("aria-invalid")).toBe("true");
  expect(
    screen.getAllByText(
      "Use page sizes from 1 to 100, and pick the default from among them",
    ).length,
  ).toBeGreaterThan(0);
  await choose("Show", "20");
  expect(draft.schema.admin?.pagination).toEqual({
    defaultLimit: 20,
    limits: [10, 20],
  });
  expect([...show().options].map((o) => o.value)).toEqual(["10", "20"]);
  expect(show().getAttribute("aria-invalid")).toBeNull();
  // A size that isn't a whole number writes nothing, and says so.
  await type("per page, offer", "10, x");
  expect(text("per page, offer").getAttribute("aria-invalid")).toBe("true");
  expect(screen.getByText("expected a whole number")).toBeTruthy();
  expect(draft.schema.admin?.pagination).toEqual({
    defaultLimit: 20,
    limits: [10, 20],
  });
});

test("When linked keeps a deeper selection and edits only top-level keys", async () => {
  const draft = open(
    posts({ defaultPopulate: { title: true, owner: { name: true } } }),
  );
  const g = inGroup("Other content that links here gets:");
  expect(
    (g.getByRole("checkbox", { name: "Title" }) as HTMLInputElement).checked,
  ).toBe(true);
  expect(g.queryByRole("checkbox", { name: "Owner" })).toBeNull();
  expect(screen.getByText("plus a custom selection inside Owner")).toBeTruthy();
  await fireEvent.click(g.getByRole("checkbox", { name: "Slug" }));
  expect(draft.schema.defaultPopulate).toEqual({
    title: true,
    owner: { name: true },
    slug: true,
  });
  await fireEvent.click(g.getByRole("checkbox", { name: "Title" }));
  await fireEvent.click(g.getByRole("checkbox", { name: "Slug" }));
  expect(draft.schema.defaultPopulate).toEqual({ owner: { name: true } });
});

test("When linked with nothing ticked removes defaultPopulate", async () => {
  const draft = open(posts({ defaultPopulate: { title: true } }));
  await fireEvent.click(
    inGroup("Other content that links here gets:").getByRole("checkbox", {
      name: "Title",
    }),
  );
  expect("defaultPopulate" in draft.schema).toBe(false);
});

const users: Schema = {
  slug: "users",
  kind: "collection",
  admin: { useAsTitle: "name" },
  fields: [
    { name: "name", type: "text", required: true },
    { name: "bio", type: "textarea" },
  ],
};

test("users shows only Names read-only, List screen and Fields", () => {
  const draft = open(users);
  expect(
    screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent),
  ).toEqual(["Names", "List screen"]);
  expect((text("Plural") as HTMLInputElement).readOnly).toBe(true);
  expect((text("Singular") as HTMLInputElement).readOnly).toBe(true);
  // With no labels stored, the names the admin goes by.
  expect((text("Plural") as HTMLInputElement).value).toBe("Users");
  expect(screen.getByText("Built in")).toBeTruthy();
  expect(draft.dirty).toBe(false);
});

test("a global has no permalink, link or folder settings, nor a list's columns", () => {
  open({
    slug: "site",
    kind: "global",
    labels: { singular: "Site", plural: "Site" },
    fields: [{ name: "name", type: "text" }],
  });
  expect(
    screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent),
  ).toEqual([
    "Names",
    "Editing",
    "List screen",
    "Access",
    "Preview",
    "Danger zone",
  ]);
  expect(screen.queryByRole("group", { name: "Columns" })).toBeNull();
  expect(screen.queryByRole("combobox", { name: "Title field" })).toBeNull();
  expect(screen.getByRole("textbox", { name: "Sidebar heading" })).toBeTruthy();
});

test("a shared block shows where it's used", () => {
  const cta: Schema = {
    slug: "cta",
    kind: "block",
    labels: { singular: "Call to action", plural: "Calls to action" },
    fields: [],
  };
  const pages: Schema = {
    slug: "pages",
    labels: { singular: "Page", plural: "Pages" },
    fields: [
      {
        name: "layout",
        type: "blocks",
        label: "Layout",
        blocks: [{ blockRef: "cta" }],
      },
      // Twice in one field's block types: listed once.
      {
        type: "row",
        fields: [
          {
            name: "aside",
            type: "blocks",
            blocks: [{ blockRef: "cta" }, { blockRef: "cta" }],
          },
        ],
      },
      // Block types sharing a field's name give one path, so one link.
      {
        name: "sections",
        type: "blocks",
        blocks: [
          {
            slug: "hero",
            fields: [
              {
                name: "extra",
                type: "blocks",
                label: "Extra",
                blocks: [{ blockRef: "cta" }],
              },
            ],
          },
          {
            slug: "band",
            fields: [
              {
                name: "extra",
                type: "blocks",
                label: "Extra",
                blocks: [{ blockRef: "cta" }],
              },
            ],
          },
        ],
      },
    ],
  };
  const postsUsing: Schema = {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    fields: [
      {
        name: "content",
        type: "richText",
        label: "Content",
        blocks: [{ blockRef: "cta" }],
      },
    ],
  };
  open(cta, [pages, postsUsing, { slug: "notes", fields: [] }]);
  expect(
    screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent),
  ).toEqual(["Names", "Danger zone"]);
  const links = within(
    screen.getByRole("group", { name: "Names" }),
  ).getAllByRole("link");
  expect(links.map((a) => a.textContent)).toEqual([
    "Pages › Layout",
    "Pages › Aside",
    "Pages › Extra",
    "Posts › Content",
  ]);
  expect(links[0].getAttribute("href")).toBe(
    "/admin/content-types/edit/pages/?tab=fields",
  );
  expect(screen.getByText("Used in:")).toBeTruthy();
  // In use, it can't be deleted: the Danger zone says where to take it out instead.
  const danger = screen.getByRole("group", { name: "Danger zone" });
  expect(danger.querySelector("p")?.textContent?.trim()).toBe(
    "Used in Pages › Layout, Pages › Aside, Pages › Extra, Posts › Content. Remove it there first.",
  );
  expect(within(danger).queryByRole("button")).toBeNull();
});

test("an unused shared block offers its delete; users, folders and a new type don't", () => {
  open({
    slug: "cta",
    kind: "block",
    labels: { singular: "Call to action", plural: "Calls to action" },
    fields: [],
  });
  expect(
    within(screen.getByRole("group", { name: "Danger zone" })).getByRole(
      "button",
      { name: "Delete this block" },
    ),
  ).toBeTruthy();
  cleanup();
  open(users);
  expect(screen.queryByRole("group", { name: "Danger zone" })).toBeNull();
  cleanup();
  open({
    slug: "folders",
    labels: { singular: "Folder", plural: "Folders" },
    fields: [],
  });
  expect(screen.queryByRole("group", { name: "Danger zone" })).toBeNull();
  cleanup();
  render(SettingsTab, {
    onentry: vi.fn(),
    draft: createDraft(null, posts()),
    world: [],
  });
  expect(screen.queryByRole("group", { name: "Danger zone" })).toBeNull();
});

test("access and preview URLs ride along untouched", async () => {
  const access = { read: true, update: { role: "admin" } };
  const admin = { preview: { url: "/preview/{slug}" }, group: "Content" };
  const draft = open(posts({ access, admin }));
  const rules = screen.getByText(
    (_, el) =>
      el?.tagName === "P" &&
      el.textContent ===
        "Custom rules: read, update, set in the schema file · Admins can do everything",
  );
  expect([...rules.querySelectorAll("code")].map((c) => c.textContent)).toEqual(
    ["read", "update"],
  );
  const preview = screen.getByText(
    (_, el) =>
      el?.tagName === "P" && el.textContent === "preview.url /preview/{slug}",
  );
  expect(preview.querySelector("code")?.textContent).toBe("preview.url");
  await type("Sidebar heading", "Blog");
  expect(draft.compact().access).toEqual(access);
  expect(draft.compact().admin).toEqual({
    preview: { url: "/preview/{slug}" },
    group: "Blog",
  });
});

test("no preview stored says when it comes", () => {
  open(posts());
  expect(
    screen.getByText("Not set (the preview pane comes in v0.9.0)"),
  ).toBeTruthy();
});

test("names are written both or neither, and a half is flagged", async () => {
  const draft = open(posts());
  expect(screen.getByText("Slug: posts (fixed)")).toBeTruthy();
  await type("Singular", "Article");
  expect(draft.schema.labels).toEqual({ singular: "Article", plural: "" });
  expect(text("Plural").getAttribute("aria-invalid")).toBe("true");
  expect(screen.getByText("Fill in both labels, or neither")).toBeTruthy();
  await type("Singular", "");
  expect("labels" in draft.schema).toBe(false);
});

test("columns reorder with Move up and Move down, and keep focus", async () => {
  const draft = open(
    posts({ admin: { defaultColumns: ["title", "headline", "status"] } }),
  );
  const g = inGroup("Columns");
  const down = g.getByRole("button", { name: "Move Title down" });
  down.focus();
  await fireEvent.click(down);
  expect(draft.schema.admin?.defaultColumns).toEqual([
    "headline",
    "title",
    "status",
  ]);
  expect(document.activeElement).toBe(
    g.getByRole("button", { name: "Move Title down" }),
  );
  await fireEvent.click(g.getByRole("button", { name: "Move Title up" }));
  expect(draft.schema.admin?.defaultColumns).toEqual([
    "title",
    "headline",
    "status",
  ]);
  // Only ticked columns move.
  expect(g.queryByRole("button", { name: "Move Summary up" })).toBeNull();
});

test("a column or search field stored twice is listed once, and flagged", () => {
  open(posts({ admin: { defaultColumns: ["title", "title"] } }));
  expect(
    inGroup("Columns").getAllByRole("checkbox", { name: "Title" }),
  ).toHaveLength(1);
  expect(
    screen.getByText("List each column once, and only top-level fields"),
  ).toBeTruthy();
});

test("the title field offers only what can be a title, and keeps a stored one", () => {
  open(posts({ admin: { useAsTitle: "tags" } }));
  const options = [
    ...(
      screen.getByRole("combobox", { name: "Title field" }) as HTMLSelectElement
    ).options,
  ].map((o) => o.value);
  expect(options).toContain("headline");
  expect(options).toContain("byline");
  expect(options).not.toContain("data");
  expect(options).not.toContain("sizes");
  // A list of values can't be the title: kept on offer while stored, and flagged.
  expect(options).toContain("tags");
  expect(
    screen.getByText(
      "Pick a top-level field holding one short value as the title",
    ),
  ).toBeTruthy();
});

test("search offers stored text kinds only", () => {
  open(posts());
  const names = inGroup("Search looks in")
    .getAllByRole("checkbox")
    .map((c) => (c as HTMLInputElement).value);
  expect(names).toEqual([
    "title",
    "headline",
    "summary",
    "contact",
    "website",
    "snippet",
    "slug",
  ]);
});

test("the permalink is checked as it's typed", async () => {
  const draft = open(posts());
  await type("Permalink", "blog/{slug}");
  expect(text("Permalink").getAttribute("aria-invalid")).toBe("true");
  expect(
    screen.getByText(
      "Start the URL with /, #, http:// or https://, and fill it only from top-level text or slug fields",
    ),
  ).toBeTruthy();
  await type("Permalink", "/blog/{slug}");
  expect(text("Permalink").getAttribute("aria-invalid")).toBeNull();
  const insert = [
    ...(screen.getByRole("combobox", { name: "insert:" }) as HTMLSelectElement)
      .options,
  ].map((o) => o.value);
  expect(insert).toEqual(["", "title", "headline", "slug"]);
  expect(draft.schema.url).toBe("/blog/{slug}");
});

test("a sidebar heading with a control character is flagged", async () => {
  open(posts());
  await type("Sidebar heading", "Bad\u0007");
  expect(text("Sidebar heading").getAttribute("aria-invalid")).toBe("true");
});

test("two fields of one name are offered once", () => {
  const twice: Field[] = [
    { name: "title", type: "text", label: "Title" },
    { name: "title", type: "text", label: "Title" },
  ];
  open(posts({ fields: twice }));
  expect(screen.getAllByRole("option", { name: "Title" })).toHaveLength(2);
  expect(
    inGroup("Columns").getAllByRole("checkbox", { name: "Title" }),
  ).toHaveLength(1);
});

test("an emptied Keep the last N writes nothing and keeps what's typed", async () => {
  const draft = open(posts({ versions: { drafts: false, maxVersions: 20 } }));
  const keep = () =>
    text(/^Keep the last\b.*versions of each post/) as HTMLInputElement;
  await fireEvent.input(keep(), { target: { value: "" } });
  expect(keep().value).toBe("");
  expect(draft.schema.versions).toEqual({ drafts: false, maxVersions: 20 });
  await fireEvent.input(keep(), { target: { value: "5" } });
  expect(draft.schema.versions).toEqual({ drafts: false, maxVersions: 5 });
});

test("Keep the last N, held on by drafts, is described by Drafts", () => {
  open(posts({ versions: { drafts: true, maxVersions: 100 } }));
  const keep = box(/^Keep the last/);
  expect(keep.getAttribute("aria-describedby")).toBe(
    box("Drafts: save work before it's published").id,
  );
});

test("a selection naming no field, or mixing true and false, is flagged under When linked", async () => {
  const draft = open(posts({ defaultPopulate: { title: true } }));
  draft.set(
    draft.schema.defaultPopulate as Record<string, unknown>,
    "nope",
    true,
  );
  await tick();
  expect(
    screen.getByText(
      "Populate only fields this content type has, all ticked or all left out",
    ),
  ).toBeTruthy();
});

test("a selection that leaves fields out is shown, not edited", () => {
  const draft = open(posts({ defaultPopulate: { summary: false } }));
  const g = inGroup("Other content that links here gets:");
  const title = g.getByRole("checkbox", { name: "Title" }) as HTMLInputElement;
  const summary = g.getByRole("checkbox", {
    name: "Summary",
  }) as HTMLInputElement;
  expect([title.checked, summary.checked]).toEqual([true, false]);
  expect(title.disabled && summary.disabled).toBe(true);
  expect(draft.dirty).toBe(false);
});

test("a preview with no URL still counts as set", () => {
  open(
    posts({
      admin: {
        livePreview: {
          breakpoints: [
            { name: "phone", label: "Phone", width: 375, height: 667 },
          ],
        },
      },
    }),
  );
  expect(
    screen.queryByText("Not set (the preview pane comes in v0.9.0)"),
  ).toBeNull();
  expect(screen.getByText("livePreview.breakpoints")).toBeTruthy();
});

test("users' singular falls back to its own name, never the plural", () => {
  open({ ...users, labels: { plural: "People" } } as Schema);
  expect((text("Plural") as HTMLInputElement).value).toBe("People");
  expect((text("Singular") as HTMLInputElement).value).not.toBe("People");
});

test("a check's path focuses its control, or the nearest one above it", async () => {
  const done = vi.fn();
  const entries = [posts()].map(entryOf);
  const draft = createDraft(entries[0]);
  const view = render(SettingsTab, {
    onentry: vi.fn(),
    draft,
    world: entries,
    focusOn: "url",
    onfocused: done,
  });
  await vi.waitFor(() =>
    expect(document.activeElement).toBe(text("Permalink")),
  );
  expect(done).toHaveBeenCalled();
  await view.rerender({ focusOn: "admin.defaultColumns.1" });
  await vi.waitFor(() =>
    expect(document.activeElement).toBe(
      screen.getByRole("group", { name: "Columns" }),
    ),
  );
  await view.rerender({ focusOn: "versions.drafts" });
  await vi.waitFor(() =>
    expect(document.activeElement).toBe(
      box("Drafts: save work before it's published"),
    ),
  );
});

test("a refused selection stays editable, and a tick writes a clean one", async () => {
  const draft = open(
    posts({ defaultPopulate: { title: true, summary: false } }),
  );
  const why =
    "Populate only fields this content type has, all ticked or all left out";
  expect(screen.getByText(why)).toBeTruthy();
  const g = inGroup("Other content that links here gets:");
  const slug = g.getByRole("checkbox", { name: "Slug" }) as HTMLInputElement;
  expect(slug.disabled).toBe(false);
  await fireEvent.click(slug);
  expect(draft.schema.defaultPopulate).toEqual({ title: true, slug: true });
  expect(screen.queryByText(why)).toBeNull();
});

test("a path with no control of its own focuses its section", async () => {
  const entries = [
    posts({ admin: { livePreview: { url: "/live/{slug}" } } }),
  ].map(entryOf);
  render(SettingsTab, {
    onentry: vi.fn(),
    draft: createDraft(entries[0]),
    world: entries,
    focusOn: "admin.livePreview.url",
  });
  await vi.waitFor(() =>
    expect(document.activeElement?.id).toBe("setting-section-preview"),
  );
});

test("an emptied Keep the last N or autosave gets its stored value back on blur", async () => {
  open(
    posts({
      versions: { drafts: { autosave: { interval: 3000 } }, maxVersions: 20 },
    }),
  );
  const keep = text(
    /^Keep the last\b.*versions of each post/,
  ) as HTMLInputElement;
  await fireEvent.input(keep, { target: { value: "" } });
  await fireEvent.blur(keep);
  expect(keep.value).toBe("20");
  const seconds = text(/^Save drafts automatically every/) as HTMLInputElement;
  await fireEvent.input(seconds, { target: { value: "" } });
  await fireEvent.blur(seconds);
  expect(seconds.value).toBe("3");
});

test("a type not saved yet has its slug editable, checked as typed", async () => {
  const entries = [entryOf(posts())];
  const draft = createDraft(null, {
    slug: "products",
    kind: "collection",
    labels: { singular: "Product", plural: "Products" },
    fields: [],
  });
  render(SettingsTab, { onentry: vi.fn(), draft, world: entries });
  expect(screen.queryByText(/\(fixed\)$/)).toBeNull();
  await type("Slug", "posts");
  expect(draft.schema.slug).toBe("posts");
  expect(
    screen.getByText("There's already a content type called posts."),
  ).toBeTruthy();
  expect(text("Slug").getAttribute("aria-invalid")).toBe("true");
  await type("Slug", "goods");
  expect(draft.schema.slug).toBe("goods");
  expect(screen.queryByText(/already a content type/)).toBeNull();
});

test("the Danger zone deletes the stored type, whatever the draft's unsaved names", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.stubGlobal("fetch", vi.fn(() => new Promise(() => {})));
  // The Danger zone imports its dialog on the first click. Loaded here, that import is
  // already settled, so a slow runner compiling it can't outlast findByRole's wait.
  await import("../DeleteDialog.svelte");
  try {
    const draft = open(
      posts({ labels: { singular: "Post", plural: "Posts" } }),
    );
    draft.set(draft.schema, "labels", { singular: "Story", plural: "Stories" });
    await fireEvent.click(
      await screen.findByRole("button", { name: "Delete Posts…" }),
    );
    expect(
      await screen.findByRole("heading", { name: "Delete Posts?" }),
    ).toBeTruthy();
  } finally {
    vi.unstubAllGlobals();
  }
});

test("locking is on by default and the checkbox turns it off", async () => {
  const draft = open(posts());
  expect(
    (box("Warn when someone else is editing") as HTMLInputElement).checked,
  ).toBe(true);
  await fireEvent.click(box("Warn when someone else is editing"));
  expect(own(draft).lockDocuments).toBe(false);
  expect(screen.queryByRole("textbox", { name: /^Lock lasts/ })).toBeNull();
  await fireEvent.click(box("Warn when someone else is editing"));
  expect("lockDocuments" in own(draft)).toBe(false);
  expect(draft.dirty).toBe(false);
});

test("a lock length in minutes writes seconds", async () => {
  const draft = open(posts());
  expect((text(/^Lock lasts/) as HTMLInputElement).value).toBe("5");
  await type(/^Lock lasts/, "10");
  expect(own(draft).lockDocuments).toEqual({ duration: 600 });
  await type(/^Lock lasts/, "5");
  expect("lockDocuments" in own(draft)).toBe(false);
  await type(/^Lock lasts/, "1441");
  expect(own(draft).lockDocuments).toBeUndefined();
  expect(
    screen.getAllByText("Set the lock between 1 and 1440 minutes").length,
  ).toBeGreaterThan(0);
});

test("a stored lock length shows in minutes", () => {
  open(posts({ lockDocuments: { duration: 7200 } }));
  expect((text(/^Lock lasts/) as HTMLInputElement).value).toBe("120");
});

test("no lock settings on users, folders or blocks", () => {
  for (const s of [
    { slug: "users", kind: "collection", fields: [] },
    { slug: "folders", kind: "collection", fields: [] },
    { slug: "cta", kind: "block", fields: [] },
  ] as Schema[]) {
    open(s);
    expect(
      screen.queryByRole("checkbox", {
        name: "Warn when someone else is editing",
      }),
      s.slug,
    ).toBeNull();
    cleanup();
  }
});

test("a stored length that isn't whole minutes shows rounded, with no error, and stays unless edited", async () => {
  const draft = open(posts({ lockDocuments: { duration: 90 } }));
  expect((text(/^Lock lasts/) as HTMLInputElement).value).toBe("2");
  expect(
    screen.queryByText("Set the lock between 1 and 1440 minutes"),
  ).toBeNull();
  expect(own(draft).lockDocuments).toEqual({ duration: 90 });
  expect(draft.dirty).toBe(false);
});

test("turning locking off and on again brings back the custom length", async () => {
  const draft = open(posts({ lockDocuments: { duration: 600 } }));
  await fireEvent.click(box("Warn when someone else is editing"));
  expect(own(draft).lockDocuments).toBe(false);
  await fireEvent.click(box("Warn when someone else is editing"));
  expect(own(draft).lockDocuments).toEqual({ duration: 600 });
});

test("a global, a stored true and a stored 300 s mount clean", async () => {
  for (const s of [
    { slug: "site", kind: "global", fields: [] },
    posts({ lockDocuments: true }),
    posts({ lockDocuments: { duration: 300 } }),
  ] as Schema[]) {
    const draft = open(s);
    await tick();
    expect(draft.dirty, s.slug).toBe(false);
    expect(
      (box("Warn when someone else is editing") as HTMLInputElement).checked,
    ).toBe(true);
    cleanup();
  }
});
