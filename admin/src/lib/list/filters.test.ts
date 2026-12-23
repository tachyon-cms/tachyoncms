import { SvelteMap } from "svelte/reactivity";
import { expect, test } from "vitest";
import { encodeQuery, type Where } from "#lib/api/where.ts";
import type { LinkCache } from "#lib/form/values.ts";
import type { Schema } from "#lib/session.svelte.ts";
import { applied, describe as describeRow, draftOf, editorField, hasImagesOnly, IMAGES_ONLY, imagesOnlyBlocked, isFileSize, MAX_FILTERS, setImagesOnly, filterableFields, forServer, fromEditor, fromWhere, operatorsFor, problem, afterRefusal, toEditor, toWhere, type Row } from "./filters.ts";

const T1 = "0193a5b2-7c1d-7000-8000-000000000001";
const T2 = "0193a5b2-7c1d-7000-8000-000000000002";

const posts: Schema = {
  slug: "posts",
  fields: [
    { name: "title", type: "text" },
    { name: "views", type: "number" },
    { name: "tags", type: "text", hasMany: true },
    { name: "featured", type: "boolean" },
    { name: "day", type: "date", dateOnly: true },
    { name: "launch", type: "date" },
    { name: "kind", type: "select", options: ["news", { value: "howto", label: "How-to" }] },
    { name: "flavours", type: "select", multiple: true, options: ["a", "b"] },
    { name: "size", type: "radio", options: ["s", "m"] },
    { name: "topic", type: "relationship", relationTo: "topics" },
    { name: "topics", type: "relationship", relationTo: "topics", hasMany: true },
    { name: "link", type: "relationship", relationTo: ["topics", "pages"] },
    { name: "cover", type: "upload", relationTo: "media" },
    { name: "where", type: "point" },
    { name: "body", type: "richText" },
    { name: "data", type: "json" },
    { name: "seo", type: "group", fields: [{ name: "title", type: "text" }] },
    { name: "rows", type: "array", fields: [{ name: "x", type: "text" }] },
    { type: "row", fields: [{ name: "email", type: "email" }] },
    { type: "tabs", tabs: [{ label: "More", fields: [{ name: "note", type: "textarea" }] }] },
    { name: "secret", type: "text" },
    { name: "quiet", type: "text", admin: { hidden: true } },
    { name: "wordCount", type: "number", computed: true },
  ],
};
const readable = (name: string) => name !== "secret";
const fields = filterableFields(posts, readable);
const f = (name: string) => fields.find((x) => x.name === name)!;

test("filterable: top-level readable fields of a filterable kind, and Created and Updated", () => {
  expect(fields.map((x) => x.name)).toEqual([
    "title",
    "views",
    "tags",
    "featured",
    "day",
    "launch",
    "kind",
    "flavours",
    "size",
    "topic",
    "topics",
    "link",
    "cover",
    "email",
    "note",
    "createdAt",
    "updatedAt",
  ]);
  // The built-ins read as their column names.
  expect(f("updatedAt")).toMatchObject({ type: "date", label: "Updated" });
});

test("operators per kind, only those the server takes", () => {
  expect(operatorsFor(f("title"))).toEqual(["equals", "not_equals", "like", "set", "unset"]);
  expect(operatorsFor(f("note"))).toEqual(["equals", "not_equals", "like", "set", "unset"]);
  expect(operatorsFor(f("views"))).toEqual(["equals", "not_equals", "lt", "gt", "set", "unset"]);
  expect(operatorsFor(f("launch"))).toEqual(["lt", "gt", "set", "unset"]);
  expect(operatorsFor(f("day"))).toEqual(["equals", "lt", "gt", "set", "unset"]);
  // Created and Updated are always there, so they can't be unset.
  expect(operatorsFor(f("updatedAt"))).toEqual(["lt", "gt"]);
  expect(operatorsFor(f("featured"))).toEqual(["equals", "set", "unset"]);
  expect(operatorsFor(f("kind"))).toEqual(["equals", "not_equals", "in", "set", "unset"]);
  expect(operatorsFor(f("size"))).toEqual(["equals", "not_equals", "in", "set", "unset"]);
  expect(operatorsFor(f("topic"))).toEqual(["equals", "not_equals", "in", "set", "unset"]);
  expect(operatorsFor(f("link"))).toEqual(["equals", "not_equals", "in", "set", "unset"]);
  expect(operatorsFor(f("cover"))).toEqual(["equals", "not_equals", "in", "set", "unset"]);
  // A list of values matches by one it holds.
  for (const n of ["tags", "flavours", "topics"]) expect(operatorsFor(f(n)), n).toEqual(["contains", "set", "unset"]);
});

