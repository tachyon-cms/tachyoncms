import "./text.ts";
import { expandBlockRef, join } from "#lib/form/conditions.ts";
import { t } from "#lib/i18n/t.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";

/** A rule the draft breaks: `path` is where the server would refuse it, in the schema's JSON
 * (`fields.3.fields.1.maxLength`, `slug`), or "" when it's about another schema; `rule` is its
 * id in `RULES`. */
export type CheckError = { path: string; rule: string; message: string };

type Obj = Record<string, unknown>;

// One message per rule, said as what to do. The ids name the fixture cases in
// fixtures/schema-checks.json, which the server runs too.
const SAY = {
  slug: () => t("builder.check.slug"),
  reservedSlug: () => t("builder.check.reservedSlug"),
  urlKind: () => t("builder.check.urlKind"),
  url: () => t("builder.check.url"),
  publishedAt: () => t("builder.check.publishedAt"),
  blockOptions: () => t("builder.check.blockOptions"),
  autosave: () => t("builder.check.autosave"),
  defaultPopulate: () => t("builder.check.defaultPopulate"),
  adminText: () => t("builder.check.adminText"),
  pagination: () => t("builder.check.pagination"),
  joinOnGlobal: () => t("builder.check.joinOnGlobal"),
  useAsTitle: () => t("builder.check.useAsTitle"),
  defaultColumns: () => t("builder.check.defaultColumns"),
  listSearchableFields: () => t("builder.check.listSearchableFields"),
  fieldName: () => t("builder.check.fieldName"),
  reservedName: () => t("builder.check.reservedName"),
  duplicateName: () => t("builder.check.duplicateName"),
  indexTopLevel: () => t("builder.check.indexTopLevel"),
  indexable: () => t("builder.check.indexable"),
  minMax: () => t("builder.check.minMax"),
  minMaxValue: () => t("builder.check.minMaxValue"),
  rows: () => t("builder.check.rows"),
  rowsHasMany: () => t("builder.check.rowsHasMany"),
  options: () => t("builder.check.options"),
  slugFrom: () => t("builder.check.slugFrom"),
  linkTarget: () => t("builder.check.linkTarget"),
  linkTargetTwice: () => t("builder.check.linkTargetTwice"),
  maxDepth: () => t("builder.check.maxDepth"),
  blocksEmpty: () => t("builder.check.blocksEmpty"),
  blockSlug: () => t("builder.check.blockSlug"),
  richText: () => t("builder.check.richText"),
  uploadNodes: () => t("builder.check.uploadNodes"),
  join: () => t("builder.check.join"),
  virtual: () => t("builder.check.virtual"),
  layout: () => t("builder.check.layout"),
  condition: () => t("builder.check.condition"),
  width: () => t("builder.check.width"),
  uploadKind: () => t("builder.check.uploadKind"),
  imageSizes: () => t("builder.check.imageSizes"),
  adminThumbnail: () => t("builder.check.adminThumbnail"),
  compoundIndex: () => t("builder.check.compoundIndex"),
  builtinKind: () => t("builder.check.builtinKind"),
  uploadEdits: () => t("builder.check.uploadEdits"),
  folders: () => t("builder.check.folders"),
  users: () => t("builder.check.users"),
  nesting: () => t("builder.check.nesting"),
  relationTarget: () => t("builder.check.relationTarget"),
  uploadTarget: () => t("builder.check.uploadTarget"),
  filterTarget: () => t("builder.check.filterTarget"),
  joinTarget: () => t("builder.check.joinTarget"),
  virtualTarget: () => t("builder.check.virtualTarget"),
  uploadReferrers: () => t("builder.check.uploadReferrers"),
  statusReferrers: () => t("builder.check.statusReferrers"),
  blockRef: () => t("builder.check.blockRef"),
} satisfies Record<string, () => string>;
type Rule = keyof typeof SAY;

/** Every rule `checkSchema` mirrors, one id each. */
export const RULES: readonly string[] = Object.keys(SAY);

// The server's own lists (tachyon-core schema.rs, uploads.rs; tachyon-db auth.rs).
const RESERVED_SLUGS = ["access", "admin", "auth", "blocks", "globals", "search", "graphql", "plugins", "setup", "upload-instructions", "publish-batch"];
export const RESERVED_FIELD_NAMES = ["id", "createdAt", "updatedAt", "status"];
export const BLOCK_ROW_KEYS = ["id", "blockType"];
const DOCUMENT_COLUMNS = ["id", "createdAt", "updatedAt", "status"];
export const ACCOUNT_KEYS = ["email", "role", "password", "currentPassword"];
const MAX_BLOCK_NESTING = 8;
const LAYOUT = ["row", "collapsible", "tabs"];
const LISTS = ["array", "blocks", "richText"];

/** A field the server adds: an upload's built-ins and the folder link. */
type BuiltIn = Field & { computed?: boolean };
/** What's known about one stored image: a size, or one of its formats (`image_entry`). */
const imageEntry = (): BuiltIn[] => [
  { name: "url", type: "text", computed: true },
  { name: "width", type: "number" },
  { name: "height", type: "number" },
  { name: "mimeType", type: "text" },
  { name: "filesize", type: "number" },
  { name: "filename", type: "text" },
];
const group = (name: string, fields: Field[]): Field => ({ name, type: "group", fields });
const UPLOAD_BUILT_INS: [string, string, boolean?][] = [
  ["filename", "text"],
  ["mimeType", "text"],
  ["filesize", "number"],
  ["width", "number"],
  ["height", "number"],
  ["focalX", "number"],
  ["focalY", "number"],
  ["url", "text", true],
  ["thumbnailURL", "text", true],
  ["sizes", "group"],
  ["blurhash", "text"],
  ["sha256", "text"],
  ["storedSha256", "text"],
  ["hashSkipped", "boolean"],
];

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const o = (f: unknown): Obj => (isObj(f) ? f : {});
const num = (v: unknown): number | undefined => (typeof v === "number" ? v : undefined);
const kindOf = (f: Field): string => (f.type === "checkbox" ? "boolean" : f.type);
const isLink = (f: Field) => f.type === "relationship" || f.type === "upload";
const targetsOf = (f: Field): string[] => (typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : []);
const optionValue = (opt: unknown) => (typeof opt === "string" ? opt : o(opt).value);
const set = (v: unknown) => v !== undefined && v !== null;
// Rust's `char::is_whitespace`, which its `trim` uses: JavaScript's `\s` and `trim` also take
// U+FEFF, which Rust keeps.
const WS = "\\t\\n\\v\\f\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const BLANK = new RegExp(`^[${WS}]*$`);
const UNSAFE = new RegExp(`[${WS}\\u0000-\\u001f\\u007f-\\u009f\\\\]`);
const blank = (v: unknown) => typeof v !== "string" || BLANK.test(v);
/** An option given and not turned off: `false` reads as absent, as the server parses it. */
const on = (v: unknown) => set(v) && v !== false;

