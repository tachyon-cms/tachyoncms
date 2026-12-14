import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Draft } from "./draft.svelte.ts";
import { namesAt, reservedAt, typeName } from "./types.ts";

/** A place a field can go: before `list[index]` as the list stands now (D6), in the container
 * labelled `in` ("" at the top). */
export type Target = { list: Field[]; index: number; level: string; label: string; in: string };

type Obj = Record<string, unknown>;
/** A field list, its data level, the name of what holds it, and, when that's a layout container
 * (a row, a collapsible, an unnamed tab), the list and index of the field that is. `block` marks
 * a block type's own fields; `inList` a list inside an array's or a block's rows. */
type Place = { list: Field[]; level: string; label: string; parent?: Field[]; at?: number; block?: boolean; inList?: boolean };

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const join = (prefix: string, name: string) => (prefix ? `${prefix}.${name}` : name);
/** What a field is called in a place's name: its label, its name, else its type in words. */
export const nameOf = (f: Field) => f.label ?? f.name ?? typeName(f);

/** Every field list under `fields`, in document order, as the server's data paths see them. */
function places(fields: Field[], level: string, label: string, out: Place[] = [], parent?: Pick<Place, "parent" | "at" | "block" | "inList">): Place[] {
  out.push({ list: fields, level, label, ...parent });
  const inList = parent?.inList;
  fields.forEach((f, at) => {
    if (f.type === "tabs") {
      for (const tab of f.tabs ?? [])
        places(tab.fields ?? [], tab.name ? join(level, tab.name) : level, tab.label ?? tab.name ?? "", out, tab.name ? { inList } : { parent: fields, at, inList });
      return;
    }
    const path = f.name ? join(level, f.name) : level;
    const layout = f.type === "row" || f.type === "collapsible";
    if (Array.isArray(f.fields)) places(f.fields, path, nameOf(f), out, layout ? { parent: fields, at, inList } : { inList: inList || f.type === "array" });
    if (f.type !== "blocks" && f.type !== "richText") return;
    for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
      if (typeof b.slug === "string" && Array.isArray(b.fields)) {
        const labels = isObj(b.labels) ? b.labels : {};
        places(b.fields as Field[], join(path, b.slug), (labels.singular as string | undefined) ?? b.slug, out, { block: true, inList: true });
      }
    const nodes = isObj(f.upload) && isObj(f.upload.collections) ? f.upload.collections : {};
    for (const [c, n] of Object.entries(nodes)) if (isObj(n) && Array.isArray(n.fields)) places(n.fields as Field[], join(path, `@${c}`), c, out, { inList: true });
  });
  return out;
}

const all = (schema: Schema) => places(schema.fields, "", "");
function find(schema: Schema, list: Field[]): Place {
  const p = all(schema).find((x) => x.list === list);
  if (!p) throw new Error("moves: the list isn't part of this schema");
  return p;
}

/** The target before `p.list[index]`, named as the menu names it. */
function target(schema: Schema, p: Place, index: number): Target {
  const label =
    index > 0 ? t("builder.moveAfter", { label: nameOf(p.list[index - 1]) }) : p.list === schema.fields ? t("builder.moveTop") : t("builder.moveInside", { label: p.label });
  return { list: p.list, index, level: p.level, label, in: p.label };
}

/** Whether `list` is in the schema: a removed container's lists aren't. */
export const holds = (schema: Schema, list: Field[]): boolean => all(schema).some((p) => p.list === list);

/** The label of what holds `list`: "" at the top. */
export const containerOf = (schema: Schema, list: Field[]): string => find(schema, list).label;

/** Whether `list` sits inside an array's or a block's rows, where joins and virtuals can't go. */
export const inRows = (schema: Schema, list: Field[]): boolean => schema.kind === "block" || !!find(schema, list).inList;

/** The names at `list`'s data level, through every row, collapsible and unnamed tab there. */
export function namesAtLevel(schema: Schema, list: Field[]): string[] {
  const level = levelOf(schema, list);
  return all(schema)
    .filter((p) => p.level === level && !p.parent)
    .flatMap((p) => namesAt(p.list));
}

/** Every field under `fields`, at any depth, through layout, groups, rows and blocks. */
function everyField(fields: Field[]): Field[] {
  return places(fields, "", "").flatMap((p) => p.list);
}

