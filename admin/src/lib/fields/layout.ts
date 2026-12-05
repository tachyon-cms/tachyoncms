import { conditionHolds } from "#lib/form/conditions.ts";
import type { Field } from "#lib/session.svelte.ts";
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

/** `fields` with only those `keep` passes, asked of each field with its data path. Groups,
 * named tabs and layouts left with nothing inside go too. A read-only container's children are
 * marked read-only, so the save's checks skip them as the editors show them. */
export function prune(fields: Field[], keep: (f: Field, path: string) => boolean, prefix = "", readOnly = false): Field[] {
  return fields.flatMap((field): Field[] => {
    const f = readOnly && !adminOf(field).readOnly ? { ...field, admin: { ...adminOf(field), readOnly: true } } : field;
    const ro = readOnly || !!adminOf(f).readOnly;
    if (f.type === "tabs") {
      if (!keep(f, prefix)) return [];
      const tabs = (f.tabs ?? []).flatMap((t) => {
        const inner = prune(t.fields, keep, t.name ? joinPath(prefix, t.name) : prefix, ro);
        return inner.length ? [{ ...t, fields: inner }] : [];
      });
      return tabs.length ? [{ ...f, tabs }] : [];
    }
    const path = isLayout(f) || !f.name ? prefix : joinPath(prefix, f.name);
    if (!keep(f, path)) return [];
    if (!isLayout(f) && f.type !== "group") return [f];
    const inner = prune(f.fields ?? [], keep, path, ro);
    return inner.length ? [{ ...f, fields: inner }] : [];
  });
}

/** The top-level `fields` whose conditions hold in `doc`, and in them only what shows: what a
 * save checks, since a hidden field can't be fixed. Lists aren't walked: their rows check
 * their own. */
export const whereConditionsHold = (fields: Field[], doc: Record<string, unknown>): Field[] =>
  prune(fields, (f) => conditionHolds(f, [], doc));

/** Whether any of the top-level `fields` shows in `doc`, as their conditions say. */
export const anyShown = (fields: Field[], doc: Record<string, unknown>): boolean => fields.some((f) => conditionHolds(f, [], doc));
