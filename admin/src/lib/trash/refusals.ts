// Only RestoreProblem, loaded when a restore is refused, imports this: labelFor brings the
// history text and diff code, which the list's chunk mustn't carry.
import { labelFor } from "#lib/history/diff.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";

export type Refusal = { label: string; known: boolean; copy: "draft" | "published" | null; message: string };

const COPIES = [
  ["the draft: ", "draft"],
  ["the published copy: ", "published"],
] as const;

/** A restore's refusals as RestoreProblem lists them: the field's label and which copy each is
 * about, its prefix turned into that tag [R2]. A prefix it doesn't know stays in the sentence. */
export function refusals(fields: Field[], errors: { path: string; message: string }[], schemas: SchemaEntry[]): Refusal[] {
  return errors.map(({ path, message }) => {
    const { text, known } = labelFor(fields, path, schemas);
    const hit = COPIES.find(([prefix]) => message.startsWith(prefix));
    return { label: text, known, copy: hit?.[1] ?? null, message: hit ? message.slice(hit[0].length) : message };
  });
}
