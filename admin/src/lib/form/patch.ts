import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { canonicalJson } from "./canonical.ts";
import { blockFields } from "./values.ts";

type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** Whether a field's value is ever part of a write: not one the server works out (computed,
 * join, virtual) or sets itself (a read-only built-in such as `filename`). */
const sendable = (f: Field): boolean =>
  !!f.name && !f.computed && f.type !== "join" && f.virtual == null && !(f.builtin && (f.admin as { readOnly?: boolean } | undefined)?.readOnly);

/** What a save sends (D13): the fields that changed from `baseline` to `current`, each whole,
 * except a group (or named tab), which sends only its changed leaves, since the server merges
 * groups key by key, and is never sent as a whole null. A value cleared is `null`. Keys that
 * aren't fields (`id`, `updatedAt`, …) are never sent, nor is a field at a data path `may`
 * refuses. `fields` are the schema's fields and its `dataOnly` ones; `schemas` holds the shared
 * blocks. */
export function buildPatch(fields: Field[], baseline: Obj, current: Obj, schemas: SchemaEntry[], may: (path: string) => boolean = () => true): Obj {
  return diff(dataFields(fields), baseline, current, "", may, schemas);
}

function diff(fields: Field[], before: Obj, after: Obj, prefix: string, may: (path: string) => boolean, schemas: SchemaEntry[]): Obj {
  const out: Obj = {};
  for (const f of fields) {
    if (!sendable(f)) continue;
    const name = f.name as string;
    const path = prefix ? `${prefix}.${name}` : name;
    if (!may(path)) continue;
    const was = before[name];
    const now = after[name];
    if (f.type === "group") {
      // A group cleared sends its leaves as null, never the group: the schema here holds only
      // the leaves the caller can read, and a null group would wipe the others too.
      const inner = diff(f.fields ?? [], isObj(was) ? was : {}, isObj(now) ? now : {}, path, may, schemas);
      if (Object.keys(inner).length) out[name] = inner;
    } else if (canonicalJson(was) !== canonicalJson(now)) out[name] = (f.type === "array" || f.type === "blocks" ? rowsMay(f, now, path, may, schemas) : f.type === "richText" ? nodesMay(f, now, path, may, schemas) : now) ?? null;
  }
  return out;
}

/** A list as sent: each row without the keys `may` refuses, named without row indices
 * (`items.flag`) as access answers name them, through groups and lists inside. A row is sent
 * whole, so without this a default a caller can't write would refuse the whole save. */
function rowsMay(f: Field, rows: unknown, path: string, may: (path: string) => boolean, schemas: SchemaEntry[]): unknown {
  if (!Array.isArray(rows)) return rows;
  return rows.map((row) => {
    if (!isObj(row)) return row;
    const fields = f.type === "array" ? f.fields : blockFields(f, row.blockType, schemas);
    return fields ? keysMay(dataFields(fields), row, path, may, schemas) : row;
  });
}

export function keysMay(fields: Field[], obj: Obj, prefix: string, may: (path: string) => boolean, schemas: SchemaEntry[]): Obj {
  const out: Obj = { ...obj };
  for (const f of fields) {
    if (!f.name || !Object.hasOwn(out, f.name)) continue;
    const path = `${prefix}.${f.name}`;
    const v = out[f.name];
    if (!may(path)) delete out[f.name];
    else if (f.type === "group" && isObj(v)) out[f.name] = keysMay(f.fields ?? [], v, path, may, schemas);
    else if (f.type === "array" || f.type === "blocks") out[f.name] = rowsMay(f, v, path, may, schemas);
    else if (f.type === "richText") out[f.name] = nodesMay(f, v, path, may, schemas);
  }
  return out;
}

/** Rich text as sent: the fields of each block and upload node, at any depth, without the keys
 * `may` refuses, named after the rich text field (`body.caption`) as access answers name them.
 * A new node is seeded with its fields' defaults, as a new row is. */
function nodesMay(f: Field, node: unknown, path: string, may: (path: string) => boolean, schemas: SchemaEntry[]): unknown {
  if (!isObj(node)) return node;
  const out: Obj = { ...node };
  if (Array.isArray(node.content)) out.content = node.content.map((n) => nodesMay(f, n, path, may, schemas));
  const attrs = node.attrs;
  if (!isObj(attrs) || !isObj(attrs.fields)) return out;
  const uploads = (f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections;
  const fields = node.type === "block" ? blockFields(f, attrs.blockType, schemas) : node.type === "upload" && typeof attrs.relationTo === "string" ? uploads?.[attrs.relationTo]?.fields : undefined;
  if (fields) out.attrs = { ...attrs, fields: keysMay(dataFields(fields), attrs.fields, path, may, schemas) };
  return out;
}

/** The paths of what a patch from `buildPatch` changes: a group's (or named tab's) leaves each
 * by its dotted path, since the server merges those key by key; any other field whole. */
export function leafPaths(fields: Field[], patch: Obj, prefix = ""): string[] {
  return dataFields(fields).flatMap((f) => {
    const name = f.name;
    if (!name || !Object.hasOwn(patch, name)) return [];
    const path = prefix ? `${prefix}.${name}` : name;
    const v = patch[name];
    return f.type === "group" && isObj(v) ? leafPaths(f.fields ?? [], v, path) : [path];
  });
}