/** As the server's `is_identifier`: a lowercase letter (or any letter with `upper`), then
 * letters, digits and `_`, 64 at most. */
function isIdentifier(s: string, upper: boolean): boolean {
  return s.length <= 64 && (upper ? /^[a-zA-Z][a-zA-Z0-9_]*$/ : /^[a-z][a-z0-9_]*$/).test(s);
}

const uploadOf = (s: Schema): Obj | undefined => (s.upload === true ? {} : isObj(s.upload) ? s.upload : undefined);
const draftsOf = (s: Schema): boolean => isObj(s.versions) && on(s.versions.drafts);
const kind = (s: Schema) => s.kind ?? "collection";

/** A shared block as the server's `expand` places it: inline, marked `shared`. */
type Def = { slug: string; fields: Field[]; shared?: boolean };
const defsOf = (f: Field): Def[] => ((f.blocks ?? []) as Obj[]).filter((b) => typeof b.slug === "string") as unknown as Def[];
const blockOf = (world: Schema[], slug: string) => world.find((s) => s.slug === slug && s.kind === "block");

/** `fields` with each `{blockRef}` the world has replaced by the shared block's fields, at
 * any depth, their conditions placed as the server's `expand_placed` does. A reference that
 * doesn't resolve, loops or nests too deep is left as it is: `expandErrors` reports it. */
function expand(fields: Field[], world: Schema[], chain: string[]): Field[] {
  const walk = (list: Field[], prefix: string): Field[] =>
    list.map((f) => {
      const out: Field = { ...f };
      const path = f.name ? join(prefix, f.name) : prefix;
      if (f.fields) out.fields = walk(f.fields, LAYOUT.includes(f.type) ? prefix : path);
      if (f.tabs) out.tabs = f.tabs.map((tab) => ({ ...tab, fields: walk(tab.fields, tab.name ? join(prefix, tab.name) : prefix) }));
      if (Array.isArray(f.blocks))
        out.blocks = (f.blocks as Obj[]).map((b) => {
          if (Array.isArray(b.fields)) return { ...b, fields: walk(b.fields as Field[], path) };
          const ref = b.blockRef as string;
          const found = blockOf(world, ref);
          if (!found || chain.includes(ref) || chain.length >= MAX_BLOCK_NESTING) return b;
          const inner = expand(found.fields, world, [...chain, ref]);
          return { slug: ref, labels: found.labels, fields: expandBlockRef(inner, path), shared: true };
        });
      const nodes = o(o(f.upload).collections);
      if (f.type === "richText" && Object.keys(nodes).length)
        out.upload = {
          ...o(f.upload),
          collections: Object.fromEntries(Object.entries(nodes).map(([k, n]) => [k, { ...o(n), fields: walk((o(n).fields ?? []) as Field[], path) }])),
        };
      return out;
    });
  return walk(fields, "");
}

/** The data fields as the server's `data()` has them: laid out fields dissolved, with the
 * upload built-ins and the folder link added where the schema asks for them. */
function dataOf(s: Schema, fields: Field[]): BuiltIn[] {
  const data: BuiltIn[] = dataFields(fields);
  const u = uploadOf(s);
  // A field of a built-in's name keeps its label, admin options and access, and takes the
  // built-in's type and options, as the server's `merge_built_ins` does.
  const add = (b: BuiltIn) => {
    const i = data.findIndex((d) => d.name === b.name);
    if (i < 0) return data.push({ ...b, builtin: true });
    const { label, admin, access } = data[i];
    data[i] = { ...b, ...(label === undefined ? {} : { label }), ...(admin === undefined ? {} : { admin }), ...(access === undefined ? {} : { access }) };
  };
  if (u) {
    const sizes = (Array.isArray(u.imageSizes) ? (u.imageSizes as Obj[]) : []).map((size) =>
      group(String(size.name ?? ""), [...imageEntry(), group("formats", [group("avif", imageEntry()), group("webp", imageEntry())])]),
    );
    for (const [name, type, computed] of UPLOAD_BUILT_INS)
      if (u.focalPoint !== false || (name !== "focalX" && name !== "focalY"))
        add({ name, type, ...(name === "sizes" ? { fields: sizes } : {}), ...(computed ? { computed } : {}) });
  }
  if (s.folders === true) add({ name: "folder", type: "relationship", relationTo: "folders" });
  return data;
}

/** The top-level names a file name index may take (`check` in uploads.rs): stored fields and
 * the upload built-ins, not computed, virtual or join ones. */
export const storedNames = (s: Schema): BuiltIn[] =>
  dataOf(s, s.fields).filter((f) => !!f.name && !f.computed && !set(f.virtual) && f.type !== "join");

/** The names the server adds at the top of `s`: an upload's built-ins and the folder link. */
export const builtInNames = (s: Schema): string[] => dataOf(s, []).map((f) => f.name ?? "");

/** A rich text field's upload nodes and their fields, by collection in sorted order, as the
 * server keeps them. */
const uploadNodes = (f: Field): [string, Field[]][] =>
  Object.entries(o(o(f.upload).collections))
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([c, n]) => [c, (o(n).fields ?? []) as Field[]]);

/** Where each field sits in the schema's JSON, with its data path, as the server's
 * `located_paths`: inside a shared block, the reference. */
type Located = { f: Field; loc: string; path: string; shared: boolean };
function located(fields: Field[], loc: string, prefix: string, out: Located[] = []): Located[] {
  fields.forEach((f, i) => {
    const here = `${loc}.${i}`;
    if (f.type === "row" || f.type === "collapsible") return located(f.fields ?? [], `${here}.fields`, prefix, out);
    if (f.type === "tabs")
      return (f.tabs ?? []).forEach((tab, ti) => located(tab.fields, `${here}.tabs.${ti}.fields`, tab.name ? join(prefix, tab.name) : prefix, out));
    const path = join(prefix, f.name ?? "");
    out.push({ f, loc: here, path, shared: false });
    if (f.type === "group" || f.type === "array") located(f.fields ?? [], `${here}.fields`, path, out);
    if (f.type === "blocks" || f.type === "richText")
      defsOf(f).forEach((b, bi) => {
        const start = out.length;
        located(b.fields, `${here}.blocks.${bi}.fields`, join(path, b.slug), out);
        if (b.shared) for (const l of out.slice(start)) Object.assign(l, { loc: `${here}.blocks.${bi}`, shared: true });
      });
    if (f.type === "richText")
      for (const [c, nodeFields] of uploadNodes(f)) located(nodeFields, `${here}.upload.collections.${c}.fields`, join(path, `@${c}`), out);
  });
  return out;
}