test("rows AND together, in the server's shape", () => {
  const rows: Row[] = [
    { field: "topic", op: "equals", value: T1 },
    { field: "updatedAt", op: "gt", value: "2026-11-01T00:00:00.000Z" },
    { field: "featured", op: "equals", value: false },
  ];
  expect(toWhere(rows)).toEqual({
    and: [{ topic: { equals: T1 } }, { updatedAt: { gt: "2026-11-01T00:00:00.000Z" } }, { featured: { equals: false } }],
  });
  expect(toWhere([])).toBeUndefined();
  expect(encodeQuery({ where: toWhere(rows) })).toBe(
    `where[and][0][topic][equals]=${T1}&where[and][1][updatedAt][gt]=2026-11-01T00%3A00%3A00.000Z&where[and][2][featured][equals]=false`,
  );
});

test("is set and is not set send exists true and false", () => {
  expect(toWhere([{ field: "title", op: "set" }])).toEqual({ and: [{ title: { exists: true } }] });
  expect(toWhere([{ field: "title", op: "unset" }])).toEqual({ and: [{ title: { exists: false } }] });
  expect(fromWhere({ and: [{ title: { exists: false } }, { views: { exists: true } }] }, fields).rows).toEqual([
    { field: "title", op: "unset" },
    { field: "views", op: "set" },
  ]);
});

test("a relationship's is one of sends every pick, comma-separated", () => {
  const rows: Row[] = [{ field: "topic", op: "in", value: [T1, T2] }];
  expect(encodeQuery({ where: toWhere(rows) })).toBe(`where[and][0][topic][in]=${T1},${T2}`);
  expect(problem(rows[0], f("topic"))).toBeNull();
  // A polymorphic link filters by the id alone; the editor works in links.
  const poly: Row = { field: "link", op: "in", value: [T1, T2] };
  expect(problem(poly, f("link"))).toBeNull();
  const links: LinkCache = new SvelteMap([[`pages:${T2}`, { title: "About" }]]);
  expect(toEditor(f("link"), "in", poly.value, links)).toEqual([
    { relationTo: "topics", value: T1 },
    { relationTo: "pages", value: T2 },
  ]);
  expect(fromEditor(f("link"), "in", [{ relationTo: "pages", value: T2 }])).toEqual([T2]);
  expect(editorField(f("topic"), "in")).toMatchObject({ type: "relationship", hasMany: true, required: false });
});

test("each kind's value editor and value", () => {
  // Labelled "Value" and never required, hidden, read-only or virtual.
  for (const x of fields) {
    for (const op of operatorsFor(x)) {
      const e = editorField(x, op);
      expect(e, `${x.name} ${op}`).toMatchObject({ label: "Value", required: false });
      expect(e.virtual).toBeUndefined();
    }
  }
  expect(editorField(f("tags"), "contains")).toMatchObject({ type: "text", hasMany: false });
  expect(editorField(f("flavours"), "contains")).toMatchObject({ type: "select", multiple: false });
  expect(editorField(f("topics"), "contains")).toMatchObject({ type: "relationship", hasMany: false });
  expect(editorField(f("kind"), "in")).toMatchObject({ type: "select", multiple: true });
  // A yes-or-no is chosen from a list, not a lone checkbox.
  expect(editorField(f("featured"), "equals")).toMatchObject({ type: "select" });
  expect(toEditor(f("featured"), "equals", false, new SvelteMap())).toBe("false");
  expect(fromEditor(f("featured"), "equals", "true")).toBe(true);
  expect(fromEditor(f("title"), "equals", null)).toBeUndefined();

  const ok: [string, Row["op"], unknown][] = [
    ["title", "like", "hel"],
    ["views", "lt", 3],
    ["day", "equals", "2026-11-01"],
    ["launch", "gt", "2026-11-01T09:00:00.000Z"],
    ["kind", "in", ["news", "howto"]],
    ["size", "equals", "m"],
    ["featured", "equals", true],
    ["tags", "contains", "x"],
    ["flavours", "contains", "a"],
    ["topics", "contains", T1],
    ["cover", "equals", T2],
  ];
  for (const [name, op, value] of ok) expect(problem({ field: name, op, value }, f(name)), name).toBeNull();
  const bad: [string, Row["op"], unknown][] = [
    ["title", "equals", undefined],
    ["title", "equals", "   "],
    ["views", "lt", "3"],
    ["day", "equals", "1 Nov"],
    ["launch", "gt", "soon"],
    ["kind", "equals", "nope"],
    ["kind", "in", []],
    ["featured", "equals", "true"],
    ["topic", "equals", "not-an-id"],
    ["topic", "in", [T1, "x"]],
    ["topics", "contains", 5],
  ];
  for (const [name, op, value] of bad) expect(problem({ field: name, op, value }, f(name)), `${name} ${String(value)}`).toBe("is needed.");
  // The server splits a list on commas.
  const comma = { ...f("kind"), options: ["a,b", "c"] };
  expect(problem({ field: "kind", op: "in", value: ["a,b"] }, comma)).toBe("can’t hold a comma.");
});

