import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { ACCOUNT_KEYS, BLOCK_ROW_KEYS, RESERVED_FIELD_NAMES, builtInNames } from "./checks.ts";
import { inBlockRow, levelOf } from "./moves.ts";

/** A label inside a sentence: "Add new post", but "Add new FAQ". */
export const inSentence = (label: string): string => (/^.[a-z]/.test(label) ? label.charAt(0).toLowerCase() + label.slice(1) : label);

/** What a tab goes by in its settings and the field list: its label, its name, else its place. */
export const tabTitle = (tab: { label?: string; name?: string }, i: number): string => tab.label || tab.name || t("builder.settings.tabN", { n: i + 1 });

export type Family = "basic" | "choices" | "content" | "layout" | "advanced";
/** A type the picker offers: the stored `kind`, or for `virtual` a stored field reading through a
 * link, whose kind follows what it reads (D8c). */
export type TypeChoice = { id: string; kind: string; family: Family; virtual?: boolean };
/** Where a new field goes: the document's own level, inside an array or block row, on a global. */
export type Place = { top: boolean; inList: boolean; global: boolean };

const family = (f: Family, ids: string): TypeChoice[] => ids.split(" ").map((id) => ({ id, kind: id, family: f }));
/** Every type, in D7's order. */
export const TYPES: TypeChoice[] = [
  ...family("basic", "text textarea number boolean date email url slug"),
  ...family("choices", "select radio"),
  ...family("content", "richText upload relationship group array blocks"),
  ...family("layout", "row collapsible tabs"),
  ...family("advanced", "code json point join"),
  { id: "virtual", kind: "text", family: "advanced", virtual: true },
];

// Literal keys, so the key scan sees each one.
const NAME: Record<string, () => string> = {
  text: () => t("builder.type.text"),
  textarea: () => t("builder.type.textarea"),
  number: () => t("builder.type.number"),
  boolean: () => t("builder.type.boolean"),
  date: () => t("builder.type.date"),
  email: () => t("builder.type.email"),
  url: () => t("builder.type.url"),
  slug: () => t("builder.type.slug"),
  select: () => t("builder.type.select"),
  radio: () => t("builder.type.radio"),
  richText: () => t("builder.type.richText"),
  upload: () => t("builder.type.upload"),
  relationship: () => t("builder.type.relationship"),
  group: () => t("builder.type.group"),
  array: () => t("builder.type.array"),
  blocks: () => t("builder.type.blocks"),
  row: () => t("builder.type.row"),
  collapsible: () => t("builder.type.collapsible"),
  tabs: () => t("builder.type.tabs"),
  code: () => t("builder.type.code"),
  json: () => t("builder.type.json"),
  point: () => t("builder.type.point"),
  join: () => t("builder.type.join"),
  virtual: () => t("builder.type.virtual"),
};
const HINT: Record<string, () => string> = {
  text: () => t("builder.typeHint.text"),
  textarea: () => t("builder.typeHint.textarea"),
  number: () => t("builder.typeHint.number"),
  boolean: () => t("builder.typeHint.boolean"),
  date: () => t("builder.typeHint.date"),
  email: () => t("builder.typeHint.email"),
  url: () => t("builder.typeHint.url"),
  slug: () => t("builder.typeHint.slug"),
  select: () => t("builder.typeHint.select"),
  radio: () => t("builder.typeHint.radio"),
  richText: () => t("builder.typeHint.richText"),
  upload: () => t("builder.typeHint.upload"),
  relationship: () => t("builder.typeHint.relationship"),
  group: () => t("builder.typeHint.group"),
  array: () => t("builder.typeHint.array"),
  blocks: () => t("builder.typeHint.blocks"),
  row: () => t("builder.typeHint.row"),
  collapsible: () => t("builder.typeHint.collapsible"),
  tabs: () => t("builder.typeHint.tabs"),
  code: () => t("builder.typeHint.code"),
  json: () => t("builder.typeHint.json"),
  point: () => t("builder.typeHint.point"),
  join: () => t("builder.typeHint.join"),
  virtual: () => t("builder.typeHint.virtual"),
};
const FAMILY: Record<Family, () => string> = {
  basic: () => t("builder.family.basic"),
  choices: () => t("builder.family.choices"),
  content: () => t("builder.family.content"),
  layout: () => t("builder.family.layout"),
  advanced: () => t("builder.family.advanced"),
};
/** The picker's words for a type: its name and one line on what it holds. */
export const choiceName = (c: TypeChoice) => NAME[c.id]();
export const choiceHint = (c: TypeChoice) => HINT[c.id]();
export const familyName = (f: Family) => FAMILY[f]();

