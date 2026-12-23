import type { Where } from "#lib/api/where.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { optionsOf } from "#lib/fields/props.ts";
import { linkTitle, targetsOf } from "#lib/fields/relationship.ts";
import { t } from "#lib/i18n/t.ts";
import { inMB } from "#lib/media/upload.ts";
import { fieldLabel } from "#lib/schema/labels.ts";
import { topLevel } from "#lib/schema/title.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";

/** What a filter row asks (D11): the API's operators, with `exists` split in two so each
 * reads as its own choice. */
export type Operator = "equals" | "not_equals" | "like" | "contains" | "in" | "lt" | "gt" | "set" | "unset";
/** One condition: a field, what it's checked for, and the value in the API's shape. */
export type Row = { field: string; op: Operator; value?: unknown };

/** As many as a list takes; the server allows 50 conditions with the search's. */
export const MAX_FILTERS = 20;
/** Picks across every "is one of": 100 ids keep the API's address under the 8 KB many
 * proxies allow. */
export const MAX_PICKS = 100;

const TEXT = ["text", "textarea", "email", "url", "code", "slug"];
const KINDS = [...TEXT, "number", "date", "boolean", "checkbox", "select", "radio", "relationship", "upload"];
const LINK = ["relationship", "upload"];
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const BUILT_IN = ["createdAt", "updatedAt"];
/** An upload's own type and size, which the server stores and filters like any field. */
const FILE = ["mimeType", "filesize"];
/** Decimal, as `fileSize` says sizes and the server's config takes them. */
const MB = 1_000_000;
const hiddenField = (f: Field) => !!(f.admin as { hidden?: boolean } | undefined)?.hidden;

const isLink = (f: Field) => LINK.includes(f.type);
const isList = (f: Field) => !!(f.hasMany || f.multiple);
const isBuiltIn = (f: Field) => f.builtin === true && BUILT_IN.includes(f.name ?? "");
const isFile = (f: Field, name: string) => f.builtin === true && f.name === name;
/** Whether `field` is an upload's size: bytes on the server and in the address, MB in the
 * builder's rows (`draftOf`, `applied`). */
export const isFileSize = (f: Field) => isFile(f, "filesize");

/** The "Images only" filter: any type under `image/`. */
export const IMAGES_ONLY: Readonly<Row> = Object.freeze({ field: "mimeType", op: "like", value: "image/" });
/** Whether `r` asks for images, as Images only does or as filter options written as
 * `{"mimeType": {"like": "image"}}` do. */
export const isImagesOnly = (r: Row) =>
  r.field === IMAGES_ONLY.field && r.op === "like" && typeof r.value === "string" && ["image", "image/"].includes(r.value.trim().toLowerCase());
/** Whether `rows` hold the "Images only" filter. */
export const hasImagesOnly = (rows: Row[]) => rows.some(isImagesOnly);
// A type "is" or "contains" that Images only replaces: with it, they'd leave nothing or only
// images. "Is not" still narrows, so it stays.
const replaced = (r: Row) => r.field === IMAGES_ONLY.field && (r.op === "equals" || r.op === "like");
/** `rows` with Images only on, in place of a type "is" or "contains", or off. `make` builds
 * the row added. */
export function setImagesOnly<R extends Row>(rows: R[], on: boolean, make: () => R = () => ({ ...IMAGES_ONLY }) as R): R[] {
  return on ? [...rows.filter((r) => !replaced(r)), make()] : rows.filter((r) => !isImagesOnly(r));
}
/** Whether turning Images only on would take `rows` past `MAX_FILTERS`. */
export const imagesOnlyBlocked = (rows: Row[]) => !rows.some(replaced) && rows.length >= MAX_FILTERS;

/** The fields a list can be filtered by (D11): top-level ones the caller reads, of a kind the
 * server compares, that the admin shows and the server stores; on an upload collection, the
 * file's type and size; then Created and Updated. */
export function filterableFields(schema: Schema, readable: (name: string) => boolean): Field[] {
  const top = topLevel(schema.fields);
  const own = top.filter(
    (f) => !!f.name && KINDS.includes(f.type) && !f.computed && !hiddenField(f) && readable(f.name) && !(schema.upload && FILE.includes(f.name)),
  );
  const named: Record<string, string> = { createdAt: t("list.column.createdAt"), updatedAt: t("list.column.updatedAt") };
  const builtIns = BUILT_IN.map((name) => ({ name, type: "date", label: named[name], builtin: true }));
  // A field declared with a built-in's name only relabels, hides or guards it (`merge_built_ins`).
  const file = (name: string, type: string, label: string): Field[] => {
    const declared = top.find((f) => f.name === name);
    return declared && hiddenField(declared) ? [] : readable(name) ? [{ name, type, label: declared?.label ?? label, builtin: true }] : [];
  };
  const files = schema.upload ? [...file("mimeType", "text", t("media.type")), ...file("filesize", "number", t("media.size"))] : [];
  return [...own, ...files, ...builtIns];
}