test("a stale or broken filter from the address is dropped, the rest kept", () => {
  const where = {
    and: [
      { topic: { equals: T1 } },
      { gone: { equals: "x" } },
      { secret: { equals: "x" } },
      { title: { gt: "a" } },
      { views: { equals: "many" } },
      { kind: { equals: "news" }, views: { equals: 1 } },
      { or: [{ title: { equals: "a" } }] },
      { views: { lt: 2 } },
    ],
  };
  expect(fromWhere(where, fields)).toEqual({
    rows: [
      { field: "topic", op: "equals", value: T1 },
      { field: "views", op: "lt", value: 2 },
    ],
    dropped: 6,
  });
  // One filter on its own, not under `and`, still reads.
  expect(fromWhere({ title: { like: "x" } }, fields)).toEqual({ rows: [{ field: "title", op: "like", value: "x" }], dropped: 0 });
  expect(fromWhere(undefined, fields)).toEqual({ rows: [], dropped: 0 });
});

test("chips say what each filter does", () => {
  const links: LinkCache = new SvelteMap([[`topics:${T1}`, { title: "News" }], [`topics:${T2}`, { title: "Sport" }]]);
  const say = (r: Row) => describeRow(r, f(r.field), links);
  expect(say({ field: "topic", op: "equals", value: T1 })).toBe("Topic is News");
  expect(say({ field: "topic", op: "in", value: [T1, T2] })).toBe("Topic is one of News, Sport");
  expect(say({ field: "title", op: "like", value: "hel" })).toBe("Title contains “hel”");
  expect(say({ field: "kind", op: "not_equals", value: "howto" })).toBe("Kind is not How-to");
  expect(say({ field: "featured", op: "equals", value: false })).toBe("Featured is No");
  expect(say({ field: "views", op: "gt", value: 1200 })).toBe("Views is more than 1,200");
  expect(say({ field: "day", op: "lt", value: "2026-11-01" })).toBe("Day is before Nov 1, 2026");
  expect(say({ field: "title", op: "unset" })).toBe("Title is not set");
  expect(say({ field: "tags", op: "contains", value: "x" })).toBe("Tags includes “x”");
  // A date and time in the browser's zone; midnight reads as the day alone.
  const midnight = new Date(2026, 10, 1).toISOString();
  expect(say({ field: "updatedAt", op: "gt", value: midnight })).toBe("Updated is after Nov 1, 2026");
  expect(say({ field: "launch", op: "lt", value: new Date(2026, 10, 1, 9, 30).toISOString() })).toBe("Launch is before Nov 1, 2026, 9:30 AM");
  // A link it couldn't read is named as such, never by its id.
  expect(say({ field: "cover", op: "equals", value: T2 })).toBe("Cover is (no access)");
});

