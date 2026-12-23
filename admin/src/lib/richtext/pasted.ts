// What a pasted embed or document link may hold (D17). Pasted HTML can come from any page, so
// each one is held to what this field's Insert would make and what the server takes for it;
// one that doesn't fit is dropped, never kept as it came.
import { targetsOf, UUID } from "#lib/fields/relationship.ts";
import { clientCheck } from "#lib/form/checks.ts";
import { keysMay } from "#lib/form/patch.ts";
import { richTextToWritable } from "#lib/form/values.ts";
import { resolveBlocks } from "#lib/schema/blocks.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;

/** What a paste can bring in that names more than text. */
export type Pasted = "relationship" | "upload" | "block" | "doc";
/** `pastedAttrs` with the field's context given. */
export type Accept = (type: Pasted, attrs: unknown) => Obj | null;

export type PasteContext = {
  field: Field;
  schemas: SchemaEntry[];
  /** The rich text field's data path, which names its nodes' fields for `may`. */
  path: string;
  /** Whether the user may write the field at a data path; without it, every one. */
  may?: (path: string) => boolean;
};

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** `{relationTo, value}` when it names a document by ID in one of `targets`; a populated
 * document (what the editor holds after a read) counts by its ID. */
function link(a: Obj, targets: string[]): { relationTo: string; value: string } | null {
  const id = isObj(a.value) ? a.value.id : a.value;
  return typeof a.relationTo === "string" && targets.includes(a.relationTo) && typeof id === "string" && UUID.test(id) ? { relationTo: a.relationTo, value: id } : null;
}

/** `attrs` as a pasted node of `type` may hold them in this field, or `null` to drop it: links
 * only to the field's targets, files only from its upload collections, blocks only of the types
 * it offers. A node's fields keep only the ones its type has, each one the user may write; one
 * the client would refuse drops the node. A block's `id` is left for the server to give, as a
 * copied row's is, since two blocks may not share one. */
export function pastedAttrs(type: Pasted, attrs: unknown, { field, schemas, path, may = () => true }: PasteContext): Obj | null {
  if (!isObj(attrs)) return null;
  const targets = targetsOf(field).filter(Boolean);
  if (type === "doc" || type === "relationship") return link(attrs, targets);
  let own: Obj;
  let defs: Field[];
  if (type === "upload") {
    const to = link(attrs, targets);
    const held = to && (field.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections?.[to.relationTo];
    if (!to || !isObj(held)) return null;
    [own, defs] = [to, held.fields ?? []];
  } else {
    const block = resolveBlocks(field, schemas, "").find((b) => b.slug === attrs.blockType);
    if (!block) return null;
    [own, defs] = [{ blockType: block.slug }, block.fields];
  }
  const sent = attrs.fields ?? {};
  if (!isObj(sent)) return null;
  const known = dataFields(defs).filter((f) => f.name && Object.hasOwn(sent, f.name));
  if (known.some((f) => clientCheck(f, sent[f.name!], { draft: true }))) return null;
  const kept = keysMay(known, Object.fromEntries(known.map((f) => [f.name, sent[f.name!]])), path, may, schemas);
  if (!Object.keys(kept).length) return own;
  // Populated links inside back to IDs: a pasted document's title is never taken on trust.
  const node = richTextToWritable(field, { type: type === "block" ? "block" : "upload", attrs: { ...own, fields: kept } }, new Map(), schemas) as { attrs: Obj };
  return node.attrs;
}