/** What the server takes on `field` (`Op::allowed`), as the builder offers it. */
export function operatorsFor(field: Field): Operator[] {
  if (isBuiltIn(field) || isFileSize(field)) return ["lt", "gt"];
  // "Contains" first: a type is mostly asked for by its family, `image/`.
  if (isFile(field, "mimeType")) return ["like", "equals", "not_equals"];
  if (isList(field)) return ["contains", "set", "unset"];
  if (field.type === "number") return ["equals", "not_equals", "lt", "gt", "set", "unset"];
  // A date and time is never exactly a moment someone types.
  if (field.type === "date") return field.dateOnly ? ["equals", "lt", "gt", "set", "unset"] : ["lt", "gt", "set", "unset"];
  if (field.type === "boolean" || field.type === "checkbox") return ["equals", "set", "unset"];
  if (TEXT.includes(field.type)) return ["equals", "not_equals", "like", "set", "unset"];
  return ["equals", "not_equals", "in", "set", "unset"];
}

/** The operator in words: "is", "is before" on a date, "is less than" on a number. */
export function operatorLabel(field: Field, op: Operator): string {
  const date = field.type === "date";
  const words: Record<Operator, string> = {
    equals: t("filters.op.equals"),
    not_equals: t("filters.op.not_equals"),
    like: t("filters.op.like"),
    contains: t("filters.op.contains"),
    in: t("filters.op.in"),
    lt: date ? t("filters.op.lt.date") : t("filters.op.lt.number"),
    gt: date ? t("filters.op.gt.date") : t("filters.op.gt.number"),
    set: t("filters.op.set"),
    unset: t("filters.op.unset"),
  };
  return words[op];
}

/** The rows ANDed, in the API's shape; nothing when there are none. */
export function toWhere(rows: Row[]): Where | undefined {
  if (!rows.length) return undefined;
  return {
    and: rows.map((r) => ({
      [r.field]: r.op === "set" || r.op === "unset" ? { exists: r.op === "set" } : { [r.op]: r.value },
    })),
  };
}

/** The rows a filter from the address holds, and how many of its conditions couldn't be
 * used here: a field gone or unreadable, an operator it can't take, a bad value, a group. */
export function fromWhere(where: Where | undefined, fields: Field[]): { rows: Row[]; dropped: number } {
  if (!where) return { rows: [], dropped: 0 };
  const w = where as Record<string, unknown>;
  const parts: unknown[] = Object.keys(w).length === 1 && Array.isArray(w.and) ? w.and : [where];
  const rows: Row[] = [];
  for (const part of parts.slice(0, MAX_FILTERS)) {
    const row = rowOf(part, fields);
    if (row && overPicks([...rows, row]) < 0) rows.push(row);
  }
  return { rows, dropped: parts.length - rows.length };
}

/** The first row whose picks take every "is one of" together past `MAX_PICKS`, or -1. */
export function overPicks(rows: Row[]): number {
  let total = 0;
  return rows.findIndex((r) => r.op === "in" && Array.isArray(r.value) && (total += r.value.length) > MAX_PICKS);
}

/** `rows` as the server is asked them. "After" a day picked without a time (local midnight)
 * means from the next day, as it does on a date alone; the address keeps the day picked. */
export function forServer(rows: Row[], fields: Field[]): Row[] {
  return rows.map((r) => {
    const f = fields.find((x) => x.name === r.field);
    if (r.op !== "gt" || f?.type !== "date" || f.dateOnly || typeof r.value !== "string") return r;
    const d = new Date(r.value);
    // The day's first instant, which is 01:00 where DST skips midnight.
    if (d.getTime() !== new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()) return r;
    return { ...r, value: new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1).toISOString() };
  });
}

/** `rows` as `forServer` sent them, read back: "after" the day following a picked day is
 * after the day picked. shortcut: a `gt` at local midnight is always read as shifted, so one
 * stored by hand at midnight, or saved in another timezone, reads a day off; storing the day
 * picked beside the value would make it exact. */
