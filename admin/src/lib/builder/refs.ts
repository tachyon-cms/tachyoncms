import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const join = (a: string, b: string) => (a ? `${a}.${b}` : b);

/** Each field under `fields` with its path as conditions, joins and virtuals name it: named tabs
 * and groups add a step; rows, collapsibles, unnamed tabs, row indices and block types don't. */
function each(fields: Field[], prefix: string, visit: (f: Field, path: string) => void) {
  for (const f of fields) {
    if (f.type === "tabs") {
      for (const tab of f.tabs ?? []) each(tab.fields ?? [], tab.name ? join(prefix, tab.name) : prefix, visit);
      continue;
    }
    const path = f.name ? join(prefix, f.name) : prefix;
    visit(f, path);
    if (Array.isArray(f.fields)) each(f.fields, path, visit);
    for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[]) if (Array.isArray(b.fields)) each(b.fields as Field[], path, visit);
  }
}

const under = (path: string, of: string) => path === of || path.startsWith(`${of}.`);
const targetsOf = (f: Field): string[] => (typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : []);

/** After `field` was renamed from `from`, points what names it inside `schema` at the new name
 * (D13): conditions, a slug's `from`, a join here's `on`, a virtual's link path. */
export function followRename(schema: Schema, field: Field, from: string) {
  let now = "";
  each(schema.fields, "", (f, path) => {
    if (f === field) now = path;
  });
  if (!now || !field.name) return;
  const old = join(now.split(".").slice(0, -1).join("."), from);
  const swap = (p: string) => (under(p, old) ? now + p.slice(old.length) : p);
  each(schema.fields, "", (f) => {
    const condition = isObj(f.admin) && isObj(f.admin.condition) ? f.admin.condition : undefined;
    if (typeof condition?.field === "string") condition.field = swap(condition.field);
    if (f.type === "slug" && typeof f.from === "string") f.from = swap(f.from);
    if (f.type === "join" && f.collection === schema.slug && typeof f.on === "string") f.on = swap(f.on);
    if (typeof f.virtual === "string") f.virtual = swap(f.virtual);
  });
}

/** What other content types read `path` of `schema` through, which the builder doesn't edit: a
 * join's `on`, a virtual reading through a link here. One line each (D13). */
export function readersOf(world: SchemaEntry[], schema: Schema, path: string): string[] {
  const out: string[] = [];
  for (const { schema: s } of world) {
    if (s.slug === schema.slug) continue;
    const links = new Set<string>();
    each(s.fields, "", (f, p) => {
      if ((f.type === "relationship" || f.type === "upload") && targetsOf(f).includes(schema.slug)) links.add(p);
    });
    each(s.fields, "", (f) => {
      const virtual = typeof f.virtual === "string" ? f.virtual.split(".") : [];
      // The link is the longest leading part that's a link here; the rest is read from us.
      const reads = virtual.slice(virtual.findLastIndex((_, i) => links.has(virtual.slice(0, i + 1).join("."))) + 1).join(".");
      const viaJoin = f.type === "join" && f.collection === schema.slug && typeof f.on === "string" && under(f.on, path);
      const viaLink = virtual.length > 0 && reads !== virtual.join(".") && reads !== "" && under(reads, path);
      if (viaJoin || viaLink) {
        const { singular, plural } = labelOf(s);
        out.push(t("builder.rename.reads", { type: s.kind === "global" ? singular : plural, field: fieldLabel(f) }));
      }
    });
  }
  return out;
}
