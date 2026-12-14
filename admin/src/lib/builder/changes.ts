import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import type { JobStatus } from "#lib/api/jobs.ts";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";

/** One entry of a schema diff, as `tachyon_core::diff::Change` serialises it. */
export type Change =
  | { type: "added"; path: string; kind: string }
  | { type: "removed"; path: string; kind: string }
  | { type: "renamed"; from: string; to: string }
  | { type: "typeChanged"; path: string; from: string; to: string }
  | { type: "optionsChanged"; path: string }
  | { type: "layoutChanged" }
  | { type: "collectionOptionsChanged" }
  | { type: "adminChanged" }
  | { type: "urlChanged" }
  | { type: "versionsChanged"; drafts: [boolean, boolean]; maxVersions: [number, number] }
  | { type: "uploadChanged"; sizes: boolean; focalPoint: boolean; removed: boolean }
  | { type: "virtualRemoved"; path: string }
  | { type: "relinked"; path: string; from: string; to: string }
  | { type: "retargeted"; path: string; from: string; to: string };

/** What a schema change would do, as `tachyon_db::schema_change::Preview` serialises it. */
export type Preview = {
  diff: { changes: Change[] };
  documents: number;
  invalid: number;
  examples: { id: string; errors: { path: string; message: string }[] }[];
  duplicates: string[];
  needsConfirmation: boolean;
  cleared: number;
  indexes: { create: string[]; drop: string[] };
  pruned: number;
  holdingFiles: number;
  nameClashes?: string[];
  collections?: Record<string, Preview>;
  holding: Record<string, number>;
};

/** A schema that depends on one being deleted: at a data `path`, or indirectly at `place`
 * with that check's `message`; `broken` when it fails without the delete too. */
export type Referrer = { slug: string; path?: string; place?: string; message?: string; broken?: boolean };

/** What deleting a collection or global removes, and who still depends on it. */
export type DeletePreview = {
  documents: number;
  trashed: number;
  versions: number;
  files: number;
  referrers: Referrer[];
  /** Folders that list only this one, so they'll hold any collection after it. */
  foldersWidened: string[];
  foldersWidenedInTrash: string[];
};

export type UploadLimits = { storages: { name: string; local: boolean }[]; maxFileSize: number; maxPixels: number };

/** A request run in place (`done`), or queued as a job (a 202); the caller decides whether to `follow` it. */
export type Outcome<T> = { done: T } | { job: JobStatus };
export type SaveResult = Outcome<{ collection: SchemaEntry; preview: Preview }>;
export type ChangeBody = { schema: Schema; renames: Record<string, string>; schemaVersion?: number };
type Opts = { signal?: AbortSignal };

const base = (slug: string) => `/api/admin/collections/${encodeURIComponent(slug)}`;

/** A 202's body is `{job}`; no done answer (a preview, a save, an entry, a 204) has that key.
 * shortcut: `queue()` in collections.rs is the only answer with a top-level `job`, and `request`
 * hides the status; read the status instead if a done answer ever carries a `job` key. */
const outcome = <T>(body: unknown): Outcome<T> =>
  typeof body === "object" && body !== null && "job" in body ? { job: (body as { job: JobStatus }).job } : { done: body as T };

export async function previewChange(slug: string, body: ChangeBody, opts: Opts = {}): Promise<Outcome<Preview>> {
  return outcome(await request("POST", `${base(slug)}/preview`, { json: body, signal: opts.signal }));
}

export async function applyChange(slug: string, body: ChangeBody & { confirm: boolean }, opts: Opts = {}): Promise<SaveResult> {
  return outcome(await request("PUT", base(slug), { json: body, signal: opts.signal }));
}

export async function createSchema(schema: Schema, opts: Opts = {}): Promise<Outcome<SchemaEntry>> {
  return outcome(await request("POST", "/api/admin/collections", { json: schema, signal: opts.signal }));
}

export function deletePreview(slug: string): Promise<DeletePreview> {
  return request("POST", `${base(slug)}/delete-preview`);
}

export async function deleteSchema(slug: string, q: { schemaVersion: number; confirm: boolean }): Promise<Outcome<null>> {
  const qs = new URLSearchParams({ schemaVersion: String(q.schemaVersion), confirm: String(q.confirm) });
  // A 204 has no body, which `request` gives as undefined.
  return outcome((await request("DELETE", `${base(slug)}?${qs}`)) ?? null);
}

export function uploadLimits(): Promise<UploadLimits> {
  return request("GET", "/api/admin/uploads");
}

const REFUSALS = ["confirm", "queued", "taken", "stale", "drafts", "duplicates", "referenced"] as const;
export type Refusal = (typeof REFUSALS)[number];

/** The kind of refusal `e` is, from its `code` only: the server's words may change, its codes don't. */
export function refusalOf(e: unknown): Refusal | undefined {
  return e instanceof ApiError && (REFUSALS as readonly (string | undefined)[]).includes(e.code) ? (e.code as Refusal) : undefined;
}

/** The id of the job a 409 `queued` says is already waiting. */
export function queuedJob(e: unknown): string | undefined {
  const id = e instanceof ApiError && e.code === "queued" ? e.extra.job : undefined;
  return typeof id === "string" ? id : undefined;
}

/** The counts a 409 `confirm` carries: a change's `Preview`, or a delete's `DeletePreview`. */
export function previewOf(e: unknown): Preview | DeletePreview | undefined {
  const p = refusalOf(e) === "confirm" ? (e as ApiError).extra.preview : undefined;
  return typeof p === "object" && p !== null ? (p as Preview | DeletePreview) : undefined;
}

/** The schemas a 409 `referenced` says still depend on the one being deleted. */
export function referrersOf(e: unknown): Referrer[] | undefined {
  const r = refusalOf(e) === "referenced" ? (e as ApiError).extra.referrers : undefined;
  return Array.isArray(r) ? (r as Referrer[]) : undefined;
}
