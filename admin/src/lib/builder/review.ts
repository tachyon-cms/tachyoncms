import "./text.ts";
import type { ApiError } from "#lib/api/errors.ts";
import { canonicalJson } from "#lib/form/canonical.ts";
import { t } from "#lib/i18n/t.ts";
import { docHref, globalHref, listHref } from "#lib/nav.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { fieldLabel, humanise, labelOf } from "#lib/schema/labels.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Preview } from "./changes.ts";
import { inSentence, typeName } from "./types.ts";

export type Line = {
  mark: "removed" | "renamed" | "invalid" | "retargeted" | "added" | "layout" | "settings" | "index";
  text: string;
  examples?: { id: string; title: string; href: string }[];
  link?: { text: string; href: string };
};
export type Review = { touching: Line[]; safe: Line[]; parts: { heading: string; review: Review }[]; primary: string; confirm: boolean };
/** `titles`: example documents' titles by id. `schemas`: the others, for target and reaching
 * schemas' names and the shared blocks their fields use. */
export type ReviewContext = { draft: Schema; baseline: Schema; titles: Map<string, string>; schemas?: Schema[] };

type Obj = Record<string, unknown>;
type Def = { slug?: string; blockRef?: string; labels?: Schema["labels"]; fields?: Field[] };
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** The field, block type or upload node at a data path, with its labels as "SEO › Meta title".
 * Block types add their slug to the path and upload nodes `@collection`; a `{blockRef}` is
 * read from `world`. */
function locate(schema: Schema, path: string, world: Schema[]): { label: string; field: Field | Def } | undefined {
  const labels: string[] = [];
  let fields: Field[] | null = dataFields(schema.fields);
  let holder: Field | null = null;
  let found: Field | Def | undefined;
  for (const seg of path.split(".")) {
    if (fields) {
      const f: Field | undefined = fields.find((x) => x.name === seg);
      if (!f) return undefined;
      labels.push(fieldLabel(f));
      found = f;
      const types: boolean = f.type === "blocks" || f.type === "richText";
      holder = types ? f : null;
      fields = types ? null : dataFields(f.fields ?? []);
      continue;
    }
    if (!holder) return undefined;
    if (seg.startsWith("@")) {
      const nodes = isObj(holder.upload) && isObj(holder.upload.collections) ? holder.upload.collections : {};
      const node = nodes[seg.slice(1)];
      if (!isObj(node)) return undefined;
      labels.push(nameOf(seg.slice(1), world));
      found = node as Def;
      fields = dataFields((node.fields ?? []) as Field[]);
    } else {
      const defs = (Array.isArray(holder.blocks) ? holder.blocks : []) as Def[];
      let def = defs.find((b) => b.slug === seg || b.blockRef === seg);
      if (def?.blockRef) def = world.find((s) => s.slug === def?.blockRef && s.kind === "block");
      if (!def) return undefined;
      labels.push(def.labels?.singular ?? def.labels?.plural ?? humanise(seg));
      found = def;
      fields = dataFields(def.fields ?? []);
    }
    holder = null;
  }
  return found && { label: labels.join(" › "), field: found };
}

/** A collection's plural label, from `world` when it's there. */
function nameOf(slug: string, world: Schema[]): string {
  const s = world.find((x) => x.slug === slug);
  return s ? labelOf(s).plural : humanise(slug);
}

/** What the draft changed on a field the server says changed options (R21). */
export function optionsWhat(before: Field, after: Field): string {
  // What the server compares beyond the label and `admin`; nested fields are their own changes.
  const strip = (f: Field) => Object.fromEntries(Object.entries(f).filter(([k]) => !["label", "admin", "name", "fields", "tabs", "blocks"].includes(k)));
  const same = (a: unknown, b: unknown) => canonicalJson(a) === canonicalJson(b);
  const adminOf = (f: Field) => (isObj(f.admin) ? f.admin : {});
  const label = !same(before.label, after.label);
  if (!same(strip(before), strip(after))) return label ? t("builder.review.what.labelOptions") : t("builder.review.what.options");
  if (label) return t("builder.review.what.label");
  const { description: a, ...restA } = adminOf(before);
  const { description: b, ...restB } = adminOf(after);
  return !same(a, b) && same(restA, restB) ? t("builder.review.what.help") : t("builder.review.what.display");
}

/** "Creates Products with 4 fields.": the fields stored at its top level. */
export function createLine(schema: Schema): string {
  const count = dataFields(schema.fields).filter((f) => f.name).length;
  return t("builder.review.create", { name: labelOf(schema).plural, count });
}

type Side = { schema: Schema; world: Schema[] };
type Place = { before: Side; after: Side; slug: string; global: boolean; noun: { singular: string; plural: string } };

function placeOf(schema: Schema, ctx: ReviewContext): Place {
  const others = (ctx.schemas ?? []).filter((s) => s.slug !== ctx.draft.slug);
  const { singular, plural } = labelOf(schema);
  return {
    before: { schema: schema === ctx.draft ? ctx.baseline : schema, world: [ctx.baseline, ...others] },
    after: { schema, world: [ctx.draft, ...others] },
    slug: schema.slug,
    global: schema.kind === "global",
    noun: { singular: inSentence(singular), plural: inSentence(plural) },
  };
}

