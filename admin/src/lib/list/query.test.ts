import { expect, test } from "vitest";
import { encodeQuery, type Where } from "#lib/api/where.ts";
import type { Schema } from "#lib/session.svelte.ts";
import { countKey, forSchema, listPath, listQuery, listState, listUrl, pageSizes, searchFields, type ListState } from "./query.ts";

const posts: Schema = {
  slug: "posts",
  versions: { drafts: true },
  fields: [
    { name: "title", type: "text" },
    { name: "summary", type: "textarea" },
  ],
};
const at = (qs: string) => listState(new URL(`https://cms.test/admin/collections/posts/${qs}`));
const empty: ListState = { search: "", where: undefined, sort: undefined, page: 1, limit: undefined, status: undefined, folder: undefined };

test("listState ↔ listUrl round trip", () => {
  const full: ListState = {
    search: "50% off & more",
    where: { and: [{ topic: { equals: "news" } }] },
    sort: "-title",
    page: 3,
    limit: 20,
    status: "draft",
    folder: "0193a5b2-7c1d-7000-8000-000000000001",
  };
  for (const s of [full, empty]) expect(at(listUrl(s))).toEqual(s);
  expect(listUrl(empty)).toBe("");
  // Junk in the address falls back to the defaults rather than failing.
  expect(at("?page=-2&limit=x&status=live&where=%7Bnope")).toEqual(empty);
});

test("search sends where[or][i][f][like] per field and nests under and with filters", () => {
  const s = {
    ...posts,
    fields: [...posts.fields, { name: "a", type: "number" }, { name: "b", type: "number" }],
    admin: { listSearchableFields: ["title", "summary"] },
  };
  expect(encodeQuery({ where: listQuery(s, { ...empty, search: "a_b" }, true).where })).toBe(
    "where[or][0][title][like]=a_b&where[or][1][summary][like]=a_b",
  );
  const filtered = listQuery(s, { ...empty, search: "x", where: { and: [{ a: { equals: 1 } }, { b: { equals: 2 } }] } }, true);
  expect(encodeQuery({ where: filtered.where })).toBe(
    "where[and][0][or][0][title][like]=x&where[and][0][or][1][summary][like]=x" +
      "&where[and][1][a][equals]=1&where[and][2][b][equals]=2",
  );
  expect(listQuery(s, empty, true).where).toBeUndefined();
});

test("searchFields: listSearchableFields, else a text title, else none", () => {
  expect(searchFields({ ...posts, admin: { listSearchableFields: ["summary"] } })).toEqual(["summary"]);
  expect(searchFields(posts)).toEqual(["title"]);
  expect(searchFields({ slug: "x", fields: [{ name: "body", type: "richText" }] })).toEqual([]);
});

test("tabs filter on _status", () => {
  expect(listQuery(posts, { ...empty, status: "scheduled" }, true).where).toEqual({ _status: { equals: "scheduled" } });
  expect(encodeQuery({ where: listQuery(posts, { ...empty, status: "draft", search: "x" }, true).where })).toBe(
    "where[and][0][or][0][title][like]=x&where[and][1][_status][equals]=draft",
  );
  // A collection without drafts has no tabs, and the server refuses `_status` there.
  expect(listQuery({ ...posts, versions: undefined }, { ...empty, status: "draft" }, true).where).toBeUndefined();
});

test("page size from admin.pagination, default 10", () => {
  expect(pageSizes(posts)).toEqual({ limits: [10, 20, 50, 100], defaultLimit: 10 });
  expect(pageSizes({ ...posts, admin: { pagination: { defaultLimit: 20, limits: [20, 40] } } })).toEqual({
    limits: [20, 40],
    defaultLimit: 20,
  });
  expect(pageSizes({ ...posts, admin: { pagination: { limits: [25, 50] } } }).defaultLimit).toBe(25);
  expect(listQuery(posts, empty, true).limit).toBe(10);
  expect(listQuery(posts, { ...empty, limit: 50 }, true).limit).toBe(50);
});

test("the GET: depth 1, a count, the columns selected, drafts where allowed, newest first", () => {
  expect(listQuery(posts, { ...empty, page: 2 }, true)).toEqual({
    depth: 1,
    page: 2,
    limit: 10,
    count: true,
    sort: "-updatedAt",
    draft: true,
    where: undefined,
    select: { title: true, summary: true, status: true, updatedAt: true },
  });
  expect(listQuery(posts, { ...empty, sort: "title" }, false)).toMatchObject({ sort: "title", draft: undefined });
});

