import { dataFields } from "#lib/schema/data-fields.ts";
import { titleOf } from "#lib/schema/title.ts";
import { type Field, session } from "#lib/session.svelte.ts";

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

/** The static defaults a new document (or row) starts with, groups and named tabs included.
 * A `$user.id` default is left for the server, so it's never seeded and never sent. */
export function defaults(fields: Field[]): Obj {
  return Object.fromEntries(
    dataFields(fields).flatMap((f): [string, unknown][] => {
      if (!f.name || defaultsToCaller(f)) return [];
      const inner = f.type === "group" ? defaults(f.fields ?? []) : {};
      // As the server's `apply_defaults`: a group's own default over its fields' ones.
      if (f.default != null) {
        const own = structuredClone(f.default);
        return [[f.name, f.type === "group" && isObj(own) ? { ...inner, ...own } : own]];
      }
      return Object.keys(inner).length ? [[f.name, inner]] : [];
    }),
  );
}

/** Remembers how a populated document reads, as the list's cells title it. */
function remember(collection: string, doc: Doc, cache: LinkCache) {
  const target = session.schemas.find((e) => e.schema.slug === collection)?.schema;
  const title = typeof doc.filename === "string" ? doc.filename : target ? titleOf(target, doc) : doc.id;
  cache.set(`${collection}:${doc.id}`, typeof doc.thumbnailURL === "string" ? { title, thumbnail: doc.thumbnailURL } : { title });
}

/** One link as a write takes it: a populated document becomes its id (or `{relationTo, value}`
 * when `relationTo` is a list), remembered in `cache`. An id, which is how a link the caller
 * can't read comes back, stays as it is. */
export function linkToWritable(value: unknown, relationTo: string | string[], cache: LinkCache): unknown {
  if (Array.isArray(relationTo)) {
    if (!isObj(value) || typeof value.relationTo !== "string" || !isDoc(value.value)) return value;
    remember(value.relationTo, value.value, cache);
    return { relationTo: value.relationTo, value: value.value.id };
  }
  if (!isDoc(value)) return value;
  remember(relationTo, value, cache);
  return value.id;
}

/** A shared block's fields, from its `kind: "block"` schema. */
const sharedBlock = (slug: string): Field[] | undefined =>
  session.schemas.find((e) => e.schema.kind === "block" && e.schema.slug === slug)?.schema.fields;

/** The fields of the block type `blockType` names in a `blocks` or rich text field. */
function blockFields(field: Field, blockType: unknown): Field[] | undefined {
  if (typeof blockType !== "string") return undefined;
  const b = ((field.blocks ?? []) as Obj[]).find((b) => b.slug === blockType || b.blockRef === blockType);
  if (b?.fields) return b.fields as Field[];
  const shared = typeof b?.blockRef === "string" ? sharedBlock(b.blockRef) : undefined;
  return shared && dataFields(shared);
}

/** Every node of a rich text value with its links turned into what a write takes, and its block
 * and upload nodes' fields walked like a document's. */
function richText(field: Field, node: unknown, cache: LinkCache): unknown {
  if (!isObj(node)) return node;
  const out = { ...node };
  if (Array.isArray(node.content)) out.content = node.content.map((n) => richText(field, n, cache));
  if (Array.isArray(node.marks))
    out.marks = node.marks.map((m) =>
      isObj(m) && m.type === "link" && isObj(m.attrs) && "doc" in m.attrs
        ? { ...m, attrs: { ...m.attrs, doc: linkToWritable(m.attrs.doc, [], cache) } }
        : m,
    );
  const attrs = node.attrs;
  if (!isObj(attrs)) return out;
  if (node.type === "relationship" || node.type === "upload") {
    const link = linkToWritable(attrs, [], cache);
    if (link !== attrs) out.attrs = { ...attrs, value: (link as Obj).value };
  }
  const fields =
    node.type === "block"
      ? blockFields(field, attrs.blockType)
      : node.type === "upload" && typeof attrs.relationTo === "string"
        ? (field.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections?.[attrs.relationTo]?.fields
        : undefined;
  if (fields && isObj(attrs.fields)) out.attrs = { ...(out.attrs as Obj), fields: walk(fields, attrs.fields, cache) };
  return out;
}

/** One field's value as a write takes it. */
function writable(field: Field, value: unknown, cache: LinkCache): unknown {
  switch (field.type) {
    case "relationship":
    case "upload": {
      const to = field.relationTo as string | string[];
      return field.hasMany && Array.isArray(value) ? value.map((v) => linkToWritable(v, to, cache)) : linkToWritable(value, to, cache);
    }
    case "group":
      return isObj(value) ? walk(field.fields ?? [], value, cache) : value;
    case "array":
    case "blocks":
      if (!Array.isArray(value)) return value;
      return value.map((row) => {
        const fields = field.type === "array" ? field.fields : isObj(row) ? blockFields(field, row.blockType) : undefined;
        // A block type the schema doesn't know is left as read.
        return fields && isObj(row) ? walk(fields, row, cache) : row;
      });
    case "richText":
      return richText(field, value, cache);
    default:
      return value;
  }
}

/** `doc`'s keys, each named field's value through `writable`, the rest as they are. Built with
 * `fromEntries`, so a `__proto__` key in read JSON stays a plain key. */
function walk(fields: Field[], doc: Obj, cache: LinkCache): Obj {
  const byName = new Map(fields.filter((f) => f.name).map((f) => [f.name, f]));
  return Object.fromEntries(
    Object.entries(doc).map(([k, v]) => {
      const f = byName.get(k);
      return [k, f ? writable(f, v, cache) : v];
    }),
  );
}

/** A document read at `depth=1` as the form holds it (D13): every populated link, in groups,
 * arrays, blocks and rich text nodes, back to what a write takes, with what it read in `cache`.
 * `fields` is the schema's fields plus its `dataOnly` ones, so `folder` is walked too. */
export function toWritable(fields: Field[], doc: Obj, cache: LinkCache): Obj {
  return walk(dataFields(fields), doc, cache);
}
