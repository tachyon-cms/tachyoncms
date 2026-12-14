import { render } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { type Field, session } from "#lib/session.svelte.ts";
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
  path?: string;
  /** Shared by editors rendered side by side, as a form's are. */
  invalid?: FormContext["invalid"];
  fieldState?: FormContext["fieldState"];
  /** The value is the whole document, which conditions read. */
  doc?: boolean;
  /** The rest of the form's context. */
  context?: Partial<FormContext>;
};

/** Renders the editor `editorFor` picks for a field named `f` of `type`, bound to a value the
 * test reads back with `emitted()`. */
export function renderField(type: string, extra: Record<string, unknown> = {}, value?: unknown, opts: Options = {}) {
  let field: Field = $state({ name: "f", type, label: "Thing", ...extra });
  let current = $state(value);
  let path = $state(opts.path ?? "f");
  const props = {
    get field() {
      return field;
    },
    get path() {
      return path;
    },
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
  const invalid: FormContext["invalid"] = opts.invalid ?? new SvelteMap();
  const form: FormContext = {
    mode: opts.mode ?? "edit",
    links: opts.links ?? new SvelteMap(),
    fields: opts.fields ?? [],
    // As step 1's screens hold it; read when asked, since a test may set the session's after.
    get schemas() {
      // eslint-disable-next-line no-restricted-syntax -- a test's form stands for step 1's screens, which hold the session's.
      return session.schemas;
    },
    invalid,
    fieldState: opts.fieldState,
    doc: opts.doc ? () => current as Record<string, unknown> : undefined,
    ...opts.context,
  };
  const context = new SvelteMap([[FORM, form]]);
  const editor = editorFor(field);
  if (!editor) throw new Error(`no editor for ${type}`);
  const result = render(editor, { props, context });
  return {
    ...result,
    emitted: () => $state.snapshot(current),
    /** What the editor told the form it couldn't read, by path. */
    invalid,
    set: (v: unknown) => (current = v),
    setPath: (p: string) => (path = p),
    /** The field's schema changed, as when the schemas are read again. */
    setField: (f: Field) => (field = f),
    /** The field as the editor got it. */
    field: () => field,
  };
}
