import { canonicalJson } from "#lib/form/canonical.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;

/** Where a field loaded from the server was: its data path with the old names, naming block
 * types and rich text upload nodes (`layout.hero.heading`, `body.@media.caption`). */
export type Identity = { originPath: string };
/** A field taken out of `list` at `index`, between `prev` and `next`, kept so it can be put
 * back. */
export type Removed = { field: Field; list: Field[]; index: number; prev: Field | null; next: Field | null };

/** What each reference in the schema was last bound to (`bindRefs`), by the object holding it
 * and its key there: its text then and the field it named. */
export type RefMemory = WeakMap<object, Map<string, { text: string; field: Field }>>;

export type Draft = {
  /** The stored JSON, edited in place. */
  schema: Schema;
  /** What was loaded or last saved; `null` for a content type not created yet. */
  baseline: Schema | null;
  version: number;
  readonly dirty: boolean;
  identityOf(f: Field): Identity | undefined;
  /** Drops the identity of `f` and of every field under it, so a save treats them as new (a
   * move across levels). */
  forget(f: Field): void;
  /** Old path to new name, for every loaded field whose name changed (D3). */
  renames(): Record<string, string>;
  /** The fields and named tabs that are stored ones where they stand: moved to another data
   * level, a field isn't, until it's moved back. */
  kept(): Set<object>;
  /** Each named field's and tab's data path in the stored names: a stored one's old path, a new
   * one's under its parent's old path. What the server matches stored values by. */
  oldPaths(): Map<object, string>;
  /** Writes `target[key]`, or removes it when `value` is `undefined` or equals `fallback`. Pass
   * `fallback` only where the server's compact form leaves a default out: a field's keys holding
   * `false` or `null`, and a field's `admin`. A field's, tab's or block's `admin` left empty goes
   * too; any other object stays, since an empty `upload` or `versions` means on. A value
   * replaces what's there, so `set(f, "admin", {…})` must carry the keys `f.admin` had. */
  set(target: Obj, key: string, value: unknown, fallback?: unknown): void;
  /** A copy of `f` with no identity: a new field. */
  duplicate(f: Field): Field;
  remove(list: Field[], index: number): Removed;
  restore(r: Removed): void;
  removed: Removed[];
  /** This draft's reference memory for renames; a rebase starts it afresh. */
  readonly refMemory: RefMemory;
  /** Takes `entry` as the loaded schema: the new draft, baseline and version. */
  rebase(entry: SchemaEntry): void;
  /** Takes `entry` as the baseline and version, keeping this draft. A field whose old path
   * isn't in theirs loses its identity, so it reviews as an add and theirs as a removal. */
  adopt(entry: SchemaEntry): void;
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

/** Each named field and tab under `fields` with its data path, as identities name them. */
export function dataPaths(fields: Field[]): Map<object, string> {
  // A fresh value each call, read once: nothing reacts to it changing.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  const out = new Map<object, string>();
  walk(fields, "", (f, path) => out.set(f, path));
  return out;
}

/** Calls `visit` with each field or tab whose identity still counts: it sits under the parent
 * its old path names (`oldPrefix`, in old names). One moved to another data level is new there,
 * and so is everything under it. */
function walkOld(fields: Field[], oldPrefix: string | null, visit: (f: Obj, id: Identity) => void) {
  const at = (f: Obj, prefix: string | null) => {
    const id = identities.get(f);
    if (!f.name || !id || prefix === null || id.originPath !== join(prefix, id.originPath.split(".").at(-1) as string)) return null;
    visit(f, id);
    return id.originPath;
  };
  for (const f of fields) {
    if (f.type === "tabs") {
      for (const tab of f.tabs ?? []) walkOld(tab.fields ?? [], tab.name ? at(tab, oldPrefix) : oldPrefix, visit);
      continue;
    }
    const old = f.name ? at(f, oldPrefix) : oldPrefix;
    if (Array.isArray(f.fields)) walkOld(f.fields, old, visit);
    if (f.type !== "blocks" && f.type !== "richText") continue;
    const under = (key: string) => (old === null ? null : join(old, key));
    for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
      if (typeof b.slug === "string" && Array.isArray(b.fields)) walkOld(b.fields as Field[], under(b.slug), visit);
    const nodes = isObj(f.upload) && isObj(f.upload.collections) ? f.upload.collections : {};
    for (const [c, n] of Object.entries(nodes)) if (isObj(n) && Array.isArray(n.fields)) walkOld(n.fields as Field[], under(`@${c}`), visit);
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

/** As the server's `compact_fields` (schema.rs): drops `null`, `false` (but a preview turned
 * off), an empty `name`, an empty rich text `relationTo` or `blocks`, admin options at their
 * default, an empty `admin`. */
function compactFields(fields: unknown) {
  if (!Array.isArray(fields)) return;
  for (const f of fields) {
    if (!isObj(f)) continue;
    for (const [key, v] of Object.entries(f)) {
      const keep =
        key === "default" || key === "options" || key === "displayPreview"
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
  // A fresh schema carries its own `kind`: the server writes the default one, compact() doesn't.
  let baseline = $state.raw<Schema | null>(null);
  // `baseline` compacted, as `dirty` compares it; `null` while there's nothing saved to lose to.
  let baselineJson = $state.raw<string | null>(null);
  const setBaseline = (b: Schema | null) => {
    baseline = b;
    baselineJson = b ? canonicalJson(compacted(b)) : null;
  };
  setBaseline(entry ? structuredClone(entry.schema) : null);
  let version = $state(entry?.schemaVersion ?? 0);
  const removed: Removed[] = $state([]);
  let refMemory: RefMemory = new WeakMap();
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
      setBaseline(b);
    },
    get version() {
      return version;
    },
    set version(v) {
      version = v;
    },
    get dirty() {
      return baselineJson === null || canonicalJson(this.compact()) !== baselineJson;
    },
    identityOf: (f) => identities.get(f),
    forget: (f) => walk([f], "", (x) => void identities.delete(x)),
    renames() {
      const out: Record<string, string> = {};
      walkOld(schema.fields, "", (f, id) => {
        if (f.name !== id.originPath.split(".").at(-1)) out[id.originPath] = f.name as string;
      });
      return out;
    },
    kept() {
      // eslint-disable-next-line svelte/prefer-svelte-reactivity -- a fresh value each call
      const out = new Set<object>();
      walkOld(schema.fields, "", (f) => out.add(f));
      return out;
    },
    oldPaths() {
      const kept = this.kept();
      // eslint-disable-next-line svelte/prefer-svelte-reactivity -- a fresh value each call
      const out = new Map<object, string>();
      const at = (f: Obj, prefix: string) => {
        const old = kept.has(f) ? (identities.get(f) as Identity).originPath : join(prefix, f.name as string);
        out.set(f, old);
        return old;
      };
      const go = (fields: Field[], prefix: string) => {
        for (const f of fields) {
          if (f.type === "tabs") {
            for (const tab of f.tabs ?? []) go(tab.fields ?? [], tab.name ? at(tab, prefix) : prefix);
            continue;
          }
          const old = f.name ? at(f, prefix) : prefix;
          if (Array.isArray(f.fields)) go(f.fields, old);
          if (f.type !== "blocks" && f.type !== "richText") continue;
          for (const b of (Array.isArray(f.blocks) ? f.blocks : []) as Obj[])
            if (typeof b.slug === "string" && Array.isArray(b.fields)) go(b.fields as Field[], join(old, b.slug));
          const nodes = isObj(f.upload) && isObj(f.upload.collections) ? f.upload.collections : {};
          for (const [c, n] of Object.entries(nodes)) if (isObj(n) && Array.isArray(n.fields)) go(n.fields as Field[], join(old, `@${c}`));
        }
      };
      go(schema.fields, "");
      return out;
    },
    set(target, key, value, fallback) {
      const links = chain(schema, target);
      if (!links) throw new Error("set: the target isn't part of this draft");
      if (value !== undefined && canonicalJson(value) !== canonicalJson(fallback)) {
        target[key] = value;
        return;
      }
      delete target[key];
      // A field's, tab's or block's `admin` left empty: the server's compact form drops it.
      const [owner, k] = links.at(-1) ?? [];
      if (k === "admin" && owner !== schema && Object.keys(target).length === 0) delete (owner as Obj).admin;
    },
    duplicate: (f) => $state.snapshot(f) as Field,
    remove(list, index) {
      const r = { field: list.splice(index, 1)[0], list, index, prev: list[index - 1] ?? null, next: list[index] ?? null };
      removed.push(r);
      return r;
    },
    restore(r) {
      // Back before the field that followed it, else after the one before it, else by index:
      // so removals undone in any order come back as they were.
      const next = r.next ? r.list.indexOf(r.next) : -1;
      const prev = r.prev ? r.list.indexOf(r.prev) : -1;
      const at = next >= 0 ? next : prev >= 0 ? prev + 1 : r.prev === null && r.next !== null ? 0 : Math.min(r.index, r.list.length);
      r.list.splice(at, 0, r.field);
      const i = removed.findIndex((x) => x.field === r.field);
      if (i >= 0) removed.splice(i, 1);
    },
    get removed() {
      return removed;
    },
    get refMemory() {
      return refMemory;
    },
    rebase(e) {
      schema = structuredClone(e.schema);
      setBaseline(structuredClone(e.schema));
      version = e.schemaVersion;
      removed.length = 0;
      refMemory = new WeakMap();
      identify();
    },
    adopt(e) {
      setBaseline(structuredClone(e.schema));
      version = e.schemaVersion;
      const theirs: string[] = [];
      walk(e.schema.fields, "", (_, path) => theirs.push(path));
      const forgetGone = (f: Obj) => {
        const id = identities.get(f);
        if (id && !theirs.includes(id.originPath)) identities.delete(f);
      };
      walk(schema.fields, "", forgetGone);
      for (const r of removed) {
        forgetGone(r.field);
        walk([r.field], "", forgetGone);
      }
    },
    compact: () => compacted($state.snapshot(schema) as Schema),
  };
}
