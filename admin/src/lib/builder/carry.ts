import { blockFields } from "#lib/form/values.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** What was typed under `old` that still fits `now` (D10): a value stays where its field keeps
 * its name and kind, inside groups and each row of a repeater or Flexible content too. A block
 * row stays while its type does, its fields read through `oldSchemas` and `newSchemas`. */
export function carry(old: Field[], now: Field[], values: Obj, oldSchemas: SchemaEntry[], newSchemas: SchemaEntry[]): Obj {
  const before = dataFields(old);
  const out: Obj = {};
  for (const f of dataFields(now)) {
    const name = f.name;
    const o = name ? before.find((x) => x.name === name) : undefined;
    if (!name || !o || o.type !== f.type || !Object.hasOwn(values, name)) continue;
    const v = values[name];
    const rows = (fields: (row: Obj) => [Field[], Field[]] | undefined) =>
      (v as unknown[]).flatMap((row) => {
        const pair = isObj(row) ? fields(row) : undefined;
        if (!isObj(row) || !pair) return [];
        // What marks the row itself, beside its fields' values.
        const own = Object.fromEntries(["id", "blockType", "blockName"].filter((k) => Object.hasOwn(row, k)).map((k) => [k, row[k]]));
        return [{ ...own, ...carry(pair[0], pair[1], row, oldSchemas, newSchemas) }];
      });
    if (f.type === "group" && isObj(v)) out[name] = carry(o.fields ?? [], f.fields ?? [], v, oldSchemas, newSchemas);
    else if (f.type === "array" && Array.isArray(v)) out[name] = rows(() => [o.fields ?? [], f.fields ?? []]);
    else if (f.type === "blocks" && Array.isArray(v))
      out[name] = rows((row) => {
        const next = blockFields(f, row.blockType, newSchemas);
        return next && [blockFields(o, row.blockType, oldSchemas) ?? [], next];
      });
    else out[name] = v;
  }
  return out;
}
