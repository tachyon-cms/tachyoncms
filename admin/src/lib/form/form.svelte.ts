import { SvelteMap } from "svelte/reactivity";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import { canonicalJson } from "./canonical.ts";
import { buildPatch } from "./patch.ts";
import { applyDefaults, type LinkCache, toWritable } from "./values.ts";

type Obj = Record<string, unknown>;
type FieldAnswers = { create?: boolean; update?: boolean };

export type Form = {
  /** What the editors show and change. */
  values: Obj;
  /** What was last loaded or saved, as `values` held it then. */
  readonly baseline: Obj;
  readonly dirty: boolean;
  /** Error messages by data path. */
  errors: Record<string, string>;
  /** The document's `updatedAt` as last loaded or saved, for `Tachyon-If-Updated-At`. */
  readonly updatedAt: string | null;
  /** Titles and thumbnails of the documents the links point at. */
  readonly links: LinkCache;
  /** What a save sends now (D13). */
  patch(): Obj;
  /** The values as a save sends them, taken when it starts; hand them back to `markSaved`. */
  beginSave(): Obj;
  /** Takes a write's answer as the new baseline and `updatedAt`, keeping whatever was changed
   * since `sent` was taken. An answer of only the id (the caller can't read what they wrote)
   * is followed by `refetch`, which reads the document again. */
  markSaved(answer: Obj, sent: Obj, refetch?: () => Promise<Obj>): Promise<void>;
};

/** The form for one document (D13). Edit: `loaded` is the `depth=1` read. Create: the defaults,
 * over `loaded` when given. `fieldAccess` is the `fields` map of the access answer; without
 * it every field may be written. */
export function createForm(entry: SchemaEntry, loaded: Obj | null, mode: "create" | "edit", fieldAccess?: Record<string, FieldAnswers>): Form {
  const fields = [...entry.schema.fields, ...entry.dataOnly];
  const links: LinkCache = new SvelteMap();
  const writable = (doc: Obj) => toWritable(fields, doc, links);
  const start = mode === "create" ? applyDefaults(fields, writable(loaded ?? {})) : writable(loaded ?? {});
  const action = mode === "create" ? "create" : "update";
  const may = fieldAccess && ((path: string) => Object.hasOwn(fieldAccess, path) && fieldAccess[path][action] === true);

  let values = $state(structuredClone(start));
  let baseline = $state.raw(start);
  let updatedAt = $state(mode === "edit" && typeof loaded?.updatedAt === "string" ? loaded.updatedAt : null);
  const errors = $state<Record<string, string>>({});
  const patch = () => buildPatch(fields, baseline, $state.snapshot(values) as Obj, may);
  // shortcut: every change rebuilds the whole patch; revisit if long rich text lags (19.x).
  const dirty = $derived(Object.keys(patch()).length > 0);
  const names = dataFields(fields).flatMap((f) => (f.name ? [f.name] : []));

  /** `saved` as the new baseline. A field changed since `sent` was taken keeps its change, so
   * what was typed during the save stays, and stays dirty. */
  function settle(saved: Obj, sent: Obj) {
    const kept = names.filter((n) => canonicalJson(values[n]) !== canonicalJson(sent[n]));
    const next: Obj = structuredClone(saved);
    for (const n of kept) next[n] = $state.snapshot(values[n]);
    baseline = saved;
    values = next;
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
    errors,
    get updatedAt() {
      return updatedAt;
    },
    links,
    patch,
    beginSave: () => $state.snapshot(values) as Obj,
    async markSaved(answer, sent, refetch) {
      let doc = answer;
      if (typeof doc.updatedAt !== "string") {
        try {
          doc = refetch ? await refetch() : {};
        } catch {
          doc = {};
        }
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
