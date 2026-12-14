import { SvelteMap } from "svelte/reactivity";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { canonicalJson } from "./canonical.ts";
import { buildPatch, leafPaths } from "./patch.ts";
import { applyDefaults, blockFields, type LinkCache, toWritable } from "./values.ts";

type Obj = Record<string, unknown>;
type FieldAnswers = { create?: boolean; update?: boolean };

export type Form = {
  /** What the editors show and change. */
  values: Obj;
  /** What was last loaded or saved, as `values` held it then. */
  readonly baseline: Obj;
  readonly dirty: boolean;
  /** The document's `updatedAt` as last loaded or saved, for `Tachyon-If-Updated-At`. */
  readonly updatedAt: string | null;
  /** Titles and thumbnails of the documents the links point at. */
  readonly links: LinkCache;
  /** What a save sends now (D13). */
  patch(): Obj;
  /** The values as a save sends them, taken when it starts; hand them back to `markSaved`. One
   * save at a time: the caller waits for each answer before the next save, since a save
   * started earlier carries an `updatedAt` the first answer makes stale (D15). */
  beginSave(): Obj;
  /** Takes a write's answer as the new baseline and `updatedAt`, keeping whatever was changed
   * since `sent` was taken. An answer of only the id (the caller can't read what they wrote)
   * is followed by `refetch`, which reads the document again. An answer to a save older than
   * the latest `beginSave` is ignored. */
  markSaved(answer: Obj, sent: Obj, refetch?: () => Promise<Obj>): Promise<void>;
  /** What stored values in `doc` differ from the baseline, compared as a save compares them
   * (D13): what someone else changed since this form loaded or saved. Paths as `leafPaths`
   * gives them: a group's leaves each, other fields whole. */
  differs(doc: Obj): string[];
  /** Takes `updatedAt` from a refetch, leaving values and baseline as they are, so the next
   * save is sent on the time of what was seen. */
  rebase(updatedAt: string): void;
  /** The schema's fields, with the data-only ones. */
  readonly fields: Field[];
};

/** The form for one document (D13). Edit: `loaded` is the `depth=1` read. Create: the defaults,
 * over `loaded` when given. `fieldAccess` is the `fields` map of the access answer; without
 * it every field may be written. `schemas` gives the list the form draws from (shared blocks,
 * link targets), read on each use, so the patch follows the list when it's read again. */
export function createForm(
  entry: SchemaEntry,
  loaded: Obj | null,
  mode: "create" | "edit",
  schemas: () => SchemaEntry[],
  fieldAccess?: Record<string, FieldAnswers>,
): Form {
  const fields = [...entry.schema.fields, ...entry.dataOnly];
  const links: LinkCache = new SvelteMap();
  const writable = (doc: Obj) => toWritable(fields, doc, links, schemas());
  const start = mode === "create" ? applyDefaults(fields, writable(loaded ?? {}), schemas()) : writable(loaded ?? {});
  const action = mode === "create" ? "create" : "update";
  const may = fieldAccess && ((path: string) => Object.hasOwn(fieldAccess, path) && fieldAccess[path][action] === true);

  let values = $state(structuredClone(start));
  let baseline = $state.raw(start);
  let updatedAt = $state(mode === "edit" && typeof loaded?.updatedAt === "string" ? loaded.updatedAt : null);
  const patch = () => buildPatch(fields, baseline, $state.snapshot(values) as Obj, schemas(), may);
  // shortcut: every change rebuilds the whole patch; revisit if long rich text lags (19.x).
  const dirty = $derived(Object.keys(patch()).length > 0);
  let latest: Obj | null = null;

  /** `saved` as the new baseline. What changed since `sent` was taken keeps its change, so
   * what was typed during the save stays, and stays dirty. */
  function settle(saved: Obj, sent: Obj) {
    values = keep(dataFields(fields), structuredClone(saved), $state.snapshot(values) as Obj, sent, schemas());
    baseline = saved;
  }

  return {
    get values() {
      return values;
    },
    set values(v) {
      values = v;
    },
    get baseline() {
      return baseline;
    },
    get dirty() {
      return dirty;
    },
    get updatedAt() {
      return updatedAt;
    },
    links,
    fields,
    patch,
    differs: (doc) => leafPaths(fields, buildPatch(fields, baseline, writable(doc), schemas())),
    rebase(at) {
      updatedAt = at;
    },
    beginSave: () => (latest = $state.snapshot(values) as Obj),
    async markSaved(answer, sent, refetch) {
      if (sent !== latest) return;
      let doc = answer;
      if (typeof doc.updatedAt !== "string") {
        try {
          doc = refetch ? await refetch() : {};
        } catch {
          doc = {};
        }
        if (sent !== latest) return;
      }
      if (typeof doc.updatedAt !== "string") {
        // Nothing tells us the stored updatedAt, so a precondition could only fail: none is sent.
        settle(sent, sent);
        updatedAt = null;
        return;
      }
      settle(writable(doc), sent);
      updatedAt = doc.updatedAt;
    },
  };
}

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** Writes into `saved` each value of `now` that differs from `sent`. A group merges leaf by
 * leaf, as the patch goes, so a leaf the server set in the answer isn't reverted by a sibling
 * typed during the save. */
