import { canonicalJson } from "#lib/form/canonical.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;

/** Where a field loaded from the server was: its data path with the old names, naming block
 * types and rich text upload nodes (`layout.hero.heading`, `body.@media.caption`). */
export type Identity = { originPath: string };
/** A field taken out of `list` at `index`, kept so it can be put back. */
export type Removed = { field: Field; list: Field[]; index: number };

export type Draft = {
  /** The stored JSON, edited in place. */
  schema: Schema;
  /** What was loaded or last saved; `null` for a content type not created yet. */
  baseline: Schema | null;
  version: number;
  readonly dirty: boolean;
  identityOf(f: Field): Identity | undefined;
  /** Drops `f`'s identity, so a save treats it as new (a move across levels). */
  forget(f: Field): void;
  /** Old path to new name, for every loaded field whose name changed (D3). */
  renames(): Record<string, string>;
  /** Writes `target[key]`, or removes it when `value` is `undefined` or the server's default
   * (`fallback`), with each parent object that leaves empty. */
  set(target: Obj, key: string, value: unknown, fallback?: unknown): void;
  /** A copy of `f` with no identity: a new field. */
  duplicate(f: Field): Field;
  remove(list: Field[], index: number): Removed;
  restore(r: Removed): void;
  removed: Removed[];
  /** Takes `entry` as the loaded schema: the new draft, baseline and version. */
  rebase(entry: SchemaEntry): void;
  /** The draft as the server's compact form would store it. */
  compact(): Schema;
};

// Keyed by the `$state` proxies, which is what every read through `draft.schema` returns.
const identities = new WeakMap<object, Identity>();

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const join = (prefix: string, name: string) => (prefix ? `${prefix}.${name}` : name);

/** Calls `visit` with each named field or tab at its data path, as the server's `data_fields`
 * sees them: rows, collapsibles and unnamed tabs add nothing to the path; block types add their
 * slug and rich text upload nodes `@collection`. Shared block references are skipped. */
function walk(fields: Field[], prefix: string, visit: (f: Obj, path: string) => void) {
  for (const f of fields) {
    if (f.type === "tabs") {
      for (const tab of f.tabs ?? []) {
        if (tab.name) visit(tab, join(prefix, tab.name));
        walk(tab.fields ?? [], tab.name ? join(prefix, tab.name) : prefix, visit);
      }
      continue;
    }
    const path = f.name ? join(prefix, f.name) : prefix;
    if (f.name) visit(f, path);
    if (Array.isArray(f.fields)) walk(f.fields, path, visit);
    if (f.type !== "blocks" && f.type !== "richText") continue;
    for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
      if (typeof b.slug === "string" && Array.isArray(b.fields)) walk(b.fields as Field[], join(path, b.slug), visit);
    const nodes = isObj(f.upload) && isObj(f.upload.collections) ? f.upload.collections : {};
    for (const [c, n] of Object.entries(nodes)) if (isObj(n) && Array.isArray(n.fields)) walk(n.fields as Field[], join(path, `@${c}`), visit);
  }
}

/** The chain of objects from `root` down to `target`, each with the key that holds the next. */
function chain(root: unknown, target: object): [Obj | unknown[], string | number][] | null {
  if (root === target) return [];
  if (typeof root !== "object" || root === null) return null;
  for (const [k, v] of Object.entries(root)) {
    if (typeof v !== "object" || v === null) continue;
    const rest = chain(v, target);
    if (rest) return [[root as Obj, Array.isArray(root) ? Number(k) : k], ...rest];
  }
  return null;
}

/** As the server's `compact_fields` (schema.rs): drops `null`, `false`, an empty `name`, an
 * empty rich text `relationTo` or `blocks`, admin options at their default, an empty `admin`. */
