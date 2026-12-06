import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field } from "#lib/session.svelte.ts";

/** The upload built-ins the server sets from the file (`tachyon-core` uploads.rs `SERVER_SET`):
 * a write that differs from the stored value is refused, so they're never sent. */
const SERVER_SET = ["filename", "mimeType", "filesize", "width", "height", "sizes", "blurhash", "sha256", "storedSha256", "hashSkipped"];
import { canonicalJson, hooks } from "./canonical.ts";
import { blockFields } from "./values.ts";

type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** Whether a field's value is ever part of a write: not one the server works out (computed,
 * join, virtual) or sets itself (a read-only built-in, or an upload's `filename`, size…). */
const sendable = (f: Field): boolean =>
  !!f.name &&
  !f.computed &&
  f.type !== "join" &&
  f.virtual == null &&
  !(f.builtin && ((f.admin as { readOnly?: boolean } | undefined)?.readOnly || SERVER_SET.includes(f.name)));

/** What a save sends (D13): the fields that changed from `baseline` to `current`, each whole,
 * except a group (or named tab), which sends only its changed leaves, since the server merges
 * groups key by key, and is never sent as a whole null. A value cleared is `null`. Keys that
 * aren't fields (`id`, `updatedAt`, …) are never sent, nor is a field at a data path `may`
 * refuses. `fields` are the schema's fields and its `dataOnly` ones. */
export function buildPatch(fields: Field[], baseline: Obj, current: Obj, may: (path: string) => boolean = () => true): Obj {
  return diff(dataFields(fields), baseline, current, "", may);
}

function diff(fields: Field[], before: Obj, after: Obj, prefix: string, may: (path: string) => boolean): Obj {
  const out: Obj = {};
  for (const f of fields) {
    if (!sendable(f)) continue;
    const name = f.name as string;
    const path = prefix ? `${prefix}.${name}` : name;
    if (!may(path)) continue;
    const was = before[name];
    const now = f.type === "richText" ? hooks.richTextValue(path, after[name]) : after[name];
    if (f.type === "group") {
      // A group cleared sends its leaves as null, never the group: the schema here holds only
      // the leaves the caller can read, and a null group would wipe the others too.
      const inner = diff(f.fields ?? [], isObj(was) ? was : {}, isObj(now) ? now : {}, path, may);
      if (Object.keys(inner).length) out[name] = inner;
    } else if (canonicalJson(was) !== canonicalJson(now)) out[name] = (f.type === "array" || f.type === "blocks" ? rowsMay(f, now, path, may) : now) ?? null;
  }
  return out;
}

/** A list as sent: each row without the keys `may` refuses, named without row indices
 * (`items.flag`) as access answers name them, through groups and lists inside. A row is sent
 * whole, so without this a default a caller can't write would refuse the whole save. */
function rowsMay(f: Field, rows: unknown, path: string, may: (path: string) => boolean): unknown {
  if (!Array.isArray(rows)) return rows;
  return rows.map((row) => {
    if (!isObj(row)) return row;
    const fields = f.type === "array" ? f.fields : blockFields(f, row.blockType);
    return fields ? keysMay(dataFields(fields), row, path, may) : row;
  });
}

function keysMay(fields: Field[], obj: Obj, prefix: string, may: (path: string) => boolean): Obj {
  const out: Obj = { ...obj };
  for (const f of fields) {
    if (!f.name || !Object.hasOwn(out, f.name)) continue;
    const path = `${prefix}.${f.name}`;
    const v = out[f.name];
    if (!may(path)) delete out[f.name];
    else if (f.type === "group" && isObj(v)) out[f.name] = keysMay(f.fields ?? [], v, path, may);
    else if (f.type === "array" || f.type === "blocks") out[f.name] = rowsMay(f, v, path, may);
  }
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
