import { getContext, type Snippet } from "svelte";
import type { Query } from "#lib/api/where.ts";
import type { ListAt } from "#lib/form/conditions.ts";
import type { LinkCache } from "#lib/form/values.ts";
import { type Field, type SchemaEntry, session } from "#lib/session.svelte.ts";

/** What every field editor takes (D12). Layout kinds, relationships, rich text and plugins
 * take the same. */
export type FieldProps = {
  field: Field;
  /** The field's data path, such as `seo.title` or `items.2.label`. */
  path: string;
  value: unknown;
  readOnly: boolean;
  /** Messages for this path, each read after the field's label ("Title is required"). */
  errors: string[];
  access: { create: boolean; update: boolean };
  /** A one-line form, for filter rows: no description, the label for screen readers only. */
  compact?: boolean;
};

/** The field options under `admin` the editors read. */
export type FieldAdmin = {
  description?: string;
  placeholder?: string;
  hidden?: boolean;
  readOnly?: boolean;
  width?: string;
  position?: "main" | "sidebar";
};
export const adminOf = (f: Field): FieldAdmin => (f.admin ?? {}) as FieldAdmin;

/** What the form around an editor knows: whether the document is new, the titles of the
 * documents its links point at, and its fields. `invalid` holds, by path, what an editor
 * couldn't read of what was typed (its value is still the old one), so Save refuses it, and
 * which editor said so. */
export type FormContext = {
  mode: "create" | "edit";
  links: LinkCache;
  fields: Field[];
  /** The schema list the form draws from: shared blocks, link targets. Step 1's screens hold
   * `session.schemas`; the builder's editor view, the stored list with its draft in (D10). */
  schemas: SchemaEntry[];
  invalid: Map<string, { message: string; owner: object }>;
  /** The collection or global the form saves to, by slug, so a link picker can ask the server
   * for what its field takes (`linkedFrom`). Unset where nothing is saved. */
  source?: string;
  /** What the field at data path `path` gets inside a group, tab, row or collapsible; without
   * it, everything is writable and error-free. */
  fieldState?: (f: Field, path: string) => FieldState;
  /** The values conditions read; without it, every field shows. */
  doc?: () => Record<string, unknown>;
  /** The data paths with errors now, so a tab can say it holds one. */
  errorPaths?: () => string[];
  /** The collapsibles, tabs and rows the form asks to open (`Container`s from `errors.ts`).
   * Each holder opens when it's added, so asking again opens it again. */
  open?: Set<unknown>;
  /** Told of each edit, by data path, so the field's errors can clear. */
  edited?: (path: string) => void;
  /** Reads the document again with `query`, as a join's next page needs. */
  read?: (query: Query) => Promise<Record<string, unknown>>;
  /** A form nothing is saved from (the builder's editor view, D10): what its pickers say in
   * place of the writes they leave out. */
  sample?: { writesOff: string; join: (plural: string) => string };
  /** Drawn around each field, with its data path (a layout's is its parent's) and the field's
   * own editor to render inside. */
  frame?: Snippet<[Field, string, Snippet]>;
  /** Each field's key in its list; without it, its index. One that follows a field as it moves
   * keeps its editor's state with it (the builder's editor view). */
  key?: (f: Field, i: number) => unknown;
};
/** Block types and upload collections a blocks or rich text field mustn't gain (edit only). */
export type Locked = { blocks: string[]; uploads: string[] };
export type FieldState = { readOnly: boolean; errors: string[]; access: { create: boolean; update: boolean }; locked?: Locked };
const UNLOCKED: Locked = { blocks: [], uploads: [] };
/** What `field` at `path` mustn't gain, from the form's field state. */
export const lockedAt = (form: FormContext, field: Field, path: string): Locked => form.fieldState?.(field, path).locked ?? UNLOCKED;
export const FORM = Symbol("form");
/** The lists around an editor, outermost first, for conditions (D13): a list's rows set it, as
 * a function, since a row that moves changes its path. */
export const LISTS = Symbol("lists");
export const listsHere = (): (() => ListAt[]) => getContext<() => ListAt[]>(LISTS) ?? (() => []);
/** The form's context. Outside any form (tests, stray mounts), an edit with nothing known but
 * the stored schemas; every screen sets its own. */
export const formContext = (): FormContext => getContext<FormContext>(FORM) ?? outside();
function outside(): FormContext {
  if (import.meta.env.DEV) console.warn("An editor was drawn outside any form; it reads the stored schemas.");
  // eslint-disable-next-line no-restricted-syntax -- outside any form, the stored schemas are the only ones.
  return { mode: "edit", links: new Map(), fields: [], schemas: session.schemas, invalid: new Map() };
}

export type Option = { value: string; label: string };
/** A select's or radio's options, each with a label (a bare value is its own). */
export const optionsOf = (f: Field): Option[] =>
  ((f.options ?? []) as (string | Option)[]).map((o) => (typeof o === "string" ? { value: o, label: o } : o));

/** A number as typed: digits with an optional sign, point and exponent; `null` otherwise.
 * Stricter than `Number()`, which takes `0x10` and spaces. */
export function parseNumber(s: string): number | null {
  const t = s.trim();
  if (!/^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(t)) return null;
  const n = Number(t);
  return Number.isFinite(n) ? n : null;
}

/** Lets a textarea grow with what's typed into it. */
export function grow(node: HTMLTextAreaElement) {
  const fit = () => {
    node.style.height = "auto";
    node.style.height = `${node.scrollHeight + 2}px`;
  };
  fit();
  node.addEventListener("input", fit);
  return { destroy: () => node.removeEventListener("input", fit) };
}
