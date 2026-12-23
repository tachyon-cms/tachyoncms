import type { Query, Where } from "#lib/api/where.ts";
import { locate } from "#lib/form/conditions.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { t } from "#lib/i18n/t.ts";
import { titleField, topLevel } from "#lib/schema/title.ts";
import { can, fieldAccess, type Field, type Schema, type SchemaEntry, session } from "#lib/session.svelte.ts";

/** One linked document, whatever shape the field stores it in. */
export type Link = { relationTo: string; id: string };

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

export const targetsOf = (f: Field): string[] => (Array.isArray(f.relationTo) ? (f.relationTo as string[]) : [f.relationTo as string]);
export const schemaOf = (slug: string, schemas: SchemaEntry[]): Schema | undefined => schemas.find((e) => e.schema.slug === slug)?.schema;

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
export const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The field `name` names at `slug`'s top level (rows, collapsibles and unnamed tabs only lay
 * fields out), followed through a virtual field to the field it reads, as the server filters
 * it (`query.rs`, a virtual field resolves to its source). `undefined` when it can't be. */
function sourceOf(slug: string, name: string, schemas: SchemaEntry[], hops = 0): Field | undefined {
  const f = topLevel(schemaOf(slug, schemas)?.fields ?? []).find((x) => x.name === name);
  if (typeof f?.virtual !== "string") return f;
  // Bounded, as the server bounds a path through links (3 hops).
  if (hops > 3) return undefined;
  // A path through links: each step but the last is a relationship, followed to its target.
  const steps = f.virtual.split(".");
  let at = slug;
  for (const step of steps.slice(0, -1)) {
    const link = topLevel(schemaOf(at, schemas)?.fields ?? []).find((x) => x.name === step);
    const to = link && (link.type === "relationship" || link.type === "upload") ? targetsOf(link)[0] : undefined;
    if (!to) return undefined;
    at = to;
  }
  return sourceOf(at, steps.at(-1)!, schemas, hops + 1);
}

/** `slug`'s title field when `like` can search it: one the caller reads, at the top level,
 * of a text kind, neither `hasMany` nor `multiple`; a virtual one by the field it reads (the
 * server fills it in any list, at any depth). Not one inside a named group or array, nor a
 * dotted path (`author.name`). */
export function searchableTitle(slug: string, schemas: SchemaEntry[]): string | null {
  const target = schemaOf(slug, schemas);
  const title = target ? titleField(target) : null;
  // A file with no title of its own goes by its filename (D18), which `like` searches.
  if (target?.upload && !title) return fieldAccess(slug, "filename").read ? "filename" : null;
  const kind = title ? sourceOf(slug, title, schemas) : undefined;
  return title && kind && fieldAccess(slug, title).read && LIKE.includes(kind.type) && !kind.hasMany && !kind.multiple ? title : null;
}

/** The link field a search is for: `collection.field` as `linkedFrom` names it, and whether
 * its form saves drafts, which may link to drafts. */
export type LinkedFrom = { field: string; drafts: boolean };

/** What a picker for `field` at the data path `path` of the form saving to `source` sends as
 * `linkedFrom`: none for a picker that isn't the form's field (a rich text link's). */
export function linkedFromOf(field: Field, path: string, source: string | undefined, fields: Field[], doc: Record<string, unknown>, schemas: SchemaEntry[]): LinkedFrom | undefined {
  const schema = source ? schemaOf(source, schemas) : undefined;
  const found = schema ? locate(fields, path, doc, schemas) : undefined;
  if (!found || found.field.name !== field.name || found.field.type !== field.type) return undefined;
  return { field: `${source}.${found.key}`, drafts: !!schema?.versions?.drafts };
}

/** `GET /api/{slug}`'s query for what's typed (D14a): the title like `q` (or, typed as an id,
 * that document), ten at a time, only the title. A title that can't be searched leaves the
 * newest ten. Narrowed to what the field takes: by the server with `from`, as `linkedFrom`,
 * since an Editor isn't shown `filterOptions`; else by the field's `filterOptions`, where the
 * schema being drawn has it. With `from`, drafts are offered only where its form saves them. */
export function searchQuery(f: Field, slug: string, q: string, schemas: SchemaEntry[], from?: LinkedFrom): Query {
  const target = schemaOf(slug, schemas);
  const title = target ? titleField(target) : null;
  const readable = !!title && fieldAccess(slug, title).read;
  const searched = searchableTitle(slug, schemas);
  const text = q.trim();
  const found: Where[] = [
    ...(searched && text ? [{ [searched]: { like: text } }] : []),
    ...(UUID.test(text) ? [{ id: { equals: text } }] : []),
  ];
  const parts: Where[] = found.length > 1 ? [{ or: found }] : found;
  if (!from && isObj(f.filterOptions)) parts.push(f.filterOptions as Where);
  return {
    ...(parts.length && { where: parts.length > 1 ? { and: parts } : parts[0] }),
    limit: 10,
    depth: 0,
    ...(!searched && { sort: "-createdAt" }),
    ...(from && { linkedFrom: from.field }),
    ...(!!target?.versions?.drafts && can(slug, "readDrafts") && (from?.drafts ?? true) && { draft: true }),
    // A file's thumbnail is worked out from several of its fields, so it's read whole.
    ...(readable && !target?.upload && { select: { [title!]: true } }),
  };
}

/** What a link reads as: the title its read gave, "A user" for a profile it didn't, and
 * "(no access)" for any other document it couldn't read (D13). */
export function linkTitle(cache: LinkCache, l: Link): string {
  return cache.get(`${l.relationTo}:${l.id}`)?.title ?? (l.relationTo === "users" ? t("fields.aUser") : t("relationship.noAccess"));
}
