import { encodeQuery, type Query, type Where } from "#lib/api/where.ts";
import { titleField } from "#lib/schema/title.ts";
import type { Schema } from "#lib/session.svelte.ts";
import { columnsFor, fieldOf, sortable } from "./columns.ts";
import { filterableFields, forServer, fromWhere, toWhere } from "./filters.ts";
import { folderWhere } from "./folders.ts";

export const STATUSES = ["published", "draft", "scheduled"] as const;
export type Status = (typeof STATUSES)[number];

/** A list as its address holds it (D6), so it can be bookmarked and Back returns to it. */
export type ListState = {
  search: string;
  where: Where | undefined;
  sort: string | undefined;
  page: number;
  limit: number | undefined;
  status: Status | "trash" | undefined;
  folder: string | undefined;
};

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const whole = (s: string | null) => (s && /^[1-9]\d{0,5}$/.test(s) ? Number(s) : undefined);

const plain = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);

/** Whether `w` has the API's filter shape: `and`/`or` hold lists of filters, every other key
 * an object of operators. Deeper than 8 groups is refused, as no real filter goes there. */
function isWhere(w: unknown, depth = 0): w is Where {
  if (!plain(w) || depth > 8) return false;
  return Object.entries(w).every(([k, v]) =>
    k === "and" || k === "or" ? Array.isArray(v) && v.every((x) => isWhere(x, depth + 1)) : plain(v),
  );
}

function parseWhere(s: string | null): Where | undefined {
  if (!s) return undefined;
  try {
    const w: unknown = JSON.parse(s);
    // An empty filter filters nothing, so the list isn't "filtered" by it.
    return isWhere(w) && Object.keys(w).length ? w : undefined;
  } catch {
    return undefined;
  }
}

/** The list's state from its address; anything malformed is left at its default. */
export function listState(url: { searchParams: { get(name: string): string | null } }): ListState {
  const q = url.searchParams;
  const status = q.get("status");
  return {
    search: q.get("search") ?? "",
    where: parseWhere(q.get("where")),
    sort: q.get("sort") || undefined,
    page: whole(q.get("page")) ?? 1,
    limit: whole(q.get("limit")),
    status: status === "trash" ? "trash" : STATUSES.find((s) => s === status),
    // Anything but an ID would be refused by the server, so it's the top level instead.
    folder: UUID.test(q.get("folder") ?? "") ? q.get("folder")! : undefined,
  };
}

/** The query string for `state` (empty, or starting with `?`), leaving out the defaults. */
export function listUrl(state: ListState): "" | `?${string}` {
  const q = new URLSearchParams();
  if (state.search) q.set("search", state.search);
  // The filter as JSON: it keeps its shape exactly, and the server checks it anyway.
  if (state.where) q.set("where", JSON.stringify(state.where));
  if (state.sort) q.set("sort", state.sort);
  if (state.page > 1) q.set("page", String(state.page));
  if (state.limit) q.set("limit", String(state.limit));
  if (state.status) q.set("status", state.status);
  if (state.folder) q.set("folder", state.folder);
  const s = q.toString();
  return s ? `?${s}` : "";
}

/** Whether the list browses folders: the collection files into them and the caller may
 * read its `folder` field (D11). */
export const foldersOn = (schema: Schema, readable: (field: string) => boolean = () => true): boolean =>
  !!schema.folders && readable("folder");

/** Whether the list searches or filters: then it looks through every folder, not the one
 * being viewed (D11). */
export const searches = (schema: Schema, state: ListState, readable: (field: string) => boolean = () => true): boolean =>
  !!state.where || (!!state.search && searchFields(schema).some(readable));

/** `state` with what `schema` can't take put back to the defaults: a page size it doesn't
 * offer (the server would cap it, and the pager would count wrong), a sort by a field that
 * can't sort or that the caller can't read, a status tab where there are no drafts or
 * the caller can't read them, a folder where there are no folders to browse, and each
 * filter the builder couldn't have made here (a field gone or unreadable, a bad value). The
 * Trash stays only when `canTrash`, drafts or not, and browses no folders. */
export function forSchema(
  schema: Schema,
  state: ListState,
  canReadDrafts = true,
  readable: (field: string) => boolean = () => true,
  canTrash = false,
): ListState {
  const field = state.sort?.replace(/^-/, "");
  // Without drafts, or the right to read them, there are no tabs to choose but the Trash.
  const status = state.status === "trash" ? (canTrash ? "trash" : undefined) : schema.versions?.drafts && canReadDrafts ? state.status : undefined;
  return {
    ...state,
    limit: state.limit && pageSizes(schema).limits.includes(state.limit) ? state.limit : undefined,
    // `_publishAt` is no field: the server's own order, open to whoever reads drafts (S27).
    sort: field && sortable(schema, field, status) && (field === "_publishAt" ? canReadDrafts : readable(field)) ? state.sort : undefined,
    status,
    folder: status !== "trash" && foldersOn(schema, readable) ? state.folder : undefined,
    where: toWhere(fromWhere(state.where, filterableFields(schema, readable)).rows),
  };
}

