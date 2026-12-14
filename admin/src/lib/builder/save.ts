import "./text.ts";
import { request } from "#lib/api/client.ts";
import { ApiError, networkError } from "#lib/api/errors.ts";
import { follow, type JobState, type JobStatus } from "#lib/api/jobs.ts";
import { canonicalJson } from "#lib/form/canonical.ts";
import { LOCALE, t } from "#lib/i18n/t.ts";
import { fieldLabel } from "#lib/schema/labels.ts";
import { titleField, titleOf } from "#lib/schema/title.ts";
import { announceSchemas, loadSession, session, type Field, type Schema, type SchemaEntry } from "#lib/session.svelte.ts";
import { applyChange, createSchema, previewChange, refusalOf, type Outcome, type Preview } from "./changes.ts";
import { checkSchema, type CheckError } from "./checks.ts";
import { dataPaths, type Draft } from "./draft.svelte.ts";
import { createLine } from "./review.ts";

/** What a review or save hears on the way: the world for the client checks, an abort for
 * leaving, and a queued job's start and states (D12). */
export type Hooks = { world?: SchemaEntry[]; signal?: AbortSignal; onJob?: (job: JobStatus) => void; onState?: (s: JobState, job: JobStatus) => void };
export type Reviewed = { preview: Preview; titles: Map<string, string> } | { errors: CheckError[] } | { creates: string };

/** Someone else changed the schema since it was loaded (a 409 `stale` with a stored schema
 * that differs from the baseline, D18). */
export class Changed extends Error {
  constructor(readonly theirs: SchemaEntry) {
    super("stale");
  }
}

const entryPath = (slug: string) => `/api/admin/collections/${encodeURIComponent(slug)}`;
const body = (draft: Draft) => ({ schema: draft.compact(), renames: draft.renames(), schemaVersion: draft.version });
/** What a review was of: a save sends only the draft its review was for (R18). */
export const fingerprint = (draft: Draft): string => canonicalJson(body(draft));

/** Whether `stored` holds everything that was `sent`: each sent value equal, deep, with extra
 * keys the server filled in (upload and size defaults, `maxVersions`) allowed. A flag sent as
 * `true` or `{}` the server may store expanded, or the other way round. */
export function storedAsSent(sent: unknown, stored: unknown): boolean {
  const obj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  if (sent === true || (obj(sent) && !Object.keys(sent).length)) return stored === true || obj(stored);
  if (Array.isArray(sent)) return Array.isArray(stored) && sent.length === stored.length && sent.every((v, i) => storedAsSent(v, stored[i]));
  if (obj(sent)) return obj(stored) && Object.entries(sent).every(([k, v]) => storedAsSent(v, stored[k]));
  return sent === stored;
}

/** A done answer, or a 202's job followed to its result. */
async function run<T>(outcome: Promise<Outcome<T>>, h: Hooks): Promise<T> {
  const o = await outcome;
  if ("done" in o) return o.done;
  h.onJob?.(o.job);
  return follow<T>(o.job.id, { signal: h.signal, onState: h.onState });
}

/** `send`, with D18's stale path: when only the version moved, take it and send once more;
 * otherwise `Changed`. A 404 means the type is gone, so the model-changed banner shows. */
async function guarded<T>(draft: Draft, slug: string, h: Hooks, send: () => Promise<T>): Promise<T> {
  try {
    try {
      return await send();
    } catch (e) {
      if (refusalOf(e) !== "stale") throw e;
      const stored = await request<SchemaEntry>("GET", entryPath(slug), { signal: h.signal });
      if (!draft.baseline || canonicalJson(stored.schema) !== canonicalJson(draft.baseline)) throw new Changed(stored);
      draft.version = stored.schemaVersion;
      return await send();
    }
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) session.modelChanged = true;
    throw e;
  }
}

/** The example documents' titles, in one request (D11); those it can't read show their short id.
 * shortcut: a shared block's parts' examples aren't fetched and show their short id; fetch per
 * reaching schema if that reads badly. */
export async function titlesFor(draft: Draft, slug: string, p: Preview, signal?: AbortSignal): Promise<Map<string, string>> {
  const titles = new Map<string, string>();
  // The stored documents are in the baseline's names.
  const schema = draft.baseline ?? draft.schema;
  if (!p.examples.length || schema.kind === "global") return titles;
  const field = titleField(schema);
  try {
    const { docs } = await request<{ docs: ({ id: string } & Record<string, unknown>)[] }>("GET", `/api/${encodeURIComponent(slug)}`, {
      // `draft` only where drafts are kept: the server refuses it on a type without them.
      query: { where: { id: { in: p.examples.map((x) => x.id) } }, select: field ? { [field]: true } : undefined, depth: 0, ...(schema.versions?.drafts ? { draft: true } : {}) },
      signal,
    });
    for (const d of docs) titles.set(d.id, titleOf(schema, d));
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") throw e;
  }
  return titles;
}

/** [Review and save] (D11): the client checks, then the preview, then the examples' titles. */
export async function review(draft: Draft, slug: string, h: Hooks = {}): Promise<Reviewed> {
  const errors = checkSchema(draft.schema, h.world ?? []);
  if (errors.length) return { errors };
  // Not stored yet: a create's refusal makes nothing, so the POST is its own check (R11).
  if (!draft.baseline) return { creates: createLine(draft.schema) };
  const preview = await guarded(draft, slug, h, () => run(previewChange(slug, body(draft), { signal: h.signal }), h));
  return { preview, titles: await titlesFor(draft, slug, preview, h.signal) };
}

