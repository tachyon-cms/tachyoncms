import { fieldLabel } from "#lib/schema/labels.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;
export type ConditionOp = "equals" | "notEquals" | "in" | "exists";
/** A field a condition can name, with the field itself for its value editor. */
export type ConditionTarget = { path: string; label: string; ops: ConditionOp[]; field: Field };

const join = (a: string, b: string) => (a ? `${a}.${b}` : b);
// A list or rich text holds many rows, so a condition can only ask whether it has any.
const LISTS = ["array", "blocks", "richText", "join"];
// Kinds whose editor holds several values, for "is one of".
const MANY = ["text", "number", "select", "radio", "relationship", "upload"];
// A field holding a list of values is asked the same, not compared to one value.
const holdsList = (f: Field) => LISTS.includes(f.type) || f.hasMany === true || f.multiple === true;
const opsOf = (f: Field): ConditionOp[] =>
  holdsList(f) ? ["exists"] : MANY.includes(f.type) ? ["equals", "notEquals", "in", "exists"] : ["equals", "notEquals", "exists"];

/** What `field`'s "Show only when…" can name (D8b), as the server's `check_admin` takes it:
 * fields with a value (no groups), not `field` or one inside it, nor a list around it, and a
 * field inside a list only from that same row. `at` is `field`'s level as `levelOf` gives it (block slugs and `@upload`
 * nodes included: `layout.hero`, `body.@media`). Paths are as conditions name them, from the
 * top of `schema`; labels name the way there ("SEO › Meta title"). */
export function conditionTargets(schema: Schema, field: Field, at: string): ConditionTarget[] {
  const out: ConditionTarget[] = [];
  // `rows`: the row prefixes a target sits in, each of which `at` must be inside.
  const reach = (rows: string[]) => rows.every((r) => at === r || at.startsWith(`${r}.`));
  const walk = (fields: Field[], path: string, data: string, labels: string[], rows: string[]) => {
    for (const f of fields) {
      if (f === field) continue;
      if (f.type === "row" || f.type === "collapsible") walk(f.fields ?? [], path, data, labels, rows);
      else if (f.type === "tabs")
        for (const tab of f.tabs ?? [])
          if (tab.name) walk(tab.fields, join(path, tab.name), join(data, tab.name), [...labels, fieldLabel(tab as Field)], rows);
          else walk(tab.fields, path, data, labels, rows);
      else if (f.name) {
        const [p, d, l] = [join(path, f.name), join(data, f.name), [...labels, fieldLabel(f)]];
        // A list around the field always has a value inside its rows, so it isn't offered.
        const around = LISTS.includes(f.type) && (at === d || at.startsWith(`${d}.`));
        if (f.type !== "group" && !around && reach(rows)) out.push({ path: p, label: l.join(" › "), ops: opsOf(f), field: f });
        if (f.type === "group") walk(f.fields ?? [], p, d, l, rows);
        if (f.type === "array") walk(f.fields ?? [], p, d, l, [...rows, d]);
        for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
          if (Array.isArray(b.fields)) {
            const row = join(d, String(b.slug));
            const name = (b.labels as { singular?: string } | undefined)?.singular ?? String(b.slug);
            walk(b.fields as Field[], p, row, [...l, name], [...rows, row]);
          }
        const nodes = (f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections ?? {};
        if (f.type === "richText") for (const [c, n] of Object.entries(nodes)) walk(n.fields ?? [], p, join(d, `@${c}`), l, [...rows, join(d, `@${c}`)]);
      }
    }
  };
  walk(schema.fields, "", "", [], []);
  return out;
}
