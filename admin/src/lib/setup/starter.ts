import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import { settled } from "#lib/api/jobs.ts";
import { t } from "#lib/i18n/t.ts";
import { storedAsSent } from "#lib/schema/stored.ts";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import type { Template } from "./templates.ts";

/** A template's name, as setup offers it. */
export const templateName = (id: Template["id"]): string =>
  ({ blog: t("setup.blog"), business: t("setup.business"), docs: t("setup.docs") })[id];

/** An entry's progress; "stopped" is one never sent because an earlier one failed. */
export type StepState = "waiting" | "working" | "made" | "skipped" | "failed" | "stopped";
export type StarterResult = {
  made: string[];
  skipped: string[];
  error?: ApiError;
  failed?: string;
  aborted?: boolean;
  /** The slugs that already exist, when the template was refused whole and nothing was sent. */
  refused?: string[];
};
type Options = { existing?: SchemaEntry[]; resume?: Pick<StarterResult, "made" | "skipped" | "failed">; signal?: AbortSignal; pollMs?: number; polls?: number };
/** Makes each schema with `POST /api/admin/collections`, one at a time and in order. A 409
 * with code `taken` skips that entry and reports it, unless `existing` is given: then it stops,
 * as any other error does, leaving what was made, so no template is half-applied (R23). A create the server queues counts once its job is done. `onStep`
 * hears each entry's progress; after `signal` aborts nothing more is sent or reported. When any
 * slug is already in `existing`, nothing is sent: the result names them in `refused` (R23).
 * `resume` is an earlier try of the same run: what it made or skipped keeps that outcome
 * unsent, so `existing` stays the schemas from before the run began. Its failed entry may have
 * been made all the same (an answer lost after the commit): taken now and stored as sent, it
 * counts as made. */
export async function applyStarter(
  entries: Schema[],
  onStep?: (slug: string, state: StepState) => void,
  opts: Options = {},
): Promise<StarterResult> {
  const refused = taken(entries, opts.existing ?? []);
  if (refused.length) return { made: [], skipped: [], refused };
  const result: StarterResult = { made: [], skipped: [] };
  const { signal } = opts;
  for (const entry of entries) {
    if (signal?.aborted) return { ...result, aborted: true };
    const before = opts.resume?.made.includes(entry.slug) ? "made" : opts.resume?.skipped.includes(entry.slug) ? "skipped" : undefined;
    if (before) {
      result[before].push(entry.slug);
      onStep?.(entry.slug, before);
      continue;
    }
    onStep?.(entry.slug, "working");
    try {
      const answer = await request<{ job?: { id: string } } | undefined>("POST", "/api/admin/collections", { json: entry, signal });
      // A 202 carries the job; a 201 carries the schema.
      if (answer?.job) await settled(answer.job.id, opts);
    } catch (e) {
      if (signal?.aborted) return { ...result, aborted: true };
      const isTaken = e instanceof ApiError && e.status === 409 && e.code === "taken";
      if (isTaken && opts.resume?.failed === entry.slug && (await madeAsSent(entry, signal))) {
        result.made.push(entry.slug);
        onStep?.(entry.slug, "made");
        continue;
      }
      if (signal?.aborted) return { ...result, aborted: true };
      if (isTaken && !opts.existing) {
        result.skipped.push(entry.slug);
        onStep?.(entry.slug, "skipped");
        continue;
      }
      onStep?.(entry.slug, "failed");
      const error = e instanceof ApiError ? e : new ApiError({ status: 0, title: String(e) });
      return { ...result, error, failed: entry.slug };
    }
    if (signal?.aborted) return { ...result, aborted: true };
    result.made.push(entry.slug);
    onStep?.(entry.slug, "made");
  }
  return result;
}

/** Whether the stored schema at `entry`'s slug is `entry` as sent; false when it can't be read. */
async function madeAsSent(entry: Schema, signal?: AbortSignal): Promise<boolean> {
  try {
    const stored = await request<SchemaEntry>("GET", `/api/admin/collections/${encodeURIComponent(entry.slug)}`, { signal });
    return storedAsSent(entry, stored.schema);
  } catch {
    return false;
  }
}

/** "media, pages and site", as the refusal names them: en-GB, so no comma before "and". */
export const andList = (items: string[]): string => new Intl.ListFormat("en-GB", { type: "conjunction" }).format(items);

/** The slugs of `entries` that `schemas` already has, sorted. */
export function taken(entries: Schema[], schemas: SchemaEntry[]): string[] {
  const have = new Set(schemas.map((e) => e.schema.slug));
  return entries.map((e) => e.slug).filter((slug) => have.has(slug)).sort();
}

/** Whether the install has no collections or globals of its own: built-ins and shared blocks
 * don't count. */
export const ownsNothing = (schemas: SchemaEntry[]): boolean =>
  !schemas.some((e) => !e.builtin && (e.schema.kind ?? "collection") !== "block");
