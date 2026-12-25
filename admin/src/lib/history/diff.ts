import "./text.ts";
import { zonedTime } from "#lib/edit/state.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { t } from "#lib/i18n/t.ts";
import { plainText } from "#lib/richtext/normalise.ts";
import { blockLabel, resolveBlocks, rowTitle, type Block } from "#lib/schema/blocks.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { optionLabel } from "#lib/list/columns.ts";
import { fieldLabel } from "#lib/schema/labels.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { wordDiff, type Part } from "./words.ts";

type Obj = Record<string, unknown>;

/** One change as the server's diff gives it: a dotted data path, with a row's index in it. */
export type Change = { path: string; op: "added" | "removed" | "changed"; before: unknown; after: unknown; rowId: string | null };
export type DiffRow = {
  label: string;
  known: boolean;
  op: Change["op"];
  kind: "value" | "rich" | "json" | "row" | "reorder";
  before: string;
  after: string;
  parts?: Part[] | null;
  formatOnly?: boolean;
  full?: { before: string; after: string };
};

export const MAX_JSON = 2000;

/** Where a path ends: at a field, or at a row of a list field. */
type End = { field: Field; row?: { n: number; blocks?: Block[] } };
type Walked = { text: string; known: boolean; end?: End };

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isList = (f: Field) => f.type === "array" || f.type === "blocks";

/** The value at dotted `path` in `doc`. */
const at = (doc: unknown, path: string): unknown =>
  path.split(".").reduce<unknown>((v, k) => (Array.isArray(v) ? v[Number(k)] : isObj(v) ? v[k] : undefined), doc);

function walk(fields: Field[], path: string, schemas: SchemaEntry[], rowAt: (path: string) => unknown): Walked {
  const segs = path.split(".");
  const unknown = { text: path, known: false };
  const labels: string[] = [];
  let here = dataFields(fields);
  let end: End | undefined;
  for (let i = 0; i < segs.length; ) {
    const f = here.find((x) => x.name === segs[i]);
    if (!f) return unknown;
    labels.push(fieldLabel(f));
    end = { field: f };
    i++;
    if (f.type === "group") here = f.fields ?? [];
    else if (!isList(f) || i === segs.length) {
      if (i < segs.length) return unknown;
    } else {
      if (!/^\d+$/.test(segs[i])) return unknown;
      const n = Number(segs[i]) + 1;
      const row = rowAt(segs.slice(0, ++i).join("."));
      if (f.type === "array") {
        labels.push(t("rows.row", { n }));
        here = f.fields ?? [];
        end = { field: f, row: { n } };
        continue;
      }
      // Blocks resolve where the field sits: its data path without row indices.
      const blocks = resolveBlocks(f, schemas, segs.slice(0, i - 1).filter((s) => !/^\d+$/.test(s)).join(".")).map((b) => ({ ...b, fields: dataFields(b.fields) }));
      const b = blocks.find((b) => b.slug === (row as Obj | undefined)?.blockType);
      labels.push(b ? t("rows.blockName", { title: blockLabel(b), n }) : t("rows.row", { n }));
      // Without the row (P27) a field inside it is looked for in every block type; the first
      // type with that name wins, so two types sharing a name may give the other's label.
      here = b ? b.fields : blocks.flatMap((b) => b.fields);
      end = { field: f, row: { n, blocks } };
    }
  }
  return { text: labels.reduce((parent, child) => t("history.path", { parent, child })), known: true, end };
}

/** The label of the field or row at data path `path`: "SEO › Title", "Layout › Hero (row 2)".
 * A block row needs `doc` to know its type; without it the row reads "Row {n}". */
export function labelFor(fields: Field[], path: string, schemas: SchemaEntry[], doc?: Record<string, unknown>): { text: string; known: boolean } {
  const { text, known } = walk(fields, path, schemas, (p) => at(doc, p));
  return { text, known };
}

const none = () => t("history.none");
const cut = (s: string) => (s.length > MAX_JSON ? `${s.slice(0, MAX_JSON)}…` : s);

