import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { blockFields, type ListAt, read } from "#lib/form/conditions.ts";
import { joinPath, whereConditionsHold } from "./layout.ts";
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
 * collapsibles and unnamed tabs in `fields` dissolve; groups and named tabs are walked to their leaves,
 * and lists to each row's fields, leaving out those a condition hides in that row (`doc` holds
 * the values conditions read; `schemas`, the shared blocks). */
export function failuresOf(
  fields: Field[],
  invalid: FormContext["invalid"],
  check: (f: Field, path: string) => string | null | undefined,
  schemas: SchemaEntry[],
  doc: Record<string, unknown> = {},
) {
  const unread = [...invalid].map(([path, e]) => ({ path, message: e.message, taken: false }));
  const found: { path: string; message: string }[] = [];
  const take = (pick: (path: string) => boolean) => {
    const mine = unread.filter((e) => !e.taken && pick(e.path)).sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
    for (const e of mine) e.taken = true;
    return mine;
  };
  const visit = (level: Field[], prefix: string, name: string, lists: ListAt[]) => {
    for (const f of level) {
      if (f.type === "row" || f.type === "collapsible") visit(f.fields ?? [], prefix, name, lists);
      if (f.type === "tabs")
        for (const t of f.tabs ?? [])
          visit(t.fields, t.name ? joinPath(prefix, t.name) : prefix, t.name ? joinPath(name, t.name) : name, lists);
      if (!f.name) continue;
      const [path, n] = [joinPath(prefix, f.name), joinPath(name, f.name)];
      if (f.type === "group") {
        visit(f.fields ?? [], path, n, lists);
        continue;
      }
      const list = f.type === "array" || f.type === "blocks";
      const rows = list ? read(doc, path) : undefined;
      // Each row's fields first, deepest entries in row order; then what's left under the
      // field (all of it, for anything but a list), then the field's own check.
      if (Array.isArray(rows))
        rows.forEach((row, i) => {
          const at = `${path}.${i}`;
          const type = (row as { blockType?: unknown } | null)?.blockType;
          // An inline block as drawn, layouts and their conditions kept; a shared one, resolved.
          const drawn = ((f.blocks ?? []) as { slug?: unknown; fields?: Field[] }[]).find((b) => typeof type === "string" && b.slug === type);
          const inner = f.type === "array" ? f.fields : (drawn?.fields ?? blockFields(f, type, n, schemas));
          const here = [...lists, { name: n, row: at }];
          if (inner) visit(whereConditionsHold(inner, doc, schemas, here), at, n, here);
        });
      const mine = take((p) => p === path || p.startsWith(`${path}.`));
      const why = mine.some((e) => e.path === path) ? undefined : check(f, path);
      found.push(...mine.map(({ path, message }) => ({ path, message })), ...(why ? [{ path, message: why }] : []));
    }
  };
  visit(fields, "", "", []);
  return [...found, ...unread.filter((e) => !e.taken).map(({ path, message }) => ({ path, message }))];
}