/** Whether `field` may move to `p`, another data level: no name it brings is taken there, and the
 * server takes its kind there (D7's rules: slug, unique, filterable and a `$user.id` default at the top only, joins and
 * virtuals out of rows). */
function fits(schema: Schema, field: Field, p: Place): boolean {
  const taken = [...namesAtLevel(schema, p.list), ...reservedAt(schema, p.list)];
  if (namesAt([field]).some((n) => taken.includes(n))) return false;
  const top = p.level === "" && schema.kind !== "block";
  // The fields that land at `p`'s level: the field, and what its layout holds.
  const here = places([field], "", "").filter((x) => x.level === "").flatMap((x) => x.list);
  if (!top && here.some((f) => f.type === "slug" || f.unique === true || f.filterable === true || f.default === "$user.id")) return false;
  const rows = schema.kind === "block" || !!p.inList;
  return !(rows && everyField([field]).some((f) => f.type === "join" || typeof f.virtual === "string"));
}

/** The data path prefix of `list`'s fields: `""` at the top, `seo`, `layout.hero`, `body.@media`. */
export function levelOf(schema: Schema, list: Field[]): string {
  return find(schema, list).level;
}

/** Whether `list` holds a block row's fields: a block type's, or a layout container's inside one. */
export function inBlockRow(schema: Schema, list: Field[]): boolean {
  const level = levelOf(schema, list);
  return all(schema).some((p) => p.block && p.level === level);
}

/** Every place `field` can go but where it is: in its own data level (`same`), and in the others,
 * where it starts empty (`other`). Never inside itself. */
export function targets(schema: Schema, field: Field): { same: Target[]; other: Target[] } {
  const ps = all(schema);
  const home = ps.find((p) => p.list.includes(field));
  if (!home) throw new Error("moves: the field isn't part of this schema");
  const inside = new Set(places([field], "", "").map((p) => p.list));
  const from = home.list.indexOf(field);
  const out = { same: [] as Target[], other: [] as Target[] };
  for (const p of ps) {
    if (inside.has(p.list)) continue;
    const same = p.level === home.level;
    // A clash or a kind the place refuses rules out the whole list.
    if (!same && !fits(schema, field, p)) continue;
    for (let index = 0; index <= p.list.length; index++)
      if (p.list !== home.list || (index !== from && index !== from + 1)) (same ? out.same : out.other).push(target(schema, p, index));
  }
  return out;
}

/** Moves the field at `from` to `to`. One moved to another data level is new there (D6): its
 * identity stays, but counts only at its own level, so moving it back makes it the stored field
 * again. */
export function moveField(draft: Draft, from: { list: Field[]; index: number }, to: Target): { across: boolean } {
  const across = levelOf(draft.schema, from.list) !== to.level;
  const [field] = from.list.splice(from.index, 1);
  to.list.splice(to.list === from.list && from.index < to.index ? to.index - 1 : to.index, 0, field);
  return { across };
}

/** A container whose fields share its list's data level: a row, a collapsible. Tabs count
 * through the tab on the side a field comes in from, when that tab is unnamed. */
function layoutList(f: Field | undefined, first: boolean): Field[] | undefined {
  if (!f) return;
  if (f.type === "row" || f.type === "collapsible") return Array.isArray(f.fields) ? f.fields : undefined;
  const tab = f.type === "tabs" ? (first ? f.tabs?.[0] : f.tabs?.at(-1)) : undefined;
  return tab && !tab.name ? tab.fields : undefined;
}

function step(schema: Schema, list: Field[], index: number, up: boolean): Target | null {
  const p = find(schema, list);
  const next = up ? index - 1 : index + 1;
  if (next < 0 || next >= list.length) {
    // At a layout container's edge: out into its list, beside it.
    if (!p.parent || p.at === undefined) return null;
    return target(schema, find(schema, p.parent), up ? p.at : p.at + 1);
  }
  const into = layoutList(list[next], !up);
  if (into) return target(schema, find(schema, into), up ? into.length : 0);
  return target(schema, p, up ? next : next + 1);
}

/** Where Move up takes `list[index]`: past the field above, into a layout container above, or
 * out of the one it's in. `null` at the top of a data level. */
export const stepUp = (schema: Schema, list: Field[], index: number) => step(schema, list, index, true);
/** As `stepUp`, downwards. */
export const stepDown = (schema: Schema, list: Field[], index: number) => step(schema, list, index, false);