/** The field's type in words, as the list shows it: "Paragraph text". */
export function typeName(f: Field): string {
  const id = typeof f.virtual === "string" ? "virtual" : f.type === "checkbox" ? "boolean" : f.type;
  return Object.hasOwn(NAME, id) ? NAME[id]() : f.type;
}

const collections = (world: SchemaEntry[]) => world.filter((e) => (e.schema.kind ?? "collection") === "collection");
const holdsFiles = (s: Schema) => s.upload === true || (typeof s.upload === "object" && s.upload !== null);

/** The types the server takes at `place` (D7); Image or file stays, off, with the reason. */
export function offered(place: Place, world: SchemaEntry[]): { choice: TypeChoice; reason?: string }[] {
  const linkable = collections(world);
  return TYPES.filter(({ id }) => {
    if (id === "slug") return place.top;
    if (id === "join") return !place.inList && !place.global;
    if (id === "virtual") return !place.inList;
    if (id === "relationship") return linkable.length > 0;
    return true;
  }).map((choice) =>
    choice.id === "upload" && !linkable.some((e) => holdsFiles(e.schema)) ? { choice, reason: t("builder.add.noFiles") } : { choice },
  );
}

/** Users' `name`, which setup and sign-in fill: it can't be removed or retyped (D9). */
export const accountName = (schema: Schema, list: Field[], f: Field): boolean => schema.slug === "users" && f.name === "name" && levelOf(schema, list) === "";

/** The names the server keeps for itself at `list`'s level (pass them to `apiName` with the
 * siblings' names). */
export function reservedAt(schema: Schema, list: Field[]): string[] {
  // A shared block's own fields are a block row's, as is a block type's anywhere.
  if ((schema.kind === "block" && levelOf(schema, list) === "") || inBlockRow(schema, list)) return [...BLOCK_ROW_KEYS];
  if (levelOf(schema, list) !== "") return [];
  const out = [...RESERVED_FIELD_NAMES];
  if (schema.versions?.drafts) out.push("publishedAt");
  if (holdsFiles(schema)) out.push("uploadEdits");
  if (schema.slug === "users") out.push(...ACCOUNT_KEYS);
  for (const name of builtInNames(schema)) if (!out.includes(name)) out.push(name);
  return out;
}

/** The names at `list`'s data level, through rows, collapsibles and unnamed tabs; a named tab
 * counts as one name. */
export function namesAt(list: Field[]): string[] {
  return list.flatMap((f): string[] => {
    if (f.type === "row" || f.type === "collapsible") return namesAt(f.fields ?? []);
    if (f.type === "tabs") return (f.tabs ?? []).flatMap((tab) => (tab.name ? [tab.name] : namesAt(tab.fields ?? [])));
    return f.name ? [f.name] : [];
  });
}

const LIGATURES: Record<string, string> = { ß: "ss", æ: "ae", Æ: "Ae", œ: "oe", Œ: "Oe", ø: "o", Ø: "O", ł: "l", Ł: "L", đ: "d", Đ: "D" };
/** `text` with accents and ligatures folded to plain letters, and fullwidth forms made ASCII:
 * "Crème" reads "Creme", "Straße" "Strasse", "Ｐｒｉｃｅ" "Price". */
export const fold = (text: string): string =>
  text
    .replace(/[ßæÆœŒøØłŁđĐ]/g, (c) => LIGATURES[c])
    .normalize("NFKD")
    .replace(/\p{M}/gu, "");

const MAX = 64;
/** A name from `label`: its letters and digits camelCased, accents folded, `field` when nothing's
 * left or it would start with a digit, 64 characters at most, and numbered past `taken`. */
export function apiName(label: string, taken: string[] = []): string {
  const words = fold(label).match(/[A-Za-z0-9]+/g) ?? [];
  const cap = (w: string) => w.charAt(0).toUpperCase() + w.slice(1);
  let base = words.map((w, i) => (i ? cap(w.toLowerCase()) : w.toLowerCase())).join("");
  if (!base) base = "field";
  else if (/^\d/.test(base)) base = `field${base}`;
  base = base.slice(0, MAX);
  if (!taken.includes(base)) return base;
  for (let n = 2; ; n++) {
    const name = `${base.slice(0, MAX - String(n).length)}${n}`;
    if (!taken.includes(name)) return name;
  }
}