/** The data fields one level deep with their places, as the server's `located_data`: a
 * named tab is a group at its tab. */
function locatedData(fields: Field[], loc: string): [Field, string][] {
  return fields.flatMap((f, i): [Field, string][] => {
    const here = `${loc}.${i}`;
    if (f.type === "row" || f.type === "collapsible") return locatedData(f.fields ?? [], `${here}.fields`);
    if (f.type === "tabs")
      return (f.tabs ?? []).flatMap((tab, ti): [Field, string][] =>
        tab.name ? [[{ name: tab.name, label: tab.label, type: "group", fields: tab.fields }, `${here}.tabs.${ti}`]] : locatedData(tab.fields, `${here}.tabs.${ti}.fields`),
      );
    return [[f, here]];
  });
}

/** The block types and upload nodes of a list field, keyed as the server's `node_types`. */
function nodeTypes(f: Field): [string, Field[]][] {
  const blocks = defsOf(f).map((b): [string, Field[]] => [b.slug, b.fields]);
  const nodes = f.type === "richText" ? uploadNodes(f).map(([c, fields]): [string, Field[]] => [`@${c}`, fields]) : [];
  return [...blocks, ...nodes];
}

type Within = [string, string][];

/** Every field along `path`, as the server's `field_steps`: inside a list `within` names,
 * only that node type is searched. */
function fieldSteps(fields: Field[], path: string, prefix: string, within: Within): Field[] | undefined {
  const dot = path.indexOf(".");
  const [head, rest] = dot < 0 ? [path, undefined] : [path.slice(0, dot), path.slice(dot + 1)];
  const f = fields.find((x) => x.name === head);
  if (!f) return undefined;
  if (rest === undefined) return [f];
  const here = join(prefix, head);
  let steps: Field[] | undefined;
  if (f.type === "group" || f.type === "array") steps = fieldSteps(f.fields ?? [], rest, here, within);
  else if (f.type === "blocks" || f.type === "richText") {
    const only = within.find(([p]) => p === here)?.[1];
    for (const [key, inner] of nodeTypes(f)) {
      if (only !== undefined && key !== only) continue;
      steps = fieldSteps(inner, rest, here, within);
      if (steps) break;
    }
  }
  return steps && [f, ...steps];
}

/** A positive width in pixels, or a percentage up to 100, as the server's `is_size`. */
function isSize(width: string): boolean {
  const m = /^(\d+(?:\.\d+)?)(%|px)$/.exec(width);
  const v = m ? Number(m[1]) : 0;
  return !!m && v > 0 && (m[2] === "px" || v <= 100);
}

/** The server's `check_admin` for a field (or a layout field, with the data paths inside it). */
function checkAdmin(admin: unknown, root: Field[], inside: string[], within: Within): Rule | undefined {
  const { condition, width } = o(admin);
  if (isObj(condition) && typeof condition.field === "string") {
    const target = condition.field;
    const steps = fieldSteps(root, target, "", within);
    if (!steps) return "condition";
    // A field inside a list exists once per row, so only fields in that same row can depend on it.
    let reach = "";
    const segments = target.split(".");
    for (let i = 0; i < steps.length; i++) {
      reach = join(reach, segments[i]);
      if (LISTS.includes(steps[i].type) && reach !== target && !inside.some((p) => p.startsWith(`${reach}.`))) return "condition";
    }
    if (inside.some((p) => target === p || target.startsWith(`${p}.`))) return "condition";
    const last = steps[steps.length - 1];
    if (last.type === "group") return "condition";
    if (LISTS.includes(last.type) && !("exists" in condition)) return "condition";
  }
  if (typeof width === "string" && !isSize(width)) return "width";
  return undefined;
}

type Level = "top" | "nested" | "block";

/** The checks on one schema, run in the server's order: errors go to `out`, each at its place. */
class Checker {
  out: CheckError[] = [];
  constructor(
    readonly schema: Schema,
    readonly world: Schema[],
    readonly fields: Field[],
  ) {}
  readonly data = (): BuiltIn[] => dataOf(this.schema, this.fields);
  readonly all = (): Located[] => located(this.fields, "fields", "");

  bad(rule: Rule, path: string) {
    this.out.push({ path, rule, message: SAY[rule]() });
  }
  /** Where the field at `dataPath` sits, "" for a built-in. */
  place(dataPath: string) {
    return this.all().find((l) => l.path === dataPath)?.loc ?? "";
  }
  /** Where an option of the field at `dataPath` sits; a shared block's reference inside one. */
  optionPlace(dataPath: string, option: string) {
    const l = this.all().find((x) => x.path === dataPath);
    return !l ? "" : l.shared ? l.loc : `${l.loc}.${option}`;
  }
  /** Errors found by `run`, moved to `reference` when they're inside a shared block. */
  within(shared: boolean | undefined, reference: string, run: () => void) {
    const start = this.out.length;
    run();
    if (shared) for (const e of this.out.slice(start)) e.path = reference;
  }

  /** The first `{blockRef}` that doesn't resolve, loops or nests too deep, as the server's
   * `expand` refuses it: at the outermost reference. */
  expandErrors(fields: Field[], chain: string[]) {
    for (const [ref, reference] of refsIn(fields, "fields")) {
      const rule = refRule(this.world, ref, chain);
      if (rule) return this.bad(rule, reference);
    }
  }

