import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

// What links, joins and virtuals can point at, for Add field's short forms and the settings
// forms alike (D7, D8).

export const isCollection = (s: Schema) => (s.kind ?? "collection") === "collection";
export const holdsFiles = (s: Schema) => s.upload === true || (typeof s.upload === "object" && s.upload !== null);
export const isLink = (f: Field) => f.type === "relationship" || f.type === "upload";
export const targetsOf = (f: Field): string[] =>
  typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : [];
/** One value, stored here. */
export const single = (f: Field) => f.hasMany !== true && f.multiple !== true && typeof f.virtual !== "string";

/** `world` with `schema` (the draft) in place of its stored entry, or added when it's new, so
 * a link to itself sees what's being built. */
export function worldWith(world: SchemaEntry[], schema: Schema): SchemaEntry[] {
  const own = world.find((e) => e.schema.slug === schema.slug);
  const mine: SchemaEntry = own ? { ...own, schema } : { id: schema.slug, schemaVersion: 0, schema, builtin: false, dataOnly: [] };
  return own ? world.map((e) => (e === own ? mine : e)) : [mine, ...world];
}

/** Data fields at a level with their paths, through layout and into groups and named tabs. */
export function paths(fields: Field[], prefix = ""): [string, Field][] {
  return fields.flatMap((f): [string, Field][] => {
    if (f.type === "row" || f.type === "collapsible") return paths(f.fields ?? [], prefix);
    if (f.type === "tabs") return (f.tabs ?? []).flatMap((tab) => (tab.name ? paths(tab.fields, `${prefix}${tab.name}.`) : paths(tab.fields, prefix)));
    if (!f.name) return [];
    const here: [string, Field] = [prefix + f.name, f];
    return f.type === "group" ? [here, ...paths(f.fields ?? [], `${prefix}${f.name}.`)] : [here];
  });
}

/** As `paths`, and into repeaters' rows and blocks' (by the blocks field's name, no block slug,
 * as the server's `fields_at` reads them), shared blocks found in `world`. */
export function everyPath(fields: Field[], world: SchemaEntry[], prefix = ""): [string, Field][] {
  return paths(fields, prefix).flatMap((here): [string, Field][] => {
    const [p, f] = here;
    if (f.type === "array") return [here, ...everyPath(f.fields ?? [], world, `${p}.`)];
    if (f.type !== "blocks") return [here];
    const types = (f.blocks ?? []) as { blockRef?: string; fields?: Field[] }[];
    const inner = types.flatMap((b) => (b.blockRef ? (world.find((e) => e.schema.slug === b.blockRef && e.schema.kind === "block")?.schema.fields ?? []) : (b.fields ?? [])));
    return [here, ...everyPath(inner, world, `${p}.`)];
  });
}

/** The collections a join here can list, each with its link fields that point at `slug`,
 * inside lists too. */
export function joinSources(world: SchemaEntry[], slug: string): [SchemaEntry, [string, Field][]][] {
  if (!slug) return [];
  return world
    .filter((e) => isCollection(e.schema))
    .map((e) => {
      // Block types sharing a field name give one path, as the server reads it: any of them
      // linking here will do.
      const on = everyPath(e.schema.fields, world)
        .filter(([, f]) => isLink(f) && targetsOf(f).includes(slug))
        .filter(([p], i, all) => all.findIndex(([q]) => q === p) === i);
      return [e, on] as [SchemaEntry, [string, Field][]];
    })
    .filter(([, on]) => on.length);
}

// What a virtual may read: one stored value of a kind the server lets a virtual hold (no slug,
// which is stored to stay unique).
const READABLE = ["text", "textarea", "number", "checkbox", "boolean", "date", "email", "url", "code", "json", "point", "select", "radio"];
/** Whether `f` can read its value through a link instead (D8c). */
export const canBeVirtual = (f: Field) => READABLE.includes(f.type) && f.hasMany !== true && f.multiple !== true;

/** The fields of `target` a virtual can show, its built-ins (`dataOnly`) too, but `self` and
 * what's computed when read. */
export const readableIn = (target: SchemaEntry | undefined, self?: Field): [string, Field][] =>
  target ? paths([...target.schema.fields, ...target.dataOnly]).filter(([, g]) => g !== self && !g.computed && canBeVirtual(g) && single(g)) : [];

/** A virtual reads through a single link to one collection: each such link here, but `self`,
 * with what it can show there. */
export function virtualLinks(schema: Schema, world: SchemaEntry[], self?: Field): { path: string; field: Field; target?: Schema; readable: [string, Field][] }[] {
  return paths(schema.fields)
    .filter(([, f]) => f !== self && isLink(f) && single(f) && typeof f.relationTo === "string")
    .map(([path, field]) => {
      const target = world.find((e) => e.schema.slug === field.relationTo);
      return { path, field, target: target?.schema, readable: readableIn(target, self) };
    });
}
