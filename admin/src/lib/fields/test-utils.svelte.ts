import { render } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import type { Field } from "#lib/session.svelte.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { FORM, type FormContext } from "./props.ts";
import { editorFor } from "./registry.ts";

type Options = {
  readOnly?: boolean;
  errors?: string[];
  mode?: FormContext["mode"];
  links?: LinkCache;
  fields?: Field[];
  timeZone?: string;
};

/** Renders the editor `editorFor` picks for a field named `f` of `type`, bound to a value the
 * test reads back with `emitted()`. */
export function renderField(type: string, extra: Record<string, unknown> = {}, value?: unknown, opts: Options = {}) {
  const field: Field = { name: "f", type, label: "Thing", ...extra };
  let current = $state(value);
  const props = {
    field,
    path: "f",
    get value() {
      return current;
    },
    set value(v: unknown) {
      current = v;
    },
    readOnly: opts.readOnly ?? false,
    errors: opts.errors ?? [],
    access: { create: true, update: true },
    ...(opts.timeZone ? { timeZone: opts.timeZone } : {}),
  };
  const invalid = new SvelteMap<string, string>();
  const context = new SvelteMap([[FORM, { mode: opts.mode ?? "edit", links: opts.links ?? new SvelteMap(), fields: opts.fields ?? [], invalid }]]);
  const editor = editorFor(field);
  if (!editor) throw new Error(`no editor for ${type}`);
  const result = render(editor, { props, context });
  return {
    ...result,
    emitted: () => $state.snapshot(current),
    /** What the editor told the form it couldn't read, by path. */
    invalid,
    set: (v: unknown) => (current = v),
  };
}