  /** The server's `check_as`, in its order. */
  checkAs() {
    const s = this.schema;
    if (RESERVED_SLUGS.includes(s.slug)) return this.bad("reservedSlug", "slug");
    if (!isIdentifier(s.slug, false)) return this.bad("slug", "slug");
    const u = uploadOf(s);
    if (u) this.checkUpload(u);
    if (s.folders === true) this.checkFolders();
    if (set(s.url) && kind(s) !== "collection") this.bad("urlKind", "url");
    const data = this.data();
    if (draftsOf(s) && data.some((f) => f.name === "publishedAt" && !f.builtin)) this.bad("publishedAt", this.place("publishedAt"));
    if (kind(s) === "block") {
      for (const key of ["admin", "versions", "access", "defaultPopulate"]) if (on(s[key])) return this.bad("blockOptions", key);
      this.checkLayout(this.fields, data, "fields", "", []);
      return this.checkFields(this.topLevel(data), "block", data, "", true, []);
    }
    this.checkLayout(this.fields, data, "fields", "", []);
    this.checkFields(this.topLevel(data), "top", data, "", false, []);
    if (kind(s) === "global") {
      const j = joinFields(data)[0];
      if (j) this.bad("joinOnGlobal", this.place(j.path));
    }
    if (isObj(s.defaultPopulate)) this.checkPopulate(s.defaultPopulate, data);
    if (typeof s.url === "string") this.checkUrl(s.url, data);
    if (isObj(s.admin)) this.checkCollectionAdmin(s.admin, data);
    const interval = num(o(o(o(s.versions).drafts).autosave).interval);
    if (interval !== undefined && (interval < 100 || interval > 600_000)) this.bad("autosave", "versions.drafts.autosave.interval");
  }

  /** The top-level data fields with their places, matched by position as the server's
   * `located` does; built-ins come last and have none. */
  topLevel(data: BuiltIn[]): [BuiltIn, string][] {
    const own = locatedData(this.fields, "fields");
    return data.map((d, i) => [d, own[i]?.[0].name === d.name ? own[i][1] : ""]);
  }

  checkUpload(u: Obj) {
    const s = this.schema;
    if (kind(s) !== "collection" || s.slug === "users") return this.bad("uploadKind", "upload");
    const builtIns = new Map(dataOf({ slug: s.slug, fields: [], upload: u }, []).map((f) => [f.name, f.type]));
    for (const f of dataFields(this.fields)) {
      // A write's `uploadEdits` edits the file, so no field can take it.
      if (f.name === "uploadEdits") return this.bad("uploadEdits", this.place(f.name));
      const builtIn = builtIns.get(f.name ?? "");
      if (builtIn && (kindOf(f) !== builtIn || set(f.virtual))) return this.bad("builtinKind", this.place(f.name ?? ""));
    }
    const names: string[] = [];
    const sizes = Array.isArray(u.imageSizes) ? (u.imageSizes as Obj[]) : [];
    for (const [i, size] of sizes.entries()) {
      const at = `upload.imageSizes.${i}`;
      const name = String(size.name ?? "");
      if (!isIdentifier(name, true) || names.includes(name)) return this.bad("imageSizes", `${at}.name`);
      names.push(name);
      if (!set(size.width) && !set(size.height)) return this.bad("imageSizes", at);
      for (const side of ["width", "height"]) if (size[side] === 0) return this.bad("imageSizes", `${at}.${side}`);
    }
    if (typeof u.adminThumbnail === "string" && !names.includes(u.adminThumbnail)) return this.bad("adminThumbnail", "upload.adminThumbnail");
    const data = this.data();
    const compound = Array.isArray(u.filenameCompoundIndex) ? (u.filenameCompoundIndex as string[]) : [];
    for (const [i, name] of compound.entries()) {
      const stored = data.some((f) => f.name === name && !f.computed && !set(f.virtual) && f.type !== "join");
      if (!stored) return this.bad("compoundIndex", `upload.filenameCompoundIndex.${i}`);
    }
  }

  checkFolders() {
    const s = this.schema;
    if (kind(s) !== "collection" || s.slug === "folders") return this.bad("folders", "folders");
    if (dataFields(this.fields).some((f) => f.name === "folder" && (f.type !== "relationship" || set(f.virtual)))) this.bad("folders", this.place("folder"));
  }

  /** The server's `parse_select` on `defaultPopulate`, at the top level: each key a data field
   * or a column every document has, and `true` and `false` never mixed, at any depth. */
  checkPopulate(dp: Obj, data: BuiltIn[]) {
    const columns = [...DOCUMENT_COLUMNS, ...(draftsOf(this.schema) ? ["publishedAt"] : [])];
    // A key the server can't place reads as the whole option, as its `populate_place` does.
    const plain = (m: Obj): boolean => Object.entries(m).every(([k, v]) => k !== "" && !/[[\].]/.test(k) && (!isObj(v) || plain(v)));
    for (const k of Object.keys(dp))
      if (!columns.includes(k) && !data.some((f) => f.name === k)) return this.bad("defaultPopulate", plain(dp) ? `defaultPopulate.${k}` : "defaultPopulate");
    const modes = new Set<boolean>();
    const walk = (m: Obj) => {
      for (const v of Object.values(m))
        if (isObj(v)) walk(v);
        else if (typeof v === "boolean" || v === "true" || v === "false") modes.add(v === true || v === "true");
    };
    walk(dp);
    if (modes.size > 1) this.bad("defaultPopulate", "defaultPopulate");
  }

  /** A top-level stored text or slug field a url can be filled from. */
  urlField(data: BuiltIn[], name: string) {
    return data.some((f) => f.name === name && !set(f.virtual) && !f.computed && (f.type === "text" || f.type === "slug"));
  }

  checkUrl(url: string, data: BuiltIn[]) {
    let unknown = false;
    const filled = fillUrl(url, (name) => {
      if (!this.urlField(data, name)) unknown = true;
      return "x";
    });
    if (unknown || filled === undefined) return this.bad("url", "url");
    const page = ["http://", "https://", "/", "#"].some((p) => filled.slice(0, p.length).toLowerCase() === p);
    // Every link would be dropped at read time; say so now instead.
    if (!page || !safeHref(filled) || hasDotSegment(filled)) this.bad("url", "url");
  }

  checkCollectionAdmin(admin: Obj, data: BuiltIn[]) {
    for (const [key, max] of [
      ["group", 100],
      ["description", 500],
    ] as const) {
      const text = admin[key];
      if (typeof text !== "string") continue;
      // eslint-disable-next-line no-control-regex
      if (blank(text) || /[\u0000-\u001f\u007f-\u009f]/.test(text) || [...text].length > max) return this.bad("adminText", `admin.${key}`);
    }
    this.checkAdminNames(admin, data);
    const p = o(admin.pagination);
    const limits = Array.isArray(p.limits) ? (p.limits as number[]) : undefined;
    const out = (n: number) => !(n >= 1 && n <= 100);
    const bad = (limits ?? []).findIndex(out);
    if (bad >= 0) return this.bad("pagination", `admin.pagination.limits.${bad}`);
    const d = num(p.defaultLimit);
    if (d !== undefined && (out(d) || (limits && !limits.includes(d)))) this.bad("pagination", "admin.pagination.defaultLimit");
  }

