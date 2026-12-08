import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const join = (a: string, b: string) => (a ? `${a}.${b}` : b);
const parentOf = (path: string) => path.split(".").slice(0, -1).join(".");

/** Each field under `fields` with its path as conditions, joins, virtuals and filters name it
 * (named tabs and groups add a step; rows, collapsibles, unnamed tabs and block types don't),
 * its data path with block slugs (`layout.hero.heading`), and the block types it's inside
 * (`/layout:hero`, "" outside any). */
function each(fields: Field[], visit: (f: Field, path: string, data: string, blocks: string) => void, prefix = "", data = "", blocks = "") {
  for (const f of fields) {
    if (f.type === "tabs") {
      for (const tab of f.tabs ?? []) {
        const step = (p: string) => (tab.name ? join(p, tab.name) : p);
        each(tab.fields ?? [], visit, step(prefix), step(data), blocks);
      }
      continue;
    }
    const path = f.name ? join(prefix, f.name) : prefix;
    const at = f.name ? join(data, f.name) : data;
    visit(f, path, at, blocks);
    if (Array.isArray(f.fields)) each(f.fields, visit, path, at, blocks);
    for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
      if (Array.isArray(b.fields)) each(b.fields as Field[], visit, path, join(at, String(b.slug)), `${blocks}/${at}:${String(b.slug)}`);
  }
}

const under = (path: string, of: string) => path === of || path.startsWith(`${of}.`);
const targetsOf = (f: Field): string[] => (typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : []);

/** After `field` was renamed from `from`, points what names it inside `schema` at the new name
 * (D13): conditions, a slug's `from`, a join here's `on`, a virtual's link path and, for a
 * top-level field, the list's title, columns and search, and the URL's `{name}`. Nothing
 * follows while another field beside it holds the old name or already holds the new one: the
 * references can't tell them apart. */
export function followRename(schema: Schema, field: Field, from: string) {
  let found: { path: string; data: string; blocks: string } | undefined;
  each(schema.fields, (f, path, data, blocks) => {
    if (f === field) found = { path, data, blocks };
  });
  const name = field.name;
  if (!found || !name || name === from) return;
  const { path: now, data, blocks } = found;
  let clash = false;
  each(schema.fields, (f, _, d) => {
    if (f !== field && parentOf(d) === parentOf(data) && (f.name === from || f.name === name)) clash = true;
  });
  if (clash) return;
  const old = join(parentOf(now), from);
  const swap = (p: string) => (under(p, old) ? now + p.slice(old.length) : p);
  // A field inside a block type is named by fields of that type, or under it, only.
  const reaches = (b: string) => !blocks || b === blocks || b.startsWith(`${blocks}/`);
  each(schema.fields, (f, _p, _d, b) => {
    if (!reaches(b)) return;
    const condition = isObj(f.admin) && isObj(f.admin.condition) ? f.admin.condition : undefined;
    if (typeof condition?.field === "string") condition.field = swap(condition.field);
    if (f.type === "slug" && typeof f.from === "string") f.from = swap(f.from);
    if (f.type === "join" && f.collection === schema.slug && typeof f.on === "string") f.on = swap(f.on);
    if (typeof f.virtual === "string") f.virtual = swap(f.virtual);
  });
  if (now.includes(".") || blocks) return;
  const admin = isObj(schema.admin) ? schema.admin : undefined;
  if (admin?.useAsTitle === from) admin.useAsTitle = name;
  for (const key of ["defaultColumns", "listSearchableFields"])
    if (admin && Array.isArray(admin[key])) admin[key] = (admin[key] as unknown[]).map((c) => (c === from ? name : c));
  if (typeof schema.url === "string") schema.url = schema.url.split(`{${from}}`).join(`{${name}}`);
}

/** The field paths a stored rule or `where` names, at any depth of `and` and `or`. */
function whereNames(rule: unknown, out: string[] = []): string[] {
  if (Array.isArray(rule)) rule.forEach((r) => whereNames(r, out));
  else if (isObj(rule))
    for (const [k, v] of Object.entries(rule)) {
      if (k === "and" || k === "or") whereNames(Array.isArray(v) ? v : isObj(v) ? Object.values(v) : [], out);
      // A role or signed-in rule names no field.
      else if (!((k === "role" || k === "signedIn") && Object.keys(rule).length === 1)) out.push(k);
    }
  return out;
}
const names = (rule: unknown, path: string) => whereNames(rule).some((k) => under(k, path));

/** What reads `path` of `schema` (as conditions name it) that the builder doesn't edit: its own
 * access rules, and in other content types a join's `on`, `where` or `defaultSort`, a link's
 * `filterOptions`, a virtual reading through a link here. One line each (D13). */
export function readersOf(world: SchemaEntry[], schema: Schema, path: string): string[] {
  const out: string[] = [];
  const line = (s: Schema, field: string) => {
    const { singular, plural } = labelOf(s);
    out.push(t("builder.rename.reads", { type: s.kind === "global" ? singular : plural, field }));
  };
  if (isObj(schema.access) && Object.values(schema.access).some((r) => names(r, path))) line(schema, t("builder.rename.accessRule"));
  each(schema.fields, (f) => {
    if (isObj(f.access) && Object.values(f.access).some((r) => names(r, path))) line(schema, fieldLabel(f));
  });
  for (const { schema: s } of world) {
    if (s.slug === schema.slug) continue;
    const links = new Set<string>();
    each(s.fields, (f, p) => {
      if ((f.type === "relationship" || f.type === "upload") && targetsOf(f).includes(schema.slug)) links.add(p);
    });
    each(s.fields, (f, p) => {
      const virtual = typeof f.virtual === "string" ? f.virtual.split(".") : [];
      // The link is the longest leading part that's a link there; the rest is read from us.
      const reads = virtual.slice(virtual.findLastIndex((_, i) => links.has(virtual.slice(0, i + 1).join("."))) + 1).join(".");
      const here = f.type === "join" && f.collection === schema.slug;
      const sort = typeof f.defaultSort === "string" ? f.defaultSort.replace(/^-/, "") : "";
      const viaJoin = here && ((typeof f.on === "string" && under(f.on, path)) || names(f.where, path) || (sort !== "" && under(sort, path)));
      const viaFilter = links.has(p) && names(f.filterOptions, path);
      const viaLink = virtual.length > 0 && reads !== virtual.join(".") && reads !== "" && under(reads, path);
      if (viaJoin || viaFilter || viaLink) line(s, fieldLabel(f));
    });
  }
  return out;
}

/** `dataPath` (block slugs included, as identities hold it) as conditions and filters name it,
 * looked up in `schema`; `undefined` when nothing there has it. */
export function namedPath(schema: Schema, dataPath: string): string | undefined {
  let out: string | undefined;
  each(schema.fields, (f, path, data) => {
    if (data === dataPath) out = path;
  });
  return out;
}
