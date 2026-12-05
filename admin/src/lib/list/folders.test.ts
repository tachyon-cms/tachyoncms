import { expect, test } from "vitest";
import { encodeQuery } from "#lib/api/where.ts";
import type { Schema } from "#lib/session.svelte.ts";
import { folderWhere, subfolderWhere, unroll } from "./folders.ts";
import { forSchema, listQuery, listState, type ListState } from "./query.ts";

const id = "0193a5b2-7c1d-7000-8000-000000000001";
const posts: Schema = { slug: "posts", folders: true, fields: [{ name: "title", type: "text" }] };
const empty: ListState = { search: "", where: undefined, sort: undefined, page: 1, limit: undefined, status: undefined, folder: undefined };

test("root lists exists:false", () => {
  expect(folderWhere(null)).toEqual({ folder: { exists: false } });
  expect(folderWhere(id)).toEqual({ folder: { equals: id } });
  expect(encodeQuery({ where: listQuery(posts, empty, true).where })).toBe("where[folder][exists]=false");
  expect(encodeQuery({ where: listQuery(posts, { ...empty, folder: id, search: "x" }, true).where })).toBe(
    `where[and][0][or][0][title][like]=x&where[and][1][folder][equals]=${id}`,
  );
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
