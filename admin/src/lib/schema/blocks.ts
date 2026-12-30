import { expandBlockRef } from "#lib/form/conditions.ts";
import { blockFields, defaults } from "#lib/form/values.ts";
import { t } from "#lib/i18n/t.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { dataFields } from "./data-fields.ts";
import { humanise } from "./labels.ts";

type Obj = Record<string, unknown>;

/** A block type a blocks field offers, as its rows hold it: `slug` is what a row's `blockType`
 * says (a shared block's own slug), and `fields` read like an inline block's. */
export type Block = { slug: string; labels?: { singular?: string; plural?: string }; fields: Field[] };

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** The block types of the blocks field `field`, placed at `at` (its data path without row
 * indices): inline ones as written; each `blockRef` from its `kind: "block"` entry, its
 * conditions prefixed with `at` as the server's `expand_placed` does. A reference to a block
 * the caller can't see is left out. */
export function resolveBlocks(field: Field, schemas: SchemaEntry[], at: string): Block[] {
  return ((field.blocks ?? []) as Obj[]).flatMap((b): Block[] => {
    if (typeof b.blockRef === "string") {
      const shared = schemas.find((e) => e.schema.kind === "block" && e.schema.slug === b.blockRef)?.schema;
      return shared ? [{ slug: shared.slug, labels: shared.labels, fields: expandBlockRef(shared.fields, at) }] : [];
    }
    return typeof b.slug === "string" ? [{ ...(b as Block), fields: (b.fields as Field[] | undefined) ?? [] }] : [];
  });
}

/** What a block type is called: its singular label, which the server fills in from the slug
 * when the schema has none ("Hero"), else its slug as words for a draft not yet saved. */
export const blockLabel = (b: Pick<Block, "slug" | "labels">): string => b.labels?.singular ?? b.labels?.plural ?? humanise(b.slug);

/** A block row's title: its type, and its first text when it has one ("Hero: Spring sale"). */
export function rowTitle(blocks: Block[], row: unknown): string {
  const b = blocks.find((b) => b.slug === (row as Obj | null)?.blockType);
  if (!b) return t("rows.unknownType", { type: String((row as Obj | null)?.blockType ?? "") });
  // A textarea is text too: a block of only long text is named by it.
  const text = dataFields(b.fields).find((f) => (f.type === "text" || f.type === "textarea") && f.name);
  const v = text ? (row as Obj)[text.name!] : undefined;
  return typeof v === "string" && v.trim() ? t("rows.blockTitle", { label: blockLabel(b), text: v.trim() }) : blockLabel(b);
}

/** A new row: its fields' static defaults, as a new document's (`$user.id` is left for the
 * server); a block row says its type first. It has no `id`: the server gives a block row one. */
export const newRow = (fields: Field[], schemas: SchemaEntry[], blockType?: string): Obj =>
  blockType == null ? defaults(fields, schemas) : { blockType, ...defaults(fields, schemas) };

/** A copy of `row` to add as a new one: a block row and every block row inside it lose their
 * `id`, which the server gives each again, since two rows may not share one. */
export function copyRow(row: unknown, fields: Field[], block: boolean, schemas: SchemaEntry[]): unknown {
  if (!isObj(row)) return structuredClone(row);
  const out = strip(dataFields(fields), structuredClone(row), schemas);
  if (block) delete out.id;
  return out;
}

/** `row`'s lists, through its groups, with their block rows' ids dropped. Mutates the copy. */
function strip(fields: Field[], row: Obj, schemas: SchemaEntry[]): Obj {
  for (const f of fields) {
    const v = f.name ? row[f.name] : undefined;
    if (f.type === "group" && isObj(v)) strip(f.fields ?? [], v, schemas);
    else if ((f.type === "array" || f.type === "blocks") && Array.isArray(v))
      for (const r of v) {
        if (!isObj(r)) continue;
        if (f.type === "blocks") delete r.id;
        const inner = f.type === "array" ? f.fields : blockFields(f, r.blockType, schemas);
        strip(inner ?? [], r, schemas);
      }
  }
  return row;
}