  checkAdminNames(admin: Obj, data: BuiltIn[]) {
    const top = (name: string) => data.find((f) => f.name === name);
    if (typeof admin.useAsTitle === "string") {
      const name = admin.useAsTitle;
      const f = top(name);
      // A list of values reads badly as a title.
      const many = !!f && ((["text", "number"].includes(f.type) && f.hasMany === true) || (f.type === "select" && f.multiple === true));
      const titled = !!f && !many && (set(f.virtual) || ["text", "textarea", "email", "slug", "number", "date", "select"].includes(f.type));
      // Through a link to many, a virtual holds one value per linked document.
      const throughMany = virtualFields(data).some((v) => v.path === name && v.many);
      if (!titled || throughMany) return this.bad("useAsTitle", "admin.useAsTitle");
    }
    for (const key of ["defaultColumns", "listSearchableFields"] as const) {
      const names = Array.isArray(admin[key]) ? (admin[key] as string[]) : [];
      const twice = names.findIndex((n, i) => names.indexOf(n) < i);
      if (twice >= 0) return this.bad(key, `admin.${key}.${twice}`);
    }
    for (const [i, name] of ((admin.defaultColumns ?? []) as string[]).entries())
      if (!DOCUMENT_COLUMNS.includes(name) && !top(name)) return this.bad("defaultColumns", `admin.defaultColumns.${i}`);
    for (const [i, name] of ((admin.listSearchableFields ?? []) as string[]).entries()) {
      const f = top(name);
      // Searched with `like`, which only a stored text value takes.
      const searchable =
        !!f && !set(f.virtual) && !f.computed && ((f.type === "text" && f.hasMany !== true) || ["textarea", "email", "url", "code", "slug"].includes(f.type));
      if (!searchable) return this.bad("listSearchableFields", `admin.listSearchableFields.${i}`);
    }
  }

  /** The server's `check_layout`: layout fields' own rules, on the raw tree. */
  checkLayout(fields: Field[], root: Field[], loc: string, prefix: string, within: Within) {
    fields.forEach((f, i) => {
      const here = `${loc}.${i}`;
      if (LAYOUT.includes(f.type)) this.layoutRules(f, root, here, prefix, within);
      if (f.type === "row" || f.type === "collapsible") this.checkLayout(f.fields ?? [], root, `${here}.fields`, prefix, within);
      else if (f.type === "group" || f.type === "array") this.checkLayout(f.fields ?? [], root, `${here}.fields`, join(prefix, f.name ?? ""), within);
      else if (f.type === "blocks" || f.type === "richText") {
        const path = join(prefix, f.name ?? "");
        defsOf(f).forEach((b, bi) =>
          this.within(b.shared, `${here}.blocks.${bi}`, () => this.checkLayout(b.fields, root, `${here}.blocks.${bi}.fields`, path, [...within, [path, b.slug]])),
        );
        if (f.type === "richText")
          for (const [c, nodeFields] of uploadNodes(f)) this.checkLayout(nodeFields, root, `${here}.upload.collections.${c}.fields`, path, [...within, [path, `@${c}`]]);
      } else if (f.type === "tabs")
        (f.tabs ?? []).forEach((tab, ti) => this.checkLayout(tab.fields, root, `${here}.tabs.${ti}.fields`, tab.name ? join(prefix, tab.name) : prefix, within));
    });
  }

  layoutRules(f: Field, root: Field[], here: string, prefix: string, within: Within) {
    const inside = dataFields([f]).map((d) => join(prefix, d.name ?? ""));
    const admin = checkAdmin(f.admin, root, inside, within);
    if (admin) return this.bad(admin, here);
    const wrong =
      !!f.name ||
      f.required === true ||
      set(f.default) ||
      f.unique === true ||
      f.filterable === true ||
      (f.type === "collapsible" && blank(f.label)) ||
      ((f.type === "row" || f.type === "tabs") && set(f.label)) ||
      (f.type === "tabs" && (!f.tabs?.length || f.tabs.some((tab) => blank(tab.label))));
    if (wrong) this.bad("layout", here);
  }

  /** The server's `check_fields`: each data field's rules, at its place. */
  checkFields(fields: [BuiltIn, string][], level: Level, root: Field[], prefix: string, inList: boolean, within: Within) {
    const seen = new Set<string>();
    for (const [f, loc] of fields) {
      // A built-in is the server's own, so only its name counts here.
      if (f.builtin) seen.add(f.name ?? "");
      else this.checkField(f, loc, fields, seen, level, root, prefix, inList, within);
    }
  }

