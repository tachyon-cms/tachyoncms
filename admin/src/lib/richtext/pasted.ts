// What a pasted embed or document link may hold (D17). Pasted HTML can come from any page, so
// each one is held to what this field's Insert would make and what the server takes for it;
// one that doesn't fit is dropped, never kept as it came.
import type { JSONContent } from "@tiptap/core";
import { adminOf, optionsOf } from "#lib/fields/props.ts";
import { targetsOf, UUID } from "#lib/fields/relationship.ts";
import { sendable } from "#lib/form/patch.ts";
import { withoutLocked } from "#lib/form/locks.ts";
import { defaults } from "#lib/form/values.ts";
import { resolveBlocks } from "#lib/schema/blocks.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { isAllowedUri } from "./href.ts";
import { disallowed, normalise } from "./normalise.ts";

type Obj = Record<string, unknown>;

/** What a paste can bring in that names more than text. */
export type Pasted = "relationship" | "upload" | "block" | "doc";
/** Rich text from inside a pasted node as the editor's schema holds it (`nestedDoc`), or `null`. */
export type NestedCheck = (doc: unknown) => JSONContent | null;
/** `pastedAttrs` with the field's context given, but for the editor's own check of nested rich text. */
export type Accept = (type: Pasted, attrs: unknown, nested: NestedCheck) => Obj | null;
/** `Accept` with that check given too. */
export type Check = (type: Pasted, attrs: unknown) => Obj | null;

export type PasteContext = {
  field: Field;
  schemas: SchemaEntry[];
  /** The rich text field's data path, which names its nodes' fields for `may`. */
  path: string;
  /** Whether the user may write the field at a data path; without it, every one. */
  may?: (path: string) => boolean;
  /** The block types and upload collections a blocks or rich text field at a data path
   * mustn't gain; without it, none. */
  locked?: (path: string) => { blocks: string[]; uploads: string[] };
  nested: NestedCheck;
};
type Ctx = Required<PasteContext>;

/** A value that doesn't fit its field, which drops the whole node. */
const BAD = Symbol("bad");

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** A document ID, or a populated document by its ID. */
const idOf = (v: unknown) => {
  const id = isObj(v) ? v.id : v;
  return typeof id === "string" && UUID.test(id) ? id : BAD;
};

const each = (v: unknown, one: (x: unknown) => unknown) => {
  const out = Array.isArray(v) ? v.map(one) : [BAD];
  return out.includes(BAD) ? BAD : out;
};

/** `{relationTo, value}` when it names a document by ID in one of `targets`. */
function link(a: unknown, targets: unknown[]): { relationTo: string; value: string } | null {
  const id = isObj(a) ? idOf(a.value) : BAD;
  return isObj(a) && typeof a.relationTo === "string" && targets.includes(a.relationTo) && id !== BAD ? { relationTo: a.relationTo, value: id } : null;
}

/** `v` as field `f` takes it, with links as IDs and rows without their ids, or `BAD` when its
 * JSON type isn't the field's. The server checks the rest. */
function value(f: Field, v: unknown, path: string, c: Ctx): unknown {
  if (v === null) return null;
  const many = (one: (x: unknown) => unknown) => (f.hasMany ? each(v, one) : one(v));
  const str = (x: unknown) => (typeof x === "string" ? x : BAD);
  switch (f.type) {
    case "text":
      return many(str);
    case "textarea":
    case "code":
    case "email":
    case "url":
    case "slug":
    case "date":
      return str(v);
    case "number":
      return many((x) => (typeof x === "number" && Number.isFinite(x) ? x : BAD));
    case "checkbox":
    case "boolean":
      return typeof v === "boolean" ? v : BAD;
    case "select":
    case "radio": {
      const values = optionsOf(f).map((o) => o.value);
      const one = (x: unknown) => (typeof x === "string" && values.includes(x) ? x : BAD);
      return f.type === "select" && f.multiple ? each(v, one) : one(v);
    }
    case "point":
      return Array.isArray(v) && v.length === 2 && v.every((n) => typeof n === "number" && Number.isFinite(n)) ? v : BAD;
    case "json":
      return v;
    case "relationship":
    case "upload": {
      const to = f.relationTo;
      return many(Array.isArray(to) ? (x) => link(x, to) ?? BAD : idOf);
    }
    case "group":
      return isObj(v) ? fieldsOf(f.fields ?? [], v, path, c) : BAD;
    case "array":
      return each(v, (row) => (isObj(row) ? fieldsOf(f.fields ?? [], row, path, c) : BAD));
    case "blocks":
      return each(v, (row) => {
        const block = isObj(row) && resolveBlocks(f, c.schemas, "").find((b) => b.slug === row.blockType && !c.locked(path).blocks.includes(b.slug));
        const out = block && fieldsOf(block.fields, row as Obj, path, c);
        return block && out !== BAD ? { blockType: block.slug, ...out } : BAD;
      });
    case "richText":
      return pastedDoc(v, { ...c, field: f, path }) ?? BAD;
  }
  return BAD;
}

