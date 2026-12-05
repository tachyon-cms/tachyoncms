import { fieldLabel } from "#lib/schema/labels.ts";
import type { Field } from "#lib/session.svelte.ts";
import { blockFields, conditionHolds, join, type ListAt, locate, read } from "./conditions.ts";

type Obj = Record<string, unknown>;
type Tab = NonNullable<Field["tabs"]>[number];

/** What has to open to show a field: a collapsible or a tab (the schema's own objects, as the
 * form draws them), or a list row or rich text node by its data path (`blocks.2`). */
export type Container = Field | Tab | string;

/** Where a data path shows: the field drawn for it, that field's data path, and the containers
 * around it, outermost first. */
export type Placed = { field: Field; path: string; containers: Container[] };

type Where = { doc: Obj; prefix?: string; name?: string; lists?: ListAt[] };

/** The field among `fields` (as drawn: what's hidden by a condition doesn't count) that shows the
 * data path `path`. A path into a field's value (`tags.1`, `point.0`) is that field's. */
export function place(fields: Field[], path: string, where: Where): Placed | undefined {
  const { doc, prefix = "", name = prefix, lists = [] } = where;
  for (const f of fields) {
    if (!conditionHolds(f, lists, doc)) continue;
    if (f.type === "row" || f.type === "collapsible") {
      const r = place(f.fields ?? [], path, where);
      if (r && f.type === "collapsible") r.containers.unshift(f);
      if (r) return r;
      continue;
    }
    if (f.type === "tabs") {
      for (const t of f.tabs ?? []) {
        const r = place(t.fields, path, t.name ? { doc, lists, prefix: join(prefix, t.name), name: join(name, t.name) } : where);
        if (r) return (r.containers.unshift(t), r);
      }
      continue;
    }
    if (!f.name) continue;
    const [p, n] = [join(prefix, f.name), join(name, f.name)];
    if (path !== p && !path.startsWith(`${p}.`)) continue;
    const own: Placed = { field: f, path: p, containers: [] };
    if (path === p) return own;
    const rest = path.slice(p.length + 1).split(".");
    if (f.type === "group") return place(f.fields ?? [], path, { doc, lists, prefix: p, name: n });
    if (f.type === "array" || f.type === "blocks") {
      const row = join(p, rest[0]);
      const inner = f.type === "array" ? f.fields : blockFields(f, (read(doc, row) as Obj | undefined)?.blockType, n);
      const r = inner && place(inner, path, { doc, prefix: row, name: n, lists: [...lists, { name: n, row }] });
      return r ? (r.containers.unshift(row), r) : own;
    }
    if (f.type === "richText") {
      let i = 0;
      while (rest[i] === "content" && rest[i + 1] != null) i += 2;
      if (!i || rest[i] !== "attrs" || rest[i + 1] !== "fields") return own;
      const at = join(p, rest.slice(0, i).join("."));
      const node = read(doc, at) as Obj | undefined;
      const attrs = (node?.attrs ?? {}) as Obj;
      const nodes = (f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections;
      const inner =
        node?.type === "block"
          ? blockFields(f, attrs.blockType, n)
          : node?.type === "upload" && typeof attrs.relationTo === "string"
            ? nodes?.[attrs.relationTo]?.fields
            : undefined;
      const row = join(at, "attrs.fields");
      const r = inner && place(inner, path, { doc, prefix: row, name: n, lists: [...lists, { name: n, row }] });
      return r ? (r.containers.unshift(at), r) : own;
    }
    return own;
  }
  return undefined;
}

export type SummaryItem = { label: string; message: string; target?: string };

/** A refused save's errors (or the form's own checks) mapped onto the form as drawn (D13): the
 * messages by the data path of the field showing them, the containers to open, and the summary,
 * each item a link (`target`) to its field. A path no drawn field shows (hidden by a condition or
 * `admin.hidden`, unreadable, or none, as the hidden-fields sentence has) is listed by its
 * field's label in `schema` when known, else as written. */
export function mapErrors(
  errors: { path: string; message: string }[],
  fields: Field[],
  { doc, schema }: { doc: Obj; schema: Field[] },
): { byPath: Map<string, string[]>; open: Set<Container>; summary: SummaryItem[] } {
  const byPath = new Map<string, string[]>();
  const open = new Set<Container>();
  const summary: SummaryItem[] = [];
  for (const { path, message } of errors) {
    const at = path ? place(fields, path, { doc }) : undefined;
    if (!at) {
      const known = path ? locate(schema, path, doc)?.field : undefined;
      summary.push({ label: known ? fieldLabel(known) : path, message });
      continue;
    }
    byPath.set(at.path, [...(byPath.get(at.path) ?? []), message]);
    for (const c of at.containers) open.add(c);
    summary.push({ label: fieldLabel(at.field), message, target: at.path });
  }
  return { byPath, open, summary };
}