/** A block type's slug from its label: lowercase words joined by `_`, `block` when nothing's
 * left, `block_` before a leading digit. */
export function blockSlug(label: string): string {
  const slug = (fold(label).toLowerCase().match(/[a-z0-9]+/g) ?? []).join("_");
  return (!slug ? "block" : /^\d/.test(slug) ? `block_${slug}` : slug).slice(0, MAX);
}

/** The options the Add field dialog asks for (D7's short forms), as the keys they write. */
export function shortForm(choice: TypeChoice): string[] {
  if (choice.virtual) return ["virtual"];
  switch (choice.kind) {
    case "select":
    case "radio":
      return ["options"];
    case "relationship":
    case "upload":
      return ["relationTo"];
    case "slug":
      return ["from"];
    case "blocks":
      return ["blocks"];
    case "tabs":
      return ["tabs"];
    case "collapsible":
      return ["label"];
    case "join":
      return ["collection", "on"];
    default:
      return [];
  }
}

/** The options each kind Change type moves between takes: what it drops going to another. */
const KIND_KEYS: Record<string, string[]> = {
  text: ["minLength", "maxLength", "hasMany", "minRows", "maxRows"],
  textarea: ["minLength", "maxLength"],
  code: ["language"],
  select: ["options", "multiple"],
  radio: ["options"],
  relationship: ["relationTo", "hasMany", "minRows", "maxRows", "filterOptions", "maxDepth"],
  upload: ["relationTo", "hasMany", "minRows", "maxRows", "filterOptions", "maxDepth", "displayPreview"],
};
/** The keys `from` has that `to` doesn't take. */
export const keysLost = (from: string, to: string): string[] => (KIND_KEYS[from] ?? []).filter((k) => !(KIND_KEYS[to] ?? []).includes(k));

/** The kinds `f` can become keeping what it stores (D13, R3): the server's `same_type` changes,
 * on single values only; a link becomes an upload only when every target holds files. */
export function changeTypes(f: Field, world: SchemaEntry[]): string[] {
  if (typeof f.virtual === "string") return [];
  switch (f.type) {
    case "text":
      return f.hasMany === true ? [] : ["textarea", "code"];
    case "textarea":
      return ["text", "code"];
    case "code":
      return ["text", "textarea"];
    case "select":
      return f.multiple === true ? [] : ["radio"];
    case "radio":
      return ["select"];
    case "upload":
      return ["relationship"];
    case "relationship": {
      const to = typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : [];
      const files = (slug: string) => world.some((e) => e.schema.slug === slug && holdsFiles(e.schema));
      return to.length && to.every(files) ? ["upload"] : [];
    }
    default:
      return [];
  }
}

// The Settings tab's sections (D9), shared with the builder's error summary, which names a
// type-level error by its section and links to it.

/** The sections `s`'s Settings tab draws, in order. Users get Names and List screen; a shared
 * block only Names. */
export function sectionIds(s: Schema): string[] {
  const kind = s.kind ?? "collection";
  if (kind === "block") return ["names"];
  if (s.slug === "users") return ["names", "list"];
  const collection = kind === "collection";
  return [
    "names",
    "editing",
    "list",
    ...(collection ? ["url", "linked", "files"] : []),
    ...(collection && s.slug !== "folders" ? ["folders"] : []),
    "access",
    "preview",
  ];
}

export const sectionTitle = (id: string): string =>
  (({
    names: () => t("builder.settings.names"),
    editing: () => t("builder.settings.editing"),
    list: () => t("builder.settings.listScreen"),
    url: () => t("builder.settings.permalink"),
    linked: () => t("builder.settings.whenLinked"),
    files: () => t("builder.settings.files"),
    folders: () => t("builder.settings.folders"),
    access: () => t("builder.settings.access"),
    preview: () => t("builder.settings.previewPane"),
  }) as Record<string, () => string>)[id]?.() ?? "";

/** The section a check's path is under. */
export function sectionOf(path: string): string | undefined {
  const [head, key] = path.split(".");
  if (head === "admin" && (key === "preview" || key === "livePreview")) return "preview";
  return ({ labels: "names", versions: "editing", admin: "list", url: "url", defaultPopulate: "linked", upload: "files", folders: "folders" } as Record<string, string>)[head];
}
