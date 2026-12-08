import { conditionHolds, type ListAt } from "#lib/form/conditions.ts";
import { resolveBlocks } from "#lib/schema/blocks.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { adminOf } from "./props.ts";

/** Kinds that only arrange fields: their children sit at their parent's data path. */
export const isLayout = (f: Field): boolean => f.type === "row" || f.type === "collapsible" || f.type === "tabs";

export const joinPath = (prefix: string, name: string): string => (prefix ? `${prefix}.${name}` : name);

/** The top-level fields the form shows in its right column (`admin.position: "sidebar"`), apart
 * from the rest. Deeper down the position means nothing, as in the reference. */
export function splitSidebar(fields: Field[]): { main: Field[]; sidebar: Field[] } {
  const side = (f: Field) => adminOf(f).position === "sidebar";
  return { main: fields.filter((f) => !side(f)), sidebar: fields.filter(side) };
}

/** `fields` with only those `keep` passes, asked of each field with its data path (row indices
 * left out, as access answers name them) and whether it sits in a list's rows. Groups, named
 * tabs and layouts left with nothing inside go too. A read-only container's children are
 * marked read-only, so the save's checks skip them as the editors show them. A blocks field's
 * shared blocks come back resolved (`resolveBlocks`) from `schemas`, each pruned like an inline one. */
export function prune(
  fields: Field[],
  keep: (f: Field, path: string, inList: boolean) => boolean,
  schemas: SchemaEntry[],
  prefix = "",
  readOnly = false,
  inList = false,
): Field[] {
  return fields.flatMap((field): Field[] => {
    const f = readOnly && !adminOf(field).readOnly ? { ...field, admin: { ...adminOf(field), readOnly: true } } : field;
    const ro = readOnly || !!adminOf(f).readOnly;
    if (f.type === "tabs") {
      if (!keep(f, prefix, inList)) return [];
      const tabs = (f.tabs ?? []).flatMap((t) => {
        const inner = prune(t.fields, keep, schemas, t.name ? joinPath(prefix, t.name) : prefix, ro, inList);
        return inner.length ? [{ ...t, fields: inner }] : [];
      });
      return tabs.length ? [{ ...f, tabs }] : [];
    }
    const path = isLayout(f) || !f.name ? prefix : joinPath(prefix, f.name);
    if (!keep(f, path, inList)) return [];
    // A list stays with nothing readable in its rows: its rows can still be counted and moved.
    if (f.type === "array") return [{ ...f, fields: prune(f.fields ?? [], keep, schemas, path, ro, true) }];
    if (f.type === "blocks")
      return [{ ...f, blocks: resolveBlocks(f, schemas, path).map((b) => ({ ...b, fields: prune(b.fields, keep, schemas, path, ro, true) })) }];
    if (!isLayout(f) && f.type !== "group") return [f];
    const inner = prune(f.fields ?? [], keep, schemas, path, ro, inList);
    return inner.length ? [{ ...f, fields: inner }] : [];
  });
}

/** The `fields` outside lists whose conditions hold in `doc`, and in them only what shows: what
 * a save checks, since a hidden field can't be fixed. Inside a list each row decides for
 * itself (`failuresOf`), so rows are left whole here. */
export const whereConditionsHold = (fields: Field[], doc: Record<string, unknown>, schemas: SchemaEntry[], lists: ListAt[] = []): Field[] =>
  prune(fields, (f, _, inList) => inList || conditionHolds(f, lists, doc), schemas);
