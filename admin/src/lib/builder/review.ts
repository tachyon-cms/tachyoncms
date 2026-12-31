import "./text.ts";
import type { ApiError } from "#lib/api/errors.ts";
import { canonicalJson } from "#lib/form/canonical.ts";
import { t } from "#lib/i18n/t.ts";
import { docHref, globalHref, listHref } from "#lib/nav.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { fieldLabel, humanise, labelOf } from "#lib/schema/labels.ts";
import { shortId } from "#lib/schema/title.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Preview } from "./changes.ts";
import { inSentence, typeName } from "./types.ts";

export type Line = {
  mark:
    | "removed"
    | "renamed"
    | "invalid"
    | "retargeted"
    | "added"
    | "layout"
    | "settings"
    | "index";
  text: string;
  examples?: { id: string; title: string; href: string }[];
  link?: { text: string; href: string };
};
/** `refused`: the lines already say the server refuses this save, so none is offered. */
export type Review = {
  touching: Line[];
  safe: Line[];
  parts: { heading: string; review: Review }[];
  primary: string;
  confirm: boolean;
  refused?: boolean;
};
/** `titles`: example documents' titles by id. `schemas`: the others, for target and reaching
 * schemas' names and the shared blocks their fields use. */
export type ReviewContext = {
  draft: Schema;
  baseline: Schema;
  titles: Map<string, string>;
  schemas?: Schema[];
};

type Obj = Record<string, unknown>;
type Def = {
  slug?: string;
  blockRef?: string;
  labels?: Schema["labels"];
  fields?: Field[];
};
const isObj = (v: unknown): v is Obj =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** The field, block type or upload node at a data path, with its labels as "SEO › Meta title".
 * Block types add their slug to the path and upload nodes `@collection`; a `{blockRef}` is
 * read from `world`. */
function locate(
  schema: Schema,
  path: string,
  world: Schema[],
): { label: string; field: Field | Def; data: string } | undefined {
  const labels: string[] = [];
  // The path as stored rows read it: a block type or upload node adds no key of its own.
  const data: string[] = [];
  let fields: Field[] | null = dataFields(schema.fields);
  let holder: Field | null = null;
  let found: Field | Def | undefined;
  for (const seg of path.split(".")) {
    if (fields) {
      const f: Field | undefined = fields.find((x) => x.name === seg);
      if (!f) return undefined;
      labels.push(fieldLabel(f));
      data.push(seg);
      found = f;
      const types: boolean = f.type === "blocks" || f.type === "richText";
      holder = types ? f : null;
      fields = types ? null : dataFields(f.fields ?? []);
      continue;
    }
    if (!holder) return undefined;
    if (seg.startsWith("@")) {
      const nodes =
        isObj(holder.upload) && isObj(holder.upload.collections)
          ? holder.upload.collections
          : {};
      const node = nodes[seg.slice(1)];
      if (!isObj(node)) return undefined;
      labels.push(nameOf(seg.slice(1), world));
      found = node as Def;
      fields = dataFields((node.fields ?? []) as Field[]);
    } else {
      const defs = (Array.isArray(holder.blocks) ? holder.blocks : []) as Def[];
      let def = defs.find((b) => b.slug === seg || b.blockRef === seg);
      if (def?.blockRef)
        def = world.find((s) => s.slug === def?.blockRef && s.kind === "block");
      if (!def) return undefined;
      labels.push(def.labels?.singular ?? def.labels?.plural ?? humanise(seg));
      found = def;
      fields = dataFields(def.fields ?? []);
    }
    holder = null;
  }
  return (
    found && { label: labels.join(" › "), field: found, data: data.join(".") }
  );
}

/** A collection's plural label, from `world` when it's there. */
function nameOf(slug: string, world: Schema[]): string {
  const s = world.find((x) => x.slug === slug);
  return s ? labelOf(s).plural : humanise(slug);
}

/** Whether an error at `errorPath` (`layout.0.heading`) is about the stored data at `data`.
 * shortcut: an error names a block row by index, not type, so two block types sharing a field
 * name both match it; read the stored row's `blockType` if that ever misleads. */
const under = (errorPath: string, data: string): boolean => {
  const clean = errorPath
    .split(".")
    .filter((s) => !/^\d+$/.test(s))
    .join(".");
  return clean === data || clean.startsWith(`${data}.`);
};