  checkField(f: Field, loc: string, siblings: [Field, string][], seen: Set<string>, level: Level, root: Field[], prefix: string, inList: boolean, within: Within) {
    const bad = (rule: Rule, at = loc) => this.bad(rule, at);
    const name = f.name ?? "";
    if (!isIdentifier(name, true)) return bad("fieldName");
    const reserved = level === "top" ? RESERVED_FIELD_NAMES : level === "block" ? BLOCK_ROW_KEYS : [];
    if (reserved.includes(name)) return bad("reservedName");
    if (seen.has(name)) return bad("duplicateName");
    seen.add(name);
    const indexed = f.unique === true || f.filterable === true || f.type === "slug";
    if (indexed && level !== "top") return bad("indexTopLevel");
    if ((f.unique === true || f.filterable === true) && !indexable(f)) return bad("indexable");
    const path = join(prefix, name);
    const [minL, maxL, min, max, minR, maxR] = [f.minLength, f.maxLength, f.min, f.max, f.minRows, f.maxRows].map(num);
    const rowsSet = minR !== undefined || maxR !== undefined;
    const rowsOut = maxR !== undefined && minR !== undefined && minR > maxR;
    const many = f.hasMany === true;
    // In the order of the server's match arms: the first that applies decides.
    if ((f.type === "text" || f.type === "textarea") && minL !== undefined && maxL !== undefined && minL > maxL) return bad("minMax", `${loc}.maxLength`);
    if (f.type === "number" && min !== undefined && max !== undefined && min > max) return bad("minMaxValue", `${loc}.max`);
    if ((f.type === "text" || f.type === "number" || isLink(f)) && rowsSet && (!many || rowsOut)) return many ? bad("rows", `${loc}.maxRows`) : bad("rowsHasMany");
    if (f.type === "select" || f.type === "radio") {
      const values = ((f.options ?? []) as unknown[]).map(optionValue);
      if (!values.length || new Set(values).size < values.length) return bad("options");
    }
    if ((f.type === "array" || f.type === "blocks") && rowsOut) return bad("rows", `${loc}.maxRows`);
    if (f.type === "slug" && typeof f.from === "string" && !siblings.some(([s]) => s.name === f.from && s.type === "text" && s.hasMany !== true)) return bad("slugFrom");
    if (isLink(f)) {
      if ((num(f.maxDepth) ?? 0) > 5) return bad("maxDepth");
      const targets = targetsOf(f);
      if (!targets.length) return bad("linkTarget");
      // One walk, as the server's: whichever fault comes first decides.
      for (const [i, x] of targets.entries()) {
        if (!isIdentifier(x, false)) return bad("linkTarget");
        if (targets.indexOf(x) < i) return bad("linkTargetTwice");
      }
    }
    if (f.type === "group") this.checkFields(locatedData(f.fields ?? [], `${loc}.fields`), "nested", root, path, inList, within);
    if (f.type === "array") this.checkFields(locatedData(f.fields ?? [], `${loc}.fields`), "nested", root, path, true, within);
    if (f.type === "blocks" && !(f.blocks as unknown[] | undefined)?.length) return bad("blocksEmpty");
    if (f.type === "richText") {
      const rule = this.richText(f, loc, root, path, within);
      if (rule) return bad(rule);
    }
    // A block node in rich text holds its fields as a block row does.
    const sources = (f.type === "blocks" || f.type === "richText" ? ((f.blocks ?? []) as Obj[]) : []).map((b) => String(b.slug ?? b.blockRef ?? ""));
    if (sources.some((slug, i) => !isIdentifier(slug, false) || sources.indexOf(slug) < i)) return bad("blockSlug");
    for (const b of defsOf(f)) {
      const bi = ((f.blocks ?? []) as unknown[]).indexOf(b);
      this.within(b.shared, `${loc}.blocks.${bi}`, () =>
        this.checkFields(locatedData(b.fields, `${loc}.blocks.${bi}.fields`), "block", root, path, true, [...within, [path, b.slug]]),
      );
    }
    if (f.type === "join") {
      const limit = num(f.defaultLimit);
      const wrong =
        inList ||
        f.required === true ||
        f.unique === true ||
        f.filterable === true ||
        set(f.default) ||
        set(f.virtual) ||
        (limit !== undefined && (limit < 1 || limit > 100)) ||
        !isIdentifier(String(f.collection ?? ""), false) ||
        !String(f.on ?? "")
          .split(".")
          .every((s) => isIdentifier(s, true));
      if (wrong) return bad("join");
    }
    if (typeof f.virtual === "string" && !virtualOk(f, f.virtual, root, inList)) return bad("virtual");
    const admin = checkAdmin(f.admin, root, [path], within);
    if (admin) bad(admin);
  }

  /** A rich text field's own rules; its upload nodes' fields are checked as it goes. */
  richText(f: Field, loc: string, root: Field[], path: string, within: Within): Rule | undefined {
    const features = Array.isArray(f.features) ? (f.features as string[]) : undefined;
    const relationTo = Array.isArray(f.relationTo) ? (f.relationTo as string[]) : [];
    const blocks = (f.blocks ?? []) as unknown[];
    const upload = isObj(f.upload) ? f.upload : undefined;
    // Settings no editor could use are refused rather than left to puzzle.
    if (features) {
      if (new Set(features).size < features.length) return "richText";
      if (blocks.length && !features.includes("block")) return "richText";
      if (upload && !features.includes("upload")) return "richText";
      if (relationTo.length && !features.some((x) => ["link", "relationship", "upload"].includes(x))) return "richText";
    }
    if (relationTo.some((x, i) => !isIdentifier(x, false) || relationTo.indexOf(x) < i)) return "richText";
    if (upload) {
      const nodes = uploadNodes(f);
      if (!nodes.length) return "uploadNodes";
      for (const [c, fields] of nodes) {
        if (!relationTo.includes(c)) return "uploadNodes";
        this.checkFields(locatedData(fields, `${loc}.upload.collections.${c}.fields`), "nested", root, path, true, [...within, [path, `@${c}`]]);
      }
    }
    return undefined;
  }
}

/** Every `{blockRef}` in `fields` with its place, in the order the server's `visit_fields`
 * meets them: a field's own references, then inside it. */
function refsIn(fields: Field[], at: string): [string, string][] {
  return fields.flatMap((f, i): [string, string][] => {
    const here = `${at}.${i}`;
    const blocks = (f.blocks ?? []) as Obj[];
    const own = blocks.flatMap((b, bi): [string, string][] => (typeof b.blockRef === "string" ? [[b.blockRef, `${here}.blocks.${bi}`]] : []));
    return [
      ...own,
      ...refsIn(f.fields ?? [], `${here}.fields`),
      ...(f.tabs ?? []).flatMap((tab, ti) => refsIn(tab.fields, `${here}.tabs.${ti}.fields`)),
      ...blocks.flatMap((b, bi) => (Array.isArray(b.fields) ? refsIn(b.fields as Field[], `${here}.blocks.${bi}.fields`) : [])),
      ...uploadNodes(f).flatMap(([c, nodeFields]) => refsIn(nodeFields, `${here}.upload.collections.${c}.fields`)),
    ];
  });
}

/** Why the reference to `ref`, inside the shared blocks `chain`, can't be expanded. */
function refRule(world: Schema[], ref: string, chain: string[]): Rule | undefined {
  if (chain.includes(ref) || chain.length >= MAX_BLOCK_NESTING) return "nesting";
  const found = blockOf(world, ref);
  if (!found) return "blockRef";
  for (const [inner] of refsIn(found.fields, "fields")) {
    const rule = refRule(world, inner, [...chain, ref]);
    if (rule) return rule;
  }
  return undefined;
}

/** A single comparable value, as the server's `is_indexable`. */
export function indexable(f: Field): boolean {
  if (f.type === "select") return f.multiple !== true;
  if (isLink(f)) return f.hasMany !== true && typeof f.relationTo === "string";
  if (f.type === "text" || f.type === "number") return f.hasMany !== true;
  return !["json", "join", "group", "array", "blocks", "richText", "row", "collapsible", "tabs", "point"].includes(f.type);
}

/** The server's `check_virtual`: a field holding one value, read through a link. */
function virtualOk(f: Field, path: string, root: Field[], inList: boolean): boolean {
  if (inList || f.type === "slug") return false;
  if (["group", "array", "blocks", "richText", "relationship", "upload", "join", ...LAYOUT].includes(f.type)) return false;
  if (f.required === true || f.unique === true || f.filterable === true || set(f.default)) return false;
  return splitVirtual(root, path) !== undefined;
}

