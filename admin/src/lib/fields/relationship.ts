import type { Query, Where } from "#lib/api/where.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { t } from "#lib/i18n/t.ts";
import { titleField, topLevel } from "#lib/schema/title.ts";
import { can, fieldAccess, type Field, type Schema, session } from "#lib/session.svelte.ts";

/** One linked document, whatever shape the field stores it in. */
export type Link = { relationTo: string; id: string };

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

export const targetsOf = (f: Field): string[] => (Array.isArray(f.relationTo) ? (f.relationTo as string[]) : [f.relationTo as string]);
export const schemaOf = (slug: string): Schema | undefined => session.schemas.find((e) => e.schema.slug === slug)?.schema;

/** The links a stored value holds: an id, `{relationTo, value}` when `relationTo` is a list,
 * or a list of either with `hasMany`. */
export function linksOf(f: Field, value: unknown): Link[] {
  const poly = Array.isArray(f.relationTo);
  const one = (v: unknown): Link | null => {
    if (poly) return isObj(v) && typeof v.relationTo === "string" && typeof v.value === "string" ? { relationTo: v.relationTo, id: v.value } : null;
    return typeof v === "string" ? { relationTo: f.relationTo as string, id: v } : null;
  };
  const list = f.hasMany ? (Array.isArray(value) ? value : []) : [value];
  return list.map(one).filter((l): l is Link => l !== null);
}

/** `links` as the field stores them; a single link cleared is `null`. */
export function valueOf(f: Field, links: Link[]): unknown {
  const one = (l: Link) => (Array.isArray(f.relationTo) ? { relationTo: l.relationTo, value: l.id } : l.id);
  return f.hasMany ? links.map(one) : links.length ? one(links[0]) : null;
}

/** Whether the caller can search `slug`: `GET /api/users` is only for those who manage users
 * (F-I5); any other collection, by its read answer. */
export const searchable = (slug: string): boolean => (slug === "users" ? session.access?.users === true : can(slug, "read"));

// The kinds `like` takes (`tachyon-core` query.rs, `Op::allowed` on a text value).
const LIKE = ["text", "textarea", "email", "url", "select", "radio", "code", "slug"];
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** `slug`'s title field when `like` can search it: a top-level field (rows, collapsibles and
 * unnamed tabs only lay fields out) of a text kind the caller reads. A virtual one counts: the
 * server fills it in any list, at any depth, and filters it as its source. A title read
 * through a link by path (`author.name`) doesn't. */
export function searchableTitle(slug: string): string | null {
  const target = schemaOf(slug);
  const title = target ? titleField(target) : null;
  const kind = target && title ? topLevel(target.fields).find((x) => x.name === title) : undefined;
  return title && kind && fieldAccess(slug, title).read && LIKE.includes(kind.type) && !kind.hasMany && !kind.multiple ? title : null;
}

/** `GET /api/{slug}`'s query for what's typed (D14a): the title like `q` (or, typed as an id,
 * that document), with the field's `filterOptions` ANDed in, ten at a time, only the title. A
 * title that can't be searched leaves the newest ten, filtered. */
export function searchQuery(f: Field, slug: string, q: string): Query {
  const target = schemaOf(slug);
  const title = target ? titleField(target) : null;
  const readable = !!title && fieldAccess(slug, title).read;
  const searched = searchableTitle(slug);
  const text = q.trim();
  const found: Where[] = [
    ...(searched && text ? [{ [searched]: { like: text } }] : []),
    ...(UUID.test(text) ? [{ id: { equals: text } }] : []),
  ];
  const parts: Where[] = found.length > 1 ? [{ or: found }] : found;
  if (isObj(f.filterOptions)) parts.push(f.filterOptions as Where);
  return {
    ...(parts.length && { where: parts.length > 1 ? { and: parts } : parts[0] }),
    limit: 10,
    depth: 0,
    ...(!searched && { sort: "-createdAt" }),
    ...(!!target?.versions?.drafts && can(slug, "readDrafts") && { draft: true }),
    ...(readable && { select: { [title!]: true } }),
  };
}

/** What a link reads as: the title its read gave, "A user" for a profile it didn't, and
 * "(no access)" for any other document it couldn't read (D13). */
export function linkTitle(cache: LinkCache, l: Link): string {
  return cache.get(`${l.relationTo}:${l.id}`)?.title ?? (l.relationTo === "users" ? t("fields.aUser") : t("relationship.noAccess"));
}