/** The plural labels of the collections a link field's `relationTo` names. */
const targetsOf = (
  relationTo: unknown,
  world: Schema[],
): string | undefined => {
  const slugs =
    typeof relationTo === "string"
      ? [relationTo]
      : Array.isArray(relationTo)
        ? (relationTo as string[])
        : [];
  return slugs.length
    ? slugs.map((slug) => nameOf(slug, world)).join(", ")
    : undefined;
};

type What =
  | "label"
  | "help"
  | "options"
  | "labelOptions"
  | "display"
  | "labelHelp"
  | "labelDisplay";
/** Which of R21's five things the draft changed on a field or block type. */
function whatChanged(before: Field, after: Field): What {
  // What the server compares beyond the label and `admin`; nested fields are their own changes.
  const NOT = [
    "label",
    "labels",
    "admin",
    "name",
    "slug",
    "fields",
    "tabs",
    "blocks",
  ];
  const strip = (f: Field) =>
    Object.fromEntries(Object.entries(f).filter(([k]) => !NOT.includes(k)));
  const adminOf = (f: Field) => (isObj(f.admin) ? f.admin : {});
  const label = !same(
    before.label ?? before.labels,
    after.label ?? after.labels,
  );
  if (!same(strip(before), strip(after)))
    return label ? "labelOptions" : "options";
  const { description: a, ...restA } = adminOf(before);
  const { description: b, ...restB } = adminOf(after);
  const display = same(adminOf(before), adminOf(after))
    ? undefined
    : !same(a, b) && same(restA, restB)
      ? "help"
      : "display";
  if (!label) return display ?? "display";
  return display === "help" ? "labelHelp" : display ? "labelDisplay" : "label";
}
/** What's left once a rename line has named the new label. */
const WITHOUT_LABEL: Record<What, What | null> = {
  label: null,
  labelOptions: "options",
  labelHelp: "help",
  labelDisplay: "display",
  help: "help",
  options: "options",
  display: "display",
};

// Literal keys, so the key scan sees each one.
const WHAT: Record<What, () => string> = {
  label: () => t("builder.review.what.label"),
  help: () => t("builder.review.what.help"),
  options: () => t("builder.review.what.options"),
  labelOptions: () => t("builder.review.what.labelOptions"),
  labelHelp: () => t("builder.review.what.labelHelp"),
  labelDisplay: () => t("builder.review.what.labelDisplay"),
  display: () => t("builder.review.what.display"),
};

/** What the draft changed on a field (or a block type) the server says changed options (R21). */
const same = (a: unknown, b: unknown) => canonicalJson(a) === canonicalJson(b);
/** The lock as the owner sees it: off, or its length in minutes (absent, `true` and 300 s are 5). */
const lockOf = (s: Schema): false | number => {
  const l = s.lockDocuments;
  return l === false
    ? false
    : typeof l === "object" && l !== null && typeof l.duration === "number"
      ? Math.max(1, Math.round(l.duration / 60))
      : 5;
};
export const optionsWhat = (before: Field, after: Field): string =>
  WHAT[whatChanged(before, after)]();

/** "Creates Products with 4 fields.": the fields stored at its top level. */
export function createLine(schema: Schema): string {
  const count = dataFields(schema.fields).filter((f) => f.name).length;
  return t("builder.review.create", { name: labelOf(schema).plural, count });
}

type Side = { schema: Schema; world: Schema[] };
type Noun = { singular: string; plural: string };
/** `name`: a global's label. A global is one document, so its sentences name it, never count. */
type Place = {
  before: Side;
  after: Side;
  slug: string;
  global: boolean;
  noun: Noun;
  name: string;
};
/** "Site settings'", "Header's". */
const possessive = (name: string) =>
  name.endsWith("s") ? `${name}'` : `${name}'s`;

/** What a change destroys, for the primary button: lower `rank` costs more (field values, then
 * files, then links, then old versions), then the bigger `count`. */
type Cost = { rank: number; count: number; text: string };
const costlier = (a: Cost | undefined, b: Cost | undefined) =>
  !a
    ? b
    : !b
      ? a
      : b.rank < a.rank || (b.rank === a.rank && b.count > a.count)
        ? b
        : a;

