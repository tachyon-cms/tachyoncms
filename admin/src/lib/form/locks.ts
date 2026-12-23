// A default can bring rows and nodes along: a new row or node, seeded, mustn't hold one of a
// type its list can't gain (`Locked`), or the save would be refused.
import type { Locked } from "#lib/fields/props.ts";
import { EDITOR_BLOCK } from "#lib/richtext/normalise.ts";
import { resolveBlocks } from "#lib/schema/blocks.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;
type Ctx = { locked: (path: string) => Locked; schemas: SchemaEntry[] };

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** `values` of `fields`, named under data path `prefix` as access answers name them, without
 * the rows and nodes `locked` refuses, at any depth. */
export function withoutLocked(fields: Field[], values: Obj, prefix: string, locked: Ctx["locked"], schemas: SchemaEntry[]): Obj {
  return keys(fields, values, prefix, { locked, schemas });
}

function keys(fields: Field[], values: Obj, prefix: string, c: Ctx): Obj {
  const out: Obj = { ...values };
  for (const f of dataFields(fields)) {
    if (f.name && Object.hasOwn(out, f.name)) out[f.name] = value(f, out[f.name], `${prefix}.${f.name}`, c);
  }
  return out;
}

function value(f: Field, v: unknown, path: string, c: Ctx): unknown {
  if (f.type === "group" && isObj(v)) return keys(f.fields ?? [], v, path, c);
  if (f.type === "array" && Array.isArray(v)) return v.map((r) => (isObj(r) ? keys(f.fields ?? [], r, path, c) : r));
  if (f.type === "blocks" && Array.isArray(v)) {
    const no = c.locked(path).blocks;
    const blocks = resolveBlocks(f, c.schemas, "");
    return v
      .filter((r) => !(isObj(r) && no.includes(String(r.blockType))))
      .map((r) => {
        const b = isObj(r) && blocks.find((b) => b.slug === r.blockType);
        return b ? keys(b.fields, r as Obj, path, c) : r;
      });
  }
  if (f.type === "richText" && isObj(v)) return node(f, v, path, c);
  return v;
}

/** A rich text node, stored or as the editor holds it, without the block and upload nodes
 * `locked` refuses; the fields of those it keeps are named after the rich text field. */
function node(f: Field, n: Obj, path: string, c: Ctx): Obj {
  const no = c.locked(path);
  const out: Obj = { ...n };
  const attrs = isObj(n.attrs) ? n.attrs : {};
  if (Array.isArray(n.content)) {
    out.content = n.content
      .filter((k) => {
        if (!isObj(k) || !isObj(k.attrs)) return true;
        if (k.type === "block" || k.type === EDITOR_BLOCK) return !no.blocks.includes(String(k.attrs.blockType));
        return !(k.type === "upload" && no.uploads.includes(String(k.attrs.relationTo)));
      })
      .map((k) => (isObj(k) ? node(f, k, path, c) : k));
  }
  if (!isObj(attrs.fields)) return out;
  const uploads = (f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections;
  const defs =
    n.type === "block" || n.type === EDITOR_BLOCK
      ? resolveBlocks(f, c.schemas, "").find((b) => b.slug === attrs.blockType)?.fields
      : n.type === "upload" && typeof attrs.relationTo === "string"
        ? uploads?.[attrs.relationTo]?.fields
        : undefined;
  return defs ? { ...out, attrs: { ...attrs, fields: keys(defs, attrs.fields, path, c) } } : out;
}
