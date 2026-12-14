import { t } from "#lib/i18n/t.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { titleOf } from "#lib/schema/title.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";

/** What a form shows for a linked document it turned into an id, keyed `"{collection}:{id}"`. */
export type LinkCache = Map<string, { title: string; thumbnail?: string }>;

type Obj = Record<string, unknown>;
type Doc = { id: string } & Obj;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isDoc = (v: unknown): v is Doc => isObj(v) && typeof v.id === "string";

/** The default the server fills with whoever creates the document (D13): only on a single
 * relationship to `users`. On any other field the string is a plain value. */
export const defaultsToCaller = (f: Field): boolean =>
  f.default === "$user.id" && f.type === "relationship" && f.relationTo === "users" && !f.hasMany;

/** What a new document (or row) starts with: every static default, nested ones included.
 * A `$user.id` default is left for the server, so it's never seeded and never sent. */
export const defaults = (fields: Field[], schemas: SchemaEntry[]): Obj => applyDefaults(fields, {}, schemas);

/** `obj` with each missing value that has a default filled in, inside groups, rows and rich
 * text nodes too, as the server's `apply_defaults` fills a create. `obj` itself is left as
 * it is; what's filled in is a copy. `schemas` holds the shared blocks. */
export const applyDefaults = (fields: Field[], obj: Obj, schemas: SchemaEntry[]): Obj => fill(dataFields(fields), obj, schemas);

/** `fields` are data fields already. The arms follow the server's `apply_defaults` in order. */
function fill(fields: Field[], obj: Obj, schemas: SchemaEntry[]): Obj {
  const out: Obj = { ...obj };
  for (const f of fields) {
    if (!f.name) continue;
    const has = Object.hasOwn(out, f.name);
    const v = out[f.name];
    // `default: null` is no default, as the server reads it.
    const own = f.default != null;
    let next: unknown = v;
    if (!has && f.type === "group" && own) {
      const g = structuredClone(f.default);
      next = isObj(g) ? fill(f.fields ?? [], g, schemas) : g;
    } else if (!has && own && !defaultsToCaller(f)) next = structuredClone(f.default);
    else if (!has && f.type === "group") {
      const inner = fill(f.fields ?? [], {}, schemas);
      if (!Object.keys(inner).length) continue;
      next = inner;
    } else if (!has) continue;
    else if (f.type === "group" && isObj(v)) next = fill(f.fields ?? [], v, schemas);
    else if ((f.type === "array" || f.type === "blocks") && Array.isArray(v))
      next = v.map((row) => (isObj(row) ? fill((f.type === "array" ? f.fields : blockFields(f, row.blockType, schemas)) ?? [], row, schemas) : row));
    else if (f.type === "richText") next = nodeDefaults(f, v, schemas);
    // Field names start with a letter, so this never sets `__proto__`.
    out[f.name] = next;
  }
  return out;
}

/** Rich text with defaults filled into the fields of each block and upload node. */
function nodeDefaults(field: Field, node: unknown, schemas: SchemaEntry[]): unknown {
  if (!isObj(node)) return node;
  const out = { ...node };
  if (Array.isArray(node.content)) out.content = node.content.map((n) => nodeDefaults(field, n, schemas));
  const attrs = node.attrs;
  if (!isObj(attrs) || (node.type !== "block" && node.type !== "upload")) return out;
  const fields = (node.type === "block" ? blockFields(field, attrs.blockType, schemas) : uploadFields(field, attrs.relationTo)) ?? [];
  if (isObj(attrs.fields)) out.attrs = { ...attrs, fields: fill(fields, attrs.fields, schemas) };
  else if (!("fields" in attrs)) {
    const filled = fill(fields, {}, schemas);
    if (Object.keys(filled).length) out.attrs = { ...attrs, fields: filled };
  }
  return out;
}

/** Remembers how a populated document reads, as the list's cells title it. */
function remember(collection: string, doc: Doc, cache: LinkCache, schemas: SchemaEntry[]) {
  const target = schemas.find((e) => e.schema.slug === collection)?.schema;
  // A profile is named by its `name`, else "A user" (D14a), never by part of its id.
  const named = typeof doc.name === "string" && doc.name.trim() ? doc.name : t("fields.aUser");
  const title = typeof doc.filename === "string" ? doc.filename : collection === "users" ? named : target ? titleOf(target, doc) : doc.id;
  cache.set(`${collection}:${doc.id}`, typeof doc.thumbnailURL === "string" ? { title, thumbnail: doc.thumbnailURL } : { title });
}

/** One link as a write takes it: a populated document becomes its id (or `{relationTo, value}`
 * when `relationTo` is a list), remembered in `cache`. An id, which is how a link the caller
 * can't read comes back, stays as it is. */