function placeOf(schema: Schema, ctx: ReviewContext): Place {
  const others = (ctx.schemas ?? []).filter((s) => s.slug !== ctx.draft.slug);
  const { singular, plural } = labelOf(schema);
  const global = schema.kind === "global";
  const noun = { singular: inSentence(singular), plural: inSentence(plural) };
  return {
    before: {
      schema: schema === ctx.draft ? ctx.baseline : schema,
      world: [ctx.baseline, ...others],
    },
    after: { schema, world: [ctx.draft, ...others] },
    slug: schema.slug,
    global,
    noun,
    name: singular,
  };
}

/** The duplicates line for `path`, linking to the list sorted by it. */
function duplicatesLine(path: string, at: Place): Line {
  const field =
    locate(at.after.schema, path, at.after.world)?.label ?? humanise(path);
  return {
    mark: "invalid",
    text: t("builder.review.duplicates", { field, ...at.noun }),
    link: {
      text: t("builder.review.duplicatesLink", { field }),
      href: listHref(at.slug, `?sort=${encodeURIComponent(path)}`),
    },
  };
}

/** Each line of `p`, and its costliest effect for the primary button. `countless`: a shared
 * block's own diff, whose counts are only in its parts, so only lines without one are said. */
function sentences(
  p: Preview,
  at: Place,
  ctx: ReviewContext,
  countless: boolean,
): { touching: Line[]; safe: Line[]; cost?: Cost; refused: boolean } {
  const touching: Line[] = [];
  const safe: Line[] = [];
  const add = (list: Line[], mark: Line["mark"], text: string) => {
    if (!list.some((l) => l.text === text)) list.push({ mark, text });
  };
  // The new path a rename gave each old one, so a field reads by the label it had.
  const renames = p.diff.changes.filter((c) => c.type === "renamed");
  const oldPath = (path: string) => {
    for (const r of renames)
      if (path === r.to || path.startsWith(`${r.to}.`))
        return r.from + path.slice(r.to.length);
    return path;
  };
  const before = (path: string) =>
    locate(at.before.schema, path, at.before.world);
  const after = (path: string) => locate(at.after.schema, path, at.after.world);
  const humanPath = (path: string) =>
    path
      .split(".")
      .map((s) => humanise(s.replace(/^@/, "")))
      .join(" › ");
  const was = (path: string) => before(path)?.label ?? humanPath(path);
  const is = (path: string) => after(path)?.label ?? humanPath(path);
  // A changed field reads by the label it had: that's the one being reviewed.
  const known = (path: string) => before(oldPath(path))?.label ?? is(path);
  const counts = (count: number) => ({ count, ...at.noun });
  const { name, global } = at;
  const holding = (path: string) => p.holding[path] ?? 0;
  const parent = (path: string) => path.split(".").slice(0, -1).join(".");
  const node = (path: string) =>
    (path.split(".").at(-1) as string).startsWith("@");
  const short = (label: string) => label.split(" › ").at(-1) as string;
  const misfit = (n: number) =>
    global
      ? n
        ? t("builder.review.global.misfit", { name })
        : t("builder.review.global.misfitNone", { name })
      : n
        ? t("builder.review.misfit", counts(n))
        : t("builder.review.misfitNone", at.noun);
  // The server's `to` is prose ("a list of links to users"), so the targets come from the draft.
  const targets = (path: string, to: string) =>
    targetsOf(
      (after(path)?.field as Field | undefined)?.relationTo,
      at.after.world,
    ) ?? humanise(to);
  const listing = () =>
    global
      ? t("builder.review.global.listing", { name })
      : t("builder.review.listing", at.noun);
  const primaryDelete = (field: string, n: number) =>
    global
      ? t("builder.review.global.primary", { field, name })
      : t("builder.review.primary", { field, ...counts(n) });
  let cost: Cost | undefined;
  const costs = (rank: number, count: number, text: string) =>
    (cost = costlier(cost, { rank, count, text }));

  for (const c of p.diff.changes) {
    switch (c.type) {
      case "removed": {
        const n = holding(c.path);
        if (c.kind === "block" || node(c.path)) {
          if (countless) break;
          const field = was(parent(c.path));
          const type = short(was(c.path));
          // A removed upload node is a collection the field stops taking files from. A save that
          // leaves the field as stored still goes through (`carried`); changing it is refused.
          const [some, none] = node(c.path)
            ? [
                global
                  ? t("builder.review.global.removedUpload", {
                      field,
                      target: type,
                      name,
                    })
                  : t("builder.review.removedUpload", {
                      field,
                      target: type,
                      ...counts(n),
                    }),
                t("builder.review.removedUploadNone", { field, target: type }),
              ]
            : [
                global
                  ? t("builder.review.global.removedBlock", {
                      block: type,
                      field,
                      name,
                    })
                  : t("builder.review.removedBlock", {
                      block: type,
                      field,
                      ...counts(n),
                    }),
                t("builder.review.removedBlockNone", { block: type, field }),
              ];
          if (n) touching.push({ mark: "invalid", text: some });
          else add(safe, "removed", none);
          break;
        }
        if (countless) break;
        const field = was(c.path);
        if (!n) {
          add(
            safe,
            "removed",
            global
              ? t("builder.review.global.removedNone", { field, name })
              : t("builder.review.removedNone", {
                  field,
                  total: p.documents,
                  ...at.noun,
                }),
          );
          break;
        }
        touching.push({
          mark: "removed",
          text: global
            ? t("builder.review.global.removed", { field, name })
            : t("builder.review.removed", {
                field,
                total: p.documents,
                ...counts(n),
              }),
        });
        costs(0, n, primaryDelete(field, n));
        break;
      }
      case "renamed": {
        const [old, now] = [was(c.from), is(c.to)];
        // Only the API name changed (D13): the labels alone would read "Price is renamed to Price".
        const text =
          old === now
            ? t("builder.review.renamedApi", {
                field: now,
                old: c.from.split(".").at(-1) as string,
                new: c.to.split(".").at(-1) as string,
              })
            : t("builder.review.renamed", { old, new: now });
        touching.push({ mark: "renamed", text });
        break;
      }
      case "typeChanged": {
        if (countless) break;
        const field = known(c.path);
        const old = before(oldPath(c.path))?.field as Field | undefined;
        const now = after(c.path)?.field as Field | undefined;
        const n = holding(c.path);
        const type = typeName(now ?? { type: c.to });
        // A field turned virtual or into a join stores nothing: its values are deleted.
        if (c.to === "virtual" || c.to === "join") {
          if (!n)
            add(
              safe,
              "removed",
              t("builder.review.storesNothingNone", { field, type }),
            );
          else {
            const text = global
              ? t("builder.review.global.storesNothing", { field, type, name })
              : t("builder.review.storesNothing", {
                  field,
                  type,
                  total: p.documents,
                  ...counts(n),
                });
            touching.push({ mark: "removed", text });
            costs(0, n, primaryDelete(field, n));
          }
          break;
        }
        let first: string;
        if (c.from === c.to) {
          const many = (f?: Field) => !!(f?.hasMany || f?.multiple);
          const what =
            c.to === "date"
              ? now?.dateOnly
                ? t("builder.review.shape.toDate")
                : t("builder.review.shape.toDateTime")
              : many(old)
                ? t("builder.review.shape.toOne")
                : t("builder.review.shape.toList");
          first = t("builder.review.shape", { field, what });
        } else first = t("builder.review.becomes", { field, type });
        touching.push({ mark: "invalid", text: `${first} ${misfit(n)}` });
        break;
      }
      case "optionsChanged": {
        const field = known(c.path);
        const old = before(oldPath(c.path))?.field as Field | undefined;
        const now = after(c.path);
        const changed: What =
          old && now ? whatChanged(old, now.field as Field) : "options";
        // A renamed field's new label is already in its rename line.
        const what = renames.some((r) => r.to === c.path)
          ? WITHOUT_LABEL[changed]
          : changed;
        if (!what) break;
        const data = now?.data ?? c.path;
        const examples = p.examples.filter((e) =>
          e.errors.some((x) => under(x.path, data)),
        );
        // Only a change to the rules can leave values invalid. Examples are capped, so while
        // some invalid documents aren't among them, a rules change may be why.
        const rules = what === "options" || what === "labelOptions";
        if (
          !countless &&
          (examples.length || (rules && p.examples.length < p.invalid))
        ) {
          const text = global
            ? t("builder.review.global.rules", { field, name })
            : t("builder.review.rules", { field, ...counts(p.invalid) });
          const line: Line = { mark: "invalid", text };
          if (examples.length)
            line.examples = examples.map((e) => ({
              id: e.id,
              title:
                ctx.titles.get(e.id) ??
                shortId(
                  e.id,
                  examples.map((x) => x.id),
                ),
              href: at.global ? globalHref(at.slug) : docHref(at.slug, e.id),
            }));
          touching.push(line);
          break;
        }
        add(
          safe,
          "settings",
          t("builder.review.options", { field, what: WHAT[what]() }),
        );
        break;
      }
      case "added":
        if (node(c.path))
          add(
            safe,
            "added",
            t("builder.review.addedUpload", {
              target: short(is(c.path)),
              field: is(parent(c.path)),
            }),
          );
        else if (c.kind === "block")
          add(
            safe,
            "added",
            t("builder.review.addedBlock", {
              block: short(is(c.path)),
              field: is(parent(c.path)),
            }),
          );
        else
          add(
            safe,
            "added",
            t("builder.review.added", {
              field: is(c.path),
              type: typeName(
                (after(c.path)?.field as Field) ?? { type: c.kind },
              ),
            }),
          );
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
        add(safe, "settings", listing());
        break;
      }
      case "collectionOptionsChanged": {
        const [was, now] = [lockOf(at.before.schema), lockOf(at.after.schema)];
        if (was !== now) {
          const to = { ...at.noun, name, count: now === false ? 0 : now };
          const off = now === false;
          const line = global
            ? off
              ? t("builder.review.global.lockOff", to)
              : was === false
                ? t("builder.review.global.lockOn", to)
                : t("builder.review.global.lockFor", to)
            : off
              ? t("builder.review.lockOff", to)
              : was === false
                ? t("builder.review.lockOn", to)
                : t("builder.review.lockFor", to);
          add(safe, "settings", line);
          if (
            same(
              { ...at.before.schema, lockDocuments: 0, fields: 0 },
              { ...at.after.schema, lockDocuments: 0, fields: 0 },
            )
          )
            break;
        }
        add(safe, "settings", listing());
        break;
      }
      case "adminChanged":
        add(safe, "settings", listing());
        break;
      case "versionsChanged": {
        const [from, to] = c.drafts;
        const on = global
          ? t("builder.review.global.draftsOn", { owner: possessive(name) })
          : t("builder.review.draftsOn", at.noun);
        if (from !== to)
          add(safe, "settings", to ? on : t("builder.review.draftsOff"));
        if (p.pruned) {
          touching.push({
            mark: "removed",
            text: t("builder.review.pruned", { count: p.pruned }),
          });
          costs(
            3,
            p.pruned,
            t("builder.review.primaryPruned", { count: p.pruned }),
          );
        } else if (c.maxVersions[0] !== c.maxVersions[1])
          add(
            safe,
            "settings",
            global
              ? t("builder.review.global.versionsKept", { name })
              : t("builder.review.versionsKept", at.noun),
          );
        break;
      }
      case "uploadChanged":
        if (c.removed) {
          const n = p.holdingFiles;
          if (n) {
            // Only a collection holds files, so a global never meets this.
            touching.push({
              mark: "removed",
              text: `${t("builder.review.noFiles")} ${t("builder.review.loseFile", counts(n))}`,
            });
            costs(1, n, t("builder.review.primaryFiles", counts(n)));
          } else add(safe, "removed", t("builder.review.noFiles"));
        } else
          add(
            safe,
            "settings",
            t("builder.review.sizes", { count: p.documents }),
          );
        break;
      case "relinked":
      case "retargeted": {
        const field = known(c.path);
        const to = targets(c.path, c.to);
        // One link to a list keeps every link; a list to one keeps only the first that fits.
        const many = (f: Field | Def | undefined) =>
          !!(f as Field | undefined)?.hasMany;
        const [fromMany, toMany] = [
          many(before(oldPath(c.path))?.field),
          many(after(c.path)?.field),
        ];
        const first =
          !fromMany && toMany
            ? t("builder.review.toList", { field, to })
            : fromMany && !toMany
              ? t("builder.review.toOne", { field, to })
              : c.type === "relinked"
                ? t("builder.review.relinkedTo", { field, to })
                : t("builder.review.retargeted", { field, to });
        if (c.type === "relinked") {
          add(safe, "retargeted", `${first} ${t("builder.review.linksKept")}`);
          break;
        }
        const n = countless ? 0 : holding(c.path);
        if (!n) {
          add(safe, "retargeted", first);
          break;
        }
        const lose =
          fromMany && !toMany
            ? global
              ? t("builder.review.global.loseExtra", { name })
              : t("builder.review.loseExtra", counts(n))
            : global
              ? t("builder.review.global.loseLink", { name })
              : t("builder.review.loseLink", counts(n));
        touching.push({ mark: "retargeted", text: `${first} ${lose}` });
        costs(
          2,
          n,
          global
            ? t("builder.review.global.primaryLinks", { field, name })
            : t("builder.review.primaryLinks", { field, ...counts(n) }),
        );
        break;
      }
      case "virtualRemoved":
        add(
          safe,
          "removed",
          t("builder.review.virtualRemoved", { field: was(c.path) }),
        );
        break;
    }
  }
  if (!countless) {
    for (const path of p.duplicates) touching.push(duplicatesLine(path, at));
    if (p.nameClashes?.length)
      touching.push({
        mark: "invalid",
        text: t("builder.review.nameClashes", {
          names: p.nameClashes.join(", "),
        }),
      });
  }
  // The server refuses either at save (schema_change.rs), so the review offers none.
  const refused =
    !countless && (p.duplicates.length > 0 || !!p.nameClashes?.length);
  // An index reads `title (unique)`; `add` says a field once however many it has.
  const indexed = (label: string) => label.replace(/ \([^)]*\)$/, "");
  for (const path of p.indexes.create.map(indexed))
    add(safe, "index", t("builder.review.indexCreate", { field: is(path) }));
  for (const path of p.indexes.drop.map(indexed))
    add(safe, "index", t("builder.review.indexDrop", { field: was(path) }));
  return { touching, safe, cost, refused };
}