/** Each line of `p`, and the costliest removal for the primary button. */
function sentences(p: Preview, at: Place, ctx: ReviewContext): { touching: Line[]; safe: Line[]; cost?: { field: string; count: number } } {
  const touching: Line[] = [];
  const safe: Line[] = [];
  const add = (list: Line[], mark: Line["mark"], text: string) => {
    if (!list.some((l) => l.text === text)) list.push({ mark, text });
  };
  // The new path a rename gave each old one, so a field reads by the label it had.
  const renames = p.diff.changes.filter((c) => c.type === "renamed");
  const oldPath = (path: string) => {
    for (const r of renames) if (path === r.to || path.startsWith(`${r.to}.`)) return r.from + path.slice(r.to.length);
    return path;
  };
  const before = (path: string) => locate(at.before.schema, path, at.before.world);
  const after = (path: string) => locate(at.after.schema, path, at.after.world);
  const humanPath = (path: string) => path.split(".").map((s) => humanise(s.replace(/^@/, ""))).join(" › ");
  const was = (path: string) => before(path)?.label ?? humanPath(path);
  const is = (path: string) => after(path)?.label ?? humanPath(path);
  // A changed field reads by the label it had: that's the one being reviewed.
  const known = (path: string) => before(oldPath(path))?.label ?? is(path);
  const counts = (count: number) => ({ count, ...at.noun });
  const targets = (to: string) => to.split(", ").map((slug) => nameOf(slug, at.after.world)).join(", ");
  const holding = (path: string) => p.holding[path] ?? 0;
  const parent = (path: string) => path.split(".").slice(0, -1).join(".");
  const last = (path: string) => path.split(".").at(-1) ?? path;
  const short = (label: string) => label.split(" › ").at(-1) as string;
  const misfit = (n: number) => (n ? t("builder.review.misfit", counts(n)) : t("builder.review.misfitNone", at.noun));
  const hits = (path: string) =>
    p.examples.filter((e) => e.errors.some((x) => {
      const clean = x.path.split(".").filter((s) => !/^\d+$/.test(s)).join(".");
      return clean === path || clean.startsWith(`${path}.`);
    }));
  let cost: { field: string; count: number } | undefined;

  for (const c of p.diff.changes) {
    switch (c.type) {
      case "removed": {
        const n = holding(c.path);
        if (c.kind === "block" || last(c.path).startsWith("@")) {
          const block = short(was(c.path));
          if (n) touching.push({ mark: "invalid", text: t("builder.review.removedBlock", { block, field: was(parent(c.path)), ...counts(n) }) });
          else add(safe, "removed", t("builder.review.removedBlock", { block, field: was(parent(c.path)), ...counts(n) }));
          break;
        }
        const field = was(c.path);
        if (!n) {
          add(safe, "removed", t("builder.review.removedNone", { field, total: p.documents, ...at.noun }));
          break;
        }
        touching.push({ mark: "removed", text: t("builder.review.removed", { field, total: p.documents, ...counts(n) }) });
        if (!cost || n > cost.count) cost = { field, count: n };
        break;
      }
      case "renamed":
        touching.push({ mark: "renamed", text: t("builder.review.renamed", { old: was(c.from), new: is(c.to) }) });
        break;
      case "typeChanged": {
        const field = known(c.path);
        const old = before(oldPath(c.path))?.field as Field | undefined;
        const now = after(c.path)?.field as Field | undefined;
        let first: string;
        if (c.from === c.to) {
          const many = (f?: Field) => !!(f?.hasMany || f?.multiple);
          const what =
            c.to === "date"
              ? now?.dateOnly ? t("builder.review.shape.toDate") : t("builder.review.shape.toDateTime")
              : many(old) ? t("builder.review.shape.toOne") : t("builder.review.shape.toList");
          first = t("builder.review.shape", { field, what });
        } else {
          first = t("builder.review.becomes", { field, type: typeName(now ?? { type: c.to }) });
        }
        touching.push({ mark: "invalid", text: `${first} ${misfit(holding(c.path))}` });
        break;
      }
      case "optionsChanged": {
        const field = known(c.path);
        const examples = hits(c.path);
        if (examples.length) {
          touching.push({
            mark: "invalid",
            text: t("builder.review.rules", { field, ...counts(p.invalid) }),
            examples: examples.map((e) => ({
              id: e.id,
              title: ctx.titles.get(e.id) ?? e.id.slice(0, 8),
              href: at.global ? globalHref(at.slug) : docHref(at.slug, e.id),
            })),
          });
          break;
        }
        const old = before(oldPath(c.path))?.field as Field | undefined;
        const now = after(c.path)?.field as Field | undefined;
        const what = old && now ? optionsWhat(old, now) : t("builder.review.what.options");
        add(safe, "settings", t("builder.review.options", { field, what }));
        break;
      }
      case "added":
        if (c.kind === "block" || last(c.path).startsWith("@"))
          add(safe, "added", t("builder.review.addedBlock", { block: short(is(c.path)), field: is(parent(c.path)) }));
        else add(safe, "added", t("builder.review.added", { field: is(c.path), type: typeName((after(c.path)?.field as Field) ?? { type: c.kind }) }));
        break;
      case "layoutChanged":
        add(safe, "layout", t("builder.review.layout"));
        break;
      case "urlChanged": {
        const url = at.after.schema.url;
        if (typeof url === "string" && url) {
          add(safe, "settings", t("builder.review.permalink", { url }));
          break;
        }
        add(safe, "settings", t("builder.review.listing", at.noun));
        break;
      }
      case "collectionOptionsChanged":
      case "adminChanged":
        add(safe, "settings", t("builder.review.listing", at.noun));
        break;
      case "versionsChanged": {
        const [from, to] = c.drafts;
        if (from !== to) add(safe, "settings", to ? t("builder.review.draftsOn", at.noun) : t("builder.review.draftsOff"));
        if (p.pruned) touching.push({ mark: "removed", text: t("builder.review.pruned", { count: p.pruned }) });
        else if (c.maxVersions[0] !== c.maxVersions[1]) add(safe, "settings", t("builder.review.versionsKept", at.noun));
        break;
      }
      case "uploadChanged":
        if (c.removed) {
          const n = p.holdingFiles;
          if (n) touching.push({ mark: "removed", text: `${t("builder.review.noFiles")} ${t("builder.review.loseFile", counts(n))}` });
          else add(safe, "removed", t("builder.review.noFiles"));
        } else add(safe, "settings", t("builder.review.sizes", { count: p.documents }));
        break;
      case "relinked":
        add(safe, "retargeted", t("builder.review.relinked", { field: known(c.path), to: targets(c.to) }));
        break;
      case "retargeted": {
        const n = holding(c.path);
        const first = t("builder.review.retargeted", { field: known(c.path), to: targets(c.to) });
        if (n) touching.push({ mark: "retargeted", text: `${first} ${t("builder.review.loseLink", counts(n))}` });
        else add(safe, "retargeted", first);
        break;
      }
      case "virtualRemoved":
        add(safe, "removed", t("builder.review.virtualRemoved", { field: was(c.path) }));
        break;
    }
  }
  for (const path of p.duplicates) touching.push({ mark: "invalid", text: t("builder.review.duplicates", { field: is(path), ...at.noun }) });
  // An index reads `title (unique)`; one field can have several.
  const indexed = (label: string) => label.replace(/ \([^)]*\)$/, "");
  for (const path of new Set(p.indexes.create.map(indexed))) add(safe, "index", t("builder.review.indexCreate", { field: is(path) }));
  for (const path of new Set(p.indexes.drop.map(indexed))) add(safe, "index", t("builder.review.indexDrop", { field: was(path) }));
  return { touching, safe, cost };
}