export function fromServer(rows: Row[], fields: Field[]): Row[] {
  return rows.map((r) => {
    const f = fields.find((x) => x.name === r.field);
    if (r.op !== "gt" || f?.type !== "date" || f.dateOnly || typeof r.value !== "string") return r;
    const d = new Date(r.value);
    if (d.getTime() !== new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()) return r;
    return { ...r, value: new Date(d.getFullYear(), d.getMonth(), d.getDate() - 1).toISOString() };
  });
}

/** The filters left after the server refused the list's `where` with `detail`, whose message
 * starts with the parameter (`where[and][1][views][gt]: …`): those on the field it names go.
 * `null` when the filters aren't to blame (the search's `or` group, the status tab, the
 * folder, another parameter); every one goes when it's about them but names no field. */
export function afterRefusal(detail: string, rows: Row[]): Row[] | null {
  if (!detail.startsWith("where")) return null;
  const m = /^where((?:\[(?:and|or)\]\[\d+\])*)\[([^\]]+)\]\[[a-z_]+\]:/.exec(detail);
  if (!m) return [];
  // Only the search sends an `or` group.
  if (m[1].includes("[or]") || !rows.some((r) => r.field === m[2])) return null;
  return rows.filter((r) => r.field !== m[2]);
}

function rowOf(part: unknown, fields: Field[]): Row | null {
  if (!part || typeof part !== "object") return null;
  const entries = Object.entries(part);
  if (entries.length !== 1) return null;
  const [[name, cond]] = entries;
  const field = fields.find((f) => f.name === name);
  if (!field || !cond || typeof cond !== "object" || Array.isArray(cond)) return null;
  const ops = Object.entries(cond);
  if (ops.length !== 1) return null;
  const [[op, value]] = ops;
  const raw: Row =
    op === "exists" && (value === true || value === false)
      ? { field: name, op: value ? "set" : "unset" }
      : { field: name, op: op as Operator, value };
  // A type in lower case, as the builder sends it; a size stays in bytes.
  const row = isFileSize(field) ? raw : applied(raw, field);
  return operatorsFor(field).includes(row.op) && problem(row, field) === null ? row : null;
}

/** Whether `v` is a value `field` holds, one at a time. */
function fits(field: Field, v: unknown): boolean {
  if (isLink(field)) return typeof v === "string" && UUID.test(v);
  switch (field.type) {
    case "number":
      return typeof v === "number" && Number.isFinite(v);
    case "boolean":
    case "checkbox":
      return typeof v === "boolean";
    case "date":
      return typeof v === "string" && (field.dateOnly ? /^\d{4}-\d{2}-\d{2}$/.test(v) : /^\d{4}-\d{2}-\d{2}T/.test(v)) && !Number.isNaN(Date.parse(v));
    case "select":
    case "radio":
      return optionsOf(field).some((o) => o.value === v);
    default:
      return typeof v === "string" && v.trim() !== "";
  }
}

/** Why `row` can't be applied, or `null` when it can. */
export function problem(row: Row, field: Field): string | null {
  if (row.op === "set" || row.op === "unset") return null;
  if (typeof row.value === "number" && !Number.isFinite(row.value)) return t("check.number");
  if (isFileSize(field) && typeof row.value === "number") {
    // Bytes are whole, and past 2^53 they can't all be told apart.
    if (!Number.isSafeInteger(row.value)) return t("check.number");
    if (row.value < 0) return t("filters.negative");
    // No file is smaller than 0 bytes.
    if (row.op === "lt" && row.value <= 0) return t("filters.aboveZero");
  }
  if (row.op === "in") {
    const v = row.value;
    if (!Array.isArray(v) || !v.length || !v.every((x) => fits(field, x))) return t("filters.needValue");
    // The server reads a list as comma-separated text.
    return v.some((x) => String(x).includes(",")) ? t("filters.comma") : null;
  }
  return fits(field, row.value) ? null : t("filters.needValue");
}

/** The field the value editor edits: the field itself, as one value (or several for "is one
 * of"), labelled "Value", optional and editable whatever the field says. A yes-or-no is a
 * choice of Yes and No, as a lone checkbox can't say "No". */