/** The page sizes offered and the first one (D11, R9). */
export function pageSizes(schema: Schema): { limits: number[]; defaultLimit: number } {
  const p = schema.admin?.pagination;
  const limits = p?.limits?.length ? p.limits : [10, 20, 50, 100];
  return { limits, defaultLimit: p?.defaultLimit ?? (limits.includes(10) ? 10 : limits[0]) };
}

/** The fields the search box looks in: `admin.listSearchableFields`, else the title field
 * when it's text; none hides the box. An upload collection's filename comes first. */
export function searchFields(schema: Schema): string[] {
  // A library is searched by filename first (D18).
  if (schema.upload) return [...new Set(["filename", ...(schema.admin?.listSearchableFields ?? [])])];
  if (schema.admin?.listSearchableFields?.length) return schema.admin.listSearchableFields;
  const title = titleField(schema);
  return title && fieldOf(schema, title)?.type === "text" ? [title] : [];
}

/** What a list's total depends on: what it matches, whether drafts are read and whether it's
 * the Trash, never the page, the page size or the order. `status` is required, so no caller
 * forgets the Trash. */
export const countKey = (q: Query & Pick<ListState, "status">): string =>
  `${q.status === "trash" ? "trash:" : ""}${encodeQuery({ where: q.where, draft: q.draft })}`;

/** The order a tab lists in until a header is chosen: newest deleted in the Trash, soonest
 * to go live on the Scheduled tab (D11), else the last changed first. */
export const defaultSort = (status: ListState["status"]): string =>
  status === "trash" ? "-deletedAt" : status === "scheduled" ? "_publishAt" : "-updatedAt";

/** Where the list reads from: the Trash has its own route. */
export const listPath = (slug: string, s: ListState) => (s.status === "trash" ? `/api/${slug}/trash` : `/api/${slug}`);

/** `GET /api/{slug}`'s query for the list (D11): one page of the columns, with the search,
 * the filters, the status tab and, unless searching, the folder ANDed. `readable` keeps out of `select` what
 * the caller can't read, which the server would refuse as unknown; the search skips them too. It's
 * counted unless `counted` is its `countKey`: another page or order of the same matches has the same total. */
export function listQuery(
  schema: Schema,
  state: ListState,
  canReadDrafts: boolean,
  readable: (field: string) => boolean = () => true,
  counted?: string,
): Query {
  // The Trash was kept or dropped by the caller's own `forSchema`, which knew `canTrash`.
  const trash = state.status === "trash";
  state = forSchema(schema, state, canReadDrafts, readable, trash);
  const parts: Where[] = [];
  const fields = searchFields(schema).filter(readable);
  if (state.search && fields.length) parts.push({ or: fields.map((f) => ({ [f]: { like: state.search } })) });
  const filters = filterableFields(schema, readable);
  const sent = toWhere(forServer(fromWhere(state.where, filters).rows, filters)) as { and?: Where[] } | undefined;
  if (sent?.and) parts.push(...sent.and);
  if (state.status && !trash) parts.push({ _status: { equals: state.status } });
  if (!trash && foldersOn(schema, readable) && !searches(schema, state, readable)) parts.push(folderWhere(state.folder ?? null));
  const title = titleField(schema);
  // A title read through a relationship (`author.name`) is selected by its first step.
  const selected = [...(title ? [title.split(".")[0]] : []), ...columnsFor(schema).map((c) => c.split(".")[0])];
  // The Trash route takes neither: its links stay IDs and it reads each copy itself.
  const draft = (!trash && !!schema.versions?.drafts && canReadDrafts) || undefined;
  const where = parts.length > 1 ? { and: parts } : parts[0];
  return {
    depth: trash ? undefined : 1,
    page: state.page,
    limit: state.limit ?? pageSizes(schema).defaultLimit,
    count: countKey({ where, draft, status: state.status }) !== counted || undefined,
    sort: state.sort ?? defaultSort(state.status),
    draft,
    where,
    // A thumbnail is worked out from the filename, the type and the sizes, so a library
    // reads whole documents. So does the Trash: a select can't name deletedAt, and drops it.
    select: schema.upload || trash ? undefined : Object.fromEntries(selected.filter(readable).map((c) => [c, true])),
  };
}