export function linkToWritable(value: unknown, relationTo: string | string[], cache: LinkCache, schemas: SchemaEntry[]): unknown {
  if (Array.isArray(relationTo)) {
    if (!isObj(value) || typeof value.relationTo !== "string" || !isDoc(value.value)) return value;
    remember(value.relationTo, value.value, cache, schemas);
    return { relationTo: value.relationTo, value: value.value.id };
  }
  if (!isDoc(value)) return value;
  remember(relationTo, value, cache, schemas);
  return value.id;
}

/** A shared block's fields, from its `kind: "block"` schema. */
const sharedBlock = (slug: string, schemas: SchemaEntry[]): Field[] | undefined =>
  schemas.find((e) => e.schema.kind === "block" && e.schema.slug === slug)?.schema.fields;

/** The fields of the block type `blockType` names in a `blocks` or rich text field; a shared
 * block's, from `schemas`. */
export function blockFields(field: Field, blockType: unknown, schemas: SchemaEntry[]): Field[] | undefined {
  if (typeof blockType !== "string") return undefined;
  const b = ((field.blocks ?? []) as Obj[]).find((b) => b.slug === blockType || b.blockRef === blockType);
  if (b?.fields) return b.fields as Field[];
  const shared = typeof b?.blockRef === "string" ? sharedBlock(b.blockRef, schemas) : undefined;
  return shared && dataFields(shared);
}

/** The fields an upload node of collection `relationTo` carries in a rich text field. */
function uploadFields(field: Field, relationTo: unknown): Field[] | undefined {
  if (typeof relationTo !== "string") return undefined;
  return (field.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections?.[relationTo]?.fields;
}

/** Every node of a rich text value with its links turned into what a write takes, and its block
 * and upload nodes' fields walked like a document's. */
export function richTextToWritable(field: Field, node: unknown, cache: LinkCache, schemas: SchemaEntry[]): unknown {
  if (!isObj(node)) return node;
  const out = { ...node };
  if (Array.isArray(node.content)) out.content = node.content.map((n) => richTextToWritable(field, n, cache, schemas));
  if (Array.isArray(node.marks))
    out.marks = node.marks.map((m) =>
      isObj(m) && m.type === "link" && isObj(m.attrs) && "doc" in m.attrs
        ? { ...m, attrs: { ...m.attrs, doc: linkToWritable(m.attrs.doc, [], cache, schemas) } }
        : m,
    );
  const attrs = node.attrs;
  if (!isObj(attrs)) return out;
  if (node.type === "relationship" || node.type === "upload") {
    const link = linkToWritable(attrs, [], cache, schemas);
    if (link !== attrs) out.attrs = { ...attrs, value: (link as Obj).value };
  }
  const fields =
    node.type === "block" ? blockFields(field, attrs.blockType, schemas) : node.type === "upload" ? uploadFields(field, attrs.relationTo) : undefined;
  if (fields && isObj(attrs.fields)) out.attrs = { ...(out.attrs as Obj), fields: walk(fields, attrs.fields, cache, schemas) };
  return out;
}

/** One field's value as a write takes it. */
function writable(field: Field, value: unknown, cache: LinkCache, schemas: SchemaEntry[]): unknown {
  switch (field.type) {
    case "relationship":
    case "upload": {
      const to = field.relationTo as string | string[];
      return field.hasMany && Array.isArray(value) ? value.map((v) => linkToWritable(v, to, cache, schemas)) : linkToWritable(value, to, cache, schemas);
    }
    case "group":
      return isObj(value) ? walk(field.fields ?? [], value, cache, schemas) : value;
    case "array":
    case "blocks":
      if (!Array.isArray(value)) return value;
      return value.map((row) => {
        const fields = field.type === "array" ? field.fields : isObj(row) ? blockFields(field, row.blockType, schemas) : undefined;
        // A block type the schema doesn't know is left as read.
        return fields && isObj(row) ? walk(fields, row, cache, schemas) : row;
      });
    case "richText":
      return richTextToWritable(field, value, cache, schemas);
    default:
      return value;
  }
}

/** `doc`'s keys, each named field's value through `writable`, the rest as they are. Built with
 * `fromEntries`, so a `__proto__` key in read JSON stays a plain key. */
function walk(fields: Field[], doc: Obj, cache: LinkCache, schemas: SchemaEntry[]): Obj {
  const byName = new Map(fields.filter((f) => f.name).map((f) => [f.name, f]));
  return Object.fromEntries(
    Object.entries(doc).map(([k, v]) => {
      const f = byName.get(k);
      return [k, f ? writable(f, v, cache, schemas) : v];
    }),
  );
}

/** A document read at `depth=1` as the form holds it (D13): every populated link, in groups,
 * arrays, blocks and rich text nodes, back to what a write takes, with what it read in `cache`.
 * `fields` is the schema's fields plus its `dataOnly` ones, so `folder` is walked too. */
export function toWritable(fields: Field[], doc: Obj, cache: LinkCache, schemas: SchemaEntry[]): Obj {
  return walk(dataFields(fields), doc, cache, schemas);
}
