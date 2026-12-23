import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { canonicalJson } from "./canonical.ts";
import { emptyRichText } from "./checks.ts";

type Obj = Record<string, unknown>;

/** `admin.condition` (D13): a dotted path, from the document's top, and one test. */
export type Condition = { field: string; equals?: unknown; notEquals?: unknown; in?: unknown[]; exists?: boolean };

/** A list enclosing a field: its data path without indices (`items.subs`, the path conditions
 * name it by) and the data path of the row holding the field (`items.0.subs.1`; for a rich
 * text node, `body.content.1.attrs.fields`). */
export type ListAt = { name: string; row: string };

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
export const join = (a: string, b: string) => (a ? `${a}.${b}` : b);
export const read = (doc: unknown, path: string): unknown =>
  path.split(".").reduce<unknown>((v, k) => (isObj(v) || Array.isArray(v) ? (v as Obj)[k] : undefined), doc);

/** A data path as conditions name it, without row indices: the innermost of `lists` holding it
 * gives the name its row stands for (`items.0.title` in row `items.0` is `items.title`). */
export function nameAt(path: string, lists: ListAt[]): string {
  const list = lists.findLast((l) => path === l.row || path.startsWith(`${l.row}.`));
  return list ? list.name + path.slice(list.row.length) : path;
}

export const conditionOf = (f: Field): Condition | undefined => (f.admin as { condition?: Condition } | undefined)?.condition;

/** Nothing there: missing, null, an empty list, or rich text with nothing typed, as the save's
 * `required` check sees those. Text is read as typed, so `""` and blank text count as present. */
const isAbsent = (v: unknown): boolean =>
  v == null || (Array.isArray(v) && !v.length) || (isObj(v) && v.type === "doc" && emptyRichText(v));

/** Whether a field with `condition` shows (D13). `lists` enclose the field, outermost first. The
 * innermost list whose name prefixes the target is the one meant: the target is read from that
 * row. Otherwise it's read from the document's top. An absent value (`isAbsent`) equals only
 * `null`, so `equals: null` asks for absent and `notEquals: null` for present. */
export function visible(condition: Condition, lists: ListAt[], doc: Obj): boolean {
  const target = condition.field;
  const list = lists.findLast((l) => target.startsWith(`${l.name}.`));
  const v = read(doc, list ? join(list.row, target.slice(list.name.length + 1)) : target);
  const absent = isAbsent(v);
  const same = (x: unknown) => (x === null ? absent : !absent && canonicalJson(v) === canonicalJson(x));
  if ("equals" in condition) return same(condition.equals);
  if ("notEquals" in condition) return !same(condition.notEquals);
  if ("in" in condition) return (condition.in ?? []).some(same);
  if ("exists" in condition) return !absent === condition.exists;
  return true;
}

/** Whether `f` shows in `doc`: no condition, or one that holds. Without a document, it shows. */
export const conditionHolds = (f: Field, lists: ListAt[], doc: Obj | undefined): boolean => {
  const c = conditionOf(f);
  return !c || !doc || visible(c, lists, doc);
};

/** A shared block's fields as placed at the blocks field `placedAt` (a data path without
 * indices): each condition, at every depth, prefixed with it, as the server's `expand_placed`
 * does, so they read like an inline block's. */
export function expandBlockRef(fields: Field[], placedAt: string): Field[] {
  const each = (list: Field[]): Field[] => list.map(one);
  const one = (f: Field): Field => {
    const out: Field = { ...f };
    const c = conditionOf(f);
    if (c) out.admin = { ...(f.admin as Obj), condition: { ...c, field: join(placedAt, c.field) } };
    if (f.fields) out.fields = each(f.fields);
    if (f.tabs) out.tabs = f.tabs.map((t) => ({ ...t, fields: each(t.fields) }));
    if (Array.isArray(f.blocks)) out.blocks = (f.blocks as Obj[]).map((b) => (Array.isArray(b.fields) ? { ...b, fields: each(b.fields) } : b));
    const nodes = (f.upload as { collections?: Record<string, Obj> } | undefined)?.collections;
    if (nodes)
      out.upload = {
        ...(f.upload as Obj),
        collections: Object.fromEntries(
          Object.entries(nodes).map(([k, n]) => [k, Array.isArray(n.fields) ? { ...n, fields: each(n.fields as Field[]) } : n]),
        ),
      };
    return out;
  };
  return each(fields);
}

/** The data fields of the block type `blockType` in `f`, placed at `at`; a shared block's, from
 * `schemas`. */
export function blockFields(f: Field, blockType: unknown, at: string, schemas: SchemaEntry[]): Field[] | undefined {
  // A row that isn't there has no type, which an inline block's missing `blockRef` would match.
  if (typeof blockType !== "string") return undefined;
  const b = ((f.blocks ?? []) as Obj[]).find((b) => b.slug === blockType || b.blockRef === blockType);
  if (Array.isArray(b?.fields)) return dataFields(b.fields as Field[]);
  const shared = schemas.find((e) => e.schema.kind === "block" && e.schema.slug === b?.blockRef)?.schema.fields;
  return shared && dataFields(expandBlockRef(shared, at));
}

/** The field at the data path `path` of `doc` (row indices included; a rich text node's fields
 * as `body.content.1.attrs.fields.cite`), the lists enclosing it, outermost first, and its `key`:
 * where it sits in the schema as the server names it, without row indices and with each block's
 * type (`layout.gallery.image`) and upload node's collection (`body.@media.credit`). */
export function locate(fields: Field[], path: string, doc: Obj, schemas: SchemaEntry[]): { field: Field; lists: ListAt[]; key: string } | undefined {
  const segs = path.split(".");
  const lists: ListAt[] = [];
  let level: Field[] | undefined = dataFields(fields);
  let [name, at, key] = ["", "", ""];
  for (let i = 0; i < segs.length; i++) {
    const f: Field | undefined = level?.find((x) => x.name === segs[i]);
    if (!f?.name) return undefined;
    [name, at, key] = [join(name, f.name), join(at, f.name), join(key, f.name)];
    if (i === segs.length - 1) return { field: f, lists, key };
    if (f.type === "group") level = f.fields;
    else if (f.type === "array" || f.type === "blocks") {
      at = join(at, segs[++i]);
      lists.push({ name, row: at });
      const blockType = (read(doc, at) as Obj | undefined)?.blockType;
      if (f.type === "blocks") key = join(key, String(blockType));
      level = f.type === "array" ? dataFields(f.fields ?? []) : blockFields(f, blockType, name, schemas);
    } else if (f.type === "richText") {
      while (segs[i + 1] === "content") {
        at = join(at, `content.${segs[i + 2]}`);
        i += 2;
      }
      if (segs[i + 1] !== "attrs" || segs[i + 2] !== "fields") return undefined;
      const node = read(doc, at) as Obj | undefined;
      const attrs = (node?.attrs ?? {}) as Obj;
      at = join(at, "attrs.fields");
      i += 2;
      lists.push({ name, row: at });
      const nodes = (f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections;
      key = join(key, node?.type === "upload" ? `@${String(attrs.relationTo)}` : String(attrs.blockType));
      level =
        node?.type === "block"
          ? blockFields(f, attrs.blockType, name, schemas)
          : node?.type === "upload" && typeof attrs.relationTo === "string"
            ? dataFields(nodes?.[attrs.relationTo]?.fields ?? [])
            : undefined;
    } else return undefined;
  }
  return undefined;
}