function build(p: Preview, at: Place, ctx: ReviewContext): Review & { cost?: { field: string; count: number; noun: Place["noun"] } } {
  const { touching, safe, cost } = sentences(p, at, ctx);
  let costliest = cost && { ...cost, noun: at.noun };
  const parts = Object.entries(p.collections ?? {}).map(([slug, sub]) => {
    const schema = (ctx.schemas ?? []).find((s) => s.slug === slug) ?? { slug, fields: [] };
    const review = build(sub, placeOf(schema, ctx), ctx);
    if (review.cost && (!costliest || review.cost.count > costliest.count)) costliest = review.cost;
    return { heading: t("builder.review.part", { plural: labelOf(schema).plural }), review };
  });
  const primary = costliest
    ? t("builder.review.primary", { field: costliest.field, count: costliest.count, ...costliest.noun })
    : t("builder.review.save");
  return { touching, safe, parts, primary, confirm: p.needsConfirmation, cost: costliest };
}

/** A preview as sentences (D11): what touches stored content, what doesn't, each schema a
 * shared block reaches, and the primary button's words. */
export function reviewOf(p: Preview, ctx: ReviewContext): Review {
  const review = build(p, placeOf(ctx.draft, ctx), ctx);
  delete review.cost;
  return review;
}

/** A refused save as a line: `duplicates` and `drafts` by their codes, any other in the
 * server's own words (a name clash's sentence). */
export function refusalLine(e: ApiError, ctx: ReviewContext): Line {
  const at = placeOf(ctx.draft, ctx);
  if (e.code === "duplicates" && e.errors[0]) {
    const path = e.errors[0].path;
    const field = locate(ctx.draft, path, at.after.world)?.label ?? humanise(path);
    return {
      mark: "invalid",
      text: t("builder.review.duplicates", { field, ...at.noun }),
      link: { text: t("builder.review.duplicatesLink", { field }), href: listHref(ctx.draft.slug, `?sort=${encodeURIComponent(path)}`) },
    };
  }
  if (e.code === "drafts") return { mark: "invalid", text: t("builder.review.drafts", at.noun) };
  return { mark: "invalid", text: e.detail || e.title };
}