test("after a day means from the next day, on a date and time as on a date alone", () => {
  const midnight = new Date(2026, 11, 5).toISOString();
  const next = new Date(2026, 11, 6).toISOString();
  const rows: Row[] = [
    { field: "launch", op: "gt", value: midnight },
    { field: "updatedAt", op: "gt", value: midnight },
    // Before the 5th is before its midnight already; a time of day is meant as typed.
    { field: "launch", op: "lt", value: midnight },
    { field: "launch", op: "gt", value: new Date(2026, 11, 5, 9, 30).toISOString() },
    // A day alone: the server leaves the 5th out of gt "2026-12-05" itself.
    { field: "day", op: "gt", value: "2026-12-05" },
  ];
  expect(forServer(rows, fields)).toEqual([
    { field: "launch", op: "gt", value: next },
    { field: "updatedAt", op: "gt", value: next },
    rows[2],
    rows[3],
    rows[4],
  ]);
});

test("no more than 20 filters are read from the address", () => {
  const where = { and: Array.from({ length: 25 }, (_, i) => ({ views: { gt: i } })) };
  const read = fromWhere(where, fields);
  expect(read.rows).toHaveLength(20);
  expect(read.dropped).toBe(5);
});

test("no more than 100 picks across every is one of, so the address stays short", () => {
  const ids = (n: number, from: number) => Array.from({ length: n }, (_, i) => `0193a5b2-7c1d-7000-8000-${String(from + i).padStart(12, "0")}`);
  const where: Where = { and: [{ topic: { in: ids(60, 0) } }, { cover: { in: ids(60, 100) } }, { cover: { in: ids(40, 200) } }] };
  expect(fromWhere(where, fields)).toEqual({ rows: [{ field: "topic", op: "in", value: ids(60, 0) }, { field: "cover", op: "in", value: ids(40, 200) }], dropped: 1 });
});

test("a refusal drops the filters on the field it names, and only those", () => {
  const rows: Row[] = [
    { field: "views", op: "gt", value: 3 },
    { field: "title", op: "like", value: "x" },
    { field: "views", op: "lt", value: 9 },
  ];
  const title: Row[] = [rows[1]];
  expect(afterRefusal("where[and][1][views][gt]: unknown field `views`", rows)).toEqual(title);
  expect(afterRefusal("where[views][gt]: unknown field `views`", rows)).toEqual(title);
  // Not the filters' doing: the search's or group, the status tab, the folder, or another part.
  expect(afterRefusal("where[and][0][or][1][title][like]: unknown field `title`", rows)).toBeNull();
  expect(afterRefusal("where[or][0][title][like]: unknown field `title`", rows)).toBeNull();
  expect(afterRefusal("where[and][3][_status][equals]: `posts` has no drafts", rows)).toBeNull();
  expect(afterRefusal("where[and][3][folder][equals]: unknown field `folder`", rows)).toBeNull();
  expect(afterRefusal("select[views]: unknown field", rows)).toBeNull();
  expect(afterRefusal("", rows)).toBeNull();
  // About the filter, but no field to tell by: all of them go.
  expect(afterRefusal("where: too many conditions (max 50)", rows)).toEqual([]);
});

test("after a day that starts later than midnight (a DST jump) still means the next day", () => {
  const zone = process.env.TZ;
  // Havana skips 00:00-01:00 on 2026-03-08, so that day starts at 01:00.
  process.env.TZ = "America/Havana";
  try {
    const first = new Date(2026, 2, 8);
    expect(first.getHours()).toBe(1);
    expect(forServer([{ field: "launch", op: "gt", value: first.toISOString() }], fields)).toEqual([
      { field: "launch", op: "gt", value: new Date(2026, 2, 9).toISOString() },
    ]);
  } finally {
    process.env.TZ = zone;
  }
});

test("is one of takes any number of picks itself; the cap is across rows", () => {
  const ids = Array.from({ length: 101 }, (_, i) => `0193a5b2-7c1d-7000-8000-${String(i).padStart(12, "0")}`);
  expect(problem({ field: "topic", op: "in", value: ids }, f("topic"))).toBeNull();
});

const media: Schema = { slug: "media", upload: { mimeTypes: [] }, fields: [{ name: "alt", type: "text" }] };
const files = filterableFields(media, () => true);
const m = (name: string) => files.find((x) => x.name === name)!;

test("an upload collection filters by file type and size, which the server stores", () => {
  expect(files.map((x) => x.name)).toEqual(["alt", "mimeType", "filesize", "createdAt", "updatedAt"]);
  expect(fields.some((x) => x.name === "mimeType" || x.name === "filesize")).toBe(false);
  expect(operatorsFor(m("mimeType"))).toEqual(["like", "equals", "not_equals"]);
  expect(operatorsFor(m("filesize"))).toEqual(["lt", "gt"]);
});

