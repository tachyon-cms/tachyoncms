import type { Field } from "#lib/session.svelte.ts";
import { formContext, type FormContext } from "./props.ts";

/** Tells the form, while `problem` gives a message, that the entry at `path` can't be saved.
 * Call from a component's script. */
export function reportInvalid(path: () => string, problem: () => string) {
  const { invalid } = formContext();
  const owner = {};
  $effect(() => {
    const [p, message] = [path(), problem()];
    if (!message) return;
    invalid.set(p, { message, owner });
    // Rows that swap paths re-run one after the other; neither may remove what the other set.
    return () => {
      if (invalid.get(p)?.owner === owner) invalid.delete(p);
    };
  });
}

/** What stops a save, in field order: each field's unread entries, at any depth and in row
 * order, then what `check` says of its value unless the field's own entry wasn't read (its
 * value is the old one); then the unread entries under no field given. */
export function failuresOf(fields: Field[], invalid: FormContext["invalid"], check: (f: Field) => string | null | undefined) {
  const unread = [...invalid].map(([path, e]) => ({ path, message: e.message, top: path.split(".")[0] }));
  const found: { path: string; message: string }[] = [];
  for (const f of fields) {
    const mine = unread.filter((e) => e.top === f.name).sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
    const why = mine.some((e) => e.path === f.name) ? undefined : check(f);
    found.push(...mine.map(({ path, message }) => ({ path, message })), ...(why ? [{ path: f.name!, message: why }] : []));
  }
  const rest = unread.filter((e) => !fields.some((f) => f.name === e.top));
  return [...found, ...rest.map(({ path, message }) => ({ path, message }))];
}
