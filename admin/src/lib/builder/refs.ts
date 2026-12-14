import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import type { RefMemory } from "./draft.svelte.ts";

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const join = (a: string, b: string) => (a ? `${a}.${b}` : b);

/** Each field under `fields` with its path as conditions, joins, virtuals and filters name it
 * (named tabs and groups add a step; rows, collapsibles, unnamed tabs, block types and upload
 * nodes don't), its data path with block slugs (`layout.hero.heading`, `body.@media.caption`),
 * and the block types or nodes it's inside (`/layout:hero`, "" outside any). */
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
    // A rich text upload node's fields, scoped to that node as a block type's are.
    const nodes = isObj(f.upload) && isObj(f.upload.collections) ? f.upload.collections : {};
    if (f.type === "richText")
      for (const [c, n] of Object.entries(nodes))
        if (isObj(n) && Array.isArray(n.fields)) each(n.fields as Field[], visit, path, join(at, `@${c}`), `${blocks}/${at}:@${c}`);
  }
}

const under = (path: string, of: string) => path === of || path.startsWith(`${of}.`);
const targetsOf = (f: Field): string[] => (typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : []);

/** A reference held at `holder[key]` (or a `{name}` in a URL), bound to the field it names and
 * what follows that field in the path (a virtual's read through the link). */
type Binding = { obj: Field; rest: string[] };

/** Binds every reference `schema` makes to one of its own fields (D13): conditions, a slug's
 * `from`, a join here's `on`, a virtual's link, the list's title, columns and search, and the
 * URL's `{name}`. Returns what rewrites each to its field's path then: call it after a rename,
 * and references follow the field itself, not its old name. A reference inside a block type
 * binds to fields of that type, or outside any block. A reference left naming two fields at once
 * (a rename to a sibling's name, for a moment) takes the field `memory` says it was last bound
 * to, while its text is still what it was then. */
export function bindRefs(schema: Schema, memory: RefMemory): () => void {
  const index: { f: Field; path: string; blocks: string }[] = [];
  each(schema.fields, (f, path, _d, blocks) => {
    if (f.name) index.push({ f, path, blocks });
  });
  const writes: { holder: object; key: string; bound: Binding; write: (path: string) => void }[] = [];
  const bind = (holder: object, key: string, ref: string, from: string, top: boolean, write: (path: string) => void) => {
    const steps = ref.split(".");
    for (let k = steps.length; k > 0; k--) {
      const prefix = steps.slice(0, k).join(".");
      const found = index.filter((e) => e.path === prefix && (top ? !e.blocks : !e.blocks || from === e.blocks || from.startsWith(`${e.blocks}/`)));
      if (!found.length) continue;
      // The innermost block type's field, when one inside and one outside share the path.
      const deepest = found.filter((e) => e.blocks.length === Math.max(...found.map((x) => x.blocks.length)));
      // Edited since, or now another entry in a shifted list: what it meant then doesn't apply.
      const then = memory.get(holder)?.get(key);
      const before = then?.text === ref ? then.field : undefined;
      const obj = deepest.length === 1 ? deepest[0].f : deepest.find((e) => e.f === before)?.f;
      if (obj) writes.push({ holder, key, bound: { obj, rest: steps.slice(k) }, write });
      return;
    }
  };
  each(schema.fields, (f, _p, _d, blocks) => {
    const condition = isObj(f.admin) && isObj(f.admin.condition) ? f.admin.condition : undefined;
    if (condition && typeof condition.field === "string") bind(condition, "field", condition.field, blocks, false, (p) => (condition.field = p));
    if (f.type === "slug" && typeof f.from === "string") bind(f, "from", f.from, blocks, false, (p) => (f.from = p));
    if (f.type === "join" && f.collection === schema.slug && typeof f.on === "string") bind(f, "on", f.on, blocks, false, (p) => (f.on = p));
    if (typeof f.virtual === "string") bind(f, "virtual", f.virtual, blocks, false, (p) => (f.virtual = p));
  });
  const admin = isObj(schema.admin) ? schema.admin : undefined;
  if (admin && typeof admin.useAsTitle === "string") bind(admin, "useAsTitle", admin.useAsTitle, "", true, (p) => (admin.useAsTitle = p));
  for (const list of ["defaultColumns", "listSearchableFields"]) {
    const names = admin?.[list];
    if (Array.isArray(names))
      names.forEach((n, i) => typeof n === "string" && bind(admin!, `${list}.${i}`, n, "", true, (p) => ((admin![list] as unknown[])[i] = p)));
  }
  const url = typeof schema.url === "string" ? schema.url.split(/(\{[^{}]*\})/) : [];
  url.forEach((part, i) => {
    if (part.startsWith("{") && part.endsWith("}")) bind(schema, `url.${i}`, part.slice(1, -1), "", true, (p) => (url[i] = `{${p}}`));
  });

  return () => {
    const now = new Map<Field, string>();
    each(schema.fields, (f, path) => {
      if (f.name) now.set(f, path);
    });
    for (const { holder, key, bound, write } of writes) {
      const path = now.get(bound.obj);
      // Removed, or nameless for now: the reference stays as written.
      if (path === undefined) continue;
      const text = [path, ...bound.rest].join(".");
      write(text);
      if (!memory.has(holder)) memory.set(holder, new Map());
      memory.get(holder)!.set(key, { text, field: bound.obj });
    }
    if (url.length) schema.url = url.join("");
  };
}

/** The field paths a stored rule or `where` names, at any depth of `and` and `or`. */
function whereNames(rule: unknown, out: string[] = []): string[] {
  if (Array.isArray(rule)) rule.forEach((r) => whereNames(r, out));
  else if (isObj(rule))
    for (const [k, v] of Object.entries(rule)) {
      if (k === "and" || k === "or") whereNames(Array.isArray(v) ? v : isObj(v) ? Object.values(v) : [], out);
      // A role rule holds a name or names, a signed-in rule a boolean; a field called role or
      // signedIn holds an operator object.
      else if (!(k === "role" && (typeof v === "string" || Array.isArray(v))) && !(k === "signedIn" && typeof v === "boolean")) out.push(k);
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
    if (isObj(f.access) && Object.values(f.access).some((r) => names(r, path))) line(schema, t("builder.rename.fieldAccess", { label: fieldLabel(f) }));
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