/** `meta.editor.name` split into the link field (through groups) and the path read. */
function splitVirtual(root: Field[], path: string): { link: Field; read: string } | undefined {
  const segments = path.split(".");
  let current = root;
  for (const [i, segment] of segments.entries()) {
    const f = current.find((x) => x.name === segment);
    if (!f) return undefined;
    if (f.type === "group") current = f.fields ?? [];
    else if (isLink(f) && i + 1 < segments.length) return { link: f, read: segments.slice(i + 1).join(".") };
    else return undefined;
  }
  return undefined;
}

type Virtual = { path: string; field: Field; link: Field; read: string; many: boolean };
function virtualFields(data: Field[]): Virtual[] {
  const out: Virtual[] = [];
  const walk = (fields: Field[], prefix: string) => {
    for (const f of fields) {
      const path = join(prefix, f.name ?? "");
      const split = typeof f.virtual === "string" ? splitVirtual(data, f.virtual) : undefined;
      if (split) out.push({ path, field: f, link: split.link, read: split.read, many: split.link.hasMany === true });
      else if (f.type === "group") walk(f.fields ?? [], path);
    }
  };
  walk(data, "");
  return out;
}

function joinFields(data: Field[]): { path: string; f: Field }[] {
  const out: { path: string; f: Field }[] = [];
  const walk = (fields: Field[], prefix: string) => {
    for (const f of fields) {
      const path = join(prefix, f.name ?? "");
      if (f.type === "join") out.push({ path, f });
      else if (f.type === "group") walk(f.fields ?? [], path);
    }
  };
  walk(data, "");
  return out;
}

/** Every field at `path` in data fields, through groups, lists and node types. */
function fieldsAt(fields: Field[], path: string): Field[] {
  const dot = path.indexOf(".");
  const [head, rest] = dot < 0 ? [path, undefined] : [path.slice(0, dot), path.slice(dot + 1)];
  const f = fields.find((x) => x.name === head);
  if (!f) return [];
  if (rest === undefined) return [f];
  if (f.type === "group" || f.type === "array") return fieldsAt(f.fields ?? [], rest);
  if (f.type === "blocks" || f.type === "richText") return nodeTypes(f).flatMap(([, inner]) => fieldsAt(inner, rest));
  return [];
}

/** The field a virtual reads, through groups only: a value inside a list has no one place. */
function readField(fields: Field[], path: string): Field | undefined {
  const segments = path.split(".");
  let current = fields;
  for (const [i, segment] of segments.entries()) {
    const f = current.find((x) => x.name === segment);
    if (!f || i === segments.length - 1) return f;
    if (f.type !== "group") return undefined;
    current = f.fields ?? [];
  }
  return undefined;
}

/** Whether two fields store the same shape, as the server's `same_type`. */
function sameType(a: Field, b: Field): boolean {
  const many = (f: Field) => f.hasMany === true;
  if ((a.type === "text" && b.type === "text") || (a.type === "number" && b.type === "number")) return many(a) === many(b);
  const plain = (f: Field) => (f.type === "text" && !many(f)) || f.type === "textarea" || f.type === "code";
  if (plain(a) && plain(b)) return true;
  const one = (f: Field) => f.type === "radio" || (f.type === "select" && f.multiple !== true);
  if (one(a) && one(b)) return true;
  if (a.type === "select" && b.type === "select") return (a.multiple === true) === (b.multiple === true);
  if (a.type === "date" && b.type === "date") return (a.dateOnly === true) === (b.dateOnly === true);
  if (isLink(a) && isLink(b)) return many(a) === many(b);
  return kindOf(a) === kindOf(b);
}

/** `template` with each `{name}` filled; `undefined` when a `{` never closes. */
function fillUrl(template: string, value: (name: string) => string): string | undefined {
  let out = "";
  let rest = template;
  for (let open = rest.indexOf("{"); open >= 0; open = rest.indexOf("{")) {
    const close = rest.indexOf("}", open);
    if (close < 0) return undefined;
    out += rest.slice(0, open) + value(rest.slice(open + 1, close));
    rest = rest.slice(close + 1);
  }
  return out + rest;
}

function safeHref(href: string): boolean {
  if (UNSAFE.test(href)) return false;
  return ["http://", "https://", "mailto:", "tel:", "#"].some((p) => href.slice(0, p.length).toLowerCase() === p) || (href.startsWith("/") && !href.startsWith("//"));
}