test("a file size is typed in MB, kept as typed, and applied in whole bytes", () => {
  const size = m("filesize");
  const links = new SvelteMap() as LinkCache;
  expect(isFileSize(size)).toBe(true);
  expect(isFileSize(f("views"))).toBe(false);
  expect(size.integer).toBeUndefined();
  // The box holds what's typed; only applying rounds it to bytes.
  expect(fromEditor(size, "lt", 1.2345678)).toBe(1.2345678);
  expect(toEditor(size, "lt", 1.2345678, links)).toBe(1.2345678);
  expect(applied({ field: "filesize", op: "lt", value: 1.1 }, size)).toEqual({ field: "filesize", op: "lt", value: 1_100_000 });
  expect(applied({ field: "filesize", op: "lt", value: 0.0000015 }, size).value).toBe(2);
  expect(draftOf({ field: "filesize", op: "lt", value: 2_500_000 }, size)).toEqual({ field: "filesize", op: "lt", value: 2.5 });
  // Every whole byte count comes back as itself.
  for (const b of [1, 999, 1_234_567, 987_654_321_123]) expect(applied(draftOf({ field: "filesize", op: "gt", value: b }, size), size).value).toBe(b);
  // The chip says the MB typed, to the byte, never in bytes.
  expect(describeRow({ field: "filesize", op: "lt", value: 2_500_000 }, size, links)).toBe("Size is less than 2.5 MB");
  expect(describeRow({ field: "filesize", op: "lt", value: 1_234_568 }, size, links)).toBe("Size is less than 1.234568 MB");
  expect(describeRow({ field: "filesize", op: "gt", value: 500 }, size, links)).toBe("Size is more than 0.0005 MB");
  expect(describeRow({ field: "mimeType", op: "like", value: "image/" }, m("mimeType"), links)).toBe("Type contains “image/”");
});

test("a size can't be negative, less than 0 bytes, or past what a number holds", () => {
  const size = m("filesize");
  const at = (op: "lt" | "gt", mb: number) => problem(applied({ field: "filesize", op, value: mb }, size), size);
  expect(at("gt", -1)).toBe("can’t be negative.");
  expect(at("lt", -1)).toBe("can’t be negative.");
  expect(at("lt", 0)).toBe("must be more than 0.");
  expect(at("lt", 0.0000004)).toBe("must be more than 0.");
  expect(at("gt", 0)).toBeNull();
  expect(at("lt", 0.000001)).toBeNull();
  expect(at("lt", 1e305)).toBe("expected a number");
  expect(problem({ field: "views", op: "lt", value: Infinity }, f("views"))).toBe("expected a number");
  // From the address too.
  expect(fromWhere({ filesize: { lt: 0 } }, files).rows).toEqual([]);
  expect(fromWhere({ filesize: { gt: -5 } }, files).rows).toEqual([]);
});

test("a type is applied in lower case, as the server compares it exactly", () => {
  const type = m("mimeType");
  expect(applied({ field: "mimeType", op: "equals", value: " Application/PDF " }, type).value).toBe("application/pdf");
  expect(applied({ field: "mimeType", op: "not_equals", value: "IMAGE/PNG" }, type).value).toBe("image/png");
});

test("a declared mimeType or filesize is offered once, by its label, and only when readable and shown", () => {
  const declared: Schema = {
    slug: "media",
    upload: {},
    fields: [
      { name: "filesize", type: "number", label: "Weight" },
      { name: "mimeType", type: "text" },
    ],
  };
  const all = filterableFields(declared, () => true);
  expect(all.map((x) => x.name)).toEqual(["mimeType", "filesize", "createdAt", "updatedAt"]);
  const size = all.find((x) => x.name === "filesize")!;
  expect(size.label).toBe("Weight");
  expect(isFileSize(size)).toBe(true);
  expect(all.find((x) => x.name === "mimeType")!.label).toBe("Type");
  expect(filterableFields(declared, (n) => n !== "mimeType").map((x) => x.name)).toEqual(["filesize", "createdAt", "updatedAt"]);
  const hidden: Schema = { ...declared, fields: [{ name: "filesize", type: "number", admin: { hidden: true } }] };
  expect(filterableFields(hidden, () => true).map((x) => x.name)).toEqual(["mimeType", "createdAt", "updatedAt"]);
});