test("the total is counted once per set of matches, not per page or order", () => {
  const first = listQuery(posts, { ...empty, search: "x" }, true);
  expect(first.count).toBe(true);
  const key = countKey({ ...first, status: undefined });
  expect(countKey({ ...listQuery(posts, { ...empty, search: "x", page: 3, sort: "title", limit: 50 }, true), status: undefined })).toBe(key);
  // Another page, order or size reuses the total it has.
  expect(listQuery(posts, { ...empty, search: "x", page: 2 }, true, undefined, key).count).toBeUndefined();
  expect(listQuery(posts, { ...empty, search: "x", sort: "-title" }, true, undefined, key).count).toBeUndefined();
  // Another search, filter, tab or draft reading counts again.
  expect(listQuery(posts, { ...empty, search: "y" }, true, undefined, key).count).toBe(true);
  expect(listQuery(posts, { ...empty, search: "x", status: "draft" }, true, undefined, key).count).toBe(true);
  expect(listQuery(posts, { ...empty, search: "x", where: { and: [{ title: { equals: "a" } }] } }, true, undefined, key).count).toBe(true);
  expect(listQuery(posts, { ...empty, search: "x" }, false, undefined, key).count).toBe(true);
});

test("a where that isn't a filter is dropped, never thrown", () => {
  const deep = JSON.stringify(Array.from({ length: 12 }).reduce<object>((w) => ({ and: [w] }), { a: { equals: 1 } }));
  for (const junk of ["5", "{}x", '"abc"', "null", "[]", '{"and":5}', '{"and":{}}', '{"or":[5]}', '{"and":[{"or":[{"a":3}]}]}', '{"a":"b"}', deep]) {
    const state = at(`?where=${encodeURIComponent(junk)}`);
    expect(state.where, junk).toBeUndefined();
    expect(() => listQuery(posts, state, true)).not.toThrow();
  }
  // {} filters nothing, so it's no filter.
  expect(at("?where=%7B%7D").where).toBeUndefined();
  const ok = { and: [{ or: [{ a: { equals: 1 } }] }, { b: { exists: true } }] };
  expect(at(`?where=${encodeURIComponent(JSON.stringify(ok))}`).where).toEqual(ok);
});

test("what the schema can't take falls back to the defaults", () => {
  const s = { ...posts, admin: { pagination: { limits: [10, 20] } } };
  expect(forSchema(s, { ...empty, limit: 500 }).limit).toBeUndefined();
  expect(listQuery(s, { ...empty, limit: 500 }, true).limit).toBe(10);
  expect(forSchema(s, { ...empty, limit: 20 }).limit).toBe(20);
  expect(forSchema(s, { ...empty, sort: "-title" }).sort).toBe("-title");
  for (const sort of ["-nope", "summary.x", "status", "_status"]) expect(forSchema(s, { ...empty, sort }).sort, sort).toBeUndefined();
  expect(forSchema(s, { ...empty, sort: "title" }, true, (f) => f !== "title").sort).toBeUndefined();
  expect(listQuery(s, { ...empty, sort: "nope" }, true).sort).toBe("-updatedAt");
  expect(forSchema({ ...posts, versions: undefined }, { ...empty, status: "draft" }).status).toBeUndefined();
  // Someone who can't read drafts has no tabs, so the address can't pick one either.
  expect(forSchema(posts, { ...empty, status: "draft" }, false).status).toBeUndefined();
  expect(listQuery(posts, { ...empty, status: "draft" }, false).where).toBeUndefined();
  expect(forSchema(posts, { ...empty, status: "draft" }, true).status).toBe("draft");
});

test("the search leaves out fields the caller can't read", () => {
  const s = { ...posts, admin: { listSearchableFields: ["title", "summary"] } };
  expect(encodeQuery({ where: listQuery(s, { ...empty, search: "x" }, true, (f) => f !== "summary").where })).toBe(
    "where[or][0][title][like]=x",
  );
});

test("filters compose with the search and the status, and look in every folder", () => {
  const s: Schema = {
    ...posts,
    folders: true,
    fields: [...posts.fields, { name: "views", type: "number" }],
  };
  const folder = "0193a5b2-7c1d-7000-8000-000000000001";
  const where = { and: [{ views: { gt: 3 } }] };
  expect(encodeQuery({ where: listQuery(s, { ...empty, search: "x", status: "draft", folder, where }, true).where })).toBe(
    "where[and][0][or][0][title][like]=x&where[and][1][views][gt]=3&where[and][2][_status][equals]=draft",
  );
  // Without one, the folder being viewed scopes the list.
  expect(listQuery(s, { ...empty, folder }, true).where).toEqual({ folder: { equals: folder } });
  // The folder stays in the address, so clearing the filters goes back into it.
  expect(forSchema(s, { ...empty, folder, where }).folder).toBe(folder);
});