/** The save (D11): `confirm` only when the preview asked (R18). A lost answer is checked against
 * the server; a saved one becomes the baseline, reloads the session and tells other tabs. */
export async function confirmSave(draft: Draft, slug: string, preview: Preview, h: Hooks = {}): Promise<SchemaEntry> {
  let entry: SchemaEntry;
  try {
    const send = () => run(applyChange(slug, { ...body(draft), confirm: preview.needsConfirmation }, { signal: h.signal }), h);
    entry = (await guarded(draft, slug, h, send)).collection;
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 0)) throw e;
    // The change may have landed: saved only if the server holds this draft, one version on.
    const sent = draft.version;
    let stored = await request<SchemaEntry>("GET", entryPath(slug), { signal: h.signal }).catch(() => undefined);
    // Or it's running as a job, whose end says which.
    const job = stored?.pendingJob;
    // Only a change job can be this save; a preview's would never say it landed.
    if (job?.kind === "schema_change") stored = (await run<{ collection: SchemaEntry }>(Promise.resolve({ job: job as JobStatus }), h)).collection;
    if (stored?.schemaVersion !== sent + 1 || !storedAsSent(draft.compact(), stored.schema)) throw networkError();
    entry = stored;
  }
  draft.rebase(entry);
  await loadSession();
  announceSchemas();
  return entry;
}

/** What they changed, from the baseline to the stored schema by data path: "added Rating,
 * removed Excerpt". Empty when only settings changed. */
export function theirChanges(baseline: Schema, theirs: Schema): string {
  const byPath = (s: Schema) => new Map([...dataPaths(s.fields)].map(([f, path]) => [path, f as Field]));
  const before = byPath(baseline);
  const after = byPath(theirs);
  // A field's own settings, without what's nested in it.
  const own = (f: Field) => canonicalJson({ ...f, fields: undefined, tabs: undefined, blocks: undefined });
  const list = new Intl.ListFormat(LOCALE, { type: "conjunction" });
  const names = (fs: [string, Field][]) => ({ fields: list.format(fs.map(([, f]) => fieldLabel(f))) });
  const added = [...after].filter(([p]) => !before.has(p));
  const removed = [...before].filter(([p]) => !after.has(p));
  const changed = [...after].filter(([p, f]) => before.has(p) && own(before.get(p)!) !== own(f));
  return [
    added.length && t("builder.stale.added", names(added)),
    removed.length && t("builder.stale.removed", names(removed)),
    changed.length && t("builder.stale.changed", names(changed)),
  ]
    .filter(Boolean)
    .join(", ");
}

export type Kind = "collection" | "global" | "block";

/** A name as a slug (D15): "Site settings" is `site_settings`. Lowercase letters, digits and
 * `_`, starting with a letter, 64 at most, as `is_identifier` takes. */
export const slugOf = (name: string): string =>
  name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^[^a-z]+/, "")
    .slice(0, 64)
    .replace(/_+$/, "");

/** What's wrong with `slug` for a new type: the server's slug rules, then the stored list
 * (built-in ones too, so `users` and `folders` read as taken). */
export function slugProblem(slug: string, world: SchemaEntry[]): string | undefined {
  const bad = checkSchema({ slug, fields: [] }, world).find((e) => e.path === "slug");
  if (bad) return bad.message;
  if (world.some((e) => e.schema.slug === slug)) return t("builder.create.taken", { slug });
}

/** The schema a new type's builder opens on: a collection starts with a required Title used as
 * its title (R15), which can be removed; a global and a shared block start empty. */
export function freshSchema(kind: Kind, names: { singular: string; plural: string; slug: string }): Schema {
  const labels = { singular: names.singular, plural: names.plural };
  if (kind !== "collection") return { slug: names.slug, kind, labels, fields: [] };
  return {
    slug: names.slug,
    // Written out, as the server writes it back: a lost answer compares what's stored with this.
    kind,
    labels,
    admin: { useAsTitle: "title" },
    fields: [{ name: "title", type: "text", label: t("builder.create.titleField"), required: true }],
  };
}

/** The save of a type not stored yet (D15): the bare schema, a queued create followed to its
 * end; the answer becomes the baseline, and the session reloads so the sidebar has it. */
export async function createFlow(draft: Draft, h: Hooks = {}): Promise<SchemaEntry> {
  let entry: SchemaEntry;
  try {
    entry = await run(createSchema(draft.compact(), { signal: h.signal }), h);
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 0)) throw e;
    // The create may have landed: created only if the server holds exactly this draft.
    const slug = draft.schema.slug;
    const stored = await request<SchemaEntry>("GET", entryPath(slug), { signal: h.signal }).catch(() => undefined);
    // Not the version: a new row starts above every version a deleted one held, not at 1.
    if (!stored || !storedAsSent(draft.compact(), stored.schema)) throw networkError();
    entry = stored;
  }
  draft.rebase(entry);
  await loadSession();
  announceSchemas();
  return entry;
}