function compactFields(fields: unknown) {
  if (!Array.isArray(fields)) return;
  for (const f of fields) {
    if (!isObj(f)) continue;
    for (const [key, v] of Object.entries(f)) {
      const keep =
        key === "default" || key === "options"
          ? v !== null
          : key === "relationTo" || key === "blocks"
            ? !Array.isArray(v) || v.length > 0
            : key === "name"
              ? typeof v === "string" && v !== ""
              : v !== null && v !== false;
      if (!keep) delete f[key];
    }
    if (isObj(f.admin)) {
      const admin = f.admin;
      for (const [key, v] of Object.entries(admin)) if (v === null || v === false || (key === "position" && v === "main")) delete admin[key];
      if (Object.keys(admin).length === 0) delete f.admin;
    }
    compactFields(f.fields);
    if (isObj(f.upload) && isObj(f.upload.collections))
      for (const n of Object.values(f.upload.collections)) if (isObj(n)) compactFields(n.fields);
    for (const key of ["tabs", "blocks"])
      for (const part of Array.isArray(f[key]) ? (f[key] as unknown[]) : []) {
        if (!isObj(part)) continue;
        for (const [k, v] of Object.entries(part)) if (v === null) delete part[k];
        compactFields(part.fields);
      }
  }
}

function compacted(schema: Schema): Schema {
  const out = structuredClone(schema);
  compactFields(out.fields);
  for (const [k, v] of Object.entries(out)) if (v === null) delete out[k];
  return out;
}

export function createDraft(entry: SchemaEntry | null, fresh?: Schema): Draft {
  const source = entry?.schema ?? fresh;
  if (!source) throw new Error("createDraft needs an entry or a fresh schema");
  let schema = $state(structuredClone(source));
  let baseline = $state.raw(entry ? structuredClone(entry.schema) : null);
  let version = $state(entry?.schemaVersion ?? 0);
  const removed: Removed[] = $state([]);
  // A content type not created yet is clean while it's as it started.
  const start = canonicalJson(compacted(source));
  const identify = () => walk(schema.fields, "", (f, path) => identities.set(f, { originPath: path }));
  identify();

  return {
    get schema() {
      return schema;
    },
    set schema(s) {
      schema = s;
    },
    get baseline() {
      return baseline;
    },
    set baseline(b) {
      baseline = b;
    },
    get version() {
      return version;
    },
    set version(v) {
      version = v;
    },
    get dirty() {
      return canonicalJson(this.compact()) !== (baseline ? canonicalJson(compacted(baseline)) : start);
    },
    identityOf: (f) => identities.get(f),
    forget: (f) => void identities.delete(f),
    renames() {
      const out: Record<string, string> = {};
      // Keyed by the identity's path, in old names all the way down, as the server reads them.
      walk(schema.fields, "", (f) => {
        const id = identities.get(f);
        if (id && f.name !== id.originPath.split(".").at(-1)) out[id.originPath] = f.name as string;
      });
      return out;
    },
    set(target, key, value, fallback) {
      if (value !== undefined && canonicalJson(value) !== canonicalJson(fallback)) {
        target[key] = value;
        return;
      }
      delete target[key];
      const links = chain(schema, target) ?? [];
      // Up from `target`: an object left empty goes, until a list (a field, a tab) or the schema.
      for (let i = links.length - 1, obj: object = target; i >= 0; i--) {
        const [parent, k] = links[i];
        if (Array.isArray(parent) || Object.keys(obj).length > 0) break;
        delete (parent as Obj)[k as string];
        obj = parent;
      }
    },
    duplicate: (f) => $state.snapshot(f) as Field,
    remove(list, index) {
      const r = { field: list.splice(index, 1)[0], list, index };
      removed.push(r);
      return r;
    },
    restore(r) {
      r.list.splice(Math.min(r.index, r.list.length), 0, r.field);
      const i = removed.findIndex((x) => x.field === r.field);
      if (i >= 0) removed.splice(i, 1);
    },
    get removed() {
      return removed;
    },
    rebase(e) {
      schema = structuredClone(e.schema);
      baseline = structuredClone(e.schema);
      version = e.schemaVersion;
      removed.length = 0;
      identify();
    },
    compact: () => compacted($state.snapshot(schema) as Schema),
  };
}
