import { SvelteMap } from "svelte/reactivity";
import type { SchemaEntry } from "#lib/session.svelte.ts";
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
  /** Takes a write's answer as the new baseline and `updatedAt`. */
  markSaved(answer: Obj): void;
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
  const dirty = $derived(Object.keys(patch()).length > 0);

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
    markSaved(answer) {
      // Only the id: the caller can't read what they wrote, so what they sent stands.
      if (typeof answer.updatedAt !== "string") {
        baseline = $state.snapshot(values) as Obj;
        return;
      }
      // shortcut: a change typed while the save was in flight is replaced; autosave (D15) must keep it.
      baseline = writable(answer);
      values = structuredClone(baseline);
      updatedAt = answer.updatedAt;
    },
  };
}