export function editorField(field: Field, op: Operator): Field {
  const many = op === "in";
  const base: Field = {
    ...field,
    label: isFileSize(field) ? t("filters.valueMB") : t("filters.value"),
    required: false,
    admin: {},
    access: undefined,
    virtual: undefined,
    filterOptions: undefined,
    minRows: undefined,
    maxRows: undefined,
  };
  if (field.type === "boolean" || field.type === "checkbox")
    return { ...base, type: "select", options: [{ value: "true", label: t("list.yes") }, { value: "false", label: t("list.no") }] };
  if (isLink(field)) return { ...base, hasMany: many };
  if (field.type === "select") return { ...base, multiple: many };
  // "Is one of" a radio's options is a choice of several of them.
  if (field.type === "radio") return many ? { ...base, type: "select", multiple: true } : base;
  return { ...base, hasMany: false };
}

/** A link's collection, from the titles read for it, else the field's first. */
const targetOf = (field: Field, id: string, links: LinkCache) => targetsOf(field).find((s) => links.has(`${s}:${id}`)) ?? targetsOf(field)[0];

/** `row` of `field` from the address, as the builder holds it: a size in MB. */
export function draftOf(row: Row, field: Field | undefined): Row {
  return field && isFileSize(field) && typeof row.value === "number" ? { ...row, value: row.value / MB } : row;
}

/** A builder row as it's applied: a size in whole bytes (a file has no fraction of one), a
 * type in lower case, as the server compares types exactly and they're any case. */
export function applied(row: Row, field: Field | undefined): Row {
  if (field && isFileSize(field) && typeof row.value === "number") return { ...row, value: Math.round(row.value * MB) };
  if (field && isFile(field, "mimeType") && typeof row.value === "string") return { ...row, value: row.value.trim().toLowerCase() };
  return row;
}

/** `value` as the value editor holds it. */
export function toEditor(field: Field, op: Operator, value: unknown, links: LinkCache): unknown {
  if (field.type === "boolean" || field.type === "checkbox") return typeof value === "boolean" ? String(value) : null;
  if (!isLink(field)) return value ?? null;
  const ids = (Array.isArray(value) ? value : value == null ? [] : [value]).filter((v): v is string => typeof v === "string");
  const poly = Array.isArray(field.relationTo);
  const one = (id: string) => (poly ? { relationTo: targetOf(field, id, links), value: id } : id);
  return op === "in" ? ids.map(one) : ids.length ? one(ids[0]) : null;
}

/** What the value editor holds, as the row's value: a polymorphic link by its id alone, as
 * the server filters it. */
export function fromEditor(field: Field, op: Operator, value: unknown): unknown {
  if (field.type === "boolean" || field.type === "checkbox") return value === "true" ? true : value === "false" ? false : undefined;
  if (!isLink(field)) return value ?? undefined;
  const id = (v: unknown) => (v && typeof v === "object" ? (v as { value?: unknown }).value : v);
  const ids = (Array.isArray(value) ? value : value == null ? [] : [value]).map(id).filter((v): v is string => typeof v === "string");
  return op === "in" ? ids : ids[0];
}

const dates = new Intl.DateTimeFormat("en", { dateStyle: "medium" });
const times = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });
const numbers = new Intl.NumberFormat("en");

/** One value as a chip says it. */
function say(field: Field, v: unknown, links: LinkCache): string {
  if (isLink(field)) return linkTitle(links, { relationTo: targetOf(field, String(v), links), id: String(v) });
  if (isFileSize(field)) return inMB(v as number);
  switch (field.type) {
    case "number":
      return numbers.format(v as number);
    case "boolean":
    case "checkbox":
      return v ? t("list.yes") : t("list.no");
    case "date": {
      // A day alone is the same day everywhere; a moment is in the browser's zone, and at
      // midnight there reads as the day.
      if (field.dateOnly) return new Intl.DateTimeFormat("en", { dateStyle: "medium", timeZone: "UTC" }).format(new Date(`${String(v)}T00:00:00Z`));
      const d = new Date(String(v));
      return d.getHours() || d.getMinutes() ? times.format(d) : dates.format(d);
    }
    case "select":
    case "radio":
      return optionsOf(field).find((o) => o.value === v)?.label ?? String(v);
    default:
      return `“${String(v)}”`;
  }
}

/** A row in words, as its chip says it: "Category is News". */
export function describe(row: Row, field: Field, links: LinkCache): string {
  const head = `${fieldLabel(field)} ${operatorLabel(field, row.op)}`;
  if (row.op === "set" || row.op === "unset") return head;
  const values = Array.isArray(row.value) ? row.value : [row.value];
  return `${head} ${values.map((v) => say(field, v, links)).join(", ")}`;
}