/** Whether `url`'s path has a `.` or `..` segment; browsers read `%2e` as `.` too. */
function hasDotSegment(url: string): boolean {
  return url
    .split(/[?#]/)[0]
    .split("/")
    .map((seg) => seg.toLowerCase().replaceAll("%2e", "."))
    .some((seg) => seg === "." || seg === "..");
}

/** Whether a stored `where` names `_status`, at its top or inside `and`/`or`. */
function namesStatus(group: unknown): boolean {
  return Object.entries(o(group)).some(([k, v]) => k === "_status" || ((k === "and" || k === "or") && (Array.isArray(v) ? v : Object.values(o(v))).some(namesStatus)));
}

/** Every link and rich text field with its data path, as the server's `fields_where` walks them. */
const linksOf = (fields: Field[]) => located(fields, "fields", "").filter((l) => isLink(l.f) || l.f.type === "richText");
const uploadTargets = (f: Field): string[] => (f.type === "upload" ? targetsOf(f) : f.type === "richText" ? uploadNodes(f).map(([c]) => c) : []);

/** The upload and rich text fields in other content types that take files from `slug`, each
 * with its schema and data path: what keeps it holding files (`check_upload_referrers`). */
export function uploadReferrers(slug: string, schemas: Schema[]): { schema: Schema; path: string; f: Field }[] {
  const shared = schemas.filter((s) => s.kind === "block");
  return schemas
    .filter((s) => s.kind !== "block" && s.slug !== slug)
    .flatMap((schema) =>
      linksOf(expand(schema.fields, shared, []))
        .filter(({ f }) => uploadTargets(f).includes(slug))
        .map(({ f, path }) => ({ schema, path, f })),
    );
}

/** The server's checks for `schema`, as a create (`new`) or a change would meet them,
 * against the other schemas in `world`: every error the admin can see, in the order the
 * server checks, so the first is the one the server would answer with. `builtin` is the
 * system's own `folders`. What needs the database or the roles (access rules, filters and
 * `where`, a default's value, duplicates, a taken slug) is left to the server's preview.
 *
 * shortcut: not mirrored, so only the server's preview refuses them:
 * - `$user.id` defaults (none on a global or on users), which Default value offers only
 *   where the server takes them;
 * - preview URL placeholders, which renaming or removing a field can break even though the
 *   builder doesn't edit them;
 * - `defaultPopulate` below the top level: what a selection inside a group or blocks names,
 *   and its values' types, which When linked keeps as stored;
 * - `defaultPopulate` on a global, which the Settings tab doesn't offer;
 * - response headers and the server's storage limits;
 * - `check_folders_schema`, since folders stay out of the builder (R7);
 * - other schemas a change breaks (`check_dependents`).
 * Order differs where the server stops at the first error and this goes on: after a bad
 * slug, a shared block's options, or an upload rule, the server checks nothing more, while
 * the rest here still runs. Mirror these when the builder edits them. */
export function checkSchema(schema: Schema, world: SchemaEntry[], opts: { new?: boolean; builtin?: boolean } = {}): CheckError[] {
  const others = world.map((e) => e.schema).filter((s) => s.slug !== schema.slug);
  // The schemas a link can reach: shared blocks never are.
  const own = (slug: string) => (slug === schema.slug ? schema : others.find((s) => s.slug === slug && s.kind !== "block"));
  const shared = others.filter((s) => s.kind === "block");
  const chain = kind(schema) === "block" ? [schema.slug] : [];
  const expanded = expand(schema.fields, shared, chain);
  const fields = opts.builtin && schema.slug === "folders" ? withFolderList(expanded) : expanded;
  const c = new Checker(schema, shared, fields);
  // References first, as the server expands before it checks a schema that has them.
  c.expandErrors(schema.fields, chain);
  c.checkAs();
  const data = c.data();
  const dataOfOther = (s: Schema) => dataOf(s, expand(s.fields, shared, []));
  const all = located(fields, "fields", "");
  const missingTargets = () => {
    // Each link target is a collection. The folder link's target is the server's to make.
    const targets = [...new Set(all.flatMap(({ f }) => (isLink(f) || f.type === "richText" ? targetsOf(f) : [])))].sort();
    for (const target of targets) {
      const found = own(target);
      const ok = target === schema.slug ? kind(schema) !== "block" : !!found && kind(found) === "collection";
      const l = all.find(({ f }) => (isLink(f) || f.type === "richText") && targetsOf(f).includes(target));
      if (!ok && l) c.bad("relationTarget", l.shared ? l.loc : `${l.loc}.relationTo`);
    }
  };
  if (opts.new) missingTargets();
  for (const v of virtualFields(data))
    for (const slug of targetsOf(v.link)) {
      const target = own(slug);
      if (!target) continue;
      const read = readField(slug === schema.slug ? data : dataOfOther(target), v.read);
      if (!read || set(read.virtual) || !sameType(read, v.field)) c.bad("virtualTarget", c.optionPlace(v.path, "virtual"));
    }
  for (const j of joinFields(data)) {
    const slug = String(j.f.collection);
    const target = own(slug);
    if (!target || kind(target) !== "collection") {
      c.bad("joinTarget", c.optionPlace(j.path, "collection"));
      continue;
    }
    // Inside blocks several block types may have the path: any one linking here will do.
    const found = fieldsAt(slug === schema.slug ? data : dataOfOther(target), String(j.f.on));
    const onField = found.find((f) => isLink(f) && targetsOf(f).includes(schema.slug)) ?? found[0];
    if (!onField || !isLink(onField) || !targetsOf(onField).includes(schema.slug)) c.bad("joinTarget", c.optionPlace(j.path, "on"));
  }
  // As the server's `check_link_targets`: per field, each target holds files where it must, and
  // can answer the field's filter.
  for (const { f, path } of linksOf(fields)) {
    const uploads = uploadTargets(f);
    for (const slug of isLink(f) ? targetsOf(f) : uploads) {
      const target = own(slug);
      if (!target) continue;
      if (uploads.includes(slug) && !uploadOf(target)) c.bad("uploadTarget", c.optionPlace(path, f.type === "upload" ? "relationTo" : "upload.collections"));
      else if (isLink(f) && isObj(f.filterOptions) && !answers(f.filterOptions, slug === schema.slug ? data : dataOfOther(target)))
        c.bad("filterTarget", c.optionPlace(path, "filterOptions"));
    }
  }
  const linking = others.filter((s) => s.kind !== "block");
  // A create has nothing pointing at it yet, and users can't be created.
  if (opts.new) return c.out;
  if (!uploadOf(schema) && uploadReferrers(schema.slug, others).length) c.bad("uploadReferrers", "");
  const filtersStatus = (s: Schema) =>
    joinFields(dataOfOther(s)).some((j) => j.f.collection === schema.slug && namesStatus(j.f.where)) ||
    linksOf(expand(s.fields, shared, [])).some(({ f }) => isLink(f) && targetsOf(f).includes(schema.slug) && namesStatus(f.filterOptions));
  if (!draftsOf(schema) && linking.some(filtersStatus)) c.bad("statusReferrers", "");
  if (schema.slug === "users") checkUsers(c, schema, data);
  missingTargets();
  return c.out;
}

/** Whether every field `where` names is one `data` has, or a column every document has.
 * shortcut: only a path's first segment is checked; the server's preview checks the rest. */
function answers(where: Obj, data: Field[]): boolean {
  return Object.entries(where).every(([k, v]) =>
    k === "and" || k === "or"
      ? // A list of groups, or a map of them, as the server's `where` parser takes; anything
        // else it refuses.
        (Array.isArray(v) ? v : isObj(v) ? Object.values(v) : null)?.every((w) => !isObj(w) || answers(w, data)) === true
      : [...DOCUMENT_COLUMNS, "_status"].includes(k.split(".")[0]) || data.some((f) => f.name === k.split(".")[0]),
  );
}

/** The server's `check_users_schema`: setup and sign-in fill a text `name`, and the account
 * keeps email, role and password. */
function checkUsers(c: Checker, schema: Schema, data: BuiltIn[]) {
  if (isObj(schema.access) && Object.values(schema.access).some(set)) return c.bad("users", "access");
  if (on(schema.versions)) return c.bad("users", "versions");
  const taken = data.find((f) => ACCOUNT_KEYS.includes(f.name ?? ""));
  if (taken) return c.bad("users", c.place(taken.name ?? ""));
  if (!data.some((f) => f.name === "name" && !set(f.virtual) && f.type === "text" && f.hasMany !== true)) c.bad("users", "fields");
}

/** The system folders list the collections filed in them, which may be none yet. */
function withFolderList(fields: Field[]): Field[] {
  return fields.map((f) => (f.name === "collections" && f.type === "select" && !(f.options as unknown[] | undefined)?.length ? { ...f, options: ["folders"] } : f));
}