test("a filter the caller can't use is dropped before it's sent", () => {
  const s: Schema = { ...posts, fields: [...posts.fields, { name: "views", type: "number" }, { name: "secret", type: "text" }] };
  const where: Where = { and: [{ views: { gt: 3 } }, { secret: { equals: "x" } }, { gone: { equals: 1 } }] };
  expect(forSchema(s, { ...empty, where }, true, (f) => f !== "secret").where).toEqual({ and: [{ views: { gt: 3 } }] });
  expect(forSchema(s, { ...empty, where: { and: [{ gone: { equals: 1 } }] } }).where).toBeUndefined();
  expect(listQuery(s, { ...empty, where }, true, (f) => f !== "secret").where).toEqual({ views: { gt: 3 } });
});

test("Updated is after a day sends the next day's midnight; the address keeps the day", () => {
  const day = new Date(2026, 11, 5).toISOString();
  const where: Where = { and: [{ updatedAt: { gt: day } }] };
  expect(listQuery(posts, { ...empty, where }, true).where).toEqual({ updatedAt: { gt: new Date(2026, 11, 6).toISOString() } });
  expect(forSchema(posts, { ...empty, where }).where).toEqual(where);
});

test("trash is a list state of its own", () => {
  const trash = at("?status=trash");
  expect(trash.status).toBe("trash");
  expect(at(listUrl(trash))).toEqual(trash);
  const q = listQuery(posts, { ...trash, search: "x" }, true);
  expect(JSON.stringify(q.where)).not.toContain("_status");
  // The trash route takes neither depth nor draft, and sorts newest deleted first.
  expect(q).toMatchObject({ depth: undefined, draft: undefined, sort: "-deletedAt" });
  // Nor a select that could hold deletedAt (not a selectable field), which a select would drop.
  expect(q.select).toBeUndefined();
  // Nor does it browse folders: a trashed document's folder may be gone.
  expect(listQuery({ ...posts, folders: true }, trash, true).where).toBeUndefined();
  expect(listPath("posts", trash)).toBe("/api/posts/trash");
  expect(listPath("posts", empty)).toBe("/api/posts");
  // The Trash's total isn't All's, though they match the same.
  const all = listQuery({ ...posts, versions: undefined }, empty, true);
  expect(listQuery({ ...posts, versions: undefined }, trash, true, undefined, countKey({ ...all, status: undefined })).count).toBe(true);
  const inTrash = listQuery({ ...posts, versions: undefined }, trash, true);
  expect(listQuery({ ...posts, versions: undefined }, trash, true, undefined, countKey({ ...inTrash, status: "trash" })).count).toBeUndefined();
  expect(listQuery({ ...posts, versions: undefined }, empty, true, undefined, countKey({ ...inTrash, status: "trash" })).count).toBe(true);
});

test("trash survives a collection without drafts when the caller may trash", () => {
  const plain = { ...posts, versions: undefined };
  const trash = at("?status=trash");
  expect(forSchema(plain, trash, true, undefined, true).status).toBe("trash");
  expect(forSchema(plain, trash, true).status).toBeUndefined();
  expect(forSchema(posts, trash, true, undefined, false).status).toBeUndefined();
  expect(forSchema(posts, { ...trash, folder: "0193a5b2-7c1d-7000-8000-000000000001" }, true, undefined, true).folder).toBeUndefined();
});

test("deletedAt sorts only in Trash", () => {
  expect(listUrl(forSchema(posts, at("?status=trash&sort=-deletedAt"), true, undefined, true))).toBe("?sort=-deletedAt&status=trash");
  expect(listUrl(forSchema(posts, at("?sort=-deletedAt"), true, undefined, true))).toBe("");
  expect(listUrl(forSchema(posts, at("?status=draft&sort=deletedAt"), true, undefined, true))).toBe("?status=draft");
});

test("_publishAt sorts only on the Scheduled tab", () => {
  expect(listUrl(forSchema(posts, at("?status=scheduled&sort=_publishAt"), true))).toBe("?sort=_publishAt&status=scheduled");
  expect(listUrl(forSchema(posts, at("?status=scheduled&sort=-_publishAt"), true, () => false))).toBe("?sort=-_publishAt&status=scheduled");
  expect(listUrl(forSchema(posts, at("?sort=_publishAt"), true))).toBe("");
  expect(listUrl(forSchema(posts, at("?status=draft&sort=_publishAt"), true))).toBe("?status=draft");
  // Without readDrafts there's no Scheduled tab, so nothing to sort by when it publishes.
  expect(listUrl(forSchema(posts, at("?status=scheduled&sort=_publishAt"), false))).toBe("");
  // Soonest first by default there, and only there.
  expect(listQuery(posts, { ...empty, status: "scheduled" }, true).sort).toBe("_publishAt");
  expect(listQuery(posts, { ...empty, status: "scheduled" }, false).sort).toBe("-updatedAt");
  expect(listQuery(posts, { ...empty, status: "draft" }, true).sort).toBe("-updatedAt");
});
