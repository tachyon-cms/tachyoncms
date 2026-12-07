import { expect, test } from "vitest";
import { encodeQuery } from "#lib/api/where.ts";
import type { Schema } from "#lib/session.svelte.ts";
import { folderWhere, limited, newOnes, subfolderWhere, unroll } from "./folders.ts";
import { forSchema, listQuery, listState, type ListState } from "./query.ts";

const id = "0193a5b2-7c1d-7000-8000-000000000001";
const posts: Schema = { slug: "posts", folders: true, fields: [{ name: "title", type: "text" }] };
const empty: ListState = { search: "", where: undefined, sort: undefined, page: 1, limit: undefined, status: undefined, folder: undefined };

test("root lists exists:false", () => {
  expect(folderWhere(null)).toEqual({ folder: { exists: false } });
  expect(folderWhere(id)).toEqual({ folder: { equals: id } });
  expect(encodeQuery({ where: listQuery(posts, empty, true).where })).toBe("where[folder][exists]=false");
  expect(encodeQuery({ where: listQuery(posts, { ...empty, folder: id }, true).where })).toBe(`where[folder][equals]=${id}`);
});

test("a search or a filter looks in every folder; a status tab keeps to this one", () => {
  for (const s of [{ search: "x" }, { where: { title: { equals: "x" } } }]) {
    expect(JSON.stringify(listQuery(posts, { ...empty, folder: id, ...s }, true).where)).not.toContain("folder");
  }
  // A search with nothing to search in doesn't count.
  expect(listQuery({ ...posts, fields: [] }, { ...empty, folder: id, search: "x" }, true).where).toEqual(folderWhere(id));
  const drafts = { ...posts, versions: { drafts: true } };
  expect(listQuery(drafts, { ...empty, folder: id, status: "draft" }, true).where).toEqual({
    and: [{ _status: { equals: "draft" } }, folderWhere(id)],
  });
});

test("limited runs at most n at once, in order", async () => {
  let now = 0;
  let most = 0;
  const out = await limited([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 3, async (x) => {
    most = Math.max(most, ++now);
    await new Promise((r) => setTimeout(r, 1));
    now--;
    return x * 2;
  });
  expect(most).toBe(3);
  expect(out).toEqual([2, 4, 6, 8, 10, 12, 14, 16, 18, 20]);
  expect(await limited([], 6, async () => 1)).toEqual([]);
});

test("no folder filter without folders, or without the right to read them", () => {
  expect(listQuery({ ...posts, folders: undefined }, { ...empty, folder: id }, true).where).toBeUndefined();
  expect(forSchema({ ...posts, folders: undefined }, { ...empty, folder: id }).folder).toBeUndefined();
  expect(listQuery(posts, { ...empty, folder: id }, true, (f) => f !== "folder").where).toBeUndefined();
});

test("a folder in the address that isn't an id is the top level, never an error", () => {
  for (const junk of ["nope", "../x", `${id}x`, "%00", ""]) {
    expect(listState(new URL(`https://cms.test/?folder=${encodeURIComponent(junk)}`)).folder, junk).toBeUndefined();
  }
  expect(listState(new URL(`https://cms.test/?folder=${id.toUpperCase()}`)).folder).toBe(id.toUpperCase());
});

test("subfolders: in this folder, listing this collection or none", () => {
  expect(subfolderWhere("posts", null)).toEqual({
    and: [{ folder: { exists: false } }, { or: [{ collections: { contains: "posts" } }, { collections: { exists: false } }] }],
  });
});

test("unroll: the populated parents root first, and where to carry on", () => {
  const cakes = { id: "c", name: "Cakes", folder: { id: "r", name: "Recipes", folder: null } };
  expect(unroll(cakes)).toEqual({ trail: [{ id: "r", name: "Recipes" }, { id: "c", name: "Cakes" }], next: undefined });
  // Deeper than the populate depth, or a parent the caller can't read: an ID.
  expect(unroll({ id: "c", name: "Cakes", folder: "r" })).toEqual({ trail: [{ id: "c", name: "Cakes" }], next: "r" });
  expect(unroll({ id: "c", name: "Cakes" })).toEqual({ trail: [{ id: "c", name: "Cakes" }], next: undefined });
});

test("newOnes drops folders already listed, so a page read twice appends nothing", () => {
  const a = { id: "a", name: "A" };
  const b = { id: "b", name: "B" };
  expect(newOnes([a], [a, b])).toEqual([b]);
  expect(newOnes([a, b], [a, b])).toEqual([]);
});