/** `v` of `field` as a person reads it. */
function show(field: Field | undefined, v: unknown, links: LinkCache, zone: string): string {
  if (v == null) return none();
  if (Array.isArray(v)) return v.map((x) => show(field, x, links, zone)).join(", ");
  switch (field?.type) {
    case "boolean":
    case "checkbox":
      return v ? t("list.yes") : t("list.no");
    case "relationship":
    case "upload": {
      // A polymorphic link is `{ relationTo, value }`; a plain one is its id.
      const [to, id] = isObj(v) ? [[v.relationTo], v.value] : [[field.relationTo].flat(), v];
      const hit = to.map((c) => links.get(`${c}:${id}`)).find(Boolean);
      return hit?.title ?? String(id);
    }
    case "select":
    case "radio":
      return optionLabel(field, v);
    case "date":
      if (typeof v === "string") return zonedTime(v, zone);
  }
  return typeof v === "string" ? v : typeof v === "object" ? JSON.stringify(v) : String(v);
}

/** The server's `changes` as rows to show (D5), against the newer side `after`. */
export function rowsOf(fields: Field[], changes: Change[], ctx: { after: Record<string, unknown>; links: LinkCache; schemas: SchemaEntry[]; zone: string }): DiffRow[] {
  const { links, schemas, zone } = ctx;
  return changes.map((c) => {
    // A removed row is only in `before`, at the index the path gives.
    const w = walk(fields, c.path, schemas, (p) => (p === c.path && c.op === "removed" ? c.before : at(ctx.after, p)));
    const base = { label: w.text, known: w.known, op: c.op };
    const field = w.end?.field;
    const row = w.end?.row;
    if (row) {
      const title = (r: unknown) => (r == null ? none() : row.blocks ? rowTitle(row.blocks, r) : t("rows.row", { n: row.n }));
      return { ...base, kind: "row", before: title(c.before), after: title(c.after) };
    }
    if (field && isList(field) && Array.isArray(c.before) && Array.isArray(c.after)) {
      // Rows only moved: both sides are row ids, `before` in the old order.
      const old = c.before as unknown[];
      const list = at(ctx.after, c.path);
      const blocks = field.type === "blocks" ? resolveBlocks(field, schemas, c.path.replace(/\.\d+(?=\.|$)/g, "")) : undefined;
      // `before` lists kept rows only: number each by its place in the old list, around the
      // rows this same change removed (each a `removed` change at `path.{old index}`).
      const gone = new Set(
        changes
          .filter((x) => x.op === "removed" && x.path.startsWith(`${c.path}.`) && /^\d+$/.test(x.path.slice(c.path.length + 1)))
          .map((x) => Number(x.path.slice(c.path.length + 1))),
      );
      const spots: number[] = [];
      for (let j = 0; spots.length < old.length; j++) if (!gone.has(j)) spots.push(j);
      const titles = old.map((id, k) => {
        const r = Array.isArray(list) ? list.find((r) => isObj(r) && id != null && r.id === id) : undefined;
        return blocks && r ? rowTitle(blocks, r) : t("rows.row", { n: spots[k] + 1 });
      });
      // Each entry takes the first unused place with its id, so rows without one (null) keep theirs.
      const used = old.map(() => false);
      const place = (id: unknown) => {
        const k = old.findIndex((x, j) => !used[j] && x === id);
        if (k >= 0) used[k] = true;
        return titles[k] ?? String(id);
      };
      return { ...base, kind: "reorder", before: titles.join(", "), after: c.after.map(place).join(", ") };
    }
    if (field?.type === "richText") {
      const [b, a] = [plainText(c.before), plainText(c.after)];
      return {
        ...base,
        kind: "rich",
        before: c.before == null ? none() : b,
        after: c.after == null ? none() : a,
        parts: wordDiff(b, a),
        formatOnly: c.op === "changed" && b === a,
      };
    }
    // JSON and points, a group or list held whole when its value isn't the shape the schema
    // says, and an object at a path the schema no longer has.
    const whole = field ? ["json", "point", "group", "array", "blocks"].includes(field.type) : [c.before, c.after].some((v) => typeof v === "object" && v !== null);
    if (whole) {
      const [b, a] = [c.before == null ? none() : JSON.stringify(c.before), c.after == null ? none() : JSON.stringify(c.after)];
      const long = b.length > MAX_JSON || a.length > MAX_JSON;
      return { ...base, kind: "json", before: cut(b), after: cut(a), ...(long ? { full: { before: b, after: a } } : {}) };
    }
    return { ...base, kind: "value", before: show(field, c.before, links, zone), after: show(field, c.after, links, zone) };
  });
}