function keep(fields: Field[], saved: Obj, now: Obj, sent: Obj, schemas: SchemaEntry[]): Obj {
  for (const f of fields) {
    const n = f.name;
    if (!n || canonicalJson(now[n]) === canonicalJson(sent[n])) continue;
    const [s, w, a] = [saved[n], now[n], sent[n]];
    if (f.type === "group" && isObj(s) && isObj(w) && isObj(a)) keep(f.fields ?? [], s, w, a, schemas);
    else saved[n] = withIds(f, w, a, s, schemas);
  }
  return saved;
}

/** A list kept from before the answer gets back the ids the answer gave the rows that went
 * without one, so the next save doesn't send them as new rows again; and so do the lists
 * inside each row, at any depth. */
function withIds(f: Field, now: unknown, sent: unknown, saved: unknown, schemas: SchemaEntry[]): unknown {
  if ((f.type !== "array" && f.type !== "blocks") || !Array.isArray(now) || !Array.isArray(sent) || !Array.isArray(saved)) return now;
  // Each id-less row sent, with the row the answer holds in its place.
  const fresh =
    sent.length === saved.length
      ? sent.flatMap((r, i) => {
          const row = saved[i];
          return isObj(r) && r.id == null && isObj(row) && row.id != null ? [[r, row] as const] : [];
        })
      : [];
  // shortcut: id-less rows are matched by order and count; a row added and another removed
  // during one save can swap ids. Upgrade to client row keys if that shows up.
  const named = now.filter((r) => isObj(r) && r.id == null).length === fresh.length;
  const byId = (list: unknown[], id: unknown) => list.find((x) => isObj(x) && x.id === id);
  let i = 0;
  return now.map((r) => {
    if (!isObj(r) || (r.id == null && !named)) return r;
    const [a, s] = r.id == null ? fresh[i++] : [byId(sent, r.id), byId(saved, r.id)];
    const row: Obj = { ...r, id: r.id ?? (s as Obj).id };
    const fields = f.type === "array" ? f.fields : blockFields(f, row.blockType, schemas);
    return isObj(a) && isObj(s) && fields ? idsIn(dataFields(fields), row, a, s, schemas) : row;
  });
}

/** `withIds` for each list in a row, through its groups. */
function idsIn(fields: Field[], now: Obj, sent: Obj, saved: Obj, schemas: SchemaEntry[]): Obj {
  const out = { ...now };
  for (const f of fields) {
    const n = f.name;
    if (!n) continue;
    const [w, a, s] = [now[n], sent[n], saved[n]];
    out[n] = f.type === "group" && isObj(w) && isObj(a) && isObj(s) ? idsIn(f.fields ?? [], w, a, s, schemas) : withIds(f, w, a, s, schemas);
  }
  return out;
}