test("images only is one filter on the file type, toggled on and off", () => {
  const other: Row = { field: "alt", op: "like", value: "cat" };
  expect(hasImagesOnly([other])).toBe(false);
  const on = setImagesOnly([other], true);
  expect(on).toEqual([other, IMAGES_ONLY]);
  expect(Object.isFrozen(IMAGES_ONLY)).toBe(true);
  expect(hasImagesOnly(on)).toBe(true);
  expect(setImagesOnly(on, false)).toEqual([other]);
  expect(toWhere([IMAGES_ONLY])).toEqual({ and: [{ mimeType: { like: "image/" } }] });
  // As the address brings it back.
  expect(fromWhere({ mimeType: { like: "image/" } }, files).rows).toEqual([IMAGES_ONLY]);
  // An upload field's filter options written before it, `image` alone, count too.
  for (const value of ["image", " Image/ ", "IMAGE"]) {
    const legacy: Row = { field: "mimeType", op: "like", value };
    expect(hasImagesOnly([legacy])).toBe(true);
    expect(setImagesOnly([other, legacy], false)).toEqual([other]);
  }
  expect(hasImagesOnly([{ field: "mimeType", op: "like", value: "imagex" }])).toBe(false);
  // Turned on, it replaces another type filter, which would leave nothing to show.
  const pdf: Row = { field: "mimeType", op: "equals", value: "application/pdf" };
  expect(setImagesOnly([pdf, other], true)).toEqual([other, IMAGES_ONLY]);
  // The other filters keep their extra keys (the builder's drafts).
  expect(setImagesOnly([{ ...other, key: 1 }], true, () => ({ ...IMAGES_ONLY, key: 2 }))).toEqual([{ ...other, key: 1 }, { ...IMAGES_ONLY, key: 2 }]);
});

test("images only can't be added past the most filters a list takes, unless it replaces one", () => {
  const full: Row[] = Array.from({ length: MAX_FILTERS }, () => ({ field: "alt", op: "like", value: "x" }));
  expect(imagesOnlyBlocked(full)).toBe(true);
  expect(imagesOnlyBlocked(full.slice(1))).toBe(false);
  expect(imagesOnlyBlocked([...full.slice(1), { field: "mimeType", op: "equals", value: "image/png" }])).toBe(false);
  expect(imagesOnlyBlocked([...full.slice(1), IMAGES_ONLY])).toBe(false);
});

test("images only keeps a type it leaves out: is not", () => {
  const not: Row = { field: "mimeType", op: "not_equals", value: "image/svg+xml" };
  const is: Row = { field: "mimeType", op: "equals", value: "application/pdf" };
  const like: Row = { field: "mimeType", op: "like", value: "pdf" };
  expect(setImagesOnly([not, is, like], true)).toEqual([not, IMAGES_ONLY]);
  const full: Row[] = Array.from({ length: MAX_FILTERS - 1 }, () => ({ field: "alt", op: "like", value: "x" }));
  // Is not stays, so there's no room for one more.
  expect(imagesOnlyBlocked([...full, not])).toBe(true);
  expect(imagesOnlyBlocked([...full, like])).toBe(false);
});

test("a type from the address or stored filter options is sent in lower case", () => {
  expect(fromWhere({ mimeType: { equals: " Image/PNG " } }, files).rows).toEqual([{ field: "mimeType", op: "equals", value: "image/png" }]);
  expect(fromWhere({ mimeType: { not_equals: "IMAGE/SVG+XML" } }, files).rows).toEqual([{ field: "mimeType", op: "not_equals", value: "image/svg+xml" }]);
});

test("a size from the address is whole bytes no larger than a number holds exactly", () => {
  expect(fromWhere({ filesize: { lt: 1.5 } }, files).rows).toEqual([]);
  expect(fromWhere({ filesize: { gt: Number.MAX_SAFE_INTEGER + 2 } }, files).rows).toEqual([]);
  expect(fromWhere({ filesize: { gt: Number.MAX_SAFE_INTEGER } }, files).rows).toHaveLength(1);
  expect(problem({ field: "filesize", op: "gt", value: 1e17 }, m("filesize"))).toBe("expected a number");
});
