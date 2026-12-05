import type { Field } from "#lib/session.svelte.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { joinPath } from "./layout.ts";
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

/** What stops a save, in field order: each data field's unread entries, at any depth and in row
 * order, then what `check` says of its value (given its data path) unless the field's own entry
 * wasn't read (its value is the old one); then the unread entries under no field given. Rows,
 * collapsibles and tabs in `fields` dissolve; groups and named tabs are walked to their leaves. */
export function failuresOf(
  fields: Field[],
  invalid: FormContext["invalid"],
  check: (f: Field, path: string) => string | null | undefined,
) {
  const unread = [...invalid].map(([path, e]) => ({ path, message: e.message, taken: false }));
  const found: { path: string; message: string }[] = [];
  const visit = (level: Field[], prefix: string) => {
    for (const f of level) {
      if (!f.name) continue;
      const path = joinPath(prefix, f.name);
      if (f.type === "group") {
        visit(f.fields ?? [], path);
        continue;
      }
      const mine = unread
        .filter((e) => !e.taken && (e.path === path || e.path.startsWith(`${path}.`)))
        .sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
      for (const e of mine) e.taken = true;
      const why = mine.some((e) => e.path === path) ? undefined : check(f, path);
      found.push(...mine.map(({ path, message }) => ({ path, message })), ...(why ? [{ path, message: why }] : []));
    }
  };
  visit(dataFields(fields), "");
  return [...found, ...unread.filter((e) => !e.taken).map(({ path, message }) => ({ path, message }))];
}