/** `sent`'s values for `defs`, each as `value` takes it, or `BAD`. Only what the form would send
 * and the user could type is taken: a read-only, hidden or unwritable field gets its default
 * instead, as a block from Insert does, and a worked-out one nothing. A value that breaks only
 * a constraint (a length, a range, too few rows) is kept for the form to show, as one typed
 * would be. Fields are named without row indices, as access answers name them. */
function fieldsOf(defs: Field[], sent: Obj, prefix: string, c: Ctx): Obj | typeof BAD {
  const out: Obj = {};
  for (const f of dataFields(defs)) {
    const name = f.name;
    if (!name || !sendable(f)) continue;
    const path = `${prefix}.${name}`;
    if (adminOf(f).readOnly || adminOf(f).hidden || !c.may(path)) {
      const seed = withoutLocked([f], defaults([f], c.schemas), prefix, c.locked, c.schemas)[name];
      if (seed !== undefined) out[name] = seed;
      continue;
    }
    if (!Object.hasOwn(sent, name)) continue;
    const v = value(f, sent[name], path, c);
    if (v === BAD) return BAD;
    out[name] = v;
  }
  return out;
}

/** Rich text inside a node's fields as its own field takes it, or `null`: its shape as the
 * editor's schema and the server take it (`nested`), only the features it allows, and every
 * embed and link in it held to the same checks. */
function pastedDoc(doc: unknown, c: Ctx): JSONContent | null {
  if (!isObj(doc) || doc.type !== "doc") return null;
  const checked = c.nested(doc);
  if (!checked) return null;
  let out: JSONContent;
  try {
    // Throws on a key the server doesn't know; drops attributes it doesn't take.
    out = normalise(checked, c.schemas, c.field);
  } catch {
    return null;
  }
  if (disallowed(out, Array.isArray(c.field.features) ? (c.field.features as string[]) : undefined).length) return null;
  const targets = targetsOf(c.field).filter(Boolean);
  const ok = (n: JSONContent): boolean => {
    if (n.type === "text" && typeof n.text !== "string") return false;
    if (n.type === "relationship" || n.type === "upload" || n.type === "block") {
      const a = pastedAttrs(n.type, n.attrs, c);
      if (!a) return false;
      n.attrs = a;
    }
    for (const m of n.marks ?? []) {
      if (m.type !== "link") continue;
      const a = m.attrs ?? {};
      if (a.newTab != null && typeof a.newTab !== "boolean") return false;
      if (a.doc != null) {
        const doc = link(a.doc, targets);
        if (!doc) return false;
        m.attrs = { ...a, doc };
      } else if (!isAllowedUri(a.href)) return false;
    }
    return (n.content ?? []).every(ok);
  };
  return ok(out) ? out : null;
}

/** `attrs` as a pasted node of `type` may hold them in this field, or `null` to drop it: links
 * only to the field's targets, files only from its upload collections, blocks only of the types
 * it offers. A node's fields go through `fieldsOf`, at every depth; one that doesn't fit drops
 * the node. Block ids, the node's and those of rows and nodes inside, are left for the server
 * to give, as a copied row's are, since two blocks may not share one. */
export function pastedAttrs(type: Pasted, attrs: unknown, ctx: PasteContext): Obj | null {
  const c: Ctx = { may: () => true, locked: () => ({ blocks: [], uploads: [] }), ...ctx };
  if (!isObj(attrs)) return null;
  const targets = targetsOf(c.field).filter(Boolean);
  if (type === "doc" || type === "relationship") return link(attrs, targets);
  let own: Obj;
  let defs: Field[];
  if (type === "upload") {
    const to = link(attrs, targets);
    const held = to && (c.field.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections?.[to.relationTo];
    if (!to || !isObj(held) || c.locked(c.path).uploads.includes(to.relationTo)) return null;
    [own, defs] = [to, held.fields ?? []];
  } else {
    const block = resolveBlocks(c.field, c.schemas, "").find((b) => b.slug === attrs.blockType);
    if (!block || c.locked(c.path).blocks.includes(block.slug)) return null;
    [own, defs] = [{ blockType: block.slug }, block.fields];
  }
  const sent = attrs.fields ?? {};
  if (!isObj(sent)) return null;
  const fields = fieldsOf(defs, sent, c.path, c);
  if (fields === BAD) return null;
  return Object.keys(fields).length ? { ...own, fields } : own;
}
