import type { Form } from "#lib/form/form.svelte.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { fieldLabel } from "#lib/schema/labels.ts";

type Obj = Record<string, unknown>;
export type StaleChoice = "reload" | "mine" | "keep";
export type StaleOutcome<T> =
  | { outcome: "retried" | "mine"; value: T; doc: Obj }
  | { outcome: "reloaded" | "kept"; doc: Obj };

/** A write refused as stale (409 `stale`, D15): the document is read again. When nothing stored
 * differs from what this form last loaded or saved, only the time moved (a scheduled publish
 * ran, a publish from another tab), so `retry` runs once on the new time, silently. Otherwise
 * `ask` gets the labels of the fields that changed there, split by whether this form changed
 * them too: "mine" sends only this form's changes again on the new time, so their changes to
 * the other fields stay and the shared ones become this form's; "reload" and "keep" are the
 * caller's. */
export async function onStale<T>(
  form: Form,
  refetch: () => Promise<Obj>,
  retry: () => Promise<T>,
  ask: (changed: { theirs: string[]; both: string[] }, doc: Obj) => Promise<StaleChoice>,
): Promise<StaleOutcome<T>> {
  const doc = await refetch();
  const changed = form.differs(doc);
  const at = typeof doc.updatedAt === "string" ? doc.updatedAt : null;
  if (!changed.length && at) {
    form.rebase(at);
    return { outcome: "retried", value: await retry(), doc };
  }
  const top = dataFields(form.fields);
  const label = (n: string) => fieldLabel(top.find((f) => f.name === n) ?? { name: n });
  const mine = new Set(Object.keys(form.patch()));
  const choice = await ask(
    {
      theirs: changed.filter((n) => !mine.has(n)).map(label),
      both: changed.filter((n) => mine.has(n)).map(label),
    },
    doc,
  );
  if (choice === "mine" && at) {
    form.rebase(at);
    return { outcome: "mine", value: await retry(), doc };
  }
  return { outcome: choice === "reload" ? "reloaded" : "kept", doc };
}