function build(
  p: Preview,
  at: Place,
  ctx: ReviewContext,
): Review & { cost?: Cost } {
  const block = at.slug === ctx.draft.slug && ctx.draft.kind === "block";
  const parts = Object.entries(p.collections ?? {}).map(([slug, sub]) => {
    const schema = (ctx.schemas ?? []).find((s) => s.slug === slug) ?? {
      slug,
      fields: [],
    };
    return {
      heading: t("builder.review.part", { plural: labelOf(schema).plural }),
      review: build(sub, placeOf(schema, ctx), ctx),
    };
  });
  // A shared block's counts are each reaching schema's (D11): its own diff says only what has
  // none, and nothing at all when its parts say it per schema.
  const own: {
    touching: Line[];
    safe: Line[];
    cost?: Cost;
    refused?: boolean;
  } =
    block && parts.length
      ? { touching: [], safe: [] }
      : sentences(p, at, ctx, block);
  if (block && !parts.length && p.diff.changes.length)
    own.safe.push({ mark: "settings", text: t("builder.review.unusedBlock") });
  const cost = parts.reduce<Cost | undefined>(
    (c, part) => costlier(c, part.review.cost),
    own.cost,
  );
  const refused = !!own.refused || parts.some((part) => part.review.refused);
  return {
    touching: own.touching,
    safe: own.safe,
    parts,
    primary: cost?.text ?? t("builder.review.save"),
    confirm: p.needsConfirmation,
    cost,
    refused,
  };
}

/** A preview as sentences (D11): what touches stored content, what doesn't, each schema a
 * shared block reaches, and the primary button's words. */
export function reviewOf(p: Preview, ctx: ReviewContext): Review {
  const review = build(p, placeOf(ctx.draft, ctx), ctx);
  delete review.cost;
  return review;
}

/** A refused save as lines: `duplicates` (one per field) and `drafts` by their codes, any
 * other in the server's own words (a name clash's sentence). */
export function refusalLines(e: ApiError, ctx: ReviewContext): Line[] {
  const at = placeOf(ctx.draft, ctx);
  if (e.code === "duplicates" && e.errors.length)
    return e.errors.map((x) => duplicatesLine(x.path, at));
  if (e.code === "drafts")
    return [
      {
        mark: "invalid",
        text: at.global
          ? t("builder.review.global.drafts", { name: at.name })
          : t("builder.review.drafts", at.noun),
      },
    ];
  if (e.code === "taken")
    return [
      {
        mark: "invalid",
        text: t("builder.create.taken", { slug: ctx.draft.slug }),
      },
    ];
  return [{ mark: "invalid", text: e.detail || e.title }];
}
