import type { Form } from "#lib/form/form.svelte.ts";
import { plainText } from "#lib/richtext/normalise.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { fieldLabel } from "#lib/schema/labels.ts";
import type { Field } from "#lib/session.svelte.ts";

/** The form's unsaved changes as plain text, for "Copy my changes" (D9): a "{label}: {value}"
 * line per top-level field that differs from the last save. */
export function changedText(form: Form, fields: Field[]): string {
  const byName = new Map(dataFields(fields).map((f) => [f.name, f]));
  return Object.keys(form.patch())
    .map((name) => {
      const f = byName.get(name);
      const v = form.values[name];
      // A cleared value has no wording of its own: the label stands alone.
      const text = typeof v === "string" ? v : v == null ? "" : f?.type === "richText" ? plainText(v) : JSON.stringify(v);
      return text ? `${fieldLabel(f ?? { name })}: ${text}` : `${fieldLabel(f ?? { name })}:`;
    })
    .join("\n");
}
